use super::*;
const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;
const INCOMPATIBLE: LoadError = LoadError::IncompatibleAbiFingerprint;

fn app(
    contract: AbiContract,
    flags: u8,
    rom: &[u8],
    extra: &[(SectionKind, u32, &[u8])],
) -> Result<FretbHeader, LoadError> {
    let mut symbols = [4u32, 4, 0, 0, 0, 0, 0, 0].map(u32::to_le_bytes).concat();
    for start in 0u32..4 {
        symbols.extend(start.to_le_bytes());
        symbols.extend(1u32.to_le_bytes());
    }
    symbols.extend(b"abcd");
    let mut sections: Vec<(SectionKind, u32, &[u8])> = vec![
        (SectionKind::StaticAdmission, 1, &[0; STATIC_ADMISSION_LEN]),
        (SectionKind::StringAndSymPool, 4, &symbols),
        (SectionKind::HostBusBindings, 0, &[0; HOST_BUS_HEADER_LEN]),
        (
            SectionKind::TemplateRom,
            SafeBytes::new(rom).u32_le(0).ok_or(INVALID)?,
            rom,
        ),
    ];
    sections.extend_from_slice(extra);
    let mut bytes = build_fretb(BundleRole::App, flags, [0; 16], &sections, None);
    bytes
        .get_mut(FRETB_ABI_CONTRACT_OFFSET..FRETB_DIGEST_OFFSET)
        .ok_or(INVALID)?
        .copy_from_slice(&contract.to_le_bytes());
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        bytes.get(..FRETB_DIGEST_OFFSET).ok_or(INVALID)?,
        bytes.get(FRETB_HEADER_LEN..).ok_or(INVALID)?,
    );
    bytes
        .get_mut(FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN)
        .ok_or(INVALID)?
        .copy_from_slice(&digest);
    verify_fretb_envelope(
        &bytes,
        None,
        &MountProfile::default(),
        blake3_128_domain,
        |_, _| false,
    )
    .map(|v| v.0)
}

#[test]
fn distribution_contract_and_directory_width() -> Result<(), LoadError> {
    assert_eq!(
        (
            FRETB_ABI_CONTRACT_OFFSET,
            FRETB_DIGEST_OFFSET,
            FRETB_HEADER_LEN,
            FRETB_ED25519_MSG_LEN,
            MAX_SECTIONS
        ),
        (48, 64, 80, 96, 32)
    );
    let mask: u64 = SectionKind::ThemePatchTable.bit();
    assert_eq!(mask, 1 << 17);
    assert_eq!(SUPPORTED_ABI_FEATURES, 4095);
    assert_eq!(ABI_FEAT_SIBLING_WATCH, 1 << 11);
    assert_eq!(ABI_FEAT_GUARDED_FILL, 1 << 9);
    assert_eq!(ABI_FEAT_WIRED_SLOT, 1 << 10);
    assert_eq!(fret_loader::ABI_FEAT_ABSOLUTE_LINE_HEIGHT, 1 << 8);
    let raw = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let decoded = AbiContract::from_le_bytes(raw);
    assert_eq!(
        decoded,
        AbiContract {
            abi_major: 0x0201,
            min_reader_minor: 0x0403,
            required_features: 0x0c0b0a0908070605,
            semantic_epoch: 0x100f0e0d
        }
    );
    assert_eq!(decoded.to_le_bytes(), raw);
    let base = AbiContract::baseline();
    let load = |contract| app(contract, 0, &[0; 16], &[]);
    assert_eq!(load(base)?.abi_contract, base);
    let all = AbiContract::with_features(SUPPORTED_ABI_FEATURES);
    assert_eq!(load(all)?.abi_contract, all);
    for contract in [
        AbiContract {
            abi_major: 2,
            ..base
        },
        AbiContract {
            min_reader_minor: 1,
            ..base
        },
        AbiContract {
            semantic_epoch: 1,
            ..base
        },
        AbiContract::with_features(1 << 63),
    ] {
        assert_eq!(load(contract), Err(INCOMPATIBLE));
    }
    Ok(())
}

