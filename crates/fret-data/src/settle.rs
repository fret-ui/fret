//! Linear settlement of host-owned edits and their canonical readbacks.

use std::{fmt, sync::Arc};

use fret_core::{EditMode, EditPhase, SeatId, TransactionId, UiAction, UiTree, layout::Length};
use fret_render::{Color, TextureId};
use smol_str::SmolStr;
use zeroize::{Zeroize, Zeroizing};

use crate::expr::VectorChannel;
use crate::frame::PublishedAction;
use crate::patch::{HostBindableMount, WriterAuthority};
use crate::{DataStore, MountId, PathId, PathOrigin, UiValue, ValueStep};

/// The privacy of a value at the proposed write location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueTaint {
    /// All of the value is public.
    Public,
    /// The value exposes its shape and contains one or more secret leaves.
    ContainsSecret,
    /// The whole value, including its discriminant, is private.
    OuterSecret,
}

/// An owning secret scalar whose storage is zeroized on drop.
#[derive(Clone)]
pub struct Secret<T: Zeroize>(Zeroizing<T>);

impl<T: Zeroize> Secret<T> {
    /// Takes ownership of a secret value.
    pub fn new(value: T) -> Self {
        Self(Zeroizing::new(value))
    }

    /// Explicitly borrows the underlying secret.
    pub fn expose_secret(&self) -> &T {
        &self.0
    }
}

impl<T: Zeroize> zeroize::ZeroizeOnDrop for Secret<T> {}

impl<T: Zeroize> Zeroize for Secret<T> {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

/// A zero-copy view of borrowed secret text.
#[derive(Clone, Copy)]
pub struct SecretStr<'s>(&'s str);

impl<'s> SecretStr<'s> {
    /// Wraps text without copying it.
    pub const fn new(value: &'s str) -> Self {
        Self(value)
    }

    /// Explicitly borrows the underlying text.
    pub const fn expose_secret(self) -> &'s str {
        self.0
    }
}

macro_rules! redact {
    ($($bounds:tt)*) => {
        impl $($bounds)* {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("Secret(••••••)")
            }
        }
    };
}

redact!(<T: Zeroize> fmt::Debug for Secret<T>);
redact!(<T: Zeroize> fmt::Display for Secret<T>);
redact!(fmt::Debug for SecretStr<'_>);
redact!(fmt::Display for SecretStr<'_>);

/// A host-owned address selected by the generated binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSlot {
    /// A store path admitted as a writable extern.
    Extern(PathId),
    /// A port on one named instance of an entry component.
    EntryPort {
        /// The owning mount namespace.
        mount: MountId,
        /// The ABI port ID within the mounted entry.
        port_id: u16,
    },
}

/// A literal record key or a zero-based tuple or list index.
pub type PathStep = ValueStep<'static>;

/// Maximum nesting depth carried inline by a generated write lens.
pub const MAX_INLINE_PATH_STEPS: usize = 8;

/// Inline address split at the root of the currently staged subtree.
#[derive(Debug, Clone, Copy)]
pub struct StackPath {
    steps: [PathStep; MAX_INLINE_PATH_STEPS],
    len: u8,
    prefix_len: u8,
    channel: Option<VectorChannel>,
}

impl Default for StackPath {
    fn default() -> Self {
        Self {
            steps: [PathStep::Index(0); MAX_INLINE_PATH_STEPS],
            len: 0,
            prefix_len: 0,
            channel: None,
        }
    }
}

impl StackPath {
    pub(crate) fn select_channel(mut self, channel: VectorChannel) -> Self {
        self.channel = Some(channel);
        self
    }

    /// Appends a step without allocating and reports excessive nesting.
    pub fn descend(mut self, step: PathStep) -> Result<Self, WriteRejection> {
        let next = self
            .steps
            .get_mut(usize::from(self.len))
            .ok_or_else(stale_target)?;
        *next = step;
        self.len += 1;
        Ok(self)
    }

    /// Moves the subtree boundary to the end of the current address.
    pub fn at_subtree(mut self) -> Self {
        self.prefix_len = self.len;
        self
    }

    /// Returns the address from the target slot to the leaf.
    pub fn full_steps(&self) -> &[PathStep] {
        &self.steps[..usize::from(self.len)]
    }

    /// Returns the address from the target slot to the staged subtree.
    pub fn prefix_steps(&self) -> &[PathStep] {
        &self.steps[..usize::from(self.prefix_len)]
    }

    /// Returns the address from the staged subtree to the leaf.
    pub fn relative_steps(&self) -> &[PathStep] {
        &self.full_steps()[usize::from(self.prefix_len)..]
    }
}

/// Structured rejection shared with reflected data edits.
pub use crate::FieldRejection as WriteRejection;

/// A canonical control readback and revision, or a structured rejection.
pub type WriteReceipt = Result<(UiValue, u64), WriteRejection>;

fn stale_target() -> WriteRejection {
    WriteRejection {
        code: "stale_target".into(),
        message: "Write target is stale".into(),
    }
}

fn invalid_value() -> WriteRejection {
    WriteRejection {
        code: "invalid_value".into(),
        message: "Value is invalid".into(),
    }
}

fn finite_mode(mode: &EditMode) -> bool {
    match mode {
        EditMode::Absolute(value) => crate::value::value_is_finite(value),
        EditMode::RelativeDelta(x) | EditMode::ScaleRatio(x) => x.is_finite(),
    }
}

// Core's controller arithmetic saturates. A host transaction must reject
// unrepresentable candidates before narrowing to its actual storage type.
fn checked_proposal(mode: &EditMode, base: &UiValue) -> Option<UiValue> {
    let integer = match base {
        UiValue::I64(x) => i128::from(*x),
        UiValue::U64(x) => i128::from(*x),
        _ => return mode.apply_to(base),
    };
    let candidate = match mode {
        EditMode::Absolute(value) => return Some(value.clone()),
        EditMode::RelativeDelta(delta) => integer.checked_add(delta.round() as i128)?,
        EditMode::ScaleRatio(1.0) => integer,
        EditMode::ScaleRatio(ratio) => (integer as f64 * ratio).round() as i128,
    };
    match base {
        UiValue::I64(_) => i64::try_from(candidate).ok().map(UiValue::I64),
        _ => u64::try_from(candidate).ok().map(UiValue::U64),
    }
}

/// The identity and phase of one proposed host write.
#[derive(Clone, Copy)]
pub struct WriteContext<'s> {
    edit_key: Option<&'s UiAction>,
    channel: Option<VectorChannel>,
    phase: EditPhase,
    seat: SeatId,
    tx_id: TransactionId,
    taint: ValueTaint,
}

