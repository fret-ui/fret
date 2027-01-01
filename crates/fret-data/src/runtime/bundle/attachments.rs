//! Cold, bundle-owned indices for the three optional ADR-0029 sections.
use super::{FretBundle, INVALID};
use fret_loader::{self as rom, LoadError, SafeBytes, SectionKind as K};

#[derive(Default)]
pub(super) struct Tables {
    wires: Vec<rom::WireAttachmentRow>,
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
            tables.wires = rows(n, |i| view.attachment(i))?;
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

impl FretBundle {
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
