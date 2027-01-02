//! Compact built-in controller roles, nominal protocols and sparse edge metadata.

use crate::admission::AdmissionLimits;
use crate::container::BundleRole;
use crate::error::{LoadError, SafeBytes};

/// Total number of canonical built-in headless controllers (`1..=50`).
///
/// Mirrors `crates/fret-compiler/src/hir/wire_table.rs` and runtime `CONTROL_TAGS` 1:1.
pub const CANONICAL_CONTROLLER_COUNT: u8 = 50;

/// Valid per-controller sub-role counts indexed by `(controller_id - 1)`.
///
/// Controller `30` (`MenuItem`) intentionally has `0` sub-roles, so no `(30, role)` pair is valid.
pub const CONTROLLER_ROLE_COUNTS: [u8; CANONICAL_CONTROLLER_COUNT as usize] = [
    1,  // 1: Button
    3,  // 2: HoldButton
    2,  // 3: Toggle
    1,  // 4: ToggleGroup
    3,  // 5: Checkbox
    2,  // 6: CheckboxGroup
    3,  // 7: Switch
    5,  // 8: RadioGroup
    1,  // 9: Toolbar
    4,  // 10: Field
    1,  // 11: Fieldset
    3,  // 12: Form
    3,  // 13: PinInput
    6,  // 14: DragNumber
    3,  // 15: Slider
    3,  // 16: SplitPane
    3,  // 17: ScrollBar
    6,  // 18: ScrollArea
    5,  // 19: Listbox
    10, // 20: Select
    18, // 21: Combobox
    11, // 22: Autocomplete
    17, // 23: CommandPalette
    2,  // 24: Collapsible
    3,  // 25: Accordion
    6,  // 26: Tabs
    7,  // 27: Menu
    2,  // 28: MenuBar
    7,  // 29: ContextMenu
    0,  // 30: MenuItem (empty sub-role set)
    1,  // 31: MenuItemCheckbox
    1,  // 32: MenuItemRadio
    1,  // 33: RadialMenu
    7,  // 34: Dialog
    6,  // 35: AlertDialog
    7,  // 36: Sheet
    7,  // 37: Drawer
    7,  // 38: Popover
    4,  // 39: Tooltip
    6,  // 40: HoverCard
    5,  // 41: ToastViewport
    2,  // 42: Meter
    6,  // 43: TreeView
    9,  // 44: Carousel
    4,  // 45: Typewriter
    2,  // 46: SlotTransfer
    5,  // 47: Sortable
    2,  // 48: InputCapture
    2,  // 49: Rating
    2,  // 50: ResizablePanelGroup
];

/// Returns the valid sub-role count for a canonical 1-based built-in `controller_id` (`1..=50`).
#[inline]
pub const fn canonical_controller_role_count(controller_id: u8) -> Option<u8> {
    let Some(idx) = controller_id.checked_sub(1) else {
        return None;
    };
    let Some((_, tail)) = CONTROLLER_ROLE_COUNTS.split_at_checked(idx as usize) else {
        return None;
    };
    let [count, ..] = tail else {
        return None;
    };
    Some(*count)
}

/// Returns `true` iff `(controller_id, sub_role_id)` names a valid built-in controller role.
#[inline]
pub const fn is_valid_wire_attachment_pair(controller_id: u8, sub_role_id: u8) -> bool {
    match canonical_controller_role_count(controller_id) {
        Some(role_count) => sub_role_id >= 1 && sub_role_id <= role_count,
        None => false,
    }
}

/// Fixed 2-byte POD nominal controller wire attachment (`(ControllerTypeId, SubRoleId)`).
///
/// `(0, 0)` is reserved exclusively for an absent wire attachment. The custom sentinel selects a protocol row. Built-ins require
/// `controller_id in 1..=50` and `sub_role_id in 1..=canonical_controller_role_count(controller_id)`.
/// Fields are encapsulated behind accessors so validated instances cannot be mutated into invalid pairs.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WireAttachment {
    controller_id: u8,
    sub_role_id: u8,
}

