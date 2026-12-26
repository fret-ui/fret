#![forbid(unsafe_code)]

use fret_loader::*;

mod support;

use support::{build_fretb, fake_digest_parts};

fn fake_digest_payload(payload: &[u8]) -> [u8; 16] {
    fake_digest_parts(b"payload-digest\0\0", payload, &[])
}

fn build_fretpak_with_entry0(bundle_bytes: &[u8]) -> Vec<u8> {
    let d0 = fake_digest_payload(bundle_bytes);
    let dir_end = FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN;
    let off0 = align16(dir_end).unwrap();
    let total = align16(off0 + bundle_bytes.len()).unwrap();

    let mut pak = vec![0u8; total];
    pak[0..8].copy_from_slice(&FRETPAK_MAGIC);
    pak[8..10].copy_from_slice(&1u16.to_le_bytes());
    pak[12..16].copy_from_slice(&1u32.to_le_bytes());
    pak[16..24].copy_from_slice(&(total as u64).to_le_bytes());

    let e0 = FRETPAK_HEADER_LEN;
    pak[e0..e0 + 16].copy_from_slice(&d0);
    pak[e0 + 16..e0 + 24].copy_from_slice(&(off0 as u64).to_le_bytes());
    pak[e0 + 24..e0 + 28].copy_from_slice(&(bundle_bytes.len() as u32).to_le_bytes());
    pak[e0 + 28] = 0;

    let dir_digest = fake_digest_parts(
        DOMAIN_FRETPAK,
        &pak[0..32],
        &pak[FRETPAK_HEADER_LEN..dir_end],
    );
    pak[32..48].copy_from_slice(&dir_digest);
    pak[off0..off0 + bundle_bytes.len()].copy_from_slice(bundle_bytes);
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

fn append_record(bytes: &mut Vec<u8>, spec: &RecordSpec<'_>) {
    bytes.extend_from_slice(&spec.tag.to_le_bytes());
    bytes.extend_from_slice(&u16::try_from(spec.refs.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&spec.span.to_le_bytes());
    bytes.extend_from_slice(&spec.symbol.to_le_bytes());
    bytes.extend_from_slice(&spec.handle.to_le_bytes());
    bytes.extend_from_slice(&spec.flags.to_le_bytes());
    bytes.extend_from_slice(&u16::try_from(spec.payload.len()).unwrap().to_le_bytes());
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
    bytes.extend_from_slice(&u32::try_from(binding_count).unwrap().to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(records.len()).unwrap().to_le_bytes());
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
    bytes.extend_from_slice(&u32::try_from(attachments.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(edges.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&[0u8; 8]);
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
    bytes.extend_from_slice(&u32::try_from(scopes.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(bindings.len()).unwrap().to_le_bytes());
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
    bytes.extend_from_slice(&u32::try_from(contexts.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(total_entries).unwrap().to_le_bytes());
    bytes.extend_from_slice(&[0u8; 8]);
    let mut offset = 0u32;
    for ctx in contexts {
        bytes.extend_from_slice(&ctx.canonical_hash.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        bytes.extend_from_slice(&u16::try_from(ctx.entries.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&ctx.schema_id.to_le_bytes());
        bytes.extend_from_slice(&[ctx.diff_mask, ctx.flags]);
        bytes.extend_from_slice(&ctx.context_id.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        offset += u32::try_from(ctx.entries.len()).unwrap();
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
    let mut lut = Vec::new();
    lut.extend_from_slice(&owner.to_le_bytes());
    lut.extend_from_slice(&variants.to_le_bytes());
    lut.extend_from_slice(&0u16.to_le_bytes()); // param_count
    lut.extend_from_slice(&row_count.to_le_bytes());
    lut.extend_from_slice(&entry_count.to_le_bytes());
    lut.extend_from_slice(&0u16.to_le_bytes()); // flags
    lut.extend_from_slice(&pseudo_mask_raw.to_le_bytes());
    lut.extend_from_slice(&1u32.to_le_bytes()); // id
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
    admission[30..32].copy_from_slice(&1u16.to_le_bytes());
    admission[36..38].copy_from_slice(&2u16.to_le_bytes());
    admission[42..44].copy_from_slice(&1u16.to_le_bytes());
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
fn g07_wire_attachment_exhaustive_50_controller_domain_and_sparse_edges() {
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
                assert!(maybe_absent.unwrap().is_absent());
                assert_eq!(must_present, Err(LoadError::InvalidHeaderOrDigest));
            } else if controller_id == 0 || sub_role_id == 0 || controller_id > 50 {
                assert_eq!(maybe_absent, Err(LoadError::InvalidHeaderOrDigest));
                assert_eq!(must_present, Err(LoadError::InvalidHeaderOrDigest));
            } else {
                let cap = CONTROLLER_ROLE_COUNTS[(controller_id - 1) as usize];
                if sub_role_id <= cap {
                    let wire = must_present.expect("canonical built-in wire pair must pass");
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
        verify_controller_wire_table(&valid_sec, 3, BundleRole::App, &AdmissionLimits::default())
            .expect("valid wire table must pass");
    assert_eq!(verified.attachment_count(), 3);
    assert_eq!(verified.sparse_edge_count(), 2);
    assert_eq!(
        verified.attachment(0).unwrap().wire,
        WireAttachment::from_present(1, 1).unwrap()
    );
    assert_eq!(
        verified.sparse_edge(0).unwrap().kind,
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
                WireAttachment::from_present(26, 2).unwrap().to_u16(),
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
}

#[test]
fn g08_u32_pseudo_state_mask_alignment_reserved_bits_and_item_group_flag() {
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
        let mask = PseudoStateMask::from_raw(1u32 << bit).expect("defined bit must pass");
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
        fn inherent(&self, _: u16) -> Option<u8> {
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
        fn secret_of(&self, _: u16) -> Option<u16> {
            None
        }
    }
    let encode_pseudo_op = |lo: u16, hi: u16, c: u16| -> [u8; 8] {
        let mut op = [0u8; 8];
        op[0] = OP_LOAD_PSEUDO_STATE;
        op[1] = 0; // coarse BOOL = 0, not reg, not nullable
        op[2..4].copy_from_slice(&lo.to_le_bytes());
        op[4..6].copy_from_slice(&hi.to_le_bytes());
        op[6..8].copy_from_slice(&c.to_le_bytes());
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
                expected_result_taint: TAINT_PUBLIC,
            },
            &EmptyTypes,
            |_, _, _| None,
            |_, _, _, _| None,
        )
        .map(|_| ())
    };
    let boundary_mask =
        PseudoStateMask::from_raw(PseudoStateMask::FIRST_ITEM | PseudoStateMask::LAST_ITEM)
            .unwrap();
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
        // Non-zero arg_c rejected.
        assert_eq!(
            check_dag(role, owner, 1, 0, 1),
            Err(LoadError::ModPolicyOrBoundsViolation)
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
}

#[test]
fn g12_concentric_parent_radius_and_inherit_transparent_sentinels() {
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
        let encoded = spec.encode().unwrap();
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
    let mut smuggled_concentric = RomCornerRadiusSpec::Concentric.encode().unwrap();
    smuggled_concentric[4..8].copy_from_slice(&4.0f32.to_bits().to_le_bytes());
    assert_eq!(
        RomCornerRadiusSpec::decode(&smuggled_concentric),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let mut dirty_pad = RomCornerRadiusSpec::ParentRadius.encode().unwrap();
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
    grad[16..20].copy_from_slice(&InkSlotId::from_static_rgba(0).0.to_le_bytes());
    grad[20..24].copy_from_slice(&InkSlotId::TRANSPARENT.0.to_le_bytes());
    grad[48..52].copy_from_slice(&0.0f32.to_bits().to_le_bytes());
    grad[52..56].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
    assert!(
        GradientTemplateDesc::decode_verify_and_relocate(&grad, 4, &reloc, |_, _| None).is_ok()
    );

    let mut bad_grad = grad;
    bad_grad[20..24].copy_from_slice(&InkSlotId::INHERIT.0.to_le_bytes());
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
}

#[test]
fn g13_g14_theme_patch_table_pure_static_and_512_lut_budget() {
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
                (
                    3,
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
    )
    .expect("valid pure-static theme patch table must pass");
    assert_eq!(verified.context_count(), 2);
    assert_eq!(verified.total_entry_count(), 5);
    assert_eq!(
        verified
            .context_by_id(ThemeContextId::new(2))
            .unwrap()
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
}

#[test]
fn g10_state_scope_table_and_template_dangling_and_portal_rejection() {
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
    )
    .expect("valid state_scope table must pass");
    assert_eq!(verified.scope_count(), 1);
    assert_eq!(verified.binding_count(), 1);
    assert_eq!(
        verified.binding(0).unwrap().watched_mask.bits(),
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
}

#[test]
fn g14_g17_strict_mod_isolation_across_fretb_and_fretpak() {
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
            WireAttachment::from_present(1, 1).unwrap().to_u16(),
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
        part[20..24].copy_from_slice(&1u32.to_le_bytes()); // 1 bucket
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
}

#[test]
fn admission_limits_and_mount_profile_tighten_are_strictly_monotonic() {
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
    )
    .unwrap();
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
    assert_eq!(loose.tighten(&nan_blur).max_mod_blur_radius_dp, 0.0);
}
