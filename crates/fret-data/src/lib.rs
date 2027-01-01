//! Reactive data, declarative blueprints, and reflection for Fret.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]
#![warn(missing_docs)]

mod action_wire;
pub mod asset;
#[cfg(feature = "atlas")]
pub mod atlas;
pub mod blueprint;
pub use fret_core::NodeDebugOrigin;
mod environment;
pub mod expr;
pub mod frame;
mod handles;
#[cfg(feature = "hot-reload")]
pub mod hot_reload;
pub mod i18n;
pub mod liveops;
mod lowering;
mod macros;
mod motion;
pub mod patch;
pub use fret_loader::{CONTROLLER_ROLE_COUNTS, WireAttachment};
pub mod reflect;
pub mod runtime;
/// Admission policies and resource quotas for mounted UI.
pub mod sandbox;
pub mod schema;
pub mod settle;
pub mod store;
pub mod value;
pub mod wire;
pub use action_wire::{ActionWireEnvelope, ActionWireError, ActionWirePayload};
pub use asset::{ResourceStatus, SymbolKind, TextureResolution, VisibleBinding};
pub use blueprint::{
    BlueprintEntry, BlueprintError, BlueprintNode, Diagnostic, PropExpr, SourceSnapshot,
    SourceSpan, SourceStore, UiBlueprint,
};
#[cfg(feature = "source")]
pub use blueprint::{parse_blueprint, parse_blueprint_document, parse_blueprint_with_file_id};

/// Builds a `BTreeMap` by direct insertion, avoiding `BTreeMap::from_iter`'s
/// per-iterator `slice::sort` monomorphization bloat and temporary `Vec`.
pub(crate) fn collect_btree_map<K: Ord, V>(
    iter: impl IntoIterator<Item = (K, V)>,
) -> std::collections::BTreeMap<K, V> {
    let mut map = std::collections::BTreeMap::new();
    for (k, v) in iter {
        map.insert(k, v);
    }
    map
}

/// Builds a `BTreeMap` from fallible pairs by direct insertion.
pub(crate) fn try_collect_btree_map<K: Ord, V, E>(
    iter: impl IntoIterator<Item = Result<(K, V), E>>,
) -> Result<std::collections::BTreeMap<K, V>, E> {
    let mut map = std::collections::BTreeMap::new();
    for item in iter {
        let (k, v) = item?;
        map.insert(k, v);
    }
    Ok(map)
}

/// Builds a `BTreeSet` by direct insertion, avoiding `BTreeSet::from_iter`'s
/// per-iterator `slice::sort` monomorphization bloat and temporary `Vec`.
pub(crate) fn collect_btree_set<T: Ord>(
    iter: impl IntoIterator<Item = T>,
) -> std::collections::BTreeSet<T> {
    let mut set = std::collections::BTreeSet::new();
    for item in iter {
        set.insert(item);
    }
    set
}

// Keep the source limit type used by the sandbox policy available to portable hosts.
#[cfg(not(feature = "source"))]
pub use blueprint::ParseLimits;
pub use environment::{Breakpoints, ColorScheme, SurfaceEnvironment};
pub use expr::VectorChannel;
#[cfg(feature = "source")]
#[doc(hidden)]
pub use fret_compiler::{PackageFs, compile_package_with_host_tags};
pub use fret_core::{ActionId, ActionInterner, UiAction};
#[doc(hidden)]
pub use fret_core::{EditMode, EditPhase, UiTree};
#[doc(hidden)]
pub use fret_loader::blake3_64;
#[cfg(feature = "source")]
pub use fret_syntax::ParseLimits;
pub use handles::{ChannelPath, ChannelScalar, ReadChannelPath, ReadScopedPath};
pub use liveops::{
    LiveOpsAssetDigest, LiveOpsBudget, LiveOpsError, LiveOpsOverlay, LiveOpsPatchEntry,
    LiveOpsPatchManifest, LiveOpsReceipt, LiveOpsReloadPlan, LiveOpsResourceClass,
    LiveOpsStagedEntry, LiveOpsTransaction, PreparedLiveOpsTransaction,
};
pub use motion::scrub::{ScrubTrack, ScrubTrackError};
pub use patch::{
    ContainerAxisProof, EditorSubmitProvenance, GuardedRowAction, GuardedVirtualDrop,
    HostBindableMount, InstanceId, KeyedVecAdapter, PublicationStage, PublishBatchId,
    RawTokenHandle, SlotId, SlotToken, TokenHandle, TokenValue, VirtualRowPool,
    VirtualRowPoolError, WriterAuthority,
};
pub use reflect::{FieldKind, FieldMeta, FieldRejection, UiReflect, UiSchema};
pub use runtime::HostThemePatch;
pub use runtime::mount::resources::IconRegistrationError;
pub use sandbox::{
    ActionPermission, BlueprintDraft, GpuAdmissionLimits, GpuAdmissionResource, GpuSurfaceBounds,
    MountProfile, SandboxLimit, SandboxLimits, SandboxPolicy, SandboxTags, ValidationIssue,
    ValidationKind,
};
pub use schema::sha256::digest_bytes as sha256_digest;
pub use settle::{
    Edit, ExtractLeaf, HostTransactionSink, IntoCanonical, MAX_INLINE_PATH_STEPS,
    MountSettleContext, PathStep, SettleBackend, SettleDispatch, SettleToken, Settled, StackPath,
    TargetSlot, WriteContext, WriteLens, WriteReceipt, WriteRejection,
};
pub use store::{
    DataSnapshot, DataStore, KeyedTableId, ListDelta, ListDeltaError, PublicWrite,
    PublicWriteCursor, PublicWriteKind, SharedReadStore, StoreError, ValueStep,
};
pub use value::{
    MountId, PathId, PathInterner, PathKey, PathOrigin, PathPrivacy, UiCodecLayout, UiValue,
    UiValueCodec, ValueKey, ValueKeyError, ValueKind, validate_abi_length,
};

/// Largest magnitude in the contiguous range of integers that `f64` can represent exactly.
pub const MAX_EXACT_INTEGER: u64 = 1 << f64::MANTISSA_DIGITS;

#[doc(hidden)]
mod public_boundary_contracts {
    //! Mounting and patching enter through the public admission APIs.
    //!
    //! ```compile_fail,E0603
    //! use fret_data::patch::mount_internal;
    //! ```
    //!
    //! ```compile_fail,E0603
    //! use fret_data::patch::MountChanges;
    //! ```
    //!
    //! ```compile_fail,E0624
    //! let mut store = fret_data::DataStore::new();
    //! let _ = store.replace_computed_internal(std::iter::empty());
    //! ```
}
