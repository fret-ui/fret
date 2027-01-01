#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use fret_loader::*;

mod support;

use support::{build_fretb, fake_digest_parts, put};
const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;

fn fake_digest_payload(payload: &[u8]) -> [u8; 16] {
    fake_digest_parts(b"payload-digest\0\0", payload, &[])
}

fn build_fretpak_with_entry0(bundle_bytes: &[u8]) -> Vec<u8> {
    let d0 = fake_digest_payload(bundle_bytes);
    let dir_end = FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN;
    let off0 = dir_end.next_multiple_of(16);
    let total = (off0 + bundle_bytes.len()).next_multiple_of(16);
    let mut pak = Vec::with_capacity(total);
    pak.extend(FRETPAK_MAGIC);
    pak.extend(1u16.to_le_bytes());
    pak.extend([0; 2]);
    pak.extend(1u32.to_le_bytes());
    pak.extend((total as u64).to_le_bytes());
    pak.resize(32, 0);
    let mut entry = Vec::from(d0);
    entry.extend((off0 as u64).to_le_bytes());
    entry.extend((bundle_bytes.len() as u32).to_le_bytes());
    entry.resize(FRETPAK_ENTRY_LEN, 0);
    pak.extend(fake_digest_parts(DOMAIN_FRETPAK, &pak, &entry));
    pak.extend(entry);
    pak.resize(off0, 0);
    pak.extend(bundle_bytes);
    pak.resize(total, 0);
    pak
}

struct RecordSpec<'a> {
    tag: RomRecordTag,
    span: u32,
    symbol: u32,
    handle: u32,
    flags: u16,
    refs: &'a [u32],
    payload: &'a [u32],
}

fn fixture_u16(value: usize) -> u16 {
    assert!(u16::try_from(value).is_ok());
    value as u16
}
fn fixture_u32(value: usize) -> u32 {
    assert!(u32::try_from(value).is_ok());
    value as u32
}
fn append_record(bytes: &mut Vec<u8>, spec: &RecordSpec<'_>) {
    bytes.extend_from_slice(&spec.tag.to_le_bytes());
    bytes.extend_from_slice(&fixture_u16(spec.refs.len()).to_le_bytes());
    bytes.extend_from_slice(&spec.span.to_le_bytes());
    bytes.extend_from_slice(&spec.symbol.to_le_bytes());
    bytes.extend_from_slice(&spec.handle.to_le_bytes());
    bytes.extend_from_slice(&spec.flags.to_le_bytes());
    bytes.extend_from_slice(&fixture_u16(spec.payload.len()).to_le_bytes());
    for word in spec.refs.iter().chain(spec.payload) {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
}

fn rec(tag: RomRecordTag, span: u32, symbol: u32, handle: u32, flags: u16) -> RecordSpec<'static> {
    RecordSpec {
        tag,
        span,
        symbol,
        handle,
        flags,
        refs: &[],
        payload: &[],
    }
}

fn build_single_component_template_rom(
    records: &[RecordSpec<'_>],
    binding_count: usize,
) -> Vec<u8> {
    let mut bytes = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
    // Owner header: id=0, kind=AppComponent(0), reserved=0, name=0, binding_count
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&[DagOwnerKind::AppComponent as u8, 0]);
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&fixture_u32(binding_count).to_le_bytes());
    bytes.extend_from_slice(&fixture_u32(records.len()).to_le_bytes());
    for spec in records {
        append_record(&mut bytes, spec);
    }
    bytes.extend(vec![0u8; binding_count * ROM_BINDING_LEN]);
    bytes
}

struct EdgeSpec {
    owner: u16,
    source: (u8, u8),
    target: (u8, u8),
    kind: u8,
    flags: u8,
    record: u32,
}

fn build_wire_table(attachments: &[(u16, u8, u8, u32)], edges: &[EdgeSpec]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(
        WIRE_TABLE_HEADER_LEN
            + attachments.len() * WIRE_ATTACHMENT_ROW_LEN
            + edges.len() * WIRE_SPARSE_EDGE_LEN,
    );
    bytes.extend_from_slice(&fixture_u32(attachments.len()).to_le_bytes());
    bytes.extend_from_slice(&fixture_u32(edges.len()).to_le_bytes());
    bytes.extend_from_slice(&[0u8; 16]);
    for &(owner, controller, role, rec) in attachments {
        bytes.extend_from_slice(&owner.to_le_bytes());
        bytes.push(controller);
        bytes.push(role);
        bytes.extend_from_slice(&rec.to_le_bytes());
    }
    for edge in edges {
        bytes.extend_from_slice(&edge.owner.to_le_bytes());
        bytes.extend_from_slice(&[
            edge.source.0,
            edge.source.1,
            edge.target.0,
            edge.target.1,
            edge.kind,
            edge.flags,
        ]);
        bytes.extend_from_slice(&edge.record.to_le_bytes());
    }
    bytes
}

fn build_state_scope_table(
    scopes: &[(u16, u16, u32, u32, u8)],
    bindings: &[(u16, u16, u32, u32, u8)],
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(
        STATE_SCOPE_HEADER_LEN
            + scopes.len() * STATE_SCOPE_DESC_LEN
            + bindings.len() * STATE_SCOPE_BINDING_LEN,
    );
    bytes.extend_from_slice(&fixture_u32(scopes.len()).to_le_bytes());
    bytes.extend_from_slice(&fixture_u32(bindings.len()).to_le_bytes());
    bytes.extend_from_slice(&[0u8; 8]);
    for &(scope_id, owner_id, name_sym, anchor_rec, flags) in scopes {
        bytes.extend_from_slice(&scope_id.to_le_bytes());
        bytes.extend_from_slice(&owner_id.to_le_bytes());
        bytes.extend_from_slice(&name_sym.to_le_bytes());
        bytes.extend_from_slice(&anchor_rec.to_le_bytes());
        bytes.extend_from_slice(&[flags, 0, 0, 0]);
    }
    for &(scope_id, owner_id, consumer_rec, mask, flags) in bindings {
        bytes.extend_from_slice(&scope_id.to_le_bytes());
        bytes.extend_from_slice(&owner_id.to_le_bytes());
        bytes.extend_from_slice(&consumer_rec.to_le_bytes());
        bytes.extend_from_slice(&mask.to_le_bytes());
        bytes.extend_from_slice(&[flags, 0, 0, 0]);
    }
    bytes
}

struct ThemePatchContextInput<'a> {
    canonical_hash: u64,
    schema_id: u16,
    diff_mask: u8,
    flags: u8,
    context_id: u16,
    entries: &'a [(u16, u8, u8, u32, [u32; 4])],
}

