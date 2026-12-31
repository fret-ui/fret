use crate::error::{LoadError, SafeBytes};

crate::fingerprint::abi_constants! { HOST_BUS_CONSTANTS;
    /// Host binding header size in bytes.
    pub const HOST_BUS_HEADER_LEN: usize = 32;
    /// Byte stride shared by all five descriptor tables.
    pub const HOST_BUS_RECORD_LEN: usize = 32;
    /// Largest material parameter block in bytes.
    pub const MAX_MATERIAL_PARAM_BYTES: u32 = 64;

    /// Marks a slot as read-only.
    pub const EXTERN_FLAG_READONLY: u16 = 1 << 0;
    /// Marks a read-only exported table.
    pub const EXTERN_FLAG_EXPORTED_TABLE: u16 = 1 << 3;

    /// Marks a mandatory entry port.
    pub const ENTRY_PORT_FLAG_REQUIRED: u8 = 1 << 0;
    /// Marks a writable entry parameter.
    pub const ENTRY_PORT_FLAG_INOUT: u8 = 1 << 1;
}

/// Direction and role of an entry component port.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryPortKind {
    /// Parameter accepted by the entry component.
    CompParam = 0,
    /// Event emitted by the entry component.
    Event = 1,
    /// Value published by the entry component.
    Out = 2,
}

impl EntryPortKind {
    /// Decodes a port tag, rejecting unknown roles.
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::CompParam),
            1 => Some(Self::Event),
            2 => Some(Self::Out),
            _ => None,
        }
    }
}

/// `0x0A HostBusBindings` 32 B section header (`§3.5`, App only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostBusHeader {
    /// Number of host data slots.
    pub extern_count: u32,
    /// Number of callable host actions.
    pub action_count: u32,
    /// Number of controller protocol bindings.
    pub control_wrap_count: u32,
    /// Number of material parameter layouts.
    pub material_count: u32,
    /// Number of component ports exposed to the host.
    pub entry_port_count: u32,
}

/// Table 1 (`32 B`): Host `extern` slot descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternSlotDesc {
    pub(crate) key_hash: u64,
    pub(crate) type_layout_hash: u64,
    pub(crate) slot_id: u32,
    pub(crate) byte_size: u32,
    pub(crate) byte_align: u16,
    pub(crate) flags: u16,
}

impl ExternSlotDesc {
    /// Describes the layout and access flags of a host slot.
    pub const fn new(
        key_hash: u64,
        type_layout_hash: u64,
        slot_id: u32,
        byte_size: u32,
        byte_align: u16,
        flags: u16,
    ) -> Self {
        Self {
            key_hash,
            type_layout_hash,
            slot_id,
            byte_size,
            byte_align,
            flags,
        }
    }

    /// Hash of the external data key.
    pub const fn key_hash(&self) -> u64 {
        self.key_hash
    }

    /// Fingerprint of the slot’s value layout.
    pub const fn type_layout_hash(&self) -> u64 {
        self.type_layout_hash
    }

    /// Host data slot identifier.
    pub const fn slot_id(&self) -> u32 {
        self.slot_id
    }

    /// Storage required by the slot in bytes.
    pub const fn byte_size(&self) -> u32 {
        self.byte_size
    }

    /// Required power-of-two alignment in bytes.
    pub const fn byte_align(&self) -> u16 {
        self.byte_align
    }

    /// Access flags, with exported tables restricted to read-only access.
    pub const fn flags(&self) -> u16 {
        self.flags
    }
}

/// Table 2 (`32 B`): Host `action` dispatch descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionDesc {
    pub(crate) key_hash: u64,
    pub(crate) payload_layout_hash: u64,
    pub(crate) action_id: u32,
    pub(crate) payload_byte_size: u32,
    pub(crate) flags: u32,
}

impl ActionDesc {
    /// Describes an action and its payload layout on the host bus.
    pub const fn new(
        key_hash: u64,
        payload_layout_hash: u64,
        action_id: u32,
        payload_byte_size: u32,
        flags: u32,
    ) -> Self {
        Self {
            key_hash,
            payload_layout_hash,
            action_id,
            payload_byte_size,
            flags,
        }
    }

    /// Hash of the action’s host key.
    pub const fn key_hash(&self) -> u64 {
        self.key_hash
    }