#[test]
fn every_reader_feature_must_be_declared() -> Result<(), LoadError> {
    let check =
        |bit, flags, rom: &[u8], extra: &[(SectionKind, u32, &[u8])]| -> Result<(), LoadError> {
            app(AbiContract::with_features(bit), flags, rom, extra)?;
            assert_eq!(
                app(
                    AbiContract::with_features(SUPPORTED_ABI_FEATURES & !bit),
                    flags,
                    rom,
                    extra
                ),
                Err(INCOMPATIBLE)
            );
            Ok(())
        };
    check(ABI_FEAT_HDR_COLOR, FRETB_FLAG_HDR, &[0; 16], &[])?;
    for (kind, bit, len) in [
        (
            SectionKind::ControllerWireTable,
            ABI_FEAT_CONTROLLER_WIRE_TABLE,
            24,
        ),
        (SectionKind::StateScopeTable, ABI_FEAT_STATE_SCOPE_TABLE, 16),
        (SectionKind::ThemePatchTable, ABI_FEAT_THEME_PATCH_TABLE, 16),
    ] {
        check(bit, 0, &[0; 16], &[(kind, 0, &vec![0; len])])?;
    }
    let spread = |flags| {
        build_single_component_template_rom(
            &[
                rec(RomRecordTag::Component, 2, 0, 0, 0),
                rec(RomRecordTag::RootSpread, 1, 0, 0, flags),
            ],
            0,
        )
    };
    let part = |flags: u16| {
        let mut rom = vec![0; 16 + 24];
        put(&mut rom, 4, &1u32.to_le_bytes());
        put(&mut rom, 32, &flags.to_le_bytes());
        rom
    };
    for flags in [
        CAP_PLACEMENT,
        CAP_BOX_LAYOUT,
        CAP_LAYOUT_SHARED,
        CAP_PLACEMENT | CAP_BOX_LAYOUT,
    ] {
        check(ABI_FEAT_SPLIT_LAYOUT_CAPS, 0, &spread(flags), &[])?;
        check(ABI_FEAT_SPLIT_LAYOUT_CAPS, 0, &part(flags), &[])?;
    }
    for flags in [0, CAP_LAYOUT, CAP_CONTROL, CAP_PAINT] {
        app(AbiContract::baseline(), 0, &spread(flags), &[])?;
        app(AbiContract::baseline(), 0, &part(flags), &[])?;
    }
    assert_eq!(
        app(AbiContract::baseline(), 0, &spread(1 << 10), &[]),
        Err(INVALID)
    );
    for (op, regs, bit) in [
        (
            OP_BOUNDED_LOOKUP,
            LOOKUP_REG_MASK,
            ABI_FEAT_BOUNDED_LOOKUP_OP,
        ),
        (OP_HAS_SLOT, 0, ABI_FEAT_HAS_SLOT_OP),
    ] {
        let mut dag = [1u32, 1, 0, 0, 0, 1, 0, 0].map(u32::to_le_bytes).concat();
        dag.extend([op, regs, 0, 0, 0, 0, 0, 0]);
        check(bit, 0, &[0; 16], &[(SectionKind::FlatExprDag, 1, &dag)])?;
        if op == OP_BOUNDED_LOOKUP {
            *dag.get_mut(33).ok_or(INVALID)? = 3;
            assert_eq!(
                flat_expr_dag_features(&dag, BundleRole::App),
                Err(LoadError::InvalidExprDagTopology)
            );
            *dag.get_mut(32).ok_or(INVALID)? = OP_KEY_CHORD;
            assert_eq!(flat_expr_dag_features(&dag, BundleRole::App)?, 0);
        }
    }
    Ok(())
}

fn wire_table() -> Vec<u8> {
    // Two protocols with role ranges 0..2 and 2..3. Roles are unique within each protocol.
    [
        0u32,
        0,
        2,
        3,
        2,
        0,
        0,
        1,
        42,
        0,
        0,
        2,
        0,
        1,
        43,
        0,
        2,
        1,
        3,
        0,
        2,
        0,
        3,
        0,
        0,
        1,
        1,
        1 << 16,
        0,
        2,
    ]
    .map(u32::to_le_bytes)
    .concat()
}

fn template(first: &[u32], second: &[u32]) -> Vec<u8> {
    let wire = || {
        rec(
            RomRecordTag::WireAttach,
            1,
            0,
            0,
            WireAttachment::CUSTOM.to_u16(),
        )
    };
    build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 3, 0, 0, 0),
            RecordSpec {
                payload: first,
                ..wire()
            },
            RecordSpec {
                payload: second,
                ..wire()
            },
        ],
        0,
    )
}