fn build_theme_patch_table(contexts: &[ThemePatchContextInput<'_>]) -> Vec<u8> {
    let total_entries: usize = contexts.iter().map(|c| c.entries.len()).sum();
    let mut bytes = Vec::with_capacity(
        THEME_PATCH_HEADER_LEN
            + contexts.len() * THEME_PATCH_CONTEXT_LEN
            + total_entries * THEME_PATCH_ENTRY_LEN,
    );
    bytes.extend_from_slice(&fixture_u32(contexts.len()).to_le_bytes());
    bytes.extend_from_slice(&fixture_u32(total_entries).to_le_bytes());
    bytes.extend_from_slice(&[0u8; 8]);
    let mut offset = 0u32;
    for ctx in contexts {
        bytes.extend_from_slice(&ctx.canonical_hash.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        bytes.extend_from_slice(&fixture_u16(ctx.entries.len()).to_le_bytes());
        bytes.extend_from_slice(&ctx.schema_id.to_le_bytes());
        bytes.extend_from_slice(&[ctx.diff_mask, ctx.flags]);
        bytes.extend_from_slice(&ctx.context_id.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        offset += fixture_u32(ctx.entries.len());
    }
    for ctx in contexts {
        for &(slot, tag, kind, reserved_flags, payload) in ctx.entries {
            bytes.extend_from_slice(&slot.to_le_bytes());
            bytes.extend_from_slice(&[tag, kind]);
            bytes.extend_from_slice(&reserved_flags.to_le_bytes());
            for w in payload {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
        }
    }
    bytes
}

fn build_wide_skin_lut(
    owner: u16,
    variants: u16,
    row_count: u16,
    entry_count: u16,
    pseudo_mask_raw: u32,
) -> Vec<u8> {
    let params: Vec<u16> = if variants > 1 { vec![variants] } else { vec![] };
    build_wide_skin_lut_with_params(
        owner,
        variants,
        &params,
        row_count,
        entry_count,
        pseudo_mask_raw,
    )
}

fn build_wide_skin_lut_with_params(
    owner: u16,
    variants: u16,
    param_cases: &[u16],
    row_count: u16,
    entry_count: u16,
    pseudo_mask_raw: u32,
) -> Vec<u8> {
    let mut lut = Vec::new();
    lut.extend_from_slice(&owner.to_le_bytes());
    lut.extend_from_slice(&variants.to_le_bytes());
    lut.extend_from_slice(&fixture_u16(param_cases.len()).to_le_bytes());
    lut.extend_from_slice(&row_count.to_le_bytes());
    lut.extend_from_slice(&entry_count.to_le_bytes());
    lut.extend_from_slice(&0u16.to_le_bytes()); // flags
    lut.extend_from_slice(&pseudo_mask_raw.to_le_bytes());
    lut.extend_from_slice(&1u32.to_le_bytes()); // id
    for (idx, &cases) in param_cases.iter().enumerate() {
        lut.extend_from_slice(&fixture_u16(idx).to_le_bytes());
        lut.extend_from_slice(&TY_BOOL_ID.to_le_bytes());
        lut.extend_from_slice(&cases.to_le_bytes());
        lut.extend_from_slice(&0u16.to_le_bytes()); // reserved
    }
    for _ in 0..row_count {
        lut.extend_from_slice(&0u32.to_le_bytes()); // 0 guards
    }
    for i in 0..entry_count {
        let row_idx = i % row_count.max(1);
        lut.extend_from_slice(&row_idx.to_le_bytes());
    }
    lut
}

fn build_skin_section_with_wide_lut(wide_lut: &[u8]) -> Vec<u8> {
    let mut sec = Vec::new();
    sec.extend_from_slice(&0u32.to_le_bytes()); // owner_count
    sec.extend_from_slice(&0u32.to_le_bytes()); // track_count
    sec.extend_from_slice(&0u32.to_le_bytes()); // frame_count
    sec.extend_from_slice(&(1u32 | SKIN_AND_KEYFRAME_WIDE_LUT_BIT).to_le_bytes());
    sec.extend_from_slice(wide_lut);
    sec
}

fn verify_app_sections(
    extra: &[(SectionKind, u32, &[u8])],
    profile: &MountProfile,
) -> Result<(), LoadError> {
    let admission = [0u8; STATIC_ADMISSION_LEN];
    let bus = [0u8; HOST_BUS_HEADER_LEN];
    let empty_rom = [0u8; 16];
    let mut sections: Vec<(SectionKind, u32, &[u8])> = vec![
        (SectionKind::StaticAdmission, 1, &admission),
        (SectionKind::StringAndSymPool, 1, b"sym"),
        (SectionKind::HostBusBindings, 0, &bus),
    ];
    if !extra.iter().any(|&(k, _, _)| k == SectionKind::TemplateRom) {
        sections.push((SectionKind::TemplateRom, 0, &empty_rom));
    }
    sections.extend_from_slice(extra);
    sections.sort_unstable_by_key(|&(k, _, _)| k as u16);
    let file = build_fretb(BundleRole::App, 0, [0x11; 16], &sections, None);
    verify_fretb_envelope(
        &file,
        Some([0x11; 16]),
        profile,
        fake_digest_parts,
        |_, _| false,
    )
    .map(|_| ())
}

fn verify_mod_sections_via_fretb_and_fretpak(
    extra: &[(SectionKind, u32, &[u8])],
    profile: &MountProfile,
) -> (Result<(), LoadError>, Result<(), LoadError>) {
    let mut admission = [0u8; STATIC_ADMISSION_LEN];
    put(&mut admission, 30, &1u16.to_le_bytes());
    put(&mut admission, 36, &2u16.to_le_bytes());
    put(&mut admission, 42, &1u16.to_le_bytes());
    let empty_overrides = [0u8; 16];
    let mut sections: Vec<(SectionKind, u32, &[u8])> = vec![
        (SectionKind::StaticAdmission, 1, &admission),
        (SectionKind::StringAndSymPool, 1, b"mod"),
    ];
    if !extra
        .iter()
        .any(|&(k, _, _)| k == SectionKind::ModOverrides)
    {
        sections.push((SectionKind::ModOverrides, 0, &empty_overrides));
    }
    sections.extend_from_slice(extra);
    sections.sort_unstable_by_key(|&(k, _, _)| k as u16);

    let fretb = build_fretb(BundleRole::Mod, 0, [0x22; 16], &sections, None);
    let fretb_res = verify_fretb_envelope(
        &fretb,
        Some([0x22; 16]),
        profile,
        fake_digest_parts,
        |_, _| false,
    )
    .map(|_| ());
    let pak = build_fretpak_with_entry0(&fretb);
    let pak_res = verify_mod_fretpak_bundle(
        &pak,
        Some([0x22; 16]),
        profile,
        fake_digest_parts,
        fake_digest_payload,
        |_, _| false,
    )
    .map(|_| ());
    (fretb_res, pak_res)
}

#[test]
fn g07_wire_attachment_exhaustive_50_controller_domain_and_sparse_edges() -> Result<(), LoadError> {
    assert_eq!(core::mem::size_of::<WireAttachment>(), 2);
    assert_eq!(CANONICAL_CONTROLLER_COUNT, 50);
    assert_eq!(CONTROLLER_ROLE_COUNTS.len(), 50);
    assert_eq!(canonical_controller_role_count(0), None);
    assert_eq!(canonical_controller_role_count(1), Some(1));
    assert_eq!(canonical_controller_role_count(21), Some(18));
    assert_eq!(canonical_controller_role_count(23), Some(17));
    assert_eq!(canonical_controller_role_count(30), Some(0)); // MenuItem
    assert_eq!(canonical_controller_role_count(50), Some(2));
    assert_eq!(canonical_controller_role_count(51), None);

    let expected_present: usize = CONTROLLER_ROLE_COUNTS.iter().map(|&c| usize::from(c)).sum();
    let mut valid_present = 0usize;
    for controller_id in 0..=u8::MAX {
        for sub_role_id in 0..=u8::MAX {
            let pair = [controller_id, sub_role_id];
            let maybe_absent = WireAttachment::from_bytes(pair);
            let must_present = WireAttachment::from_present(controller_id, sub_role_id);

            if controller_id == 0 && sub_role_id == 0 {
                assert_eq!(maybe_absent, Ok(WireAttachment::ABSENT));
                assert!(maybe_absent?.is_absent());
                assert_eq!(must_present, Err(LoadError::InvalidHeaderOrDigest));
            } else if pair == [0xff, 0xff] {
                assert_eq!(maybe_absent, Ok(WireAttachment::CUSTOM));
                assert_eq!(must_present, Ok(WireAttachment::CUSTOM));
                assert!(WireAttachment::from_builtin_present(controller_id, sub_role_id).is_err());
            } else if controller_id == 0 || sub_role_id == 0 || controller_id > 50 {
                assert_eq!(maybe_absent, Err(LoadError::InvalidHeaderOrDigest));
                assert_eq!(must_present, Err(LoadError::InvalidHeaderOrDigest));
            } else {
                let cap = *CONTROLLER_ROLE_COUNTS
                    .get((controller_id - 1) as usize)
                    .ok_or(INVALID)?;
                if sub_role_id <= cap {
                    let wire = must_present?;
                    assert_eq!(maybe_absent, Ok(wire));
                    assert_eq!(WireAttachment::from_u16(wire.to_u16()), Ok(wire));
                    assert!(wire.is_present());
                    valid_present += 1;
                } else {
                    assert_eq!(maybe_absent, Err(LoadError::InvalidHeaderOrDigest));
                    assert_eq!(must_present, Err(LoadError::InvalidHeaderOrDigest));
                }
            }
        }
    }
    assert_eq!(valid_present, expected_present);

    // Valid ControllerWireTable + sparse edges (Accordion PairedRole 25:1 <-> 25:2, Button trigger 1:1)
    let valid_sec = build_wire_table(
        &[(0, 1, 1, 2), (0, 25, 1, 4), (0, 25, 2, 5)],
        &[
            EdgeSpec {
                owner: 0,
                source: (25, 1),
                target: (25, 2),
                kind: WireEdgeKind::PairedRole as u8,
                flags: WIRE_EDGE_FLAG_PROJECTED,
                record: 4,
            },
            EdgeSpec {
                owner: 0,
                source: (38, 1),
                target: (1, 1),
                kind: WireEdgeKind::DelegatedTrigger as u8,
                flags: WIRE_EDGE_FLAG_OPTIONAL,
                record: 6,
            },
        ],
    );
    let verified =
        verify_controller_wire_table(&valid_sec, 3, BundleRole::App, &AdmissionLimits::default())?;
    assert_eq!(verified.attachment_count(), 3);
    assert_eq!(verified.sparse_edge_count(), 2);
    assert_eq!(
        verified.attachment(0).ok_or(INVALID)?.wire,
        WireAttachment::from_present(1, 1)?
    );
    assert_eq!(
        verified.sparse_edge(0).ok_or(INVALID)?.kind,
        WireEdgeKind::PairedRole
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::ControllerWireTable, 3, &valid_sec)],
            &MountProfile::default()
        ),
        Ok(())
    );

    // Invalid wire pairs inside table must be rejected deterministically.
    for bad_pair in [(0, 0), (0, 1), (1, 0), (1, 2), (30, 1), (51, 1), (255, 1)] {
        let bad = build_wire_table(&[(0, bad_pair.0, bad_pair.1, 1)], &[]);
        assert_eq!(
            verify_controller_wire_table(&bad, 1, BundleRole::App, &AdmissionLimits::default()),
            Err(LoadError::InvalidHeaderOrDigest),
            "pair {bad_pair:?}"
        );
    }

    // Invalid PairedRole (different controllers or self-pair) rejected.
    let bad_cross_pair = build_wire_table(
        &[],
        &[EdgeSpec {
            owner: 0,
            source: (25, 1),
            target: (26, 1),
            kind: WireEdgeKind::PairedRole as u8,
            flags: 0,
            record: 1,
        }],
    );
    assert_eq!(
        verify_controller_wire_table(
            &bad_cross_pair,
            0,
            BundleRole::App,
            &AdmissionLimits::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let bad_self_pair = build_wire_table(
        &[],
        &[EdgeSpec {
            owner: 0,
            source: (25, 1),
            target: (25, 1),
            kind: WireEdgeKind::PairedRole as u8,
            flags: 0,
            record: 1,
        }],
    );
    assert_eq!(
        verify_controller_wire_table(
            &bad_self_pair,
            0,
            BundleRole::App,
            &AdmissionLimits::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Tightened wire limits fail closed with QuotaExceededFailClosed.
    let tight = AdmissionLimits::default().with(|l| l.max_wire_attachments = 2);
    assert_eq!(
        verify_controller_wire_table(&valid_sec, 3, BundleRole::App, &tight),
        Err(LoadError::QuotaExceededFailClosed)
    );
    let tight_edges = AdmissionLimits::default().with(|l| l.max_wire_sparse_edges = 1);
    assert_eq!(
        verify_controller_wire_table(&valid_sec, 3, BundleRole::App, &tight_edges),
        Err(LoadError::QuotaExceededFailClosed)
    );

    // RomRecordTag::WireAttach inside TemplateRom validates 2 B wire & rejects malformed pairs.
    let valid_wire_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(
                RomRecordTag::WireAttach,
                1,
                0,
                0,
                WireAttachment::from_present(26, 2)?.to_u16(),
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &valid_wire_rom)],
            &MountProfile::default()
        ),
        Ok(())
    );
    let bad_wire_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(
                RomRecordTag::WireAttach,
                1,
                0,
                0,
                u16::from_le_bytes([30, 1]), // MenuItem has 0 sub-roles
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &bad_wire_rom)],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    Ok(())
}

#[test]
fn g08_u32_pseudo_state_mask_alignment_reserved_bits_and_item_group_flag() -> Result<(), LoadError>
{
    // Bit-exact parity with crates/fret-core/src/state.rs::PseudoState.
    assert_eq!(core::mem::size_of::<PseudoStateMask>(), 4);
    assert_eq!(PseudoStateMask::HOVERED, 1 << 0);
    assert_eq!(PseudoStateMask::FOCUS_VISIBLE, 1 << 3);
    assert_eq!(PseudoStateMask::DISABLED, 1 << 4);
    assert_eq!(PseudoStateMask::FOCUS_VISIBLE_WITHIN, 1 << 15);
    assert_eq!(PseudoStateMask::STARTING, 1 << 16);
    assert_eq!(PseudoStateMask::ENDING, 1 << 17);
    assert_eq!(PseudoStateMask::RESIZING, 1 << 21);
    assert_eq!(PseudoStateMask::FIRST_ITEM, 1 << 22);
    assert_eq!(PseudoStateMask::LAST_ITEM, 1 << 23);
    assert_eq!(PseudoStateMask::VALID_BITS, 0x00FF_FFFF);
    assert_eq!(PseudoStateMask::RESERVED_BITS, 0xFF00_0000);

    // All 24 defined bits accepted; all 8 reserved high bits rejected.
    for bit in 0..24u32 {
        let mask = PseudoStateMask::from_raw(1u32 << bit)?;
        assert_eq!(
            PseudoStateMask::from_split_u16(mask.lo_u16(), mask.hi_u16()),
            Ok(mask)
        );
    }
    for bit in 24..32u32 {
        let raw = 1u32 << bit;
        assert_eq!(
            PseudoStateMask::from_raw(raw),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
        assert_eq!(
            PseudoStateMask::from_split_u16((raw & 0xFFFF) as u16, (raw >> 16) as u16),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
    }

    // OP_LOAD_PSEUDO_STATE in FlatExprDag accepts u32 FIRST_ITEM/LAST_ITEM & rejects bits 24..=31.
    struct EmptyTypes;
    impl DagTypeTable for EmptyTypes {
        fn kind(&self, _: u16) -> Option<NominalTypeKind> {
            None
        }
        fn coarse(&self, ty: u16) -> Option<u8> {
            builtin_coarse_ty(ty & !NULLABLE_TYPE_BIT)
        }
        fn slot_count(&self, _: u16) -> Option<u16> {
            None
        }
        fn child(&self, _: u16, _: u16) -> Option<u16> {
            None
        }
    }
    let encode_pseudo_op = |lo: u16, hi: u16, c: u16| -> [u8; 8] {
        let mut op = [0u8; 8];
        op[0] = OP_LOAD_PSEUDO_STATE;
        op[1] = 0; // coarse BOOL = 0, not reg, not nullable
        put(&mut op, 2, &lo.to_le_bytes());
        put(&mut op, 4, &hi.to_le_bytes());
        put(&mut op, 6, &c.to_le_bytes());
        op
    };
    let check_dag = |role, owner_kind, lo, hi, c| {
        let op = encode_pseudo_op(lo, hi, c);
        verify_single_flat_expr_dag(
            &op,
            DagVerification {
                role,
                owner_kind,
                allow_mod_hdr_headroom: false,
                expected_result_ty_id: TY_BOOL_ID,
            },
            &EmptyTypes,
            |_, _, _| None,
            |_, _, _, _| None,
        )
        .map(|_| ())
    };
    let boundary_mask =
        PseudoStateMask::from_raw(PseudoStateMask::FIRST_ITEM | PseudoStateMask::LAST_ITEM)?;
    for (role, owner) in [
        (BundleRole::App, DagOwnerKind::AppComponent),
        (BundleRole::App, DagOwnerKind::AppSkin),
        (BundleRole::Mod, DagOwnerKind::ModOverride),
        (BundleRole::Mod, DagOwnerKind::ModSkin),
    ] {
        assert_eq!(
            check_dag(
                role,
                owner,
                boundary_mask.lo_u16(),
                boundary_mask.hi_u16(),
                0
            ),
            Ok(())
        );
        assert_eq!(check_dag(role, owner, 0xFFFF, 0x00FF, 0), Ok(()));
        // Forged high bit (bit 24 = hi bit 8) rejected for both App and Mod.
        assert_eq!(
            check_dag(role, owner, 0, 1 << 8, 0),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
        assert_eq!(
            check_dag(role, owner, 1, 0, 1),
            if role == BundleRole::Mod {
                Err(LoadError::ModPolicyOrBoundsViolation)
            } else {
                Ok(())
            }
        );
    }

    // @item_group flag bit accepted on container/component nodes, rejected on text nodes.
    let item_group_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 2, 0, 0, 0),
            rec(RomRecordTag::Node, 1, 0, 0, ROM_NODE_ITEM_GROUP),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &item_group_rom)],
            &MountProfile::default()
        ),
        Ok(())
    );
    let bad_text_item_group = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 2, 0, 0, 0),
            rec(
                RomRecordTag::Node,
                1,
                0,
                0,
                ROM_NODE_TEXT | ROM_NODE_ITEM_GROUP,
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &bad_text_item_group)],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    Ok(())
}

