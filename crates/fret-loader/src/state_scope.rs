//! Same-tree `state_scope` binary table verification (`G10`).

use crate::admission::AdmissionLimits;
use crate::container::BundleRole;
use crate::error::{LoadError, SafeBytes};
use crate::rom_abi::PseudoStateMask;

crate::fingerprint::abi_constants! { STATE_SCOPE_CONSTANTS;
    /// Byte length of the `0x10 StateScopeTable` header.
    pub const STATE_SCOPE_HEADER_LEN: usize = 16;
    /// Byte length of one `StateScopeDesc` row in `0x10 StateScopeTable`.
    pub const STATE_SCOPE_DESC_LEN: usize = 16;
    /// Byte length of one `StateScopeBindingDesc` row in `0x10 StateScopeTable`.
    pub const STATE_SCOPE_BINDING_LEN: usize = 16;

    /// Scope flag: nominal scope is visible to same-tree descendant components (`O(1)` mount cursor).
    pub const STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE: u8 = 1 << 0;
    const STATE_SCOPE_VALID_FLAGS: u8 = STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE;

    /// Forbidden binding flag: indicates a binding crossed a `@portal` boundary (always rejected!).
    pub const STATE_SCOPE_BINDING_CROSSES_PORTAL: u8 = 1 << 0;
    /// Binding flag: predicate negates the watched pseudo-state mask.
    pub const STATE_SCOPE_BINDING_NEGATED: u8 = 1 << 1;
    /// Resolve a private handle in the consumer's lexical instance.
    pub const STATE_SCOPE_BINDING_SIBLING: u8 = 1 << 2;
    const STATE_SCOPE_BINDING_ALLOWED_FLAGS: u8 = STATE_SCOPE_BINDING_NEGATED | STATE_SCOPE_BINDING_SIBLING;
}

/// Decoded 16-byte `state_scope` declaration record in `0x10 StateScopeTable`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct StateScopeDesc {
    /// Zero-based declaration index referenced by consumers.
    pub scope_id: u16,
    /// Template owner declaring this scope.
    pub owner_id: u16,
    /// Symbol table ID of the scope name.
    pub name_sym_id: u32,
    /// Preorder index of the providing node.
    pub anchor_record_index: u32,
    /// Visibility bits for same-tree consumers.
    pub flags: u8,
}

/// Decoded 16-byte `state_scope` consumer binding record in `0x10 StateScopeTable`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct StateScopeBindingDesc {
    /// Index of the provider observed by this binding.
    pub scope_id: u16,
    /// Template owner containing the consumer.
    pub owner_id: u16,
    /// Preorder index of the consuming record.
    pub consumer_record_index: u32,
    /// Provider states read by the predicate.
    pub watched_mask: PseudoStateMask,
    /// Predicate modifiers including negation. Portal crossings are forbidden.
    pub flags: u8,
}

/// Zero-copy verified view over `SectionKind::StateScopeTable` (`0x10`, App only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedStateScopeTable<'a> {
    siblings: bool,
    scope_count: u32,
    binding_count: u32,
    scope_bytes: &'a [u8],
    binding_bytes: &'a [u8],
}

impl<'a> VerifiedStateScopeTable<'a> {
    pub(crate) fn has_sibling_watches(&self) -> bool {
        self.siblings
    }
    /// Returns the number of declared providers.
    #[inline]
    pub const fn scope_count(&self) -> u32 {
        self.scope_count
    }

    /// Returns the number of consumer references.
    #[inline]
    pub const fn binding_count(&self) -> u32 {
        self.binding_count
    }

    /// Decodes the scope declaration at a zero-based row index.
    pub fn scope(&self, idx: usize) -> Option<StateScopeDesc> {
        let off = idx.checked_mul(STATE_SCOPE_DESC_LEN)?;
        let raw = SafeBytes(self.scope_bytes).slice(off, STATE_SCOPE_DESC_LEN)?;
        let r = SafeBytes(raw);
        Some(StateScopeDesc {
            scope_id: r.u16_le(0)?,
            owner_id: r.u16_le(2)?,
            name_sym_id: r.u32_le(4)?,
            anchor_record_index: r.u32_le(8)?,
            flags: r.u8_at(12)?,
        })
    }

    /// Decodes the consumer binding at a zero-based row index.
    pub fn binding(&self, idx: usize) -> Option<StateScopeBindingDesc> {
        let off = idx.checked_mul(STATE_SCOPE_BINDING_LEN)?;
        let raw = SafeBytes(self.binding_bytes).slice(off, STATE_SCOPE_BINDING_LEN)?;
        let r = SafeBytes(raw);
        let watched_mask = PseudoStateMask::from_raw(r.u32_le(8)?).ok()?;
        Some(StateScopeBindingDesc {
            scope_id: r.u16_le(0)?,
            owner_id: r.u16_le(2)?,
            consumer_record_index: r.u32_le(4)?,
            watched_mask,
            flags: r.u8_at(12)?,
        })
    }
}