const _: () = assert!(core::mem::size_of::<WireAttachment>() == 2);

impl WireAttachment {
    /// Escape value for a nominal protocol attachment indexed by the ROM payload.
    pub const CUSTOM: Self = Self {
        controller_id: 0xff,
        sub_role_id: 0xff,
    };

    /// Canonical absent wire sentinel `(0, 0)`.
    pub const ABSENT: Self = Self {
        controller_id: 0,
        sub_role_id: 0,
    };

    /// Returns the 1-based canonical controller ID (`0` iff absent).
    #[inline]
    pub const fn controller_id(self) -> u8 {
        self.controller_id
    }

    /// Returns the 1-based sub-role ID within the controller (`0` iff absent).
    #[inline]
    pub const fn sub_role_id(self) -> u8 {
        self.sub_role_id
    }

    /// Returns `true` iff this attachment is the canonical absent sentinel `(0, 0)`.
    #[inline]
    pub const fn is_absent(self) -> bool {
        self.controller_id == 0 && self.sub_role_id == 0
    }

    /// Whether the ROM payload selects a nominal protocol attachment.
    pub const fn is_custom(self) -> bool {
        self.to_u16() == Self::CUSTOM.to_u16()
    }

    /// Whether this pair directly encodes a built-in role.
    pub const fn is_builtin_present(self) -> bool {
        is_valid_wire_attachment_pair(self.controller_id, self.sub_role_id)
    }

    /// Whether this attachment selects a built-in or custom role.
    pub const fn is_present(self) -> bool {
        self.is_custom() || self.is_builtin_present()
    }

    /// Accepts the absent sentinel and both forms of present attachment.
    #[inline]
    pub const fn validate(self) -> Result<(), LoadError> {
        if self.is_absent() || self.is_present() {
            Ok(())
        } else {
            Err(LoadError::InvalidHeaderOrDigest)
        }
    }

    /// Validates that this attachment is a valid non-absent controller role.
    #[inline]
    pub const fn validate_present(self) -> Result<(), LoadError> {
        if self.is_present() {
            Ok(())
        } else {
            Err(LoadError::InvalidHeaderOrDigest)
        }
    }

    /// Decodes a 2-byte ROM wire field, including the absent and custom sentinels.
    #[inline]
    pub const fn from_bytes(bytes: [u8; 2]) -> Result<Self, LoadError> {
        let [controller_id, sub_role_id] = bytes;
        let wire = Self {
            controller_id,
            sub_role_id,
        };
        match wire.validate() {
            Ok(()) => Ok(wire),
            Err(err) => Err(err),
        }
    }

    /// Decodes a built-in row or edge endpoint, rejecting both sentinels.
    pub const fn from_builtin_present(
        controller_id: u8,
        sub_role_id: u8,
    ) -> Result<Self, LoadError> {
        let wire = Self {
            controller_id,
            sub_role_id,
        };
        if wire.is_builtin_present() {
            Ok(wire)
        } else {
            Err(LoadError::InvalidHeaderOrDigest)
        }
    }

    /// Constructs and validates a present (non-absent) wire attachment.
    #[inline]
    pub const fn from_present(controller_id: u8, sub_role_id: u8) -> Result<Self, LoadError> {
        let wire = Self {
            controller_id,
            sub_role_id,
        };
        match wire.validate_present() {
            Ok(()) => Ok(wire),
            Err(err) => Err(err),
        }
    }

    /// Decodes a 2-byte ROM wire field that MUST be present (rejects `(0, 0)` as well as invalid pairs).
    #[inline]
    pub const fn from_present_bytes(bytes: [u8; 2]) -> Result<Self, LoadError> {
        let [controller, role] = bytes;
        Self::from_present(controller, role)
    }