#[test]
fn g12_concentric_parent_radius_and_inherit_transparent_sentinels() -> Result<(), LoadError> {
    // Corner radius modes: 0, 1, 2 valid; 3..=255 deterministically rejected.
    assert_eq!(
        RomCornerRadiusMode::decode_u8(0),
        Ok(RomCornerRadiusMode::Explicit)
    );
    assert_eq!(
        RomCornerRadiusMode::decode_u8(1),
        Ok(RomCornerRadiusMode::Concentric)
    );
    assert_eq!(
        RomCornerRadiusMode::decode_u8(2),
        Ok(RomCornerRadiusMode::ParentRadius)
    );
    for bad in 3..=u8::MAX {
        assert_eq!(
            RomCornerRadiusMode::decode_u8(bad),
            Err(LoadError::InvalidHeaderOrDigest)
        );
    }
    assert_eq!(
        RomCornerRadiusMode::decode_rom_word(1),
        Ok(RomCornerRadiusMode::Concentric)
    );
    assert_eq!(
        RomCornerRadiusMode::decode_rom_word(0x0001_0001),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // 20 B RomCornerRadiusSpec round-trips & rejects smuggled/NaN/negative payloads.
    for spec in [
        RomCornerRadiusSpec::Explicit([0.0, 4.0, 8.0, 12.0]),
        RomCornerRadiusSpec::Concentric,
        RomCornerRadiusSpec::ParentRadius,
    ] {
        let encoded = spec.encode()?;
        assert_eq!(RomCornerRadiusSpec::decode(&encoded), Ok(spec));
    }
    assert_eq!(
        RomCornerRadiusSpec::Explicit([f32::NAN, 0.0, 0.0, 0.0]).encode(),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    assert_eq!(
        RomCornerRadiusSpec::Explicit([-1.0, 0.0, 0.0, 0.0]).encode(),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    let mut smuggled_concentric = RomCornerRadiusSpec::Concentric.encode()?;
    put(&mut smuggled_concentric, 4, &4.0f32.to_bits().to_le_bytes());
    assert_eq!(
        RomCornerRadiusSpec::decode(&smuggled_concentric),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let mut dirty_pad = RomCornerRadiusSpec::ParentRadius.encode()?;
    dirty_pad[1] = 1;
    assert_eq!(
        RomCornerRadiusSpec::decode(&dirty_pad),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let mut bad_disc = [0u8; ROM_CORNER_RADIUS_SPEC_LEN];
    bad_disc[0] = 3;
    assert_eq!(
        RomCornerRadiusSpec::decode(&bad_disc),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Ink sentinels: Inherit = 1, Transparent = 2; 0 and 3..=255 rejected.
    assert_eq!(RomInkSentinel::decode_u8(1), Ok(RomInkSentinel::Inherit));
    assert_eq!(
        RomInkSentinel::decode_u8(2),
        Ok(RomInkSentinel::Transparent)
    );
    assert_eq!(
        RomInkSentinel::decode_u8(0),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    for bad in 3..=u8::MAX {
        assert_eq!(
            RomInkSentinel::decode_u8(bad),
            Err(LoadError::InvalidHeaderOrDigest)
        );
    }
    assert_eq!(
        RomInkSentinel::decode_rom_word(0x0100 | 1),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    let reloc = PoolRelocationBase {
        static_ink_base: 100,
        ..PoolRelocationBase::default()
    };
    assert_eq!(
        verify_and_relocate_rom_ink(InkSlotId::INHERIT, false, 8, 0, &reloc, |_, _| None),
        Ok(InkSlotId::INHERIT)
    );
    assert_eq!(
        verify_and_relocate_rom_ink(InkSlotId::TRANSPARENT, false, 8, 0, &reloc, |_, _| None),
        Ok(InkSlotId::TRANSPARENT)
    );

    // Every malformed sentinel in 0x3FFF_FF00..=0x3FFF_FFFF fails deterministically.
    for raw in INK_SENTINEL_PREFIX..=0x3FFF_FFFFu32 {
        let slot = InkSlotId(raw);
        if raw == INK_SENTINEL_INHERIT || raw == INK_SENTINEL_TRANSPARENT {
            assert!(verify_and_relocate_rom_ink(slot, false, 8, 0, &reloc, |_, _| None).is_ok());
        } else {
            assert_eq!(
                verify_and_relocate_rom_ink(slot, false, 8, 0, &reloc, |_, _| None),
                Err(LoadError::InvalidHeaderOrDigest),
                "malformed sentinel {raw:#x}"
            );
        }
    }

    // Gradient stop accepts .transparent but forbids .inherit and malformed sentinels.
    let mut grad = [0u8; GRADIENT_TEMPLATE_LEN];
    grad[1] = 2;
    put(
        &mut grad,
        16,
        &InkSlotId::from_static_rgba(0).0.to_le_bytes(),
    );
    put(&mut grad, 20, &InkSlotId::TRANSPARENT.0.to_le_bytes());
    put(&mut grad, 48, &0.0f32.to_bits().to_le_bytes());
    put(&mut grad, 52, &1.0f32.to_bits().to_le_bytes());
    assert!(
        GradientTemplateDesc::decode_verify_and_relocate(&grad, 4, &reloc, |_, _| None).is_ok()
    );

    let mut bad_grad = grad;
    put(&mut bad_grad, 20, &InkSlotId::INHERIT.0.to_le_bytes());
    assert_eq!(
        GradientTemplateDesc::decode_verify_and_relocate(&bad_grad, 4, &reloc, |_, _| None),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Relocated static RGBA index cannot collide with sentinel prefix.
    let overflow_reloc = PoolRelocationBase {
        static_ink_base: INK_SENTINEL_PREFIX - 1,
        ..PoolRelocationBase::default()
    };
    assert_eq!(
        verify_and_relocate_rom_ink(
            InkSlotId::from_static_rgba(1),
            false,
            4,
            0,
            &overflow_reloc,
            |_, _| None
        ),
        Err(LoadError::QuotaExceededFailClosed)
    );

    Ok(())
}

#[test]
fn g13_g14_theme_patch_table_pure_static_and_512_lut_budget() -> Result<(), LoadError> {
    // Pure-static deduplicated ThemePatchTable with ConstScalar, StaticUserTokenRef, and StaticInkSlot.
    let rgba_bits = [0.2f32, 0.4, 0.8, 1.0].map(f32::to_bits);
    let len_dp = [12.0f32.to_bits(), LEN_TAG_DP, 0, 0];
    let token_ref = [2u32 | (7u32 << 16), 0, 0, 0];
    let static_ink = [InkSlotId::TRANSPARENT.0, 0, 0, 0];
    let valid_patch = build_theme_patch_table(&[
        ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT | THEME_PATCH_DIFF_LAYOUT,
            flags: 0,
            context_id: 1,
            entries: &[
                (0, 0, ThemePatchValueKind::ConstScalar as u8, 0, rgba_bits),
                (1, 1, ThemePatchValueKind::ConstScalar as u8, 0, len_dp),
                (
                    2,
                    12,
                    ThemePatchValueKind::StaticUserTokenRef as u8,
                    0,
                    token_ref,
                ),
                // TextStyle at slot 2 occupies physical slots 2..=5, so next valid slot is 6 (`P1-4`).
                (
                    6,
                    0,
                    ThemePatchValueKind::StaticInkSlot as u8,
                    0,
                    static_ink,
                ),
            ],
        },
        ThemePatchContextInput {
            canonical_hash: 0x2000,
            schema_id: 3,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: THEME_PATCH_FLAG_HIGH_CONTRAST,
            context_id: 2,
            entries: &[(
                0,
                0,
                ThemePatchValueKind::StaticInkSlot as u8,
                0,
                [InkSlotId::INHERIT.0, 0, 0, 0],
            )],
        },
    ]);
    let verified = verify_theme_patch_table(
        &valid_patch,
        2,
        BundleRole::App,
        false,
        &AdmissionLimits::default(),
    )?;
    assert_eq!(verified.context_count(), 2);
    assert_eq!(verified.total_entry_count(), 5);
    assert_eq!(
        verified
            .context_by_id(ThemeContextId::new(2))
            .ok_or(INVALID)?
            .schema_id,
        3
    );
    assert!(verified.context_by_id(ThemeContextId::BASE).is_none());

    // TemplateRom referencing ThemeContextId(2) passes when 0x11 has >= 2 contexts, fails if dangling.
    let rom_with_patch = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::ThemePatch, 1, 0, 2, 0),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::TemplateRom, 1, &rom_with_patch),
                (SectionKind::ThemePatchTable, 2, &valid_patch),
            ],
            &MountProfile::default()
        ),
        Ok(())
    );
    // Omitting 0x11 makes ThemeContextId(2) dangling -> rejected!
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &rom_with_patch)],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Non-static / dynamic values in ThemePatchTable MUST be rejected deterministically.
    for bad_case in [
        // Forged dynamic value kind (3 = dynamic expr / extern / state)
        build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(0, 0, 3, 0, [0, 0, 0, 0])],
        }]),
        // Patching $view (schema_id = 0)
        build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 0,
            diff_mask: THEME_PATCH_DIFF_LAYOUT,
            flags: 0,
            context_id: 1,
            entries: &[(0, 1, ThemePatchValueKind::ConstScalar as u8, 0, len_dp)],
        }]),
        // StaticUserTokenRef reading $env (src_schema_id = 1)
        build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(
                0,
                8,
                ThemePatchValueKind::StaticUserTokenRef as u8,
                0,
                [1, 0, 0, 0],
            )],
        }]),
        // Viewport unit (vw) inside pure-static ConstScalar length
        build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_LAYOUT,
            flags: 0,
            context_id: 1,
            entries: &[(
                0,
                1,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                [10.0f32.to_bits(), LEN_TAG_VW, 0, 0],
            )],
        }]),
        // Dynamic InkSlotId (0b10) inside StaticInkSlot
        build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(
                0,
                0,
                ThemePatchValueKind::StaticInkSlot as u8,
                0,
                [InkSlotId::from_dynamic_slot(0).0, 0, 0, 0],
            )],
        }]),
        // Dynamic gradient (0b11 | bit 29) inside StaticInkSlot
        build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(
                0,
                0,
                ThemePatchValueKind::StaticInkSlot as u8,
                0,
                [InkSlotId::from_gradient(0, true).0, 0, 0, 0],
            )],
        }]),
    ] {
        assert_eq!(
            verify_theme_patch_table(
                &bad_case,
                1,
                BundleRole::App,
                false,
                &AdmissionLimits::default()
            ),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
    }

    // Duplicate canonical_hash (un-deduplicated table) rejected.
    let dup_hash = build_theme_patch_table(&[
        ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(0, 0, ThemePatchValueKind::ConstScalar as u8, 0, rgba_bits)],
        },
        ThemePatchContextInput {
            canonical_hash: 0x1000,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 2,
            entries: &[(0, 0, ThemePatchValueKind::ConstScalar as u8, 0, rgba_bits)],
        },
    ]);
    assert_eq!(
        verify_theme_patch_table(
            &dup_hash,
            2,
            BundleRole::App,
            false,
            &AdmissionLimits::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Post-specialization <= 512 LUT budget (`G13`): 512 passes, 513 fails even with inflated limits!
    let mask_3bits =
        PseudoStateMask::HOVERED | PseudoStateMask::FIRST_ITEM | PseudoStateMask::LAST_ITEM;
    let lut_512 = build_wide_skin_lut(0, 64, 16, 512, mask_3bits);
    assert!(verify_specialized_skin_lut(&lut_512, &AdmissionLimits::default()).is_ok());

    let mask_4bits = mask_3bits | PseudoStateMask::DISABLED;
    let lut_513 = build_wide_skin_lut(0, 64, 16, 513, mask_4bits);
    let inflated = AdmissionLimits::default().with(|l| {
        l.max_skin_lut_entries = 4096;
        l.max_skin_lut_variants = 256;
    });
    assert_eq!(
        verify_specialized_skin_lut(&lut_513, &inflated),
        Err(LoadError::QuotaExceededFailClosed)
    );
    let over_variants = build_wide_skin_lut(0, 65, 16, 65, 0);
    assert_eq!(
        verify_specialized_skin_lut(&over_variants, &inflated),
        Err(LoadError::QuotaExceededFailClosed)
    );

    // Envelope-level enforcement of <= 512 LUT budget and wide PseudoStateMask in 0x09 SkinAndKeyframe.
    let sec_512 = build_skin_section_with_wide_lut(&lut_512);
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::SkinAndKeyframe, 0, &sec_512)],
            &MountProfile::default()
        ),
        Ok(())
    );
    let sec_513 = build_skin_section_with_wide_lut(&lut_513);
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::SkinAndKeyframe, 0, &sec_513)],
            &MountProfile::default()
        ),
        Err(LoadError::QuotaExceededFailClosed)
    );
    let tight_profile = MountProfile::default().with(|p| {
        p.admission_limits = p.admission_limits.with(|l| l.max_skin_lut_entries = 256);
    });
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::SkinAndKeyframe, 0, &sec_512)],
            &tight_profile
        ),
        Err(LoadError::QuotaExceededFailClosed)
    );

    Ok(())
}

