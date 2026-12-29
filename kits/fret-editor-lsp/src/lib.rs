//! Sans-I/O Language Server Protocol support for Fret editor documents.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod completion;
pub use completion::*;
mod codec;
pub use codec::*;
mod diagnostics;
pub use diagnostics::*;
mod semantic;
pub use semantic::*;
mod session;
pub use session::*;
mod transport;
pub use transport::*;
mod workspace_edit;
pub use workspace_edit::*;
#[cfg(feature = "editor-view")]
mod view;
/// Optional editor types for projections.
#[cfg(feature = "editor-view")]
pub use fret_editor as editor;
/// Editor kernel types used by the bridge.
pub use fret_editor_core as core;
/// Protocol types for host adapters.
pub use ls_types;
#[cfg(feature = "editor-view")]
pub use view::*;