impl<'s> WriteContext<'s> {
    /// Creates context for a write, optionally retaining the originating controller action.
    pub const fn new(
        phase: EditPhase,
        seat: SeatId,
        tx_id: TransactionId,
        taint: ValueTaint,
    ) -> Self {
        Self {
            edit_key: None,
            channel: None,
            phase,
            seat,
            tx_id,
            taint,
        }
    }

    /// Supplies the action used by the host to resolve its generation-sensitive edit key.
    pub const fn with_edit_key(mut self, action: &'s UiAction) -> Self {
        if let UiAction::SetPath { channel, .. } = action {
            self.channel = *channel;
        }
        self.edit_key = Some(action);
        self
    }

    /// Combines a projected component with the channel carried on the wire.
    pub fn with_projection(mut self, projection: &StackPath) -> Result<Self, WriteRejection> {
        if let Some(channel) = projection.channel {
            if self.channel.is_some_and(|explicit| explicit != channel) {
                return Err(invalid_value());
            }
            self.channel = Some(channel);
        }
        Ok(self)
    }

    /// Returns the originating presentation surface for controller writes.
    pub const fn surface(self) -> Option<fret_core::SurfaceOrigin> {
        match self.edit_key {
            Some(UiAction::SetPath { surface, .. }) => Some(*surface),
            _ => None,
        }
    }

    /// The component selected by a direct action or a mounted vector lens.
    pub const fn channel(self) -> Option<VectorChannel> {
        self.channel
    }

    /// Original operation before resolution against the host value.
    pub fn mode(self) -> Option<&'s crate::EditMode> {
        match self.edit_key? {
            UiAction::SetPath { mode, .. } => Some(mode),
            _ => None,
        }
    }

    /// Applies the original operation to one target's scalar at gesture begin.
    /// Use the same baseline on every preview and commit, including when a
    /// preview has already changed the store. Cancellation restores the baseline.
    pub fn apply_to<T: crate::UiValueCodec>(self, baseline: T) -> Option<T> {
        let base = baseline.encode()?;
        if !crate::value::value_is_finite(&base)
            || self.mode().is_some_and(|mode| !finite_mode(mode))
        {
            return None;
        }
        if self.phase == EditPhase::Cancel {
            return T::decode(&base);
        }
        let mode = self.mode()?;
        let value = if let Some(channel) = self.channel
            && base.as_vector().is_some()
        {
            mode.apply_channel(channel, &base, &base)?
        } else {
            checked_proposal(mode, &base)?
        };
        if T::KIND == crate::ValueKind::F64
            && let UiValue::I64(x) = value
        {
            if x.unsigned_abs() > crate::MAX_EXACT_INTEGER {
                return None;
            }
            return T::decode(&UiValue::F64(x as f64));
        }
        T::decode(&value)
    }

    /// Returns the originating action, when this edit has a controller receipt.
    pub const fn edit_key(self) -> Option<&'s UiAction> {
        self.edit_key
    }
    /// Returns the current phase.
    pub const fn phase(self) -> EditPhase {
        self.phase
    }
    /// Returns the owning input seat.
    pub const fn seat(self) -> SeatId {
        self.seat
    }
    /// Returns the transaction identifier.
    pub const fn tx_id(self) -> TransactionId {
        self.tx_id
    }
    /// Returns the privacy of the proposed leaf.
    pub const fn taint(self) -> ValueTaint {
        self.taint
    }
    /// Reports whether the host should retire the draft without applying a proposal.
    pub const fn is_cancel(self) -> bool {
        matches!(self.phase, EditPhase::Cancel)
    }
    /// Reports whether the write was submitted for final acceptance.
    pub const fn is_commit(self) -> bool {
        matches!(self.phase, EditPhase::Commit)
    }
}

impl fmt::Debug for WriteContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriteContext")
            .field("phase", &self.phase)
            .field("seat", &self.seat)
            .field("tx_id", &self.tx_id)
            .field("taint", &self.taint)
            .finish_non_exhaustive()
    }
}

