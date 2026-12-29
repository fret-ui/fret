//! Immutable, body-local compiler IR and its lowering boundary.
mod arena;
mod item_tree;
mod lower;
mod model;
mod source_map;
mod validate;
pub mod wire_table;
pub(crate) mod worklist;

pub use arena::*;
pub use item_tree::*;
pub use lower::*;
pub use model::*;
pub use source_map::*;
pub use wire_table::{ControllerTypeId, SubRoleId, WireRole, WireRoleSpec};