    /// Fingerprint of the action argument layout.
    pub const fn payload_layout_hash(&self) -> u64 {
        self.payload_layout_hash
    }

    /// Dispatch identifier for this host action.
    pub const fn action_id(&self) -> u32 {
        self.action_id
    }

    /// Encoded argument size in bytes.
    pub const fn payload_byte_size(&self) -> u32 {
        self.payload_byte_size
    }

    /// Reserved by ABI v1 and required to be zero.
    pub const fn flags(&self) -> u32 {
        self.flags
    }
}

/// Table 3 (`32 B`): Headless controller wrapper descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlWrapDesc {
    pub(crate) controller_tag_hash: u64,
    pub(crate) protocol_hash: u64,
    pub(crate) tag_id: u32,
    pub(crate) flags: u32,
}

impl ControlWrapDesc {
    /// Identifies a controller tag and its expected protocol.
    pub const fn new(
        controller_tag_hash: u64,
        protocol_hash: u64,
        tag_id: u32,
        flags: u32,
    ) -> Self {
        Self {
            controller_tag_hash,
            protocol_hash,
            tag_id,
            flags,
        }
    }

    /// Hash of the wrapped controller’s nominal tag.
    pub const fn controller_tag_hash(&self) -> u64 {
        self.controller_tag_hash
    }

    /// Fingerprint of the controller protocol.
    pub const fn protocol_hash(&self) -> u64 {
        self.protocol_hash
    }

    /// Numeric tag used to resolve the controller.
    pub const fn tag_id(&self) -> u32 {
        self.tag_id
    }

    /// Reserved by ABI v1 and required to be zero.
    pub const fn flags(&self) -> u32 {
        self.flags
    }
}

/// Table 4 (`32 B`): Custom material UBO layout descriptor (`<= 64 B`, 16 B aligned).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialParamLayout {
    /// Hash of the registered material name.
    pub material_name_hash: u64,
    /// Fingerprint of the material parameter schema.
    pub param_schema_hash: u64,
    /// Material parameter block size in bytes.
    pub byte_size: u32,
    /// Reserved by ABI v1 and required to be zero.
    pub flags: u32,
}

/// Table 5 (`32 B`): Root entry component parameter/event/out port descriptor (`§3.5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryPortDesc {
    pub(crate) comp_name_hash: u64,
    pub(crate) port_name_hash: u64,
    pub(crate) type_layout_hash: u64,
    pub(crate) port_kind: EntryPortKind,
    pub(crate) flags: u8,
    pub(crate) port_id: u16,
}

impl EntryPortDesc {
    /// Assigns the hashes and table index resolved by the host bus encoder.
    #[must_use]
    pub const fn with_identity(
        self,
        comp_name_hash: u64,
        port_name_hash: u64,
        port_id: u16,
    ) -> Self {
        Self {
            comp_name_hash,
            port_name_hash,
            port_id,
            ..self
        }
    }

    /// Describes a typed port on a component entry.
    pub const fn new(
        comp_name_hash: u64,
        port_name_hash: u64,
        type_layout_hash: u64,
        port_kind: EntryPortKind,
        flags: u8,
        port_id: u16,
    ) -> Self {
        Self {
            comp_name_hash,
            port_name_hash,
            type_layout_hash,
            port_kind,
            flags,
            port_id,
        }
    }

    /// Hash of the owning entry component name.
    pub const fn comp_name_hash(&self) -> u64 {
        self.comp_name_hash
    }

    /// Hash of the port name within its component.
    pub const fn port_name_hash(&self) -> u64 {
        self.port_name_hash
    }

    /// Fingerprint of the port value or payload layout.
    pub const fn type_layout_hash(&self) -> u64 {
        self.type_layout_hash
    }

    /// Distinguishes parameters, events and outputs.
    pub const fn port_kind(&self) -> EntryPortKind {
        self.port_kind
    }

    /// Required and inout bits, with inout restricted to parameters.
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    /// Numeric port identifier on the entry component.
    pub const fn port_id(&self) -> u16 {
        self.port_id
    }
}

/// Zero-copy verified view over the 5 descriptor tables in `0x0A HostBusBindings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedHostBusBindings<'a> {
    /// Verified row counts for the five descriptor tables.
    pub header: HostBusHeader,
    extern_bytes: &'a [u8],
    action_bytes: &'a [u8],
    control_wrap_bytes: &'a [u8],
    material_bytes: &'a [u8],
    entry_port_bytes: &'a [u8],
}