/// Host-owned gesture lifecycle around the atomic [`fret_core::TransactionSink`].
///
/// Keep the baseline and preview in the host, keyed by transaction, seat and
/// surface. Only a successful commit may record Undo. The batch must carry
/// the stable targets and transaction identity required by the host's apply
/// implementation. A commit may also arrive without a preceding begin.
pub trait HostTransactionSink<Batch>: fret_core::TransactionSink<Batch> {
    /// Capture the starting values without changing the committed document.
    fn begin_transaction(&mut self, context: WriteContext<'_>) -> Result<(), Self::Rejection>;

    /// Replace the current preview with a batch based on the starting values.
    fn preview_edit(
        &mut self,
        context: WriteContext<'_>,
        batch: Batch,
    ) -> Result<(), Self::Rejection>;

    /// Apply all fields atomically through the same sink as a discrete edit.
    /// Hosts must retire any preview on acceptance or rejection.
    fn commit_transaction(
        &mut self,
        _context: WriteContext<'_>,
        batch: Batch,
    ) -> Result<Self::Receipt, Self::Rejection> {
        self.apply(batch)
    }

    /// Discard the preview and restore the starting projection without Undo.
    fn cancel_transaction(&mut self, context: WriteContext<'_>) -> Result<(), Self::Rejection>;
}

impl WriteContext<'_> {
    /// Forwards one gesture phase, building a batch only for preview or commit.
    /// A receipt is returned only on commit. The caller publishes the canonical
    /// readback using its [`Edit`] or [`SettleToken`].
    pub fn dispatch_transaction<Batch, S: HostTransactionSink<Batch> + ?Sized>(
        self,
        sink: &mut S,
        batch: impl FnOnce(&S) -> Result<Batch, S::Rejection>,
    ) -> Result<Option<S::Receipt>, S::Rejection> {
        match self.phase {
            EditPhase::Begin => sink.begin_transaction(self)?,
            EditPhase::Live => sink.preview_edit(self, batch(sink)?)?,
            EditPhase::Commit => return sink.commit_transaction(self, batch(sink)?).map(Some),
            EditPhase::Cancel => sink.cancel_transaction(self)?,
        }
        Ok(None)
    }
}

/// Host services required to publish and acknowledge a canonical edit.
pub trait SettleBackend {
    /// Returns the selected entry for bindings that share a package schema.
    fn mounted_entry_name(&self) -> Option<&str> {
        None
    }

    /// Resolves a deliverable host write for generated dispatch. Backends without
    /// a live tree and store decline by default. Surface backends can delegate to
    /// [`PublishedAction::resolve_write`] after verifying their selected mount.
    fn resolve_published_write(&self, _published: &PublishedAction) -> Option<UiAction> {
        None
    }

    /// Resolves an active projection at dispatch time. Backends without
    /// projections handle direct paths only.
    fn resolve_write_lens(&self, _path: PathId) -> Option<(PathId, StackPath)> {
        None
    }

    /// Resolves a cancellation, including a held address whose row has retired.
    /// Backends without retained projections can use their usual lookup.
    fn resolve_cancel_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.resolve_write_lens(path)
    }

    /// Returns the mounted host ABI fingerprint if a mount has been selected.
    fn expected_host_schema_hash(&self) -> Option<[u8; 16]>;

    /// Replaces a value at an existing address and returns the source revision.
    fn write_subpath(
        &mut self,
        slot: TargetSlot,
        steps: &[PathStep],
        value: UiValue,
    ) -> Result<u64, WriteRejection>;

    /// Reads the latest value at an existing address.
    fn read_subpath(&self, slot: TargetSlot, steps: &[PathStep]) -> Option<UiValue>;

    /// Delivers a terminal receipt to the edit identified by the original action.
    fn acknowledge_port(&mut self, edit_key: &UiAction, outcome: WriteReceipt);
}

impl PublishedAction {
    /// Resolves a published write on the selected mount. A cancellation can
    /// outlive the source node but still requires ownership of its backing.
    pub fn resolve_mount_write(
        &self,
        mount: &(impl HostBindableMount + ?Sized),
        tree: &UiTree,
        store: &DataStore,
    ) -> Option<UiAction> {
        let UiAction::SetPath {
            source,
            path,
            phase,
            ..
        } = self.action
        else {
            return None;
        };
        let root = store.row_source_path(path);
        let owned = if phase == EditPhase::Cancel && !self.is_live(tree) {
            mount.owns_write_root(tree, store, root)
        } else {
            mount.owns_published_write(tree, store, source, root)
        };
        owned.then(|| self.resolve_write(tree, store))?
    }

