//! Zero-`unsafe`, zero-panic, zero-ambient-I/O verifier for Fret `.fretb` and `.fretpak` ABI v1 containers.
#![forbid(unsafe_code)]
#![warn(missing_debug_implementations)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

pub mod admission;
pub mod blake3;
mod choreography;
pub mod container;
pub mod error;
pub mod expr_dag;
mod fingerprint;
pub mod host_bus;
pub mod ink_and_text;
pub mod rom_abi;
pub mod schema;
pub mod state_scope;
pub mod theme_patch;
pub mod type_table;
pub mod wire;

pub use admission::*;
pub use blake3::*;
pub use choreography::resolve_choreography;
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
pub use wire::*;

/// Maximum size of an atlas JSON descriptor at compile time and runtime.
pub const MAX_ATLAS_JSON_BYTES: usize = 16 * 1024 * 1024;