impl<'a> VerifiedHostBusBindings<'a> {
    /// Decodes the host data slot at a zero-based row index.
    pub fn extern_slot(&self, idx: usize) -> Option<ExternSlotDesc> {
        let off = idx.checked_mul(HOST_BUS_RECORD_LEN)?;
        let r = SafeBytes(self.extern_bytes);
        if off + HOST_BUS_RECORD_LEN > self.extern_bytes.len() {
            return None;
        }
        Some(ExternSlotDesc {
            key_hash: r.u64_le(off)?,
            type_layout_hash: r.u64_le(off + 8)?,
            slot_id: r.u32_le(off + 16)?,
            byte_size: r.u32_le(off + 20)?,
            byte_align: r.u16_le(off + 24)?,
            flags: r.u16_le(off + 26)?,
        })
    }

    /// Decodes the action signature at a zero-based row index.
    pub fn action(&self, idx: usize) -> Option<ActionDesc> {
        let off = idx.checked_mul(HOST_BUS_RECORD_LEN)?;
        let r = SafeBytes(self.action_bytes);
        if off + HOST_BUS_RECORD_LEN > self.action_bytes.len() {
            return None;
        }
        Some(ActionDesc {
            key_hash: r.u64_le(off)?,
            payload_layout_hash: r.u64_le(off + 8)?,
            action_id: r.u32_le(off + 16)?,
            payload_byte_size: r.u32_le(off + 20)?,
            flags: r.u32_le(off + 24)?,
        })
    }

    /// Decodes the controller binding at a zero-based row index.
    pub fn control_wrap(&self, idx: usize) -> Option<ControlWrapDesc> {
        let off = idx.checked_mul(HOST_BUS_RECORD_LEN)?;
        let r = SafeBytes(self.control_wrap_bytes);
        if off + HOST_BUS_RECORD_LEN > self.control_wrap_bytes.len() {
            return None;
        }
        Some(ControlWrapDesc {
            controller_tag_hash: r.u64_le(off)?,
            protocol_hash: r.u64_le(off + 8)?,
            tag_id: r.u32_le(off + 16)?,
            flags: r.u32_le(off + 20)?,
        })
    }

    /// Decodes the material layout at a zero-based row index.
    pub fn material(&self, idx: usize) -> Option<MaterialParamLayout> {
        let off = idx.checked_mul(HOST_BUS_RECORD_LEN)?;
        let r = SafeBytes(self.material_bytes);
        if off + HOST_BUS_RECORD_LEN > self.material_bytes.len() {
            return None;
        }
        Some(MaterialParamLayout {
            material_name_hash: r.u64_le(off)?,
            param_schema_hash: r.u64_le(off + 8)?,
            byte_size: r.u32_le(off + 16)?,
            flags: r.u32_le(off + 20)?,
        })
    }

    /// Decodes the entry component port at a zero-based row index.
    pub fn entry_port(&self, idx: usize) -> Option<EntryPortDesc> {
        let off = idx.checked_mul(HOST_BUS_RECORD_LEN)?;
        let r = SafeBytes(self.entry_port_bytes);
        if off + HOST_BUS_RECORD_LEN > self.entry_port_bytes.len() {
            return None;
        }
        Some(EntryPortDesc {
            comp_name_hash: r.u64_le(off)?,
            port_name_hash: r.u64_le(off + 8)?,
            type_layout_hash: r.u64_le(off + 16)?,
            port_kind: EntryPortKind::from_u8(r.u8_at(off + 24)?)?,
            flags: r.u8_at(off + 25)?,
            port_id: r.u16_le(off + 26)?,
        })
    }
}

