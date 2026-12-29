//! Persistent text, multi-view editing and resumable language services.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod coords;
pub use coords::*;
mod rope;
pub use rope::*;
mod change;
pub use change::*;
mod selection;
pub use selection::*;
mod history;
pub use history::*;
mod range_set;
pub use range_set::*;
mod decoration;
pub use decoration::*;
mod fold;
pub use fold::*;
mod syntax;
pub use syntax::*;
mod regex_nfa;
pub use regex_nfa::*;
mod search;
pub use search::*;
mod search_workspace;
pub use search_workspace::*;
mod ergonomics;
pub use ergonomics::*;
mod transaction;
pub use transaction::*;
mod document;
pub use document::*;
mod store;
pub use store::*;
mod commands;
pub use commands::*;
