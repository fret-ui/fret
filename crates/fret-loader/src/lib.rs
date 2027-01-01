//! Zero-`unsafe`, zero-panic, zero-ambient-I/O verifier for Fret `.fretb` and `.fretpak` ABI v1 containers.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(missing_debug_implementations)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

/// Mount quotas, pool relocation and Mod policy checks.
pub mod admission;
pub mod blake3;
mod choreography;
/// Bundle and archive envelopes, section directories and signature policy.
pub mod container;
/// Load diagnostics and checked little-endian reads.
pub mod error;
/// Typed verification of flat expression programs.
pub mod expr_dag;
mod fingerprint;
/// App entry ports and host binding descriptors.
pub mod host_bus;
/// ROM paint handles, image templates and text metric validation.
pub mod ink_and_text;
pub mod rom_abi;
mod typography;
pub use typography::*;
pub mod schema;
pub mod state_scope;
pub mod theme_patch;
/// Nominal type verification, relocation and sparse token imports.
pub mod type_table;
pub mod wire;

pub use admission::*;
pub use blake3::*;
pub use choreography::{choreography_slots, resolve_choreography};
pub use container::*;
pub use error::*;
pub use expr_dag::*;
pub use fingerprint::*;
pub use host_bus::*;
pub use ink_and_text::*;
pub use rom_abi::*;
pub use schema::*;
pub use state_scope::*;
pub use theme_patch::*;
pub use type_table::*;
mod protocol;
pub use protocol::{ControllerProtocol, ProtocolPort, ProtocolRole};
pub use wire::*;

/// Maximum size of an atlas JSON descriptor at compile time and runtime.
pub const MAX_ATLAS_JSON_BYTES: usize = 16 * 1024 * 1024;