    /// Recovers the controller proposal from a host record write. Publication
    /// merges a field into its root, but the generated lens needs the original
    /// path and edit mode to produce a scalar receipt. Direct writes keep their
    /// wire representation. Returns None for stale or unrelated proposals.
    ///
    /// This checks tree delivery and the backing path. Use the mount-scoped
    /// backend for dispatch when several entries share a surface.
    pub fn resolve_write(&self, tree: &UiTree, store: &DataStore) -> Option<UiAction> {
        let UiAction::SetPath {
            source,
            path,
            phase,
            tx,
            ..
        } = self.action
        else {
            return None;
        };
        let writer = self.writer?;
        let bound = match writer {
            WriterAuthority::HostPath(bound) => bound,
            WriterAuthority::ProjectedHostPath { local, host }
                if store.row_source_path(local) == host
                    && (phase == EditPhase::Cancel
                        || (self.occupant == tree.occupant_id(source)
                            && self.occupant.is_some()
                            && self.text_proposal().is_none_or(|p| {
                                p.path() == local && p.tx() == tx && p.phase() == phase
                            })
                            && self.is_live(tree))) =>
            {
                local
            }
            _ => return None,
        };
        if self.action.surface().tree != tree.id()
            || !self.is_deliverable_in(tree)
            || (phase != EditPhase::Cancel && store.writer_authority(bound) != writer)
        {
            return None;
        }
        let mut action = self.action.clone();
        if path != bound {
            let edit = self.edit.as_ref()?;
            if (store.row_source_path(bound) != path
                && store
                    .vector_projection(bound)
                    .is_none_or(|(base, _)| base != path)
                && !(phase == EditPhase::Cancel && store.projection_parent(bound) == Some(path)))
                || edit.tx != tx
                || edit.phase != phase
            {
                return None;
            }
            if let UiAction::SetPath { path, mode, .. } = &mut action {
                *path = bound;
                mode.clone_from(&edit.mode);
            }
        }
        Some(action)
    }
}

/// Mount-scoped settlement using the surface store and a host-supplied receipt handler.
pub struct MountSettleContext<'a, M: ?Sized, A> {
    mount: &'a M,
    tree: &'a mut UiTree,
    store: &'a mut DataStore,
    acknowledge: A,
}

impl<M: ?Sized, A> fmt::Debug for MountSettleContext<'_, M, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MountSettleContext").finish_non_exhaustive()
    }
}

impl<'a, M: HostBindableMount + ?Sized, A> MountSettleContext<'a, M, A>
where
    A: FnMut(&mut UiTree, &mut DataStore, &UiAction, WriteReceipt),
{
    /// Borrows the parts of an existing surface for one dispatch.
    pub fn new(
        mount: &'a M,
        tree: &'a mut UiTree,
        store: &'a mut DataStore,
        acknowledge: A,
    ) -> Self {
        Self {
            mount,
            tree,
            store,
            acknowledge,
        }
    }

    fn resolve(&self, slot: TargetSlot) -> Option<PathId> {
        match slot {
            TargetSlot::Extern(path) if self.mount.owns_extern(self.tree, self.store, path) => {
                Some(path)
            }
            TargetSlot::EntryPort { mount, port_id } if self.mount.mount_id() == mount => {
                self.mount.entry_port_path(self.tree, self.store, port_id)
            }
            _ => None,
        }
    }
}

impl<M: HostBindableMount + ?Sized, A> SettleBackend for MountSettleContext<'_, M, A>
where
    A: FnMut(&mut UiTree, &mut DataStore, &UiAction, WriteReceipt),
{
    fn mounted_entry_name(&self) -> Option<&str> {
        self.mount.mounted_entry_name()
    }

    fn resolve_published_write(&self, published: &PublishedAction) -> Option<UiAction> {
        published.resolve_mount_write(self.mount, self.tree, self.store)
    }

    fn resolve_write_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.store
            .resolve_write_lens(path)
            .filter(|(root, _)| self.mount.owns_write_root(self.tree, self.store, *root))
    }

    fn resolve_cancel_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.store
            .resolve_cancel_lens(self.tree, path)
            .filter(|(root, _)| self.mount.owns_write_root(self.tree, self.store, *root))
    }

    fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
        self.mount.host_schema_hash()
    }

    fn write_subpath(
        &mut self,
        slot: TargetSlot,
        steps: &[PathStep],
        value: UiValue,
    ) -> Result<u64, WriteRejection> {
        let path = self.resolve(slot).ok_or_else(stale_target)?;
        write_path(self.store, path, steps, value)
    }

    fn read_subpath(&self, slot: TargetSlot, steps: &[PathStep]) -> Option<UiValue> {
        read_path(self.store, self.resolve(slot)?, steps)
    }

    fn acknowledge_port(&mut self, edit_key: &UiAction, outcome: WriteReceipt) {
        (self.acknowledge)(self.tree, self.store, edit_key, outcome);
    }
}

/// Writes a host-owned path for backends that do not require a mount selection.
pub fn write_extern_subpath(
    store: &mut DataStore,
    path: PathId,
    steps: &[PathStep],
    value: UiValue,
) -> Result<u64, WriteRejection> {
    if store.origin(path) != Some(PathOrigin::Host) {
        return Err(stale_target());
    }
    write_path(store, path, steps, value)
}

/// Reads a host-owned path for backends that do not require a mount selection.
pub fn read_extern_subpath(store: &DataStore, path: PathId, steps: &[PathStep]) -> Option<UiValue> {
    (store.origin(path) == Some(PathOrigin::Host)).then_some(())?;
    read_path(store, path, steps)
}

/// Reads a canonical value from a live mount's writable address.
pub fn read_mount_subpath(
    mount: &(impl HostBindableMount + ?Sized),
    tree: &UiTree,
    store: &DataStore,
    slot: TargetSlot,
    steps: &[PathStep],
) -> Option<UiValue> {
    let path = match slot {
        TargetSlot::Extern(path) if mount.owns_extern(tree, store, path) => path,
        TargetSlot::EntryPort { mount: id, port_id } if mount.mount_id() == id => {
            mount.entry_port_path(tree, store, port_id)?
        }
        _ => return None,
    };
    read_path(store, path, steps)
}