    /// Decodes a little-endian `u16` ROM wire field (`[controller_id, sub_role_id]`), accepting `(0, 0)`.
    #[inline]
    pub const fn from_u16(raw: u16) -> Result<Self, LoadError> {
        Self::from_bytes(raw.to_le_bytes())
    }

    /// Decodes a little-endian `u16` ROM wire field that MUST be present (rejects `0`).
    #[inline]
    pub const fn from_present_u16(raw: u16) -> Result<Self, LoadError> {
        Self::from_present_bytes(raw.to_le_bytes())
    }

    /// Encodes the wire pair into its fixed 2-byte little-endian ROM representation.
    #[inline]
    pub const fn to_le_bytes(self) -> [u8; 2] {
        [self.controller_id, self.sub_role_id]
    }

    /// Encodes the wire pair into a little-endian `u16`.
    #[inline]
    pub const fn to_u16(self) -> u16 {
        u16::from_le_bytes(self.to_le_bytes())
    }
}

crate::fingerprint::abi_constants! { WIRE_CONSTANTS;
    /// Byte length of the `0x0F ControllerWireTable` header.
    pub const WIRE_TABLE_HEADER_LEN: usize = 24;
    /// Packed byte length of a nominal controller protocol.
    pub const CONTROLLER_PROTOCOL_ROW_LEN: usize = 24;
    /// Packed byte length of a protocol role.
    pub const CONTROLLER_PROTOCOL_ROLE_ROW_LEN: usize = 8;
    /// Packed byte length of a custom attachment.
    pub const CUSTOM_WIRE_ATTACHMENT_ROW_LEN: usize = 12;
    /// Byte length of one direct wire attachment row in `0x0F ControllerWireTable`.
    pub const WIRE_ATTACHMENT_ROW_LEN: usize = 8;
    /// Byte length of one sparse verified edge metadata row in `0x0F ControllerWireTable`.
    pub const WIRE_SPARSE_EDGE_LEN: usize = 12;

    /// Sparse edge flag: binding is optional (`Cardinality::ZeroOrOne` / `ZeroOrMore`).
    pub const WIRE_EDGE_FLAG_OPTIONAL: u8 = 1 << 0;
    /// Sparse edge flag: runtime projects outputs along this edge.
    pub const WIRE_EDGE_FLAG_PROJECTED: u8 = 1 << 1;
    const WIRE_EDGE_VALID_FLAGS: u8 = WIRE_EDGE_FLAG_OPTIONAL | WIRE_EDGE_FLAG_PROJECTED;
}

/// Closed discriminant for sparse multi-role kit wire metadata edges.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WireEdgeKind {
    /// Two sub-roles within the same controller sharing a logical instance key (e.g., Accordion trigger/content).
    #[default]
    PairedRole = 0,
    /// `Display::Contents` or wrapper trigger delegation edge (`T9`).
    DelegatedTrigger = 1,
    /// Secondary interaction route forwarding (e.g., `"context"`).
    RouteForward = 2,
    /// Complex multi-role kit binding linking two controller endpoints.
    KitMultiRole = 3,
}

impl WireEdgeKind {
    /// Decodes a sparse relationship tag, rejecting unknown values.
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::PairedRole),
            1 => Some(Self::DelegatedTrigger),
            2 => Some(Self::RouteForward),
            3 => Some(Self::KitMultiRole),
            _ => None,
        }
    }
}

/// Decoded 8-byte attachment row in `0x0F ControllerWireTable`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct WireAttachmentRow {
    /// Template containing the attached node.
    pub owner_id: u16,
    /// Nominal controller and role assigned to the node.
    pub wire: WireAttachment,
    /// Preorder index of the attached record.
    pub record_index: u32,
}

