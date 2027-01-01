//! Cold, bundle-owned indices for the three optional ADR-0029 sections.
use super::{FretBundle, INVALID};
use fret_loader::{self as rom, LoadError, SafeBytes, SectionKind as K};

#[derive(Default)]
pub(super) struct Tables {
    wires: Vec<rom::WireAttachmentRow>,
    protocols: Vec<rom::ControllerProtocolRow>,
    roles: Vec<rom::ControllerProtocolRoleRow>,
    custom: Vec<rom::CustomWireAttachmentRow>,
    edges: Vec<rom::WireSparseEdge>,
    scopes: Vec<rom::StateScopeDesc>,
    bindings: Vec<rom::StateScopeBindingDesc>,
    contexts: Vec<rom::ThemePatchContextDesc>,
    entries: Vec<rom::ThemePatchEntryDesc>,
    wide: bool,
}

fn rows<T>(count: u32, read: impl Fn(usize) -> Option<T>) -> Result<Vec<T>, LoadError> {
    (0..count as usize)
        .map(|i| read(i).ok_or(INVALID))
        .collect()
}

impl Tables {
    pub(super) fn validate_scope_names(
        &self,
        mut is_string: impl FnMut(u32) -> bool,
    ) -> Result<(), LoadError> {
        if self
            .scopes
            .iter()
            .any(|scope| !is_string(scope.name_sym_id))
        {
            return Err(INVALID);
        }
        Ok(())
    }

    pub(super) fn theme_patches_require_hdr(&self) -> bool {
        self.entries.iter().any(|entry| {
            entry.slot_type_tag == 0
                && entry.value_kind == rom::ThemePatchValueKind::ConstScalar
                && (f32::from_bits(entry.payload[0]) > 1.0
                    || f32::from_bits(entry.payload[1]) > 1.0
                    || f32::from_bits(entry.payload[2]) > 1.0)
        })
    }

    pub(super) fn decode<'a>(
        section: impl Fn(K) -> Option<(&'a [u8], u32)>,
        header: rom::FretbHeader,
        profile: &rom::MountProfile,
    ) -> Result<Self, LoadError> {
        let limits = &profile.admission_limits;
        let mut tables = Self::default();
        if let Some((bytes, n)) = section(K::ControllerWireTable) {
            let view = rom::verify_controller_wire_table(bytes, n, header.role, limits)?;
            tables.wires = rows(view.attachment_count(), |i| view.attachment(i))?;
            tables.protocols = rows(view.protocol_count(), |i| view.protocol(i))?;
            tables.roles = rows(view.protocol_role_count(), |i| view.protocol_role(i))?;
            tables.custom = rows(view.custom_attachment_count(), |i| {
                view.custom_attachment(i)
            })?;
            tables.edges = rows(view.sparse_edge_count(), |i| view.sparse_edge(i))?;
        }
        if let Some((bytes, n)) = section(K::StateScopeTable) {
            let view = rom::verify_state_scope_table(bytes, n, header.role, limits)?;
            tables.scopes = rows(n, |i| view.scope(i))?;
            tables.bindings = rows(view.binding_count(), |i| view.binding(i))?;
        }
        if let Some((bytes, n)) = section(K::ThemePatchTable) {
            let bounds = section(K::InkAndGradient).map_or_else(Default::default, |(bytes, _)| {
                let r = SafeBytes::new(bytes);
                rom::InkPoolCounts::new(
                    r.u32_le(0).unwrap_or_default(),
                    r.u32_le(4).unwrap_or_default(),
                )
            });
            let view = rom::verify_theme_patch_table_with_ink_bounds(
                bytes,
                n,
                header.role,
                header.uses_hdr_color,
                bounds,
                limits,
            )?;
            tables.contexts = rows(n, |i| view.context(i))?;
            tables.entries = rows(view.total_entry_count(), |i| view.entry(i))?;
        }
        tables.wide |= section(K::TemplateRom)
            .and_then(|(b, _)| SafeBytes::new(b).u32_le(12))
            .is_some_and(|word| word & rom::TEMPLATE_WIDE_PSEUDO != 0)
            || section(K::SkinAndKeyframe)
                .and_then(|(b, _)| SafeBytes::new(b).u32_le(12))
                .is_some_and(|word| word & rom::SKIN_AND_KEYFRAME_WIDE_LUT_BIT != 0)
            || section(K::ModOverrides)
                .and_then(|(b, _)| SafeBytes::new(b).u32_le(4))
                .is_some_and(|word| word & rom::MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK != 0);
        Ok(tables)
    }
}

/// A custom controller endpoint resolved against its bundle's symbol pool.
/// Equality compares names and protocol revision independently of table order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CustomWireEndpoint<'a> {
    namespace: &'a str,
    controller: &'a str,
    protocol_hash: u64,
    role: &'a str,
}

impl<'a> CustomWireEndpoint<'a> {
    /// Namespace declaring the controller.
    pub fn namespace(self) -> &'a str {
        self.namespace
    }
    /// Controller name within its namespace.
    pub fn controller(self) -> &'a str {
        self.controller
    }
    /// Hash identifying the controller's protocol contract.
    pub fn protocol_hash(self) -> u64 {
        self.protocol_hash
    }
    /// Role name within the selected protocol.
    pub fn role(self) -> &'a str {
        self.role
    }
}