/// Verifies `SectionKind::StateScopeTable` (`0x10`):
/// - Rejects `BundleRole::Mod` unconditionally (`E610`).
/// - Enforces bounded scope and binding counts against `AdmissionLimits` (`W603`).
/// - Rejects dangling `scope_id >= scope_count`, `@portal`-crossing bindings, forged
///   `PseudoStateMask` high bits, non-zero reserved fields, and duplicate/unsorted bindings.
pub fn verify_state_scope_table<'a>(
    sec: &'a [u8],
    expected_scopes: u32,
    role: BundleRole,
    limits: &AdmissionLimits,
) -> Result<VerifiedStateScopeTable<'a>, LoadError> {
    if role == BundleRole::Mod {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    if sec.len() < STATE_SCOPE_HEADER_LEN {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let r = SafeBytes(sec);
    let scope_count = r.u32_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let binding_count = r.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
    if scope_count != expected_scopes || !r.is_all_zero(8, STATE_SCOPE_HEADER_LEN) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    if scope_count > u32::from(limits.max_state_scopes)
        || binding_count > limits.max_state_scope_bindings
    {
        return Err(LoadError::QuotaExceededFailClosed);
    }

    let scope_len = (scope_count as usize)
        .checked_mul(STATE_SCOPE_DESC_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let binding_len = (binding_count as usize)
        .checked_mul(STATE_SCOPE_BINDING_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let total_len = STATE_SCOPE_HEADER_LEN
        .checked_add(scope_len)
        .and_then(|v| v.checked_add(binding_len))
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if total_len != sec.len() {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let scope_bytes = r
        .slice(STATE_SCOPE_HEADER_LEN, scope_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let binding_bytes = r
        .slice(STATE_SCOPE_HEADER_LEN + scope_len, binding_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;

    for (idx, row) in scope_bytes
        .as_chunks::<STATE_SCOPE_DESC_LEN>()
        .0
        .iter()
        .enumerate()
    {
        let rr = SafeBytes(row);
        let expected_id = u16::try_from(idx).map_err(|_| LoadError::QuotaExceededFailClosed)?;
        let scope_id = rr.u16_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = rr.u8_at(12).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if scope_id != expected_id
            || (flags & !STATE_SCOPE_VALID_FLAGS) != 0
            || !rr.is_all_zero(13, STATE_SCOPE_DESC_LEN)
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    let mut prev_key: Option<(u16, u32, u16)> = None;
    let mut siblings = false;
    for row in binding_bytes.as_chunks::<STATE_SCOPE_BINDING_LEN>().0 {
        let rr = SafeBytes(row);
        let scope_id = rr.u16_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let owner_id = rr.u16_le(2).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let consumer_record_index = rr.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let raw_mask = rr.u32_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = rr.u8_at(12).ok_or(LoadError::InvalidHeaderOrDigest)?;

        // Reject dangling scope references.
        if u32::from(scope_id) >= scope_count {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        // Cross-component bindings require `STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE` on the target scope (`P1-6`).
        let target_off = usize::from(scope_id)
            .checked_mul(STATE_SCOPE_DESC_LEN)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let target_scope = SafeBytes(
            SafeBytes(scope_bytes)
                .slice(target_off, STATE_SCOPE_DESC_LEN)
                .ok_or(LoadError::InvalidHeaderOrDigest)?,
        );
        let scope_owner = target_scope
            .u16_le(2)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let scope_flags = target_scope
            .u8_at(12)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if owner_id != scope_owner && (scope_flags & STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE) == 0 {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        if flags & STATE_SCOPE_BINDING_SIBLING != 0 {
            if owner_id != scope_owner || scope_flags != 0 {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            siblings = true;
        }
        // Reject any @portal-crossing scope binding deterministically.
        if (flags & STATE_SCOPE_BINDING_CROSSES_PORTAL) != 0 {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        if (flags & !STATE_SCOPE_BINDING_ALLOWED_FLAGS) != 0
            || !rr.is_all_zero(13, STATE_SCOPE_BINDING_LEN)
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        // Reject forged high bits in PseudoStateMask and empty watched masks.
        let mask = PseudoStateMask::from_raw(raw_mask)?;
        if mask.bits() == 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }

        let key = (owner_id, consumer_record_index, scope_id);
        if let Some(prev) = prev_key
            && key <= prev
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_key = Some(key);
    }

    Ok(VerifiedStateScopeTable {
        siblings,
        scope_count,
        binding_count,
        scope_bytes,
        binding_bytes,
    })
}