/// A resolved endpoint of a controller relationship.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WireEndpoint {
    /// A compact canonical controller role.
    BuiltIn(WireAttachment),
    /// A role relative to its verified nominal protocol.
    Custom {
        /// Protocol table index.
        protocol_idx: u16,
        /// Index within the protocol's contiguous role range.
        role_idx: u16,
    },
}
impl Default for WireEndpoint {
    fn default() -> Self {
        Self::BuiltIn(WireAttachment::ABSENT)
    }
}
impl WireEndpoint {
    /// Encodes a custom endpoint using a global role ordinal in the low fifteen bits.
    pub fn encode_custom(ordinal: u32) -> Result<u16, LoadError> {
        if ordinal >= 0x8000 {
            return Err(LoadError::QuotaExceededFailClosed);
        }
        Ok(0x8000 | ordinal as u16)
    }
    fn same_controller(self, other: Self) -> bool {
        match (self, other) {
            (Self::BuiltIn(a), Self::BuiltIn(b)) => a.controller_id() == b.controller_id(),
            (
                Self::Custom {
                    protocol_idx: a, ..
                },
                Self::Custom {
                    protocol_idx: b, ..
                },
            ) => a == b,
            _ => false,
        }
    }
}

/// Decoded 12-byte sparse edge metadata row in `0x0F ControllerWireTable`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct WireSparseEdge {
    /// Template containing this relationship.
    pub owner_id: u16,
    /// Controller role at the origin of the edge.
    pub source_wire: WireEndpoint,
    /// Controller role at the destination of the edge.
    pub target_wire: WireEndpoint,
    /// Relationship between the two roles.
    pub kind: WireEdgeKind,
    /// Edge modifiers restricted to the supported bit mask.
    pub flags: u8,
    /// Preorder index of the node associated with this edge.
    pub node_record_index: u32,
}

/// A nominal controller protocol with a contiguous role range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ControllerProtocolRow {
    /// Namespace symbol.
    pub namespace_sym: u32,
    /// Controller name symbol.
    pub controller_sym: u32,
    /// Hash of the protocol contract.
    pub protocol_hash: u64,
    /// First role in the role table.
    pub role_start: u32,
    /// Number of roles in the protocol.
    pub role_count: u32,
}

/// One role declared by a nominal controller protocol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ControllerProtocolRoleRow {
    /// Role name symbol.
    pub role_sym: u32,
    /// Reserved flags, currently zero.
    pub flags: u32,
}

/// A reference from a template record to a nominal controller role.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CustomWireAttachmentRow {
    /// Template owner ID.
    pub owner_id: u16,
    /// Zero-based protocol index.
    pub protocol_idx: u16,
    /// Zero-based role index relative to the protocol.
    pub role_idx: u16,
    /// Reserved word, currently zero.
    pub reserved: u16,
    /// Preorder index of the wire attachment record. Its only payload word
    /// selects this row.
    pub record_index: u32,
}

/// Zero-copy verified view over `SectionKind::ControllerWireTable` (`0x0F`, App only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedControllerWireTable<'a> {
    protocol_bytes: &'a [u8],
    protocol_count: u32,
    protocol_role_bytes: &'a [u8],
    protocol_role_count: u32,
    custom_attachment_bytes: &'a [u8],
    custom_attachment_count: u32,
    attachment_count: u32,
    sparse_edge_count: u32,
    attachment_bytes: &'a [u8],
    sparse_edge_bytes: &'a [u8],
}