#[test]
fn mixed_wire_table_keeps_builtin_and_nominal_indices_independent() -> Result<(), LoadError> {
    let builtin = WireAttachment::from_builtin_present(1, 1)?;
    let custom = WireAttachment::CUSTOM.to_u16();
    let rom = build_single_component_template_rom(
        &[
            rec(RomRecordTag::Component, 4, 0, 0, 0),
            RecordSpec {
                payload: &[0],
                ..rec(RomRecordTag::WireAttach, 1, 0, 0, custom)
            },
            RecordSpec {
                payload: &[1],
                ..rec(RomRecordTag::WireAttach, 1, 0, 0, custom)
            },
            rec(RomRecordTag::WireAttach, 1, 0, 0, builtin.to_u16()),
        ],
        0,
    );
    let mut table = wire_table();
    put(&mut table, 0, &1u32.to_le_bytes());
    table.splice(
        WIRE_TABLE_HEADER_LEN..WIRE_TABLE_HEADER_LEN,
        [0, 0, 1, 1, 3, 0, 0, 0],
    );
    let view =
        verify_controller_wire_table(&table, 3, BundleRole::App, &AdmissionLimits::default())?;
    assert_eq!(view.attachment(0).ok_or(INVALID)?.wire, builtin);
    assert!(view.attachment(1).is_none());
    assert_eq!(view.custom_attachment(0).ok_or(INVALID)?.role_idx, 1);
    assert_eq!(view.custom_attachment(1).ok_or(INVALID)?.protocol_idx, 1);
    assert!(view.custom_attachment(2).is_none());
    let contract =
        AbiContract::with_features(ABI_FEAT_CONTROLLER_WIRE_TABLE | ABI_FEAT_CUSTOM_WIRE_PROTOCOLS);
    let load = |count| {
        app(
            contract,
            0,
            &rom,
            &[(SectionKind::ControllerWireTable, count, &table)],
        )
    };
    assert_eq!(load(3)?.abi_contract, contract);
    for count in [1, 2, 4] {
        assert_eq!(load(count), Err(INVALID));
    }
    let limits = AdmissionLimits::default().with(|limits| limits.max_wire_attachments = 2);
    assert_eq!(
        verify_controller_wire_table(&table, 3, BundleRole::App, &limits),
        Err(LoadError::QuotaExceededFailClosed)
    );
    Ok(())
}

#[test]
fn nominal_roles_are_bound_to_exact_template_records() -> Result<(), LoadError> {
    let table = wire_table();
    let rom = template(&[0], &[1]);
    let bits = ABI_FEAT_CONTROLLER_WIRE_TABLE | ABI_FEAT_CUSTOM_WIRE_PROTOCOLS;
    let load = |features, rom: &[u8], table: &[u8]| {
        app(
            AbiContract::with_features(features),
            0,
            rom,
            &[(SectionKind::ControllerWireTable, 2, table)],
        )
    };
    assert_eq!(
        load(bits, &rom, &table)?.abi_contract.required_features,
        bits
    );
    for missing in [
        ABI_FEAT_CONTROLLER_WIRE_TABLE,
        ABI_FEAT_CUSTOM_WIRE_PROTOCOLS,
    ] {
        assert_eq!(load(bits & !missing, &rom, &table), Err(INCOMPATIBLE));
    }
    assert_eq!(
        app(AbiContract::with_features(bits), 0, &rom, &[]),
        Err(INVALID)
    );
    for bad in [
        template(&[], &[1]),
        template(&[0], &[0]),
        template(&[1], &[0]),
        template(&[0], &[2]),
        template(&[0, 0], &[1]),
        template(&[0, 0, 0], &[1]),
    ] {
        assert_eq!(load(bits, &bad, &table), Err(INVALID));
    }
    let mut linked = table.clone();
    *linked.get_mut(4).ok_or(INVALID)? = 1;
    linked.splice(24..24, [0, 0, 1, 1, 2, 1, 1, 0, 0, 0, 0, 0]);
    assert_eq!(load(bits, &template(&[0, 0], &[1]), &linked), Err(INVALID));
    for (offset, value) in [
        (20, 1),
        (24, 4),
        (28, 4),
        (32, 43),
        (40, 1),
        (44, 0),
        (64, 1),
        (68, 2),
        (72, 4),
        (76, 1),
        (80, 3),
        (96, 1),
        (98, 2),
        (100, 2),
        (102, 1),
        (104, 2),
        (112, 1),
        (116, 1),
    ] {
        let mut bad = table.clone();
        *bad.get_mut(offset).ok_or(INVALID)? = value;
        assert_eq!(load(bits, &rom, &bad), Err(INVALID), "offset {offset}");
    }
    Ok(())
}

