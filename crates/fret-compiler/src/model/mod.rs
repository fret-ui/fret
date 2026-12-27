//! Shared ABI models and schema helpers for HIR projection and ROM encoding.

pub(crate) mod expr;
pub(crate) mod i18n;
pub(crate) mod nodes;
pub(crate) mod resources;
pub(crate) mod tokens;
pub(crate) mod types;
pub(crate) mod wire_layout;

use fret_loader::{TAINT_CONTAINS_SECRET, TAINT_OUTER_SECRET, TAINT_PUBLIC};

/// Value taint level. The discriminants are the ABI v1 taint bits.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Taint {
    /// A value containing no secrets.
    #[default]
    Public = TAINT_PUBLIC,
    /// The outer structure is public and one or more values inside it are secret.
    ContainsSecret = TAINT_CONTAINS_SECRET,
    /// An opaque secret whose value and outer structure may both be sensitive.
    OuterSecret = TAINT_OUTER_SECRET,
}
