//! Source contract metadata from the compiler's structure and type checks.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Component contracts keyed by source file path and declaration start byte.
pub type ComponentContracts = BTreeMap<String, BTreeMap<u32, ComponentContract>>;

/// The checked slots and exported parts of a component declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentContract {
    /// Declaration-level slot signatures, with generic type parameters left symbolic.
    pub slots: BTreeSet<SlotContract>,
    /// Capability masks keyed by exported part name, including forwarded masks.
    pub parts: BTreeMap<String, u16>,
    /// Granted `...root` capabilities, when the component accepts root props.
    pub root_capability_mask: Option<u16>,
}

/// A slot's checked payload and call-site constraints.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SlotContract {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) wire: Option<String>,
    pub(crate) name: String,
    pub(crate) fields: Vec<SlotField>,
    pub(crate) required: bool,
    pub(crate) has_fallback: bool,
    pub(crate) cardinality: SlotCardinality,
    pub(crate) anchored: bool,
    pub(crate) repeatable: bool,
    pub(crate) part: Option<String>,
    pub(crate) parts: BTreeSet<String>,
    pub(crate) capability_mask: u16,
}

impl SlotContract {
    /// Nominal controller role supplied by the slot on each active root.
    pub fn wire(&self) -> Option<&str> {
        self.wire.as_deref()
    }
    /// Name targeted by a fill.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Payload fields in declaration order.
    pub fn fields(&self) -> &[SlotField] {
        &self.fields
    }

    /// Whether callers must supply a fill.
    pub const fn required(&self) -> bool {
        self.required
    }

    /// Whether at least one declaration branch supplies a fallback body.
    pub const fn has_fallback(&self) -> bool {
        self.has_fallback
    }

    /// Flow roots allowed in a fill, including constraints inherited through relays.
    pub const fn cardinality(&self) -> SlotCardinality {
        self.cardinality
    }

    /// Whether this slot is anchored directly or through a relay.
    pub const fn anchored(&self) -> bool {
        self.anchored
    }

    /// Whether the fill can be instantiated for multiple loop iterations.
    pub const fn repeatable(&self) -> bool {
        self.repeatable
    }

    /// Part attached to the fill root when it has a single possible name.
    pub fn part(&self) -> Option<&str> {
        self.part.as_deref()
    }

    /// Parts the fill root can receive across its declaration and relay sites.
    pub const fn parts(&self) -> &BTreeSet<String> {
        &self.parts
    }

    /// Style capabilities the fill's root component must grant via `...root`.
    pub const fn capability_mask(&self) -> u16 {
        self.capability_mask
    }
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
    pub(crate) name: String,
    #[serde(rename = "type")]
    pub(crate) ty: String,
}

impl SlotField {
    /// Declares a named field in a slot payload.
    pub const fn new(name: String, ty: String) -> Self {
        Self { name, ty }
    }

    /// Name used by a named fill binder.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The resolved type's source spelling or `<unresolved>` for a symbolic expression.
    pub fn ty(&self) -> &str {
        &self.ty
    }
}

/// Builds source [`ComponentContracts`] purely from Arena HIR snapshots and [`crate::query::Inputs`]
/// component summaries (zero CST traversal).
pub(crate) fn from_hir_inputs(inputs: &crate::query::Inputs) -> ComponentContracts {
    let mut out = ComponentContracts::new();
    for (&owner, contract) in &inputs.contracts {
        let Some(snap) = inputs.snapshots.get(&owner.file) else {
            continue;
        };
        let Some(path) = inputs.paths.get(&owner.file) else {
            continue;
        };
        let Some(range) = snap.item_range(owner.local) else {
            continue;
        };
        let slots: BTreeSet<SlotContract> = contract
            .slots
            .values()
            .map(|summary| {
                let mut slot = summary.to_slot_contract();
                for field in &mut slot.fields {
                    field.ty = qualify_slot_type_label(inputs, owner.file, &field.ty, 0);
                }
                slot
            })
            .collect();
        if slots.is_empty() && contract.parts.is_empty() && contract.root_capability_mask.is_none()
        {
            continue;
        }
        out.entry(path.clone()).or_default().insert(
            range.start,
            ComponentContract {
                slots,
                parts: contract.parts.clone(),
                root_capability_mask: contract.root_capability_mask,
            },
        );
    }
    out
}