fn read_leaf<'a>(root: &'a UiValue, steps: &[PathStep]) -> Option<&'a UiValue> {
    steps.iter().try_fold(root, |parent, step| step.get(parent))
}

fn read_path(store: &DataStore, path: PathId, steps: &[PathStep]) -> Option<UiValue> {
    if steps.is_empty()
        && let Some(text) = store.secret_str(path)
    {
        return Some(UiValue::from(text));
    }
    read_leaf(store.get(path)?, steps).cloned()
}

fn write_path(
    store: &mut DataStore,
    path: PathId,
    steps: &[PathStep],
    value: UiValue,
) -> Result<u64, WriteRejection> {
    if !store.is_writable(path) {
        return Err(stale_target());
    }
    if steps.is_empty() {
        store.try_set(path, value).map_err(|_| invalid_value())?;
    } else {
        let old = store
            .get(path)
            .and_then(|root| read_leaf(root, steps))
            .ok_or_else(stale_target)?;
        let unchanged = old == &value;
        if !store.update_in_place(path, steps, value) && !unchanged {
            return Err(invalid_value());
        }
    }
    store.revision(path).ok_or_else(stale_target)
}

/// Proof that a write was answered. Only a consuming settlement operation can create it.
#[must_use]
#[derive(Debug)]
pub struct Settled<'s>(std::marker::PhantomData<&'s mut &'s ()>);

fn vector_width(value: &UiValue) -> Option<usize> {
    if let Some(lanes) = value.as_vector() {
        return lanes.iter().all(|x| x.is_finite()).then_some(lanes.len());
    }
    let lanes = value.as_list()?;
    ((2..=4).contains(&lanes.len())
        && lanes
            .iter()
            .all(|lane| matches!(lane, UiValue::F64(x) if x.is_finite())))
    .then_some(lanes.len())
}

fn normalize_vector(target: &mut UiValue, storage: &UiValue) -> Option<()> {
    let width = vector_width(storage)?;
    if vector_width(target)? != width {
        return None;
    }
    if storage.as_vector().is_some()
        && let UiValue::List(fields) = target
    {
        let mut packed = storage.clone();
        for (i, field) in fields.iter().enumerate() {
            packed = VectorChannel::from_index(i)?.merge(&packed, field)?;
        }
        *target = packed;
    }
    Some(())
}

/// Exclusive authority to answer one dispatched write.
#[must_use]
pub struct SettleToken<'s> {
    backend: &'s mut dyn SettleBackend,
    slot: TargetSlot,
    path: StackPath,
    context: WriteContext<'s>,
}

impl fmt::Debug for SettleToken<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettleToken")
            .field("slot", &self.slot)
            .field("path", &self.path)
            .field("context", &self.context)
            .finish_non_exhaustive()
    }
}

impl<'s> SettleToken<'s> {
    /// Starts settlement of an already matched, admitted write address.
    pub fn new(
        backend: &'s mut dyn SettleBackend,
        slot: TargetSlot,
        path: StackPath,
        context: WriteContext<'s>,
    ) -> Self {
        Self {
            backend,
            slot,
            path,
            context,
        }
    }