#[test]
fn g10_state_scope_table_and_template_dangling_and_portal_rejection() -> Result<(), LoadError> {
    let valid_scope_table = build_state_scope_table(
        &[(0, 0, 10, 1, STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE)],
        &[(
            0,
            0,
            3,
            PseudoStateMask::HOVERED | PseudoStateMask::FIRST_ITEM,
            STATE_SCOPE_BINDING_NEGATED,
        )],
    );
    let verified = verify_state_scope_table(
        &valid_scope_table,
        1,
        BundleRole::App,
        &AdmissionLimits::default(),
    )?;
    assert_eq!(verified.scope_count(), 1);
    assert_eq!(verified.binding_count(), 1);
    assert_eq!(
        verified.binding(0).ok_or(INVALID)?.watched_mask.bits(),
        PseudoStateMask::HOVERED | PseudoStateMask::FIRST_ITEM
    );

    // Dangling scope_id >= scope_count rejected.
    let dangling = build_state_scope_table(
        &[(0, 0, 10, 1, 0)],
        &[(1, 0, 3, PseudoStateMask::HOVERED, 0)],
    );
    assert_eq!(
        verify_state_scope_table(&dangling, 1, BundleRole::App, &AdmissionLimits::default()),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Portal-crossing binding rejected.
    let crossing = build_state_scope_table(
        &[(0, 0, 10, 1, 0)],
        &[(
            0,
            0,
            3,
            PseudoStateMask::HOVERED,
            STATE_SCOPE_BINDING_CROSSES_PORTAL,
        )],
    );
    assert_eq!(
        verify_state_scope_table(&crossing, 1, BundleRole::App, &AdmissionLimits::default()),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Forged PseudoStateMask high bit in StateScopeTable rejected.
    let forged_mask = build_state_scope_table(&[(0, 0, 10, 1, 0)], &[(0, 0, 3, 1u32 << 25, 0)]);
    assert_eq!(
        verify_state_scope_table(
            &forged_mask,
            1,
            BundleRole::App,
            &AdmissionLimits::default()
        ),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Same non-portal tree provider + consumer passes in TemplateRom.
    let valid_tree_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 6, 0, 0, 0),
            rec(RomRecordTag::Node, 5, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::NodeBody, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &valid_tree_rom)],
            &MountProfile::default()
        ),
        Ok(())
    );

    // Consumer inside a `@portal` subtree referencing an outer provider MUST be rejected!
    let portal_crossing_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 7, 0, 0, 0),
            rec(RomRecordTag::Node, 6, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::NodeBody, 4, 0, 0, 0),
            rec(RomRecordTag::Node, 3, 0, 0, 0),
            rec(
                RomRecordTag::DirectiveAttachment,
                1,
                0,
                0,
                ROM_DIRECTIVE_PORTAL,
            ),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &portal_crossing_rom)],
            &MountProfile::default()
        ),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Provider AND consumer both inside the SAME `@portal` subtree passes!
    let same_portal_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 6, 0, 0, 0),
            rec(RomRecordTag::Node, 5, 0, 0, 0),
            rec(
                RomRecordTag::DirectiveAttachment,
                1,
                0,
                0,
                ROM_DIRECTIVE_PORTAL,
            ),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &same_portal_rom)],
            &MountProfile::default()
        ),
        Ok(())
    );

    // Dangling sibling consumer (provider's Node already closed) rejected!
    let sibling_dangling_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 6, 0, 0, 0),
            rec(RomRecordTag::ComponentBody, 5, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &sibling_dangling_rom)],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Cross-component imported consumer requires matching 0x10 StateScopeTable entry & non-portal site.
    let imported_consumer_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(
                RomRecordTag::StateScope,
                1,
                1,
                0,
                ROM_STATE_SCOPE_IMPORTED_CONSUMER,
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::TemplateRom, 1, &imported_consumer_rom),
                (SectionKind::StateScopeTable, 1, &valid_scope_table),
            ],
            &MountProfile::default()
        ),
        Ok(())
    );
    // Missing 0x10 table -> dangling imported scope rejected!
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &imported_consumer_rom)],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    Ok(())
}