#[test]
fn nominal_wire_rows_obey_monotonic_budgets_and_role_policy() -> Result<(), LoadError> {
    let table = wire_table();
    let limits = AdmissionLimits::default();
    let verify =
        |limits: &AdmissionLimits| verify_controller_wire_table(&table, 2, BundleRole::App, limits);
    let view = verify(&limits)?;
    assert_eq!(
        (
            view.attachment_count(),
            view.protocol_count(),
            view.protocol_role_count(),
            view.custom_attachment_count()
        ),
        (0, 2, 3, 2)
    );
    assert_eq!(view.protocol(1).ok_or(INVALID)?.protocol_hash, 43);
    assert_eq!(view.protocol_role(1).ok_or(INVALID)?.role_sym, 2);
    assert_eq!(view.custom_attachment(0).ok_or(INVALID)?.role_idx, 1);
    assert_eq!(
        verify_controller_wire_table(&table, 2, BundleRole::Mod, &limits),
        Err(LoadError::ModForbiddenBinarySection)
    );
    assert_eq!(
        verify_controller_wire_table(&table, 1, BundleRole::App, &limits),
        Err(INVALID)
    );
    assert_eq!(
        verify_controller_wire_table(
            &build_wire_table(&[(0, 255, 255, 1)], &[]),
            1,
            BundleRole::App,
            &limits
        ),
        Err(INVALID)
    );
    for tight in [
        limits.with(|l| l.max_custom_wire_protocols = 1),
        limits.with(|l| l.max_custom_wire_roles = 2),
        limits.with(|l| l.max_wire_attachments = 1),
    ] {
        assert_eq!(limits.tighten(&tight), tight);
        assert_eq!(tight.tighten(&limits), tight);
        assert_eq!(verify(&tight), Err(LoadError::QuotaExceededFailClosed));
        assert_ne!(
            MountProfile::default().compile_profile_digest(),
            MountProfile::default()
                .with(|p| p.admission_limits = tight)
                .compile_profile_digest()
        );
    }
    Ok(())
}

#[test]
fn nominal_sparse_edges_share_the_builtin_stride_and_limits() -> Result<(), LoadError> {
    for kind in [
        WireEdgeKind::PairedRole,
        WireEdgeKind::RouteForward,
        WireEdgeKind::DelegatedTrigger,
        WireEdgeKind::KitMultiRole,
    ] {
        let mut bytes = wire_table();
        *bytes.get_mut(4).ok_or(INVALID)? = 1;
        let mut edge = [0u8; WIRE_SPARSE_EDGE_LEN];
        put(&mut edge, 2, &WireEndpoint::encode_custom(1)?.to_le_bytes());
        put(&mut edge, 4, &WireEndpoint::encode_custom(0)?.to_le_bytes());
        edge[6] = kind as u8;
        bytes.splice(24..24, edge);
        let limits = AdmissionLimits::default();
        let view = verify_controller_wire_table(&bytes, 2, BundleRole::App, &limits)?;
        assert_ne!(view.required_features() & ABI_FEAT_CUSTOM_WIRE_PROTOCOLS, 0);
        let row = view.sparse_edge(0).ok_or(INVALID)?;
        assert_eq!(
            row.source_wire,
            WireEndpoint::Custom {
                protocol_idx: 0,
                role_idx: 1
            }
        );
        assert_eq!(
            row.target_wire,
            WireEndpoint::Custom {
                protocol_idx: 0,
                role_idx: 0
            }
        );
        let tight = limits.with(|l| l.max_wire_sparse_edges = 0);
        assert_eq!(limits.tighten(&tight), tight);
        assert_eq!(tight.tighten(&limits), tight);
        assert_eq!(
            verify_controller_wire_table(&bytes, 2, BundleRole::App, &tight),
            Err(LoadError::QuotaExceededFailClosed)
        );
        *bytes.get_mut(28).ok_or(INVALID)? = 3;
        assert_eq!(
            verify_controller_wire_table(&bytes, 2, BundleRole::App, &limits),
            Err(INVALID)
        );
    }
    Ok(())
}