    /// Returns the edit metadata.
    pub const fn context(&self) -> WriteContext<'s> {
        self.context
    }

    /// Returns the current inline address.
    pub const fn path(&self) -> &StackPath {
        &self.path
    }

    /// Starts a staged subtree at the current address.
    pub fn at_subtree(mut self) -> Self {
        self.path = self.path.at_subtree();
        self
    }

    /// Extends the address by one field or index.
    pub fn descend(mut self, step: PathStep) -> Result<Self, WriteRejection> {
        match self.path.descend(step) {
            Ok(path) => {
                self.path = path;
                Ok(self)
            }
            Err(error) => {
                let _settled = self.reject(error.clone());
                Err(error)
            }
        }
    }

    /// Borrows an absolute whole-value proposal without copying its payload.
    pub fn absolute_proposal(&self) -> Result<&'s UiValue, WriteRejection> {
        match (self.context.mode(), self.context.channel()) {
            (Some(crate::EditMode::Absolute(value)), None) => Ok(value),
            _ => Err(invalid_value()),
        }
    }

    /// Decodes a generated scalar. Relative input is cumulative, so a preview
    /// in the store may not be a usable baseline. A mixed projection stays null.
    /// If the tentative result cannot be represented, expose the current value
    /// and leave the operation available through [`WriteContext::apply_to`].
    pub fn decode_proposal_at<P>(
        &self,
        path: &StackPath,
        decode: fn(&UiValue) -> Option<P>,
    ) -> Result<P, WriteRejection> {
        let mode = self
            .context
            .mode()
            .filter(|mode| finite_mode(mode))
            .ok_or_else(invalid_value)?;
        let current = if let Some(channel) = self.context.channel() {
            let (_, vector) = self.channel_parent(path, channel)?;
            channel
                .project(&vector)
                .or_else(|| vector.as_list()?.get(channel.index()).cloned())
        } else if let EditMode::Absolute(value) = mode {
            return decode(value).ok_or_else(invalid_value);
        } else {
            self.backend
                .read_subpath(self.slot.clone(), path.full_steps())
        }
        .ok_or_else(stale_target)?;
        if let EditMode::Absolute(value) = mode {
            return decode(value).ok_or_else(invalid_value);
        }
        if !matches!(
            current,
            UiValue::I64(_) | UiValue::U64(_) | UiValue::F64(_) | UiValue::Null
        ) {
            return Err(invalid_value());
        }
        checked_proposal(mode, &current)
            .as_ref()
            .and_then(decode)
            .or_else(|| decode(&current))
            .ok_or_else(invalid_value)
    }

    fn channel_parent<'a>(
        &self,
        path: &'a StackPath,
        channel: VectorChannel,
    ) -> Result<(&'a [PathStep], UiValue), WriteRejection> {
        let Some((PathStep::Index(index), parent)) = path.full_steps().split_last() else {
            return Err(invalid_value());
        };
        if *index != channel.index() {
            return Err(invalid_value());
        }
        let vector = self
            .backend
            .read_subpath(self.slot.clone(), parent)
            .ok_or_else(stale_target)?;
        let width = vector_width(&vector).ok_or_else(invalid_value)?;
        if channel.index() >= width {
            return Err(invalid_value());
        }
        Ok((parent, vector))
    }

    /// Stages a preview readback and keeps the controller edit open.
    pub fn preview_raw(self, value: UiValue) -> Settled<'s> {
        self.publish(value, None, false)
    }

    /// Decodes a borrowed wire proposal only on commit. Generated handlers can
    /// put owned string, list or boxed conversions in the decoder and construct
    /// their typed edit in the continuation. Decode failures reject exactly once.
    pub fn decode_on_commit<P>(
        self,
        decode: impl FnOnce() -> Result<P, WriteRejection>,
        commit: impl FnOnce(P, Self) -> Settled<'s>,
    ) -> Settled<'s> {
        match self.context.phase() {
            EditPhase::Begin | EditPhase::Live => self.defer_raw(),
            EditPhase::Cancel => self.cancel_from_store_raw(),
            EditPhase::Commit => match decode() {
                Ok(value) => commit(value, self),
                Err(reason) => self.reject(reason),
            },
        }
    }

    /// Publishes the canonical leaf and acknowledges the terminal receipt.
    pub fn commit_raw(self, value: UiValue) -> Settled<'s> {
        self.publish(value, None, true)
    }

    /// Publishes a staged subtree and uses the canonical leaf for the controller receipt.
    pub fn settle_subtree_raw(
        self,
        subtree: UiValue,
        leaf: UiValue,
        terminal: bool,
    ) -> Settled<'s> {
        self.publish(subtree, Some(leaf), terminal)
    }

    /// Restores a canonical leaf and acknowledges it to the controller.
    pub fn restore_raw(self, value: UiValue) -> Settled<'s> {
        self.commit_raw(value)
    }

    /// Leaves the existing store value and controller edit in place.
    pub fn defer_raw(self) -> Settled<'s> {
        Settled(std::marker::PhantomData)
    }

    /// Ends a cancel without rewriting its authoritative store value.
    pub fn cancel_from_store_raw(self) -> Settled<'s> {
        self.defer_raw()
    }

    /// Sends a terminal rejection without mutating the destination.
    pub fn reject(self, reason: WriteRejection) -> Settled<'s> {
        self.acknowledge(Err(reason))
    }

    fn publish(mut self, value: UiValue, leaf: Option<UiValue>, terminal: bool) -> Settled<'s> {
        let outcome = self.write(value, leaf, terminal);
        if let Some(outcome) = outcome {
            self.acknowledge(outcome)
        } else {
            self.defer_raw()
        }
    }

    fn write(
        &mut self,
        value: UiValue,
        leaf: Option<UiValue>,
        terminal: bool,
    ) -> Option<WriteReceipt> {
        if let Some(channel) = self.context.channel() {
            return self
                .write_channel(channel, value, leaf, terminal)
                .transpose();
        }
        let steps = if leaf.is_some() {
            self.path.prefix_steps()
        } else {
            self.path.full_steps()
        };
        let canonical = terminal.then(|| leaf.unwrap_or_else(|| value.clone()));
        let revision = self.backend.write_subpath(self.slot.clone(), steps, value);
        match revision {
            Ok(revision) => canonical.map(|value| Ok((value, revision))),
            Err(error) => Some(Err(error)),
        }
    }

    fn write_channel(
        &mut self,
        channel: VectorChannel,
        mut value: UiValue,
        leaf: Option<UiValue>,
        terminal: bool,
    ) -> Result<Option<(UiValue, u64)>, WriteRejection> {
        let (parent, mut vector) = self.channel_parent(&self.path, channel)?;
        let (steps, canonical) = if leaf.is_some() {
            let prefix = self.path.prefix_steps();
            let target = parent
                .get(prefix.len()..)
                .ok_or_else(stale_target)?
                .iter()
                .try_fold(&mut value, |root, step| step.get_mut(root))
                .ok_or_else(stale_target)?;
            normalize_vector(target, &vector).ok_or_else(invalid_value)?;
            let scalar = channel
                .project(target)
                .or_else(|| target.as_list()?.get(channel.index()).cloned())
                .ok_or_else(invalid_value)?;
            (prefix, scalar)
        } else if let UiValue::List(fields) = &mut vector {
            if !matches!(value, UiValue::F64(x) if x.is_finite()) {
                return Err(invalid_value());
            }
            Arc::make_mut(fields)[channel.index()] = value.clone();
            (parent, std::mem::replace(&mut value, vector))
        } else {
            value = channel.merge(&vector, &value).ok_or_else(invalid_value)?;
            (parent, channel.project(&value).ok_or_else(invalid_value)?)
        };
        let revision = self
            .backend
            .write_subpath(self.slot.clone(), steps, value)?;
        Ok(terminal.then_some((canonical, revision)))
    }

    fn acknowledge(self, outcome: WriteReceipt) -> Settled<'s> {
        if let Some(edit_key) = self.context.edit_key {
            self.backend.acknowledge_port(edit_key, outcome);
        }
        Settled(std::marker::PhantomData)
    }
}

