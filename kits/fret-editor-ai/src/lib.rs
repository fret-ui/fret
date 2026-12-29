//! Hostless streaming edits and optional retained editor previews.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(missing_debug_implementations)]

mod citation;
mod diff_plan;
mod error;
mod session;
#[cfg(feature = "editor-view")]
mod view;

pub use citation::*;
pub use diff_plan::*;
pub use error::*;
pub use session::*;
#[cfg(feature = "editor-view")]
pub use view::*;

macro_rules! identity {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u64);
    };
}
identity!(AiSessionId, "Host-assigned session identity.");
identity!(AiHunkId, "Stable hunk identity within one session.");
identity!(CitationId, "Stable citation identity within one session.");
identity!(
    StreamSeq,
    "Packet ordinal within one hunk, starting at the begin packet."
);
