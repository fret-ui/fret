//! Hostless dope sheet, F-Curve, and NLE timeline adapter for Fret backed by [`dopesheet`].

#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]
#![warn(missing_docs)]

pub use dopesheet;

mod paint;
mod style;

pub use paint::{DopesheetClipPainter, DopesheetOverlay, DopesheetRenderer};
pub use style::DopesheetStyle;