#[test]
fn g14_g17_strict_mod_isolation_across_fretb_and_fretpak() -> Result<(), LoadError> {
    let profile = MountProfile::default();

    // Baseline clean Mod passes both .fretb and .fretpak end-to-end.
    let (base_b, base_pak) = verify_mod_sections_via_fretb_and_fretpak(&[], &profile);
    assert_eq!(base_b, Ok(()));
    assert_eq!(base_pak, Ok(()));

    // 1) Mod carrying ControllerWireTable (0x0F), StateScopeTable (0x10), or ThemePatchTable (0x11) -> E610!
    let wire_sec = build_wire_table(&[(0, 1, 1, 1)], &[]);
    let scope_sec = build_state_scope_table(&[(0, 0, 1, 0, 0)], &[]);
    let patch_sec = build_theme_patch_table(&[ThemePatchContextInput {
        canonical_hash: 0x42,
        schema_id: 2,
        diff_mask: THEME_PATCH_DIFF_PAINT,
        flags: 0,
        context_id: 1,
        entries: &[(
            0,
            8,
            ThemePatchValueKind::ConstScalar as u8,
            0,
            [1, 0, 0, 0],
        )],
    }]);

    assert_eq!(
        verify_controller_wire_table(&wire_sec, 1, BundleRole::Mod, &profile.admission_limits),
        Err(LoadError::ModForbiddenBinarySection)
    );
    assert_eq!(
        verify_state_scope_table(&scope_sec, 1, BundleRole::Mod, &profile.admission_limits),
        Err(LoadError::ModForbiddenBinarySection)
    );
    assert_eq!(
        verify_theme_patch_table(
            &patch_sec,
            1,
            BundleRole::Mod,
            false,
            &profile.admission_limits
        ),
        Err(LoadError::ModForbiddenBinarySection)
    );

    for (kind, count, payload) in [
        (SectionKind::ControllerWireTable, 1u32, wire_sec.as_slice()),
        (SectionKind::StateScopeTable, 1u32, scope_sec.as_slice()),
        (SectionKind::ThemePatchTable, 1u32, patch_sec.as_slice()),
    ] {
        let (res_b, res_pak) =
            verify_mod_sections_via_fretb_and_fretpak(&[(kind, count, payload)], &profile);
        assert_eq!(
            res_b,
            Err(LoadError::ModForbiddenBinarySection),
            "{kind:?} .fretb"
        );
        assert_eq!(
            res_pak,
            Err(LoadError::ModForbiddenBinarySection),
            "{kind:?} .fretpak"
        );
    }

    // 2) Mod smuggling WireAttach, StateScope, or ThemePatch ROM records inside ModOverrides (0x0E) -> E610!
    for (tag, handle, flags) in [
        (
            RomRecordTag::WireAttach,
            0u32,
            WireAttachment::from_present(1, 1)?.to_u16(),
        ),
        (RomRecordTag::StateScope, 0u32, ROM_STATE_SCOPE_PROVIDER),
        (RomRecordTag::ThemePatch, 1u32, 0u16),
    ] {
        let mut overrides = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
        overrides.extend([0u8; 32]); // part header: 0 buckets, 0 bindings, 0 tracks
        overrides.extend_from_slice(&2u32.to_le_bytes());
        append_record(&mut overrides, &rec(RomRecordTag::ModPartBody, 2, 0, 0, 0));
        append_record(&mut overrides, &rec(tag, 1, 0, handle, flags));

        let (res_b, res_pak) = verify_mod_sections_via_fretb_and_fretpak(
            &[(SectionKind::ModOverrides, 1, &overrides)],
            &profile,
        );
        assert_eq!(
            res_b,
            Err(LoadError::ModForbiddenBinarySection),
            "ModOverrides {tag:?}"
        );
        assert_eq!(
            res_pak,
            Err(LoadError::ModForbiddenBinarySection),
            "ModOverrides pak {tag:?}"
        );

        // Same smuggling attempt inside SkinAndKeyframe (0x09) -> E610!
        let mut skin_sec = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
        skin_sec.extend_from_slice(&0u16.to_le_bytes());
        skin_sec.extend_from_slice(&[DagOwnerKind::ModSkin as u8, 0]);
        skin_sec.extend_from_slice(&0u32.to_le_bytes());
        skin_sec.extend_from_slice(&0u32.to_le_bytes());
        skin_sec.extend_from_slice(&2u32.to_le_bytes());
        append_record(&mut skin_sec, &rec(RomRecordTag::Skin, 2, 0, 0, 0));
        append_record(&mut skin_sec, &rec(tag, 1, 0, handle, flags));

        let (res_b, res_pak) = verify_mod_sections_via_fretb_and_fretpak(
            &[(SectionKind::SkinAndKeyframe, 1, &skin_sec)],
            &profile,
        );
        assert_eq!(
            res_b,
            Err(LoadError::ModForbiddenBinarySection),
            "SkinAndKeyframe {tag:?}"
        );
        assert_eq!(
            res_pak,
            Err(LoadError::ModForbiddenBinarySection),
            "SkinAndKeyframe pak {tag:?}"
        );
    }

    // 3) Mod with wide PseudoStateMask in ModOverrides: valid FIRST_ITEM/LAST_ITEM passes; forged bit 24 fails!
    let build_wide_override = |req: u32, forb: u32| -> Vec<u8> {
        let mut ov = [1u32, MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let mut part = [0u8; 32];
        put(&mut part, 20, &1u32.to_le_bytes()); // 1 bucket
        ov.extend_from_slice(&part);
        ov.extend_from_slice(&req.to_le_bytes());
        ov.extend_from_slice(&forb.to_le_bytes());
        ov.extend_from_slice(&0u32.to_le_bytes()); // dag
        ov.extend_from_slice(&1u32.to_le_bytes());
        append_record(&mut ov, &rec(RomRecordTag::ModPartBody, 1, 0, 0, 0));
        ov
    };
    let good_wide_ov = build_wide_override(PseudoStateMask::FIRST_ITEM, PseudoStateMask::DISABLED);
    let (ok_b, ok_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::ModOverrides, 1, &good_wide_ov)],
        &profile,
    );
    assert_eq!(ok_b, Ok(()));
    assert_eq!(ok_pak, Ok(()));

    let forged_wide_ov = build_wide_override(1u32 << 24, 0);
    let (bad_b, bad_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::ModOverrides, 1, &forged_wide_ov)],
        &profile,
    );
    assert_eq!(bad_b, Err(LoadError::ModPolicyOrBoundsViolation));
    assert_eq!(bad_pak, Err(LoadError::ModPolicyOrBoundsViolation));

    // 4) Mod with over-budget LUT (> 512 entries) or forged PseudoStateMask bit in SkinAndKeyframe -> rejected!
    let mod_lut_513 = build_skin_section_with_wide_lut(&build_wide_skin_lut(
        0,
        64,
        16,
        513,
        PseudoStateMask::HOVERED
            | PseudoStateMask::ACTIVE
            | PseudoStateMask::FIRST_ITEM
            | PseudoStateMask::LAST_ITEM,
    ));
    let (lut_b, lut_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::SkinAndKeyframe, 0, &mod_lut_513)],
        &profile,
    );
    assert_eq!(lut_b, Err(LoadError::QuotaExceededFailClosed));
    assert_eq!(lut_pak, Err(LoadError::QuotaExceededFailClosed));

    let mod_lut_forged_mask =
        build_skin_section_with_wide_lut(&build_wide_skin_lut(0, 1, 1, 1, 1u32 << 31));
    let (mask_b, mask_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::SkinAndKeyframe, 0, &mod_lut_forged_mask)],
        &profile,
    );
    assert_eq!(mask_b, Err(LoadError::ModPolicyOrBoundsViolation));
    assert_eq!(mask_pak, Err(LoadError::ModPolicyOrBoundsViolation));

    // 5) App bundle smuggled inside a .fretpak Mod archive -> E610!
    let app_bundle = build_fretb(
        BundleRole::App,
        0,
        [0x22; 16],
        &[
            (SectionKind::StaticAdmission, 1, &[0; STATIC_ADMISSION_LEN]),
            (SectionKind::StringAndSymPool, 1, b"app"),
            (SectionKind::HostBusBindings, 0, &[0; HOST_BUS_HEADER_LEN]),
            (SectionKind::TemplateRom, 0, &[0; 16]),
        ],
        None,
    );
    let smuggled_pak = build_fretpak_with_entry0(&app_bundle);
    assert_eq!(
        verify_mod_fretpak_bundle(
            &smuggled_pak,
            Some([0x22; 16]),
            &profile,
            fake_digest_parts,
            fake_digest_payload,
            |_, _| false,
        ),
        Err(LoadError::ModForbiddenBinarySection)
    );

    Ok(())
}

#[test]
fn admission_limits_and_mount_profile_tighten_are_strictly_monotonic() -> Result<(), LoadError> {
    let default_limits = AdmissionLimits::default();
    let limits_grid = [
        default_limits,
        default_limits.with(|l| {
            l.max_skin_lut_variants = 32;
            l.max_skin_lut_entries = 128;
            l.max_wire_attachments = 2;
            l.max_wire_sparse_edges = 1;
            l.max_state_scopes = 1;
            l.max_state_scope_bindings = 1;
            l.max_theme_patch_contexts = 1;
            l.max_theme_patch_entries = 2;
            l.max_entries_per_theme_patch = 2;
        }),
        default_limits.with(|l| {
            l.max_skin_lut_variants = 16;
            l.max_skin_lut_entries = 256;
            l.max_wire_attachments = 4;
            l.max_wire_sparse_edges = 0;
            l.max_state_scopes = 4;
            l.max_state_scope_bindings = 0;
            l.max_theme_patch_contexts = 2;
            l.max_theme_patch_entries = 1;
            l.max_entries_per_theme_patch = 1;
        }),
        default_limits.with(|l| {
            // Attempting to loosen past ABI hard ceilings must clamp to 64 / 512.
            l.max_skin_lut_variants = u16::MAX;
            l.max_skin_lut_entries = u16::MAX;
        }),
    ];

    let mask = PseudoStateMask::from_raw(
        PseudoStateMask::HOVERED | PseudoStateMask::ACTIVE | PseudoStateMask::FIRST_ITEM,
    )?;
    let wire_sec = build_wire_table(
        &[(0, 1, 1, 1), (0, 2, 1, 2), (0, 3, 1, 3)],
        &[EdgeSpec {
            owner: 0,
            source: (25, 1),
            target: (25, 2),
            kind: WireEdgeKind::PairedRole as u8,
            flags: 0,
            record: 1,
        }],
    );
    let scope_sec = build_state_scope_table(
        &[(0, 0, 1, 0, 0), (1, 0, 2, 1, 0)],
        &[(0, 0, 2, PseudoStateMask::HOVERED, 0)],
    );
    let patch_sec = build_theme_patch_table(&[
        ThemePatchContextInput {
            canonical_hash: 1,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[
                (
                    0,
                    8,
                    ThemePatchValueKind::ConstScalar as u8,
                    0,
                    [1, 0, 0, 0],
                ),
                (
                    1,
                    8,
                    ThemePatchValueKind::ConstScalar as u8,
                    0,
                    [0, 0, 0, 0],
                ),
            ],
        },
        ThemePatchContextInput {
            canonical_hash: 2,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 2,
            entries: &[(
                0,
                8,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                [1, 0, 0, 0],
            )],
        },
    ]);

    for &a in &limits_grid {
        for &b in &limits_grid {
            let tight = a.tighten(&b);
            assert_eq!(tight, b.tighten(&a));
            assert_eq!(tight.tighten(&tight), tight);
            assert!(tight.max_skin_lut_variants <= MAX_SKIN_LUT_VARIANTS);
            assert!(tight.max_skin_lut_entries <= MAX_SKIN_LUT_ENTRIES);

            for &(v, e) in &[(16, 64), (32, 128), (32, 256), (64, 512), (64, 513)] {
                let ra = check_skin_lut_budget(v, e, mask, &a);
                let rb = check_skin_lut_budget(v, e, mask, &b);
                let rt = check_skin_lut_budget(v, e, mask, &tight);
                if rt.is_ok() {
                    assert!(ra.is_ok() && rb.is_ok());
                }
            }

            if verify_controller_wire_table(&wire_sec, 3, BundleRole::App, &tight).is_ok() {
                assert!(verify_controller_wire_table(&wire_sec, 3, BundleRole::App, &a).is_ok());
                assert!(verify_controller_wire_table(&wire_sec, 3, BundleRole::App, &b).is_ok());
            }
            if verify_state_scope_table(&scope_sec, 2, BundleRole::App, &tight).is_ok() {
                assert!(verify_state_scope_table(&scope_sec, 2, BundleRole::App, &a).is_ok());
                assert!(verify_state_scope_table(&scope_sec, 2, BundleRole::App, &b).is_ok());
            }
            if verify_theme_patch_table(&patch_sec, 2, BundleRole::App, false, &tight).is_ok() {
                assert!(
                    verify_theme_patch_table(&patch_sec, 2, BundleRole::App, false, &a).is_ok()
                );
                assert!(
                    verify_theme_patch_table(&patch_sec, 2, BundleRole::App, false, &b).is_ok()
                );
            }
        }
    }

    // MountProfile::tighten fails closed on NaN blur and tightens all policy booleans & budgets.
    let loose = MountProfile::default().with(|p| {
        p.allow_mod_hdr_headroom = true;
        p.require_ed25519_signature = false;
        p.max_mod_blur_radius_dp = 48.0;
        p.min_mod_cue_interval_ms = 50;
    });
    let strict = MountProfile::default().with(|p| {
        p.allow_mod_hdr_headroom = false;
        p.require_ed25519_signature = true;
        p.max_mod_blur_radius_dp = 16.0;
        p.min_mod_cue_interval_ms = 120;
        p.admission_limits = p.admission_limits.with(|l| l.max_skin_lut_entries = 64);
    });
    let merged = loose.tighten(&strict);
    assert!(!merged.allow_mod_hdr_headroom);
    assert!(merged.require_ed25519_signature);
    assert_eq!(merged.max_mod_blur_radius_dp, 16.0);
    assert_eq!(merged.min_mod_cue_interval_ms, 120);
    assert_eq!(merged.admission_limits.max_skin_lut_entries, 64);

    let nan_blur = loose.with(|p| p.max_mod_blur_radius_dp = f32::NAN);
    assert_eq!(loose.tighten(&nan_blur).max_mod_blur_radius_dp, -1.0);

    Ok(())
}

