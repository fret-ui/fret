//! Hostless dope sheet, F-Curve, and NLE timeline adapter for Fret backed by [`dopesheet`].

#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]
#![warn(missing_docs)]

pub use dopesheet;

mod a11y;
mod input;
mod mount;
mod session;

pub use a11y::DopesheetA11ySummary;
pub use input::{DopesheetInput, DopesheetOutcome};
pub use mount::{DOPESHEET_TAG, DOPESHEET_TAGS, DopesheetMount, DopesheetPanes};
pub use session::{DopesheetError, DopesheetSession, tighten_decode_limits};