/// Encodes a proposal or normalized Rust value in canonical store representation.
pub trait IntoCanonical<C> {
    /// Encodes the value without taking ownership of the typed source.
    #[allow(clippy::wrong_self_convention)]
    fn into_canonical(&self) -> UiValue;
}

macro_rules! canonical {
    ($($ty:ty => $variant:ident),+ $(,)?) => {$(
        impl IntoCanonical<$ty> for $ty {
            fn into_canonical(&self) -> UiValue { UiValue::$variant((*self).into()) }
        }
    )+};
}

canonical!(bool => Bool, i8 => I64, i16 => I64, i32 => I64, i64 => I64,
    u8 => U64, u16 => U64, u32 => I64, u64 => U64, TextureId => Texture,
    f32 => F64, f64 => F64, Color => Color, Length => Length,
    [f32; 2] => Vec2, [f32; 3] => Vec3, [f32; 4] => Vec4);

impl IntoCanonical<usize> for usize {
    fn into_canonical(&self) -> UiValue {
        UiValue::U64(*self as u64)
    }
}

impl IntoCanonical<()> for () {
    fn into_canonical(&self) -> UiValue {
        UiValue::Null
    }
}

impl IntoCanonical<UiValue> for UiValue {
    fn into_canonical(&self) -> UiValue {
        self.clone()
    }
}

macro_rules! canonical_text {
    ($from:ty => $to:ty) => {
        impl IntoCanonical<$to> for $from {
            fn into_canonical(&self) -> UiValue {
                UiValue::from(AsRef::<str>::as_ref(self))
            }
        }
    };
}

canonical_text!(String => String);
canonical_text!(SmolStr => SmolStr);
canonical_text!(&str => &str);
canonical_text!(&str => String);
canonical_text!(&str => SmolStr);

impl IntoCanonical<Arc<str>> for Arc<str> {
    fn into_canonical(&self) -> UiValue {
        UiValue::Str(self.clone())
    }
}

impl<T: Zeroize + IntoCanonical<T>> IntoCanonical<Secret<T>> for Secret<T> {
    fn into_canonical(&self) -> UiValue {
        self.expose_secret().into_canonical()
    }
}

impl IntoCanonical<Secret<String>> for SecretStr<'_> {
    fn into_canonical(&self) -> UiValue {
        UiValue::from(self.expose_secret())
    }
}

impl IntoCanonical<SecretStr<'_>> for SecretStr<'_> {
    fn into_canonical(&self) -> UiValue {
        UiValue::from(self.expose_secret())
    }
}

impl<C, T: IntoCanonical<C>> IntoCanonical<Option<C>> for Option<T> {
    fn into_canonical(&self) -> UiValue {
        self.as_ref()
            .map_or(UiValue::Null, IntoCanonical::into_canonical)
    }
}

impl<C, T: IntoCanonical<C>> IntoCanonical<Vec<C>> for Vec<T> {
    fn into_canonical(&self) -> UiValue {
        UiValue::List(self.iter().map(IntoCanonical::into_canonical).collect())
    }
}

/// Typed proposal paired with its exclusive settlement token.
#[must_use]
pub struct Edit<'s, P, C = P> {
    proposed: P,
    token: SettleToken<'s>,
    canonical: std::marker::PhantomData<fn() -> C>,
}

impl<P, C> fmt::Debug for Edit<'_, P, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Edit")
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl<'s, P, C> Edit<'s, P, C> {
    /// Creates the edit from a decoded proposal and its admitted target.
    pub fn new(proposed: P, token: SettleToken<'s>) -> Self {
        Self {
            proposed,
            token,
            canonical: std::marker::PhantomData,
        }
    }

    /// Borrows the proposed value.
    pub fn proposed(&self) -> &P {
        &self.proposed
    }

    /// Copies a scalar proposal or a borrowed view.
    pub fn copied(&self) -> P
    where
        P: Copy,
    {
        self.proposed
    }

    /// Returns the metadata associated with the proposal.
    pub fn context(&self) -> WriteContext<'s> {
        self.token.context()
    }

    /// Splits the decoded proposal and the token for a generated lens.
    pub fn into_parts(self) -> (P, SettleToken<'s>) {
        (self.proposed, self.token)
    }

    /// Retains the current draft until the user commits.
    pub fn defer_until_commit(self) -> Settled<'s> {
        self.token.defer_raw()
    }

    /// Publishes a normalized preview.
    pub fn preview(self, value: impl IntoCanonical<C>) -> Settled<'s> {
        self.token.preview_raw(value.into_canonical())
    }

    /// Publishes and acknowledges a normalized committed value.
    pub fn commit(self, value: impl IntoCanonical<C>) -> Settled<'s> {
        self.token.commit_raw(value.into_canonical())
    }

    /// Restores a canonical value supplied by the application.
    pub fn restore(self, value: impl IntoCanonical<C>) -> Settled<'s> {
        self.token.restore_raw(value.into_canonical())
    }

    /// Ends a canceled draft while preserving the store's authoritative value.
    pub fn cancel_unchanged(self) -> Settled<'s> {
        self.token.cancel_from_store_raw()
    }

    /// Rejects the edit with structured feedback.
    pub fn reject(self, reason: WriteRejection) -> Settled<'s> {
        self.token.reject(reason)
    }

    /// Runs application normalization only for a commit.
    pub fn commit_only(self, apply: impl FnOnce(P) -> Result<C, WriteRejection>) -> Settled<'s>
    where
        C: IntoCanonical<C>,
    {
        self.token.decode_on_commit(
            || apply(self.proposed),
            |value, token| token.commit_raw(value.into_canonical()),
        )
    }
}