impl<'a> VerifiedControllerWireTable<'a> {
    fn endpoint(&self, word: u16) -> Option<WireEndpoint> {
        if word & 0x8000 == 0 {
            let [controller, role] = word.to_le_bytes();
            return Some(WireEndpoint::BuiltIn(
                WireAttachment::from_builtin_present(controller, role).ok()?,
            ));
        }
        let ordinal = u32::from(word & 0x7fff);
        let (mut lo, mut hi) = (0, self.protocol_count());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let p = self.protocol(mid as usize)?;
            if ordinal < p.role_start {
                hi = mid;
            } else if ordinal - p.role_start >= p.role_count {
                lo = mid + 1;
            } else {
                return Some(WireEndpoint::Custom {
                    protocol_idx: u16::try_from(mid).ok()?,
                    role_idx: (ordinal - p.role_start) as u16,
                });
            }
        }
        None
    }
    /// Number of protocol rows.
    pub const fn protocol_count(&self) -> u32 {
        self.protocol_count
    }
    /// Decodes one protocol by absolute row index.
    pub fn protocol(&self, idx: usize) -> Option<ControllerProtocolRow> {
        let r = SafeBytes(SafeBytes(self.protocol_bytes).slice(
            idx.checked_mul(CONTROLLER_PROTOCOL_ROW_LEN)?,
            CONTROLLER_PROTOCOL_ROW_LEN,
        )?);
        Some(ControllerProtocolRow {
            namespace_sym: r.u32_le(0)?,
            controller_sym: r.u32_le(4)?,
            protocol_hash: r.u64_le(8)?,
            role_start: r.u32_le(16)?,
            role_count: r.u32_le(20)?,
        })
    }
    /// Number of protocol role rows.
    pub const fn protocol_role_count(&self) -> u32 {
        self.protocol_role_count
    }
    /// Decodes one protocol role by absolute row index.
    pub fn protocol_role(&self, idx: usize) -> Option<ControllerProtocolRoleRow> {
        let r = SafeBytes(SafeBytes(self.protocol_role_bytes).slice(
            idx.checked_mul(CONTROLLER_PROTOCOL_ROLE_ROW_LEN)?,
            CONTROLLER_PROTOCOL_ROLE_ROW_LEN,
        )?);
        Some(ControllerProtocolRoleRow {
            role_sym: r.u32_le(0)?,
            flags: r.u32_le(4)?,
        })
    }
    /// Number of custom attachment rows.
    pub const fn custom_attachment_count(&self) -> u32 {
        self.custom_attachment_count
    }
    /// Decodes one custom attachment by absolute row index.
    pub fn custom_attachment(&self, idx: usize) -> Option<CustomWireAttachmentRow> {
        let r = SafeBytes(SafeBytes(self.custom_attachment_bytes).slice(
            idx.checked_mul(CUSTOM_WIRE_ATTACHMENT_ROW_LEN)?,
            CUSTOM_WIRE_ATTACHMENT_ROW_LEN,
        )?);
        Some(CustomWireAttachmentRow {
            owner_id: r.u16_le(0)?,
            protocol_idx: r.u16_le(2)?,
            role_idx: r.u16_le(4)?,
            reserved: r.u16_le(6)?,
            record_index: r.u32_le(8)?,
        })
    }
    /// Distribution features required by this section, including any nominal protocols.
    pub fn required_features(&self) -> u64 {
        let mut bits = crate::ABI_FEAT_CONTROLLER_WIRE_TABLE;
        if self.protocol_count() != 0
            || self.custom_attachment_count() != 0
            || self
                .sparse_edge_bytes
                .as_chunks::<WIRE_SPARSE_EDGE_LEN>()
                .0
                .iter()
                .any(
                    |row| matches!(row,[_,_,_,source,_,target,..] if (source | target) & 0x80 != 0),
                )
        {
            bits |= crate::ABI_FEAT_CUSTOM_WIRE_PROTOCOLS;
        }
        bits
    }

    pub(crate) fn verify_symbols(&self, symbols: &[u8]) -> Result<(), LoadError> {
        let invalid = LoadError::InvalidHeaderOrDigest;
        let check = |id| crate::rom_abi::symbol_text(symbols, id).ok_or(invalid);
        for idx in 0..self.protocol_count() {
            let protocol = self.protocol(idx as usize).ok_or(invalid)?;
            check(protocol.namespace_sym)?;
            check(protocol.controller_sym)?;
        }
        for idx in 0..self.protocol_role_count() {
            check(self.protocol_role(idx as usize).ok_or(invalid)?.role_sym)?;
        }
        Ok(())
    }

    /// Number of built-in assignments, excluding custom attachments.
    #[inline]
    pub const fn attachment_count(&self) -> u32 {
        self.attachment_count
    }

    /// Returns the number of explicit role relationships.
    #[inline]
    pub const fn sparse_edge_count(&self) -> u32 {
        self.sparse_edge_count
    }

    /// Decodes an attachment by zero-based row index.
    pub fn attachment(&self, idx: usize) -> Option<WireAttachmentRow> {
        let off = idx.checked_mul(WIRE_ATTACHMENT_ROW_LEN)?;
        let raw = SafeBytes(self.attachment_bytes).slice(off, WIRE_ATTACHMENT_ROW_LEN)?;
        let r = SafeBytes(raw);
        let owner_id = r.u16_le(0)?;
        let wire = WireAttachment::from_builtin_present(r.u8_at(2)?, r.u8_at(3)?).ok()?;
        let record_index = r.u32_le(4)?;
        Some(WireAttachmentRow {
            owner_id,
            wire,
            record_index,
        })
    }

    /// Decodes a relationship by zero-based row index.
    pub fn sparse_edge(&self, idx: usize) -> Option<WireSparseEdge> {
        let off = idx.checked_mul(WIRE_SPARSE_EDGE_LEN)?;
        let raw = SafeBytes(self.sparse_edge_bytes).slice(off, WIRE_SPARSE_EDGE_LEN)?;
        let r = SafeBytes(raw);
        let owner_id = r.u16_le(0)?;
        let source_wire = self.endpoint(r.u16_le(2)?)?;
        let target_wire = self.endpoint(r.u16_le(4)?)?;
        let kind = WireEdgeKind::from_u8(r.u8_at(6)?)?;
        let flags = r.u8_at(7)?;
        let node_record_index = r.u32_le(8)?;
        Some(WireSparseEdge {
            owner_id,
            source_wire,
            target_wire,
            kind,
            flags,
            node_record_index,
        })
    }
}