fn qualify_slot_type_label(
    inputs: &crate::query::Inputs,
    file: crate::query::FileId,
    raw: &str,
    depth: usize,
) -> String {
    let s = raw.trim();
    if depth >= 32 || s.is_empty() || s == "<unresolved>" || s == "null" {
        return s.to_owned();
    }
    if let Some(inner) = s.strip_suffix('?') {
        return format!(
            "{}?",
            qualify_slot_type_label(inputs, file, inner, depth + 1)
        );
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<String> = split_top_level(inner, ',')
            .into_iter()
            .map(|p| qualify_slot_type_label(inputs, file, p, depth + 1))
            .collect();
        return format!("({})", parts.join(", "));
    }
    if let Some(inner) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        let parts: Vec<String> = split_top_level(inner, ',')
            .into_iter()
            .map(|entry| {
                if let Some((k, v)) = entry.split_once(':') {
                    format!(
                        "{}: {}",
                        k.trim(),
                        qualify_slot_type_label(inputs, file, v, depth + 1)
                    )
                } else {
                    entry.trim().to_owned()
                }
            })
            .collect();
        return format!("{{{}}}", parts.join(", "));
    }
    if let Some(open) = s.find('<')
        && s.ends_with('>')
    {
        let head = s[..open].trim();
        let inner = &s[open + 1..s.len() - 1];
        if head == "AssetRef" {
            return s.to_owned();
        }
        let qualified_head = if matches!(head, "List" | "VirtualAdapter" | "KeyedTable") {
            head.to_owned()
        } else {
            qualify_nominal_head(inputs, file, head)
        };
        let args: Vec<String> = split_top_level(inner, ',')
            .into_iter()
            .map(|arg| qualify_slot_type_label(inputs, file, arg, depth + 1))
            .collect();
        return format!("{qualified_head}<{}>", args.join(", "));
    }
    qualify_nominal_head(inputs, file, s)
}

fn qualify_nominal_head(
    inputs: &crate::query::Inputs,
    file: crate::query::FileId,
    name: &str,
) -> String {
    if name.contains("::") {
        return name.to_owned();
    }
    if let Some(scope) = inputs.scopes.get(&file)
        && let Some(sym) = scope.resolve(name)
        && matches!(
            sym.kind,
            crate::hir::ItemKind::Struct | crate::hir::ItemKind::Enum
        )
        && let Some(spec) = inputs.specs.get(&sym.package)
    {
        let decl = inputs
            .tables
            .get(&sym.owner.file)
            .and_then(|t| {
                t.structs
                    .get(&sym.owner)
                    .map(|s| s.name.as_str())
                    .or_else(|| t.enums.get(&sym.owner).map(|e| e.name.as_str()))
            })
            .unwrap_or(name);
        return format!("{}::{decl}", spec.name);
    }
    // Fallback for nominal types referenced via alias or transitive return type:
    // check same-package declarations first, then all packages in the graph.
    let pkg_id = inputs.scopes.get(&file).map(|sc| sc.package);
    let mut fallback: Option<(String, String)> = None;
    for (&f, table) in &inputs.tables {
        let f_pkg = inputs.scopes.get(&f).map(|sc| sc.package);
        let found = table
            .structs
            .values()
            .map(|s| s.name.as_str())
            .chain(table.enums.values().map(|e| e.name.as_str()))
            .find(|&decl| decl == name);
        if let Some(decl) = found
            && let Some(pid) = f_pkg
            && let Some(spec) = inputs.specs.get(&pid)
        {
            if Some(pid) == pkg_id {
                return format!("{}::{decl}", spec.name);
            }
            if fallback.is_none() {
                fallback = Some((spec.name.clone(), decl.to_owned()));
            }
        }
    }
    if let Some((pkg, decl)) = fallback {
        return format!("{pkg}::{decl}");
    }
    name.to_owned()
}

fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '(' | '{' => depth += 1,
            '>' | ')' | '}' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                parts.push(s[start..idx].trim());
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}