/// Result of dispatching an action through generated write bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum SettleDispatch {
    /// The action did not request a write.
    NotWrite,
    /// The action did not belong to these bindings.
    UnmatchedMount,
    /// The write was answered by the selected application handler.
    Handled,
}

/// Reads the normalized leaf from a staged domain subtree.
pub type ExtractLeaf<T> = fn(&T, &[PathStep]) -> Option<UiValue>;

/// A generated projection that can apply a proposal to a typed domain subtree.
pub trait WriteLens<'s>: Sized {
    /// Domain subtree that can be staged and encoded for the store.
    type Target: Clone + IntoCanonical<Self::Target>;

    /// Extracts the token without inspecting or converting the proposed value.
    fn into_token(self) -> SettleToken<'s>;

    /// Applies the proposal and returns a leaf extractor for the normalized subtree.
    /// Commit-only lenses can retain borrowed proposals and decode them here.
    /// A failing implementation must reject its token before returning the error.
    fn apply_and_extract(
        self,
        staged: &mut Self::Target,
    ) -> Result<(SettleToken<'s>, ExtractLeaf<Self::Target>), WriteRejection>;

    /// Stages the domain subtree only on commit and publishes it after validation.
    #[inline]
    fn settle_commit_only(
        self,
        target: &mut Self::Target,
        ctx: WriteContext<'s>,
        hook: impl FnOnce(&mut Self::Target) -> Result<(), WriteRejection>,
    ) -> Result<Settled<'s>, WriteRejection> {
        let mut hook = Some(hook);
        settle_commit_only_erased(
            ctx.phase(),
            &mut LensStage {
                lens: Some(self),
                target,
                staged: None,
                hook: &mut |value| hook.take().ok_or_else(stale_target)?(value),
            },
        )
    }
}

// Keep the staged domain value on the caller's stack. Only operations that
// depend on its concrete Rust type cross this boundary.
trait ErasedLens<'s> {
    fn take_token(&mut self) -> Result<SettleToken<'s>, WriteRejection>;
    fn stage(&mut self) -> Result<SettleToken<'s>, WriteRejection>;
    fn normalize(&mut self, steps: &[PathStep]) -> Result<(UiValue, UiValue), WriteRejection>;
    fn accept(&mut self);
}

struct LensStage<'a, L, T> {
    lens: Option<L>,
    target: &'a mut T,
    staged: Option<(T, ExtractLeaf<T>)>,
    hook: &'a mut dyn FnMut(&mut T) -> Result<(), WriteRejection>,
}

impl<'s, L: WriteLens<'s>> ErasedLens<'s> for LensStage<'_, L, L::Target> {
    fn take_token(&mut self) -> Result<SettleToken<'s>, WriteRejection> {
        Ok(self.lens.take().ok_or_else(stale_target)?.into_token())
    }

    fn stage(&mut self) -> Result<SettleToken<'s>, WriteRejection> {
        let mut staged = self.target.clone();
        let (token, extract) = self
            .lens
            .take()
            .ok_or_else(stale_target)?
            .apply_and_extract(&mut staged)?;
        self.staged = Some((staged, extract));
        Ok(token)
    }

    fn normalize(&mut self, steps: &[PathStep]) -> Result<(UiValue, UiValue), WriteRejection> {
        let (staged, extract) = self.staged.as_mut().ok_or_else(stale_target)?;
        (self.hook)(staged)?;
        let leaf = extract(staged, steps).ok_or_else(stale_target)?;
        Ok((staged.into_canonical(), leaf))
    }

    fn accept(&mut self) {
        if let Some((staged, _)) = self.staged.take() {
            *self.target = staged;
        }
    }
}

#[inline(never)]
fn settle_commit_only_erased<'s>(
    phase: EditPhase,
    lens: &mut dyn ErasedLens<'s>,
) -> Result<Settled<'s>, WriteRejection> {
    match phase {
        EditPhase::Begin | EditPhase::Live => return Ok(lens.take_token()?.defer_raw()),
        EditPhase::Cancel => return Ok(lens.take_token()?.cancel_from_store_raw()),
        EditPhase::Commit => {}
    }
    let mut token = lens.stage()?;
    let receipt = lens
        .normalize(token.path.relative_steps())
        .and_then(|(subtree, leaf)| {
            token
                .write(subtree, Some(leaf), true)
                .ok_or_else(stale_target)?
        });
    if receipt.is_ok() {
        lens.accept();
    }
    let rejected = receipt.as_ref().err().cloned();
    let settled = token.acknowledge(receipt);
    rejected.map_or(Ok(settled), Err)
}