/// Verifies `SectionKind::ControllerWireTable` (`0x0F`):
/// - Rejects `BundleRole::Mod` unconditionally (`E610`).
/// - Enforces monotonic `AdmissionLimits` caps on wire attachments and sparse edges (`W603`).
/// - Validates every 2-byte `WireAttachment` against the canonical 50-controller table and
///   strictly ascending deduplicated row keys (`E608`).
pub fn verify_controller_wire_table<'a>(
    sec: &'a [u8],
    expected_attachments: u32,
    role: BundleRole,
    limits: &AdmissionLimits,
) -> Result<VerifiedControllerWireTable<'a>, LoadError> {
    if role == BundleRole::Mod {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    if sec.len() < WIRE_TABLE_HEADER_LEN {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let r = SafeBytes(sec);
    let attachment_count = r.u32_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let sparse_edge_count = r.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let invalid = LoadError::InvalidHeaderOrDigest;
    let protocol_count = r.u32_le(8).ok_or(invalid)?;
    let protocol_role_count = r.u32_le(12).ok_or(invalid)?;
    let custom_attachment_count = r.u32_le(16).ok_or(invalid)?;
    if attachment_count.checked_add(custom_attachment_count) != Some(expected_attachments)
        || r.u32_le(20) != Some(0)
    {
        return Err(invalid);
    }
    if expected_attachments > limits.max_wire_attachments
        || sparse_edge_count > limits.max_wire_sparse_edges
        || protocol_count > limits.max_custom_wire_protocols
        || protocol_role_count > limits.max_custom_wire_roles
    {
        return Err(LoadError::QuotaExceededFailClosed);
    }
    let mut rest = sec.get(WIRE_TABLE_HEADER_LEN..).ok_or(invalid)?;
    let mut take = |count: u32, stride: usize| {
        let len = (count as usize).checked_mul(stride).ok_or(invalid)?;
        let (rows, tail) = rest.split_at_checked(len).ok_or(invalid)?;
        rest = tail;
        Ok::<_, LoadError>(rows)
    };
    let attachment_bytes = take(attachment_count, WIRE_ATTACHMENT_ROW_LEN)?;
    let sparse_edge_bytes = take(sparse_edge_count, WIRE_SPARSE_EDGE_LEN)?;
    let protocol_bytes = take(protocol_count, CONTROLLER_PROTOCOL_ROW_LEN)?;
    let protocol_role_bytes = take(protocol_role_count, CONTROLLER_PROTOCOL_ROLE_ROW_LEN)?;
    let custom_attachment_bytes = take(custom_attachment_count, CUSTOM_WIRE_ATTACHMENT_ROW_LEN)?;
    if !rest.is_empty() {
        return Err(invalid);
    }
    let table = VerifiedControllerWireTable {
        attachment_count,
        sparse_edge_count,
        attachment_bytes,
        sparse_edge_bytes,
        protocol_bytes,
        protocol_count,
        protocol_role_bytes,
        protocol_role_count,
        custom_attachment_bytes,
        custom_attachment_count,
    };
    let mut last_protocol = None;
    let mut next_role = 0;
    let mut symbols = std::collections::BTreeSet::new();
    for i in 0..protocol_count {
        let protocol = table.protocol(i as usize).ok_or(invalid)?;
        let key = (
            protocol.namespace_sym,
            protocol.controller_sym,
            protocol.protocol_hash,
        );
        if last_protocol.is_some_and(|prev| prev >= key)
            || protocol.role_count == 0
            || protocol.role_start != next_role
        {
            return Err(invalid);
        }
        last_protocol = Some(key);
        next_role = next_role
            .checked_add(protocol.role_count)
            .filter(|&n| n <= protocol_role_count)
            .ok_or(invalid)?;
        symbols.clear();
        for j in protocol.role_start..next_role {
            let role = table.protocol_role(j as usize).ok_or(invalid)?;
            if role.flags != 0 || !symbols.insert(role.role_sym) {
                return Err(invalid);
            }
        }
    }
    if next_role != protocol_role_count {
        return Err(invalid);
    }
    let mut last_custom = None;
    for i in 0..custom_attachment_count {
        let row = table.custom_attachment(i as usize).ok_or(invalid)?;
        let key = (row.owner_id, row.record_index);
        let protocol = table
            .protocol(usize::from(row.protocol_idx))
            .ok_or(invalid)?;
        if last_custom.is_some_and(|prev| prev >= key)
            || row.reserved != 0
            || u32::from(row.role_idx) >= protocol.role_count
        {
            return Err(invalid);
        }
        last_custom = Some(key);
    }

    let mut prev_attach_key: Option<(u16, u32)> = None;
    for row in attachment_bytes.as_chunks::<WIRE_ATTACHMENT_ROW_LEN>().0 {
        let rr = SafeBytes(row);
        let owner_id = rr.u16_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let controller_id = rr.u8_at(2).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let sub_role_id = rr.u8_at(3).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let record_index = rr.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
        WireAttachment::from_builtin_present(controller_id, sub_role_id)?;
        let key = (owner_id, record_index);
        if let Some(prev) = prev_attach_key
            && key <= prev
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_attach_key = Some(key);
    }

    let mut prev_edge_key = None;
    for i in 0..sparse_edge_count {
        let WireSparseEdge {
            owner_id,
            source_wire: source,
            target_wire: target,
            kind,
            flags,
            node_record_index,
        } = table.sparse_edge(i as usize).ok_or(invalid)?;
        let kind_raw = kind as u8;
        if (flags & !WIRE_EDGE_VALID_FLAGS) != 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if kind == WireEdgeKind::PairedRole && (!source.same_controller(target) || source == target)
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let key = (owner_id, node_record_index, source, target, kind_raw);
        if let Some(prev) = prev_edge_key
            && key <= prev
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_edge_key = Some(key);
    }

    Ok(table)
}
