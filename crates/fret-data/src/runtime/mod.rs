//! Verified ABI v1 bundles and retained, hostless mounting.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod bundle;
pub(crate) mod mount;
mod vm;

pub use bundle::{BundleError, EntryParameterError, FretBundle, ModArchive};
pub use fret_core::behaviors::PortalSpec;
pub(crate) use mount::ExternType;
pub use mount::{
    AnchorPlacementOverrides, BundleAction, BundleEntryPort, BundleExtern, BundleMaterialBinding,
    BundleMountOptions, ModMount, MountedBundle,
};
pub(crate) use vm::is_portable_length;
