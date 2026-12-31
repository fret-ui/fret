//! Shared Fret session driving and presentation for caller-owned surfaces.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod driver_core;
pub mod native;
pub mod surface;

pub use driver_core::{
    BlackboxFrame, DriverClockSample, HostSessionDriver, PlatformEffect, PlatformEffects,
    PresentGear,
};

/// A retained application UI surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SurfaceId(pub u64);

impl SurfaceId {
    /// Reserved ID of the session's root surface.
    pub const ROOT: Self = Self(1);
}

/// An independent native window lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostWindowId(pub u64);

impl HostWindowId {
    /// Reserved ID of the session's primary native window.
    pub const PRIMARY: Self = Self(1);
}