/// Validates the `0x0A HostBusBindings` section (`32 B` header + 5 `32 B`-record tables, zero unused bytes).
pub fn verify_host_bus_bindings(sec: &[u8]) -> Result<VerifiedHostBusBindings<'_>, LoadError> {
    if sec.len() < HOST_BUS_HEADER_LEN {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let r = SafeBytes(sec);
    let extern_count = r.u32_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let action_count = r.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let control_wrap_count = r.u32_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let material_count = r.u32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let entry_port_count = r.u32_le(16).ok_or(LoadError::InvalidHeaderOrDigest)?;
    if r.u32_le(20) != Some(0) || r.u32_le(24) != Some(0) || r.u32_le(28) != Some(0) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let table_len = |count: u32| -> Result<usize, LoadError> {
        (count as usize)
            .checked_mul(HOST_BUS_RECORD_LEN)
            .ok_or(LoadError::InvalidHeaderOrDigest)
    };
    let extern_len = table_len(extern_count)?;
    let action_len = table_len(action_count)?;
    let control_wrap_len = table_len(control_wrap_count)?;
    let material_len = table_len(material_count)?;
    let entry_port_len = table_len(entry_port_count)?;

    let mut off = HOST_BUS_HEADER_LEN;
    let extern_bytes = r
        .slice(off, extern_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    off = off
        .checked_add(extern_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let action_bytes = r
        .slice(off, action_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    off = off
        .checked_add(action_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let control_wrap_bytes = r
        .slice(off, control_wrap_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    off = off
        .checked_add(control_wrap_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let material_bytes = r
        .slice(off, material_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    off = off
        .checked_add(material_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let entry_port_bytes = r
        .slice(off, entry_port_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    off = off
        .checked_add(entry_port_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if off != sec.len() {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    // 1) ExternSlotDesc
    let er = SafeBytes(extern_bytes);
    for i in 0..(extern_count as usize) {
        let base = i * HOST_BUS_RECORD_LEN;
        let byte_align = er
            .u16_le(base + 24)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = er
            .u16_le(base + 26)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let reserved = er
            .u32_le(base + 28)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let valid_flags = EXTERN_FLAG_READONLY | EXTERN_FLAG_EXPORTED_TABLE;
        if !byte_align.is_power_of_two()
            || (flags & !valid_flags) != 0
            || (flags & EXTERN_FLAG_EXPORTED_TABLE != 0
                && flags != EXTERN_FLAG_EXPORTED_TABLE | EXTERN_FLAG_READONLY)
            || reserved != 0
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    // 2) ActionDesc
    let ar = SafeBytes(action_bytes);
    for i in 0..(action_count as usize) {
        let base = i * HOST_BUS_RECORD_LEN;
        let flags = ar
            .u32_le(base + 24)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let reserved = ar
            .u32_le(base + 28)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if flags != 0 || reserved != 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    // 3) ControlWrapDesc
    let cr = SafeBytes(control_wrap_bytes);
    for i in 0..(control_wrap_count as usize) {
        let base = i * HOST_BUS_RECORD_LEN;
        let flags = cr
            .u32_le(base + 20)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if flags != 0 || cr.u32_le(base + 24) != Some(0) || cr.u32_le(base + 28) != Some(0) {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    // 4) MaterialParamLayout
    let mr = SafeBytes(material_bytes);
    for i in 0..(material_count as usize) {
        let base = i * HOST_BUS_RECORD_LEN;
        let byte_size = mr
            .u32_le(base + 16)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = mr
            .u32_le(base + 20)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if byte_size > MAX_MATERIAL_PARAM_BYTES
            || !byte_size.is_multiple_of(16)
            || flags != 0
            || mr.u32_le(base + 24) != Some(0)
            || mr.u32_le(base + 28) != Some(0)
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    // 5) EntryPortDesc
    let pr = SafeBytes(entry_port_bytes);
    for i in 0..(entry_port_count as usize) {
        let base = i * HOST_BUS_RECORD_LEN;
        let port_kind = pr
            .u8_at(base + 24)
            .and_then(EntryPortKind::from_u8)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = pr
            .u8_at(base + 25)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let reserved = pr
            .u32_le(base + 28)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if (flags & !(ENTRY_PORT_FLAG_REQUIRED | ENTRY_PORT_FLAG_INOUT)) != 0
            || (port_kind != EntryPortKind::CompParam && (flags & ENTRY_PORT_FLAG_INOUT) != 0)
            || reserved != 0
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    Ok(VerifiedHostBusBindings {
        header: HostBusHeader {
            extern_count,
            action_count,
            control_wrap_count,
            material_count,
            entry_port_count,
        },
        extern_bytes,
        action_bytes,
        control_wrap_bytes,
        material_bytes,
        entry_port_bytes,
    })
}
