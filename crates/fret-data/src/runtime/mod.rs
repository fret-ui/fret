//! Verified ABI v1 bundles and retained, hostless mounting.

#[cfg(test)]
mod binary_runtime_tests;
mod bundle;
pub(crate) mod mount;
mod vm;

pub use bundle::{BundleError, FretBundle, ModArchive};
pub use fret_core::behaviors::PortalSpec;
pub(crate) use mount::ExternType;
pub use mount::{BundleMaterialBinding, BundleMountOptions, ModMount, MountedBundle};
pub(crate) use vm::is_portable_length;