impl FretBundle {
    pub(crate) fn attachment_symbols(&self) -> impl Iterator<Item = u32> + '_ {
        let tables = &self.0.verified.attachments;
        tables
            .scopes
            .iter()
            .map(|scope| scope.name_sym_id)
            .chain(
                tables
                    .protocols
                    .iter()
                    .flat_map(|p| [p.namespace_sym, p.controller_sym]),
            )
            .chain(tables.roles.iter().map(|r| r.role_sym))
    }

    pub(crate) fn custom_endpoint(&self, index: u32) -> Option<CustomWireEndpoint<'_>> {
        let tables = &self.0.verified.attachments;
        let row = tables.custom.get(index as usize)?;
        self.resolve_custom_wire(rom::WireEndpoint::Custom {
            protocol_idx: row.protocol_idx,
            role_idx: row.role_idx,
        })
    }
    pub(crate) fn wire_index(&self, index: u32) -> Option<rom::WireEndpoint> {
        let row = self.0.verified.attachments.custom.get(index as usize)?;
        Some(rom::WireEndpoint::Custom {
            protocol_idx: row.protocol_idx,
            role_idx: row.role_idx,
        })
    }
    /// Resolves a custom sparse endpoint in this bundle's nominal table.
    pub fn resolve_custom_wire(
        &self,
        endpoint: rom::WireEndpoint,
    ) -> Option<CustomWireEndpoint<'_>> {
        let rom::WireEndpoint::Custom {
            protocol_idx,
            role_idx,
        } = endpoint
        else {
            return None;
        };
        let tables = &self.0.verified.attachments;
        let protocol = tables.protocols.get(usize::from(protocol_idx))?;
        if u32::from(role_idx) >= protocol.role_count {
            return None;
        }
        let role = protocol.role_start.checked_add(u32::from(role_idx))?;
        Some(CustomWireEndpoint {
            namespace: self.string(protocol.namespace_sym)?,
            controller: self.string(protocol.controller_sym)?,
            protocol_hash: protocol.protocol_hash,
            role: self.string(tables.roles.get(role as usize)?.role_sym)?,
        })
    }
    pub(crate) fn is_custom_controller(&self, name: &str) -> bool {
        name.rsplit_once("::").is_some_and(|(ns, controller)| {
            self.0.verified.attachments.protocols.iter().any(|row| {
                self.string(row.namespace_sym) == Some(ns)
                    && self.string(row.controller_sym) == Some(controller)
            })
        })
    }
    pub(crate) fn has_protocols(&self) -> bool {
        !self.0.verified.attachments.protocols.is_empty()
    }
    /// Checks nominal protocol fingerprints against a host registry before publication.
    pub fn accepts_protocols(&self, protocols: &[rom::ControllerProtocol]) -> bool {
        let t = &self.0.verified.attachments;
        t.protocols.iter().all(|row| {
            protocols.iter().any(|p| {
                self.string(row.namespace_sym) == Some(p.namespace())
                    && self.string(row.controller_sym) == Some(p.controller())
                    && row.protocol_hash == p.protocol_hash()
                    && row.role_count as usize == p.roles().len()
                    && p.roles().iter().enumerate().all(|(i, r)| {
                        t.roles
                            .get(row.role_start as usize + i)
                            .and_then(|r| self.string(r.role_sym))
                            == Some(r.name())
                    })
            })
        })
    }
    pub(crate) fn wide_pseudo(&self) -> bool {
        self.0.verified.attachments.wide
    }
    /// Direct controller endpoints in owner and record order.
    pub fn wire_attachments(&self) -> &[rom::WireAttachmentRow] {
        &self.0.verified.attachments.wires
    }
    /// Verified auxiliary controller edges.
    pub fn wire_edges(&self) -> &[rom::WireSparseEdge] {
        &self.0.verified.attachments.edges
    }
    /// Nominal state providers indexed by scope ID.
    pub fn state_scopes(&self) -> &[rom::StateScopeDesc] {
        &self.0.verified.attachments.scopes
    }
    /// Pseudo-state subscriptions declared by this image.
    pub fn state_scope_bindings(&self) -> &[rom::StateScopeBindingDesc] {
        &self.0.verified.attachments.bindings
    }
    /// Deduplicated lexical patches in context ID order.
    pub fn theme_patches(&self) -> &[rom::ThemePatchContextDesc] {
        &self.0.verified.attachments.contexts
    }
    /// Resolve a non-base static context without scanning the table.
    pub fn theme_patch(&self, id: rom::ThemeContextId) -> Option<&[rom::ThemePatchEntryDesc]> {
        let c = self.theme_patches().get(id.patch_index()?)?;
        let start = c.entry_offset as usize;
        self.0
            .verified
            .attachments
            .entries
            .get(start..start.checked_add(usize::from(c.entry_count))?)
    }
}