fn build_ink_and_gradient_section(inks: u32, grads: u32, images: u32) -> Vec<u8> {
    let mut sec = Vec::with_capacity(
        16 + (inks as usize) * 16
            + (grads as usize) * GRADIENT_TEMPLATE_LEN
            + (images as usize) * BG_IMAGE_TEMPLATE_LEN,
    );
    sec.extend_from_slice(&inks.to_le_bytes());
    sec.extend_from_slice(&grads.to_le_bytes());
    sec.extend_from_slice(&images.to_le_bytes());
    sec.extend_from_slice(&0u32.to_le_bytes());
    sec.resize(
        16 + (inks as usize) * 16
            + (grads as usize) * GRADIENT_TEMPLATE_LEN
            + (images as usize) * BG_IMAGE_TEMPLATE_LEN,
        0,
    );
    sec
}

#[test]
fn audit_p0_1_p1_1_block_node_item_group_portal_and_template_tags_in_mod_and_app_skin()
-> Result<(), LoadError> {
    let profile = MountProfile::default();

    // P0-1: Mods MUST reject Node (plain and ROM_NODE_ITEM_GROUP) and portal directives in both
    // ModOverrides (0x0E) and SkinAndKeyframe (0x09) across both .fretb and .fretpak.
    let mod_cases = [
        rec(RomRecordTag::Node, 1, 0, 0, 0),
        rec(RomRecordTag::Node, 1, 0, 0, ROM_NODE_ITEM_GROUP),
        rec(RomRecordTag::Directive, 1, 0, 0, ROM_DIRECTIVE_PORTAL),
        rec(
            RomRecordTag::DirectiveAttachment,
            1,
            0,
            0,
            ROM_DIRECTIVE_PORTAL,
        ),
    ];

    for bad_rec in &mod_cases {
        let mut overrides = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
        overrides.extend([0u8; 32]);
        overrides.extend_from_slice(&2u32.to_le_bytes());
        append_record(&mut overrides, &rec(RomRecordTag::ModPartBody, 2, 0, 0, 0));
        append_record(&mut overrides, bad_rec);
        let (res_b, res_pak) = verify_mod_sections_via_fretb_and_fretpak(
            &[(SectionKind::ModOverrides, 1, &overrides)],
            &profile,
        );
        assert_eq!(res_b, Err(LoadError::ModForbiddenBinarySection));
        assert_eq!(res_pak, Err(LoadError::ModForbiddenBinarySection));

        let mut mod_skin = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
        mod_skin.extend_from_slice(&0u16.to_le_bytes());
        mod_skin.extend_from_slice(&[DagOwnerKind::ModSkin as u8, 0]);
        mod_skin.extend_from_slice(&0u32.to_le_bytes());
        mod_skin.extend_from_slice(&0u32.to_le_bytes());
        mod_skin.extend_from_slice(&2u32.to_le_bytes());
        append_record(&mut mod_skin, &rec(RomRecordTag::Skin, 2, 0, 0, 0));
        append_record(&mut mod_skin, bad_rec);
        let (res_b, res_pak) = verify_mod_sections_via_fretb_and_fretpak(
            &[(SectionKind::SkinAndKeyframe, 1, &mod_skin)],
            &profile,
        );
        assert_eq!(res_b, Err(LoadError::ModForbiddenBinarySection));
        assert_eq!(res_pak, Err(LoadError::ModForbiddenBinarySection));
    }

    // P1-1: AppSkin (0x09 SkinAndKeyframe) MUST reject Node, WireAttach, StateScope, ThemePatch,
    // and portal directives.
    let app_skin_bad = [
        rec(RomRecordTag::Node, 1, 0, 0, 0),
        rec(
            RomRecordTag::WireAttach,
            1,
            0,
            0,
            WireAttachment::from_present(1, 1)?.to_u16(),
        ),
        rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
        rec(RomRecordTag::ThemePatch, 1, 0, 1, 0),
        rec(
            RomRecordTag::DirectiveAttachment,
            1,
            0,
            0,
            ROM_DIRECTIVE_PORTAL,
        ),
    ];
    for bad_rec in &app_skin_bad {
        let mut app_skin = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
        app_skin.extend_from_slice(&0u16.to_le_bytes());
        app_skin.extend_from_slice(&[DagOwnerKind::AppSkin as u8, 0]);
        app_skin.extend_from_slice(&0u32.to_le_bytes());
        app_skin.extend_from_slice(&0u32.to_le_bytes());
        app_skin.extend_from_slice(&2u32.to_le_bytes());
        append_record(&mut app_skin, &rec(RomRecordTag::Skin, 2, 0, 0, 0));
        append_record(&mut app_skin, bad_rec);
        assert_eq!(
            verify_app_sections(&[(SectionKind::SkinAndKeyframe, 1, &app_skin)], &profile),
            Err(LoadError::InvalidHeaderOrDigest),
            "AppSkin must reject {:?}",
            bad_rec.tag
        );
    }

    Ok(())
}

#[test]
fn audit_p0_2_portal_ordering_and_branch_isolated_state_scope_barriers() {
    let profile = MountProfile::default();

    // Valid: `@portal` inside `Actuals` preceding `StateScope(PROVIDER)` on the same Node.
    let valid_actuals_portal = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 7, 0, 0, 0),
            rec(RomRecordTag::Node, 6, 0, 0, 0),
            rec(RomRecordTag::Actuals, 2, 0, 0, 0),
            rec(
                RomRecordTag::DirectiveAttachment,
                1,
                0,
                0,
                ROM_DIRECTIVE_PORTAL,
            ),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &valid_actuals_portal)],
            &profile
        ),
        Ok(())
    );

    // Counterexample 1: late `@portal` directive AFTER StateScope on same Node frame -> rejected!
    let late_portal_after_scope = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 5, 0, 0, 0),
            rec(RomRecordTag::Node, 4, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(
                RomRecordTag::DirectiveAttachment,
                1,
                0,
                0,
                ROM_DIRECTIVE_PORTAL,
            ),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &late_portal_after_scope)],
            &profile
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Counterexample 2: late `@portal` directive AFTER NodeBody -> rejected!
    let late_portal_after_body = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 6, 0, 0, 0),
            rec(RomRecordTag::Node, 5, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::NodeBody, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
            rec(
                RomRecordTag::DirectiveAttachment,
                1,
                0,
                0,
                ROM_DIRECTIVE_PORTAL,
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &late_portal_after_body)],
            &profile
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Counterexample 3: `@portal` directive nested inside NodeBody trying to flip ancestor Node -> rejected!
    let portal_inside_body = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 4, 0, 0, 0),
            rec(RomRecordTag::Node, 3, 0, 0, 0),
            rec(RomRecordTag::NodeBody, 2, 0, 0, 0),
            rec(
                RomRecordTag::DirectiveAttachment,
                1,
                0,
                0,
                ROM_DIRECTIVE_PORTAL,
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &portal_inside_body)],
            &profile
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Counterexample 4: `StateScope(PROVIDER)` at `node_sp == 0` (directly under Component) -> rejected!
    let root_provider = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(&[(SectionKind::TemplateRom, 1, &root_provider)], &profile),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Counterexample 5: Cross-branch `IfNode` -> `ElseNode` leak via `StateScope(PROVIDER)` inside `IfNode` -> rejected!
    let if_else_leak = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 7, 0, 0, 0),
            rec(RomRecordTag::Node, 6, 0, 0, 0),
            rec(RomRecordTag::NodeBody, 5, 0, 0, 0),
            rec(RomRecordTag::IfNode, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::ElseNode, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_CONSUMER),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(&[(SectionKind::TemplateRom, 1, &if_else_leak)], &profile),
        Err(LoadError::InvalidHeaderOrDigest)
    );
}

