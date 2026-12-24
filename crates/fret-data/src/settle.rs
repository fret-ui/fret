//! Linear settlement of host-owned edits and their canonical readbacks.

use std::{fmt, sync::Arc};

use fret_core::{EditPhase, SeatId, TransactionId, UiAction, UiTree, layout::Length};
use fret_render::{Color, TextureId};
use smol_str::SmolStr;
use zeroize::{Zeroize, Zeroizing};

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
}

impl Default for StackPath {
    fn default() -> Self {
        Self {
            steps: [PathStep::Index(0); MAX_INLINE_PATH_STEPS],
            len: 0,
            prefix_len: 0,
        }
    }
}

impl StackPath {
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

/// The identity and phase of one proposed host write.
#[derive(Clone, Copy)]
pub struct WriteContext<'s> {
    edit_key: Option<&'s UiAction>,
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
            phase,
            seat,
            tx_id,
            taint,
        }
    }

    /// Supplies the action used by the host to resolve its generation-sensitive edit key.
    pub const fn with_edit_key(mut self, action: &'s UiAction) -> Self {
        self.edit_key = Some(action);
        self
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
    /// Recovers the controller proposal from a host record write. Publication
    /// merges a field into its root, but the generated lens needs the original
    /// path and edit mode to produce a scalar receipt. Direct writes keep their
    /// wire representation. Returns None for stale or unrelated proposals.
    ///
    /// This checks tree delivery and the backing path. Use the mount-scoped
    /// backend for dispatch when several entries share a surface.
    pub fn resolve_write(&self, tree: &UiTree, store: &DataStore) -> Option<UiAction> {
        let UiAction::SetPath {
            path, phase, tx, ..
        } = self.action
        else {
            return None;
        };
        let Some(WriterAuthority::HostPath(bound)) = self.writer else {
            return None;
        };
        if self.action.surface().tree != tree.id()
            || !self.is_deliverable_in(tree)
            || (phase != EditPhase::Cancel
                && store.writer_authority(bound) != WriterAuthority::HostPath(bound))
        {
            return None;
        }
        let mut action = self.action.clone();
        if path != bound {
            let edit = self.edit.as_ref()?;
            if store.row_source_path(bound) != path || edit.tx != tx || edit.phase != phase {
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
        let UiAction::SetPath { source, path, .. } = published.action else {
            return None;
        };
        self.mount
            .owns_published_write(self.tree, self.store, source, path)
            .then(|| published.resolve_write(self.tree, self.store))?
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_scalars_round_trip_through_the_store_codec() {
        use crate::UiValueCodec;
        fn check<T: IntoCanonical<T> + UiValueCodec + Clone + PartialEq + fmt::Debug>(value: T) {
            let encoded = value.clone().encode().unwrap();
            let canonical = value.into_canonical();
            assert_eq!(
                std::mem::discriminant(&encoded),
                std::mem::discriminant(&canonical)
            );
            assert_eq!(encoded, canonical);
            assert_eq!(T::decode(&canonical), Some(value));
        }
        check(());
        check(false);
        check(i32::MIN);
        check(i64::MIN);
        check(u32::MAX);
        check(u64::MAX);
        check(usize::MAX);
        check(0.125_f32);
        check(f64::MAX);
        check(String::from("owned"));
        check(SmolStr::new("small"));
        check(Arc::<str>::from("shared"));
        check(Some(Arc::<str>::from("optional")));
        check(None::<Arc<str>>);
        check(Color::WHITE);
        check(TextureId(7));
        check(Length::Px(32.0));
        check([1.0_f32; 2]);
        check([2.0_f32; 3]);
        check([3.0_f32; 4]);
    }

    #[test]
    fn abi_lengths_require_a_finite_portable_unit() {
        use crate::validate_abi_length;
        for unit in [
            Length::Px,
            Length::Rem,
            Length::Percent,
            Length::Vw,
            Length::Vh,
            Length::Vmin,
            Length::Vmax,
        ] {
            assert!(validate_abi_length(unit(-1.25)));
            for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(!validate_abi_length(unit(invalid)));
            }
        }
        for invalid in [Length::Auto, Length::MinContent, Length::MaxContent] {
            assert!(!validate_abi_length(invalid));
        }
    }

    struct UnusedBackend;

    impl SettleBackend for UnusedBackend {
        fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
            None
        }
        fn write_subpath(
            &mut self,
            _: TargetSlot,
            _: &[PathStep],
            _: UiValue,
        ) -> Result<u64, WriteRejection> {
            unreachable!()
        }
        fn read_subpath(&self, _: TargetSlot, _: &[PathStep]) -> Option<UiValue> {
            unreachable!()
        }
        fn acknowledge_port(&mut self, _: &UiAction, _: WriteReceipt) {
            unreachable!()
        }
    }

    struct StringLens<'s>(SettleToken<'s>);

    impl<'s> WriteLens<'s> for StringLens<'s> {
        type Target = String;

        fn into_token(self) -> SettleToken<'s> {
            self.0
        }

        fn apply_and_extract(
            self,
            _: &mut String,
        ) -> Result<(SettleToken<'s>, ExtractLeaf<String>), WriteRejection> {
            unreachable!()
        }
    }

    #[test]
    fn commit_only_does_not_clone_or_allocate_before_commit() {
        let mut target = "domain value with heap storage".repeat(128);
        let path = DataStore::new().path("text");
        for phase in [EditPhase::Begin, EditPhase::Live, EditPhase::Cancel] {
            let ctx = WriteContext::new(
                phase,
                SeatId::default(),
                TransactionId(1),
                ValueTaint::Public,
            );
            let mut backend = UnusedBackend;
            let bytes = allocation_counter::measure(|| {
                let token = SettleToken::new(
                    &mut backend,
                    TargetSlot::Extern(path),
                    StackPath::default(),
                    ctx,
                );
                let _settled = token
                    .decode_on_commit(|| Ok(Box::new(vec![target.clone()])), |_, _| unreachable!());
                let lens = StringLens(SettleToken::new(
                    &mut backend,
                    TargetSlot::Extern(path),
                    StackPath::default(),
                    ctx,
                ));
                let _settled = lens
                    .settle_commit_only(std::hint::black_box(&mut target), ctx, |_| unreachable!())
                    .unwrap();
            });
            assert_eq!(bytes.bytes_total, 0, "{phase:?}");
        }
    }

    #[test]
    fn writes_existing_nested_leaf_and_rejects_stale_indices() {
        let mut store = DataStore::new();
        let path = store.path("rows");
        let row = UiValue::from(std::collections::BTreeMap::from([(
            "count".into(),
            1.into(),
        )]));
        assert!(store.set(path, UiValue::List(vec![row].into())));
        let previous = store.revision(path).unwrap();
        let steps = [PathStep::Index(0), PathStep::Field("count")];
        let revision = write_extern_subpath(&mut store, path, &steps, 2.into()).unwrap();
        assert!(revision > previous);
        assert_eq!(
            write_extern_subpath(&mut store, path, &steps, 2.into()),
            Ok(revision)
        );
        assert_eq!(read_extern_subpath(&store, path, &steps), Some(2.into()));
        assert_eq!(
            write_extern_subpath(&mut store, path, &[PathStep::Index(usize::MAX)], 8.into()),
            Err(stale_target())
        );
        assert_eq!(store.revision(path), Some(revision));
    }

    #[test]
    fn secret_wrappers_mask_formatting() {
        let secret = Secret::new("secret contents".to_owned());
        let borrowed = SecretStr::new(secret.expose_secret());
        assert_eq!(
            format!("{secret:?} {secret}"),
            "Secret(••••••) Secret(••••••)"
        );
        assert_eq!(
            format!("{borrowed:?} {borrowed}"),
            "Secret(••••••) Secret(••••••)"
        );
        assert!(std::ptr::eq(
            borrowed.expose_secret(),
            secret.expose_secret().as_str()
        ));
    }
}
