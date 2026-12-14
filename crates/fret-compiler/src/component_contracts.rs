//! Source contract metadata from the compiler's structure and type checks.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Component contracts keyed by source file path and declaration start byte.
pub type ComponentContracts = BTreeMap<String, BTreeMap<u32, ComponentContract>>;

/// The checked slots and exported parts of a component declaration.
#[derive(Debug, Default)]
pub struct ComponentContract {
    /// Declaration-level slot signatures, with generic type parameters left symbolic.
    pub slots: BTreeSet<SlotContract>,
    /// Capability masks keyed by exported part name, including forwarded masks.
    pub parts: BTreeMap<String, u8>,
    /// Granted `...root` capabilities, when the component accepts root props.
    pub root_capability_mask: Option<u8>,
}

/// A slot's checked payload and call-site constraints.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SlotContract {
    /// Name targeted by a fill.
    pub name: String,
    /// Payload fields in declaration order.
    pub fields: Vec<SlotField>,
    /// Whether callers must supply a fill.
    pub required: bool,
    /// Whether at least one declaration branch supplies a fallback body.
    pub has_fallback: bool,
    /// Flow roots allowed in a fill, including constraints inherited through relays.
    pub cardinality: SlotCardinality,
    /// Whether this slot is anchored directly or through a relay.
    pub anchored: bool,
    /// Whether the fill can be instantiated for multiple loop iterations.
    pub repeatable: bool,
    /// Part attached to the fill root when it has a single possible name.
    pub part: Option<String>,
    /// Parts the fill root can receive across its declaration and relay sites.
    pub parts: BTreeSet<String>,
    /// Style capabilities the fill's root component must grant via `...root`.
    pub capability_mask: u8,
}

/// Flow root cardinality accepted at a slot fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotCardinality {
    /// The fill can have zero, one, or multiple flow roots.
    Any,
    /// The fill must produce exactly one flow root.
    ExactOne,
}

/// A named field and its resolved type in a slot payload.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SlotField {
    /// Name used by a named fill binder.
    pub name: String,
    /// The resolved type's source spelling or `<unresolved>` for a symbolic expression.
    #[serde(rename = "type")]
    pub ty: String,
}