#[test]
fn audit_p0_3_mount_profile_tighten_strictly_monotonic_for_zero_blur_mods() {
    let base = MountProfile::default();
    let already = StaticAdmissionSummary::default();
    let zero_blur_mod = StaticAdmissionSummary {
        max_blur_radius_dp: 0.0,
        has_target_range: true,
        target_min_semver: [1, 0, 0],
        target_max_excl_semver: [2, 0, 0],
        ..StaticAdmissionSummary::default()
    };
    assert!(
        check_mod_admission_and_semver([1, 0, 0], &already, &zero_blur_mod, &zero_blur_mod, &base)
            .is_ok()
    );

    for bad_blur in [f32::NAN, -1.0, f32::INFINITY, f32::NEG_INFINITY] {
        let poisoned = base.with(|p| p.max_mod_blur_radius_dp = bad_blur);
        assert_eq!(
            check_mod_admission_and_semver(
                [1, 0, 0],
                &already,
                &zero_blur_mod,
                &zero_blur_mod,
                &poisoned
            ),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
        let ab = base.tighten(&poisoned);
        let ba = poisoned.tighten(&base);
        assert_eq!(ab, ba);
        assert_eq!(ab.tighten(&ab), ab);
        assert_eq!(ab.max_mod_blur_radius_dp, -1.0);
        // Tightened profile MUST still reject the 0.0-blur Mod!
        assert_eq!(
            check_mod_admission_and_semver(
                [1, 0, 0],
                &already,
                &zero_blur_mod,
                &zero_blur_mod,
                &ab
            ),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
    }
}

#[test]
fn audit_p1_2_p1_3_leaf_framing_wire_cross_section_and_sparse_edge_sort_order()
-> Result<(), LoadError> {
    let profile = MountProfile::default();
    let wire_u16 = WireAttachment::from_present(25, 1)?.to_u16();

    // P1-2: Non-leaf spans (`span == 2`) on WireAttach, StateScope, ThemePatch MUST fail.
    for (tag, handle, flags) in [
        (RomRecordTag::WireAttach, 0u32, wire_u16),
        (RomRecordTag::StateScope, 0u32, ROM_STATE_SCOPE_PROVIDER),
        (RomRecordTag::ThemePatch, 1u32, 0u16),
    ] {
        let non_leaf = build_single_component_template_rom(
            &[
                rec(RomRecordTag::Component, 4, 0, 0, 0),
                rec(RomRecordTag::Node, 3, 0, 0, 0),
                rec(tag, 2, 0, handle, flags),
                rec(RomRecordTag::Arg, 1, 0, 0, 0),
            ],
            0,
        );
        assert_eq!(
            verify_app_sections(&[(SectionKind::TemplateRom, 1, &non_leaf)], &profile),
            Err(LoadError::InvalidHeaderOrDigest),
            "non-leaf {tag:?}"
        );
    }

    // P1-2: Non-zero symbol on WireAttach/ThemePatch and non-zero handle on WireAttach fail.
    for bad_spec in [
        rec(RomRecordTag::WireAttach, 1, 7, 0, wire_u16),
        rec(RomRecordTag::WireAttach, 1, 0, 9, wire_u16),
        rec(RomRecordTag::ThemePatch, 1, 5, 1, 0),
    ] {
        let rom = build_single_component_template_rom(
            &[
                rec(RomRecordTag::Component, 3, 0, 0, 0),
                rec(RomRecordTag::Node, 2, 0, 0, 0),
                bad_spec,
            ],
            0,
        );
        assert_eq!(
            verify_app_sections(&[(SectionKind::TemplateRom, 1, &rom)], &profile),
            Err(LoadError::InvalidHeaderOrDigest)
        );
    }

    // P1-2: WireAttach sparse edge payload cross-checked against 0x0F + attachment count consistency.
    let wire_edge_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            RecordSpec {
                tag: RomRecordTag::WireAttach,
                span: 1,
                symbol: 0,
                handle: 0,
                flags: wire_u16,
                refs: &[],
                payload: &[0],
            },
        ],
        0,
    );
    // Missing 0x0F -> fails!
    assert_eq!(
        verify_app_sections(&[(SectionKind::TemplateRom, 1, &wire_edge_rom)], &profile),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    // Matching 0x0F (1 attachment + 1 sparse edge) -> passes!
    let matching_wire_sec = build_wire_table(
        &[(0, 25, 1, 2)],
        &[EdgeSpec {
            owner: 0,
            source: (25, 1),
            target: (25, 2),
            kind: WireEdgeKind::PairedRole as u8,
            flags: 0,
            record: 2,
        }],
    );
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::TemplateRom, 1, &wire_edge_rom),
                (SectionKind::ControllerWireTable, 1, &matching_wire_sec),
            ],
            &profile
        ),
        Ok(())
    );
    // Out-of-bounds sparse edge index (payload [1] with only 1 sparse edge) -> fails!
    let oob_edge_rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            RecordSpec {
                tag: RomRecordTag::WireAttach,
                span: 1,
                symbol: 0,
                handle: 0,
                flags: wire_u16,
                refs: &[],
                payload: &[1],
            },
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::TemplateRom, 1, &oob_edge_rom),
                (SectionKind::ControllerWireTable, 1, &matching_wire_sec),
            ],
            &profile
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    // Mismatched attachment count (TemplateRom has 1 WireAttach, 0x0F has 2 attachments) -> fails!
    let mismatched_wire_sec = build_wire_table(
        &[(0, 25, 1, 2), (0, 25, 2, 3)],
        &[EdgeSpec {
            owner: 0,
            source: (25, 1),
            target: (25, 2),
            kind: WireEdgeKind::PairedRole as u8,
            flags: 0,
            record: 2,
        }],
    );
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::TemplateRom, 1, &wire_edge_rom),
                (SectionKind::ControllerWireTable, 2, &mismatched_wire_sec),
            ],
            &profile
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // P1-3: Sparse edge sort order uses `(controller_id, sub_role_id)` (`WireAttachment`'s `Ord`),
    // NOT little-endian `u16` where `(2, 2) = 0x0202 > (3, 1) = 0x0103`.
    let sorted_edges = build_wire_table(
        &[],
        &[
            EdgeSpec {
                owner: 0,
                source: (2, 2),
                target: (1, 1),
                kind: WireEdgeKind::KitMultiRole as u8,
                flags: 0,
                record: 1,
            },
            EdgeSpec {
                owner: 0,
                source: (3, 1),
                target: (1, 1),
                kind: WireEdgeKind::KitMultiRole as u8,
                flags: 0,
                record: 1,
            },
        ],
    );
    assert!(
        verify_controller_wire_table(
            &sorted_edges,
            0,
            BundleRole::App,
            &AdmissionLimits::default()
        )
        .is_ok()
    );
    let reversed_edges = build_wire_table(
        &[],
        &[
            EdgeSpec {
                owner: 0,
                source: (3, 1),
                target: (1, 1),
                kind: WireEdgeKind::KitMultiRole as u8,
                flags: 0,
                record: 1,
            },
            EdgeSpec {
                owner: 0,
                source: (2, 2),
                target: (1, 1),
                kind: WireEdgeKind::KitMultiRole as u8,
                flags: 0,
                record: 1,
            },
        ],
    );
    assert_eq!(
        verify_controller_wire_table(
            &reversed_edges,
            0,
            BundleRole::App,
            &AdmissionLimits::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    Ok(())
}

#[test]
fn audit_p1_4_p1_5_theme_patch_text_style_stride_ink_bounds_and_scalar_domains() {
    let limits = AdmissionLimits::default();
    let token_ref = [2u32, 0, 0, 0];

    // P1-4: TextStyle (tag 12) at slot 2 occupies slots 2..=5; interior slots 3, 4, 5 MUST fail.
    for colliding_slot in [3u16, 4, 5] {
        let overlap = build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 1,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_METRICS,
            flags: 0,
            context_id: 1,
            entries: &[
                (
                    2,
                    12,
                    ThemePatchValueKind::StaticUserTokenRef as u8,
                    0,
                    token_ref,
                ),
                (
                    colliding_slot,
                    8,
                    ThemePatchValueKind::ConstScalar as u8,
                    0,
                    [1, 0, 0, 0],
                ),
            ],
        }]);
        assert_eq!(
            verify_theme_patch_table(&overlap, 1, BundleRole::App, false, &limits),
            Err(LoadError::InvalidHeaderOrDigest),
            "slot {colliding_slot} overlaps TextStyle at slot 2"
        );
    }

    // P1-4: TextStyle overflow past u16::MAX (`65533 + 4`, `65534 + 4`) rejected; `65532 + 4` ok.
    for bad_slot in [65533u16, 65534, 65535] {
        let overflow = build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 1,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_METRICS,
            flags: 0,
            context_id: 1,
            entries: &[(
                bad_slot,
                12,
                ThemePatchValueKind::StaticUserTokenRef as u8,
                0,
                token_ref,
            )],
        }]);
        assert_eq!(
            verify_theme_patch_table(&overflow, 1, BundleRole::App, false, &limits),
            Err(LoadError::InvalidHeaderOrDigest)
        );
    }
    let exact_end = build_theme_patch_table(&[ThemePatchContextInput {
        canonical_hash: 1,
        schema_id: 2,
        diff_mask: THEME_PATCH_DIFF_METRICS,
        flags: 0,
        context_id: 1,
        entries: &[(
            65532,
            12,
            ThemePatchValueKind::StaticUserTokenRef as u8,
            0,
            token_ref,
        )],
    }]);
    assert!(verify_theme_patch_table(&exact_end, 1, BundleRole::App, false, &limits).is_ok());

    // P1-5: StaticInkSlot referencing static RGBA / static gradient requires 0x07 InkAndGradient bounds!
    let rgba_ref_patch = build_theme_patch_table(&[ThemePatchContextInput {
        canonical_hash: 1,
        schema_id: 2,
        diff_mask: THEME_PATCH_DIFF_PAINT,
        flags: 0,
        context_id: 1,
        entries: &[(
            0,
            0,
            ThemePatchValueKind::StaticInkSlot as u8,
            0,
            [InkSlotId::from_static_rgba(1).0, 0, 0, 0],
        )],
    }]);
    // Missing 0x07 -> rejected!
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::ThemePatchTable, 1, &rgba_ref_patch)],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    // 0x07 with only 1 ink (index 1 out of range) -> rejected!
    let ink_1 = build_ink_and_gradient_section(1, 0, 0);
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::InkAndGradient, 1, &ink_1),
                (SectionKind::ThemePatchTable, 1, &rgba_ref_patch),
            ],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    // 0x07 with 2 inks -> accepted!
    let ink_2 = build_ink_and_gradient_section(2, 1, 0);
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::InkAndGradient, 3, &ink_2),
                (SectionKind::ThemePatchTable, 1, &rgba_ref_patch),
            ],
            &MountProfile::default()
        ),
        Ok(())
    );
    // Static gradient index 1 when 0x07 has only 1 gradient -> rejected!
    let grad_oob_patch = build_theme_patch_table(&[ThemePatchContextInput {
        canonical_hash: 1,
        schema_id: 2,
        diff_mask: THEME_PATCH_DIFF_PAINT,
        flags: 0,
        context_id: 1,
        entries: &[(
            0,
            0,
            ThemePatchValueKind::StaticInkSlot as u8,
            0,
            [InkSlotId::from_gradient(1, false).0, 0, 0, 0],
        )],
    }]);
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::InkAndGradient, 3, &ink_2),
                (SectionKind::ThemePatchTable, 1, &grad_oob_patch),
            ],
            &MountProfile::default()
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // P1-5: Split Int (64-bit) from String/Asset/DiscreteEnum (payload[1] == 0).
    let int_64 = build_theme_patch_table(&[ThemePatchContextInput {
        canonical_hash: 1,
        schema_id: 2,
        diff_mask: THEME_PATCH_DIFF_PAINT,
        flags: 0,
        context_id: 1,
        entries: &[(
            0,
            3,
            ThemePatchValueKind::ConstScalar as u8,
            0,
            [0xFFFF_FFFF, 0xFFFF_FFFF, 0, 0], // -1i64
        )],
    }]);
    assert!(verify_theme_patch_table(&int_64, 1, BundleRole::App, false, &limits).is_ok());

    for tag in [9u8, 10, 11] {
        let dirty_hi = build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 1,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(
                0,
                tag,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                [1, 1, 0, 0],
            )],
        }]);
        assert_eq!(
            verify_theme_patch_table(&dirty_hi, 1, BundleRole::App, false, &limits),
            Err(LoadError::InvalidHeaderOrDigest),
            "tag {tag} must reject non-zero payload[1]"
        );
    }

    // P1-5: Scalar domain bounds (Ratio in [0, 1], RatioScale > 0, Duration >= 0).
    let enc_f64 = |v: f64| -> [u32; 4] {
        let bits = v.to_bits();
        [bits as u32, (bits >> 32) as u32, 0, 0]
    };
    for (tag, bad_val) in [(4u8, -0.01f64), (4, 1.01), (5, 0.0), (5, -1.0), (7, -0.5)] {
        let bad_scalar = build_theme_patch_table(&[ThemePatchContextInput {
            canonical_hash: 1,
            schema_id: 2,
            diff_mask: THEME_PATCH_DIFF_PAINT,
            flags: 0,
            context_id: 1,
            entries: &[(
                0,
                tag,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                enc_f64(bad_val),
            )],
        }]);
        assert_eq!(
            verify_theme_patch_table(&bad_scalar, 1, BundleRole::App, false, &limits),
            Err(LoadError::ModPolicyOrBoundsViolation),
            "tag {tag} value {bad_val}"
        );
    }
    let valid_domains = build_theme_patch_table(&[ThemePatchContextInput {
        canonical_hash: 1,
        schema_id: 2,
        diff_mask: THEME_PATCH_DIFF_PAINT,
        flags: 0,
        context_id: 1,
        entries: &[
            (
                0,
                4,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                enc_f64(0.5),
            ),
            (
                1,
                5,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                enc_f64(1.4),
            ),
            (
                2,
                7,
                ThemePatchValueKind::ConstScalar as u8,
                0,
                enc_f64(0.0),
            ),
        ],
    }]);
    assert!(verify_theme_patch_table(&valid_domains, 1, BundleRole::App, false, &limits).is_ok());
}

#[test]
fn audit_p1_6_p2_1_p2_2_p2_3_exported_scope_early_app_reject_lut_product_and_caps()
-> Result<(), LoadError> {
    let profile = MountProfile::default();

    // P1-6: Cross-component binding in 0x10 targeting a private (non-exported) scope -> rejected!
    let private_cross = build_state_scope_table(
        &[(0, 0, 10, 1, 0)],                       // flags = 0 (private!)
        &[(0, 1, 3, PseudoStateMask::HOVERED, 0)], // owner_id = 1 != scope.owner_id (0)
    );
    assert_eq!(
        verify_state_scope_table(
            &private_cross,
            1,
            BundleRole::App,
            &AdmissionLimits::default()
        ),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    // Same-owner binding to a private scope is still valid.
    let private_same_owner = build_state_scope_table(
        &[(0, 0, 10, 1, 0)],
        &[(0, 0, 3, PseudoStateMask::HOVERED, 0)],
    );
    assert!(
        verify_state_scope_table(
            &private_same_owner,
            1,
            BundleRole::App,
            &AdmissionLimits::default()
        )
        .is_ok()
    );

    // P1-6: Imported consumer in TemplateRom referencing private scope 0 alongside exported scope 1 -> rejected!
    let mixed_scopes = build_state_scope_table(
        &[
            (0, 0, 10, 1, 0),                                     // private!
            (1, 0, 11, 2, STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE), // exported
        ],
        &[],
    );
    let imports_private_and_exported = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 4, 0, 0, 0),
            rec(RomRecordTag::Node, 3, 0, 0, 0),
            rec(
                RomRecordTag::StateScope,
                1,
                10,
                0, // private scope 0!
                ROM_STATE_SCOPE_IMPORTED_CONSUMER,
            ),
            rec(
                RomRecordTag::StateScope,
                1,
                11,
                1, // exported scope 1
                ROM_STATE_SCOPE_IMPORTED_CONSUMER,
            ),
        ],
        0,
    );
    assert_eq!(
        verify_app_sections(
            &[
                (SectionKind::TemplateRom, 1, &imports_private_and_exported),
                (SectionKind::StateScopeTable, 2, &mixed_scopes),
            ],
            &profile
        ),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // P2-1: Corrupt/truncated App-role .fretb smuggled in .fretpak entry 0 fails early with E610!
    let mut corrupt_app = [0u8; 16];
    put(&mut corrupt_app, 0, &FRETB_MAGIC);
    corrupt_app[8] = BundleRole::App as u8;
    let corrupt_app_pak = build_fretpak_with_entry0(&corrupt_app);
    assert_eq!(
        verify_mod_fretpak_bundle(
            &corrupt_app_pak,
            None,
            &profile,
            fake_digest_parts,
            fake_digest_payload,
            |_, _| false,
        ),
        Err(LoadError::ModForbiddenBinarySection)
    );

    // P2-2: SkinLut rejects cases == 0 and param cases product != variants.
    let bad_zero_cases = build_wide_skin_lut_with_params(0, 2, &[0], 1, 2, 0);
    assert_eq!(
        verify_specialized_skin_lut(&bad_zero_cases, &AdmissionLimits::default()),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let bad_product = build_wide_skin_lut_with_params(0, 4, &[2], 1, 4, 0);
    assert_eq!(
        verify_specialized_skin_lut(&bad_product, &AdmissionLimits::default()),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // P2-2: Empty wide flags rejected in both 0x09 SkinAndKeyframe and 0x0E ModOverrides.
    let empty_wide_skin = [0u32, 0, 0, SKIN_AND_KEYFRAME_WIDE_LUT_BIT]
        .map(u32::to_le_bytes)
        .concat();
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::SkinAndKeyframe, 0, &empty_wide_skin)],
            &profile
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let empty_wide_mod_ov = [0u32, MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK, 0, 0]
        .map(u32::to_le_bytes)
        .concat();
    let (ov_b, ov_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::ModOverrides, 0, &empty_wide_mod_ov)],
        &profile,
    );
    assert_eq!(ov_b, Err(LoadError::InvalidHeaderOrDigest));
    assert_eq!(ov_pak, Err(LoadError::InvalidHeaderOrDigest));

    // P2-2: Sibling StateScope providers reusing scope_id=0 still hit max_state_scopes cap!
    let two_sibling_providers = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 6, 0, 0, 0),
            rec(RomRecordTag::ComponentBody, 5, 0, 0, 0),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 1, 0, ROM_STATE_SCOPE_PROVIDER),
            rec(RomRecordTag::Node, 2, 0, 0, 0),
            rec(RomRecordTag::StateScope, 1, 2, 0, ROM_STATE_SCOPE_PROVIDER),
        ],
        0,
    );
    let cap_1_scope = profile.with(|p| {
        p.admission_limits = p.admission_limits.with(|l| l.max_state_scopes = 1);
    });
    assert_eq!(
        verify_app_sections(
            &[(SectionKind::TemplateRom, 1, &two_sibling_providers)],
            &cap_1_scope
        ),
        Err(LoadError::QuotaExceededFailClosed)
    );

    // P2-3: Encapsulated accessors & single-source-of-truth canonical_controller_role_count parity.
    let w = WireAttachment::from_present(26, 2)?;
    assert_eq!(w.controller_id(), 26);
    assert_eq!(w.sub_role_id(), 2);
    assert_eq!(ThemeContextId::new(7).raw(), 7);
    for id in 1..=CANONICAL_CONTROLLER_COUNT {
        assert_eq!(
            canonical_controller_role_count(id),
            CONTROLLER_ROLE_COUNTS.get((id - 1) as usize).copied()
        );
    }

    Ok(())
}

#[test]
fn mod_skin_and_keyframe_rejects_emit_op_and_nonzero_emits_at_load_time() {
    let profile = MountProfile::default();

    // 1. Mod SkinAndKeyframe owner containing a `RomRecordTag::EmitOp` record is rejected.
    let mut emit_tree = Vec::new();
    emit_tree.extend_from_slice(&1u32.to_le_bytes()); // owner_count
    emit_tree.extend_from_slice(&0u32.to_le_bytes()); // track_count
    emit_tree.extend_from_slice(&0u32.to_le_bytes()); // keyframe_point_count
    emit_tree.extend_from_slice(&0u32.to_le_bytes()); // lut_count
    // RomOwnerHeader: id=0, kind=ModSkin(3), reserved=0, name=0, binding_count=0, record_count=3
    emit_tree.extend_from_slice(&0u16.to_le_bytes());
    emit_tree.extend_from_slice(&[DagOwnerKind::ModSkin as u8, 0]);
    emit_tree.extend_from_slice(&0u32.to_le_bytes());
    emit_tree.extend_from_slice(&0u32.to_le_bytes());
    emit_tree.extend_from_slice(&3u32.to_le_bytes());
    // Records: Keyframes(span=3) -> Frame(span=2) -> EmitOp(span=1)
    for (tag, span) in [
        (RomRecordTag::Keyframes, 3u32),
        (RomRecordTag::Frame, 2u32),
        (RomRecordTag::EmitOp, 1u32),
    ] {
        append_record(&mut emit_tree, &rec(tag, span, 0, 0, 0));
    }
    let (emit_b, emit_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::SkinAndKeyframe, 1, &emit_tree)],
        &profile,
    );
    assert_eq!(emit_b, Err(LoadError::ModPolicyOrBoundsViolation));
    assert_eq!(emit_pak, Err(LoadError::ModPolicyOrBoundsViolation));

    // 2. Mod SkinAndKeyframe 12-byte KeyframePoint with nonzero `emits` is rejected at load time.
    let mut nonzero_emits = Vec::new();
    nonzero_emits.extend_from_slice(&0u32.to_le_bytes()); // owner_count
    nonzero_emits.extend_from_slice(&0u32.to_le_bytes()); // track_count
    nonzero_emits.extend_from_slice(&1u32.to_le_bytes()); // keyframe_point_count
    nonzero_emits.extend_from_slice(&0u32.to_le_bytes()); // lut_count
    // KeyframePoint (12B): owner=0, emits=1, record=0, position=0.0f32
    nonzero_emits.extend_from_slice(&0u16.to_le_bytes());
    nonzero_emits.extend_from_slice(&1u16.to_le_bytes());
    nonzero_emits.extend_from_slice(&0u32.to_le_bytes());
    nonzero_emits.extend_from_slice(&0.0f32.to_le_bytes());
    let (pt_b, pt_pak) = verify_mod_sections_via_fretb_and_fretpak(
        &[(SectionKind::SkinAndKeyframe, 0, &nonzero_emits)],
        &profile,
    );
    assert_eq!(pt_b, Err(LoadError::ModPolicyOrBoundsViolation));
    assert_eq!(pt_pak, Err(LoadError::ModPolicyOrBoundsViolation));
}

#[path = "support/distribution.rs"]
mod distribution;
