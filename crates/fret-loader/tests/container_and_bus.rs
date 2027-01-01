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

#[test]
fn fretb_envelope_valid_signed_and_tamper_rejected() -> Result<(), LoadError> {
    let profile = MountProfile::default();
    let host_hash = [0x42; 16];
    let admission = [0u8; STATIC_ADMISSION_LEN];
    let dummy_bus = [0u8; HOST_BUS_HEADER_LEN];
    let valid_app = build_fretb(
        BundleRole::App,
        0,
        host_hash,
        &[
            (SectionKind::StaticAdmission, 1, &admission),
            (SectionKind::StringAndSymPool, 1, b"hello"),
            (SectionKind::HostBusBindings, 0, &dummy_bus),
            (SectionKind::TemplateRom, 0, &[0; 16]),
        ],
        None,
    );

    let (hdr, entries) = verify_fretb_envelope(
        &valid_app,
        Some(host_hash),
        &profile,
        fake_digest_parts,
        |_, _| true,
    )?;
    assert_eq!(hdr.role, BundleRole::App);
    assert_eq!(
        hdr.abi_contract,
        AbiContract::with_features(SUPPORTED_ABI_FEATURES)
    );
    assert!(!hdr.signature_verified);
    assert_eq!(hdr.section_count, 4);
    assert_eq!(
        entries
            .get(1)
            .copied()
            .flatten()
            .ok_or(INVALID)?
            .slice(&valid_app),
        Some(b"hello".as_slice())
    );

    // Binding hash mismatch on an authenticated bundle -> E609
    assert_eq!(
        verify_fretb_envelope(
            &valid_app,
            Some([0x99; 16]),
            &profile,
            fake_digest_parts,
            |_, _| true
        ),
        Err(LoadError::BindingOrVersionMismatch)
    );

    // Corrupted binding_hash bytes without a matching BLAKE3 digest MUST report
    // recoverable InvalidHeaderOrDigest (E608) rather than fatal BindingOrVersionMismatch.
    let mut corrupt_binding_hdr = valid_app.clone();
    *corrupt_binding_hdr.get_mut(16).ok_or(INVALID)? ^= 0xFF;
    assert_eq!(
        verify_fretb_envelope(
            &corrupt_binding_hdr,
            Some(host_hash),
            &profile,
            fake_digest_parts,
            |_, _| true
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // An invalid signature MUST fail with SignatureRequiredOrInvalid (E614) before
    // leaking a BindingOrVersionMismatch comparison against unauthenticated header bytes.
    let signed_app = build_fretb(
        BundleRole::App,
        FRETB_FLAG_SIGNATURE,
        host_hash,
        &[
            (SectionKind::StaticAdmission, 1, &admission),
            (SectionKind::StringAndSymPool, 1, b"hello"),
            (SectionKind::HostBusBindings, 0, &dummy_bus),
            (SectionKind::TemplateRom, 0, &[0; 16]),
        ],
        Some([0xAA; FRETB_SIGNATURE_LEN]),
    );
    let mut strict_sig_profile = MountProfile::default();
    strict_sig_profile.require_ed25519_signature = true;
    strict_sig_profile.verify_optional_signature = true;
    assert_eq!(
        verify_fretb_envelope(
            &signed_app,
            Some([0x99; 16]),
            &strict_sig_profile,
            fake_digest_parts,
            |_, _| false
        ),
        Err(LoadError::SignatureRequiredOrInvalid)
    );

    // Padding smuggling (non-zero byte in alignment gap after "hello") -> E608
    let mut padded_tamper = valid_app.clone();
    let str_ent = entries.get(1).copied().flatten().ok_or(INVALID)?;
    let pad_pos = (str_ent.byte_offset + str_ent.byte_len) as usize;
    *padded_tamper.get_mut(pad_pos).ok_or(INVALID)? = 0x01;
    // Recompute content digest so only the zero-padding invariant catches it
    let new_digest = fake_digest_parts(
        DOMAIN_CONTENT,
        padded_tamper.get(..FRETB_DIGEST_OFFSET).ok_or(INVALID)?,
        padded_tamper.get(FRETB_HEADER_LEN..).ok_or(INVALID)?,
    );
    put(&mut padded_tamper, FRETB_DIGEST_OFFSET, &new_digest);
    assert_eq!(
        verify_fretb_envelope(
            &padded_tamper,
            Some(host_hash),
            &profile,
            fake_digest_parts,
            |_, _| true
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Mod carrying HostBusBindings -> E610
    let bad_mod = build_fretb(
        BundleRole::Mod,
        0,
        host_hash,
        &[
            (SectionKind::StaticAdmission, 1, &admission),
            (SectionKind::StringAndSymPool, 1, b"mod"),
            (SectionKind::HostBusBindings, 0, &dummy_bus),
            (SectionKind::ModOverrides, 0, &[0; 16]),
        ],
        None,
    );
    assert_eq!(
        verify_fretb_envelope(
            &bad_mod,
            Some(host_hash),
            &profile,
            fake_digest_parts,
            |_, _| true
        ),
        Err(LoadError::ModForbiddenBinarySection)
    );

    // Mod setting USES_HDR_COLOR without profile grant -> E613
    let hdr_mod = build_fretb(
        BundleRole::Mod,
        0b10,
        host_hash,
        &[
            (SectionKind::StaticAdmission, 1, &admission),
            (SectionKind::StringAndSymPool, 1, b"mod"),
            (SectionKind::ModOverrides, 0, &[0; 16]),
        ],
        None,
    );
    assert_eq!(
        verify_fretb_envelope(
            &hdr_mod,
            Some(host_hash),
            &profile,
            fake_digest_parts,
            |_, _| true
        ),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Signed Mod verified against domain-separated 96 B message -> ok, bad sig -> E614
    let sig = [0x77; 64];
    let signed_mod = build_fretb(
        BundleRole::Mod,
        0b01,
        host_hash,
        &[
            (SectionKind::StaticAdmission, 1, &admission),
            (SectionKind::StringAndSymPool, 1, b"mod"),
            (SectionKind::ModOverrides, 0, &[0; 16]),
        ],
        Some(sig),
    );
    let strict_profile = profile.with(|profile| profile.require_ed25519_signature = true);
    let (shdr, _) = verify_fretb_envelope(
        &signed_mod,
        Some(host_hash),
        &strict_profile,
        fake_digest_parts,
        |msg, s| {
            msg.starts_with(DOMAIN_ED25519)
                && msg.get(16..FRETB_ED25519_MSG_LEN) == signed_mod.get(..FRETB_HEADER_LEN)
                && s == &sig
        },
    )?;
    assert!(shdr.signature_verified);
    assert_eq!(
        verify_fretb_envelope(
            &signed_mod,
            Some(host_hash),
            &strict_profile,
            fake_digest_parts,
            |_, _| false
        ),
        Err(LoadError::SignatureRequiredOrInvalid)
    );

    Ok(())
}

#[test]
fn integrity_precedes_compatibility_and_compatibility_precedes_sections() -> Result<(), LoadError> {
    let mut stale = build_fretb(
        BundleRole::Mod,
        1,
        [1; 16],
        &[(SectionKind::HostBusBindings, 0, &[0; 16])],
        Some([7; 64]),
    );
    let verify = |bytes: &[u8], role, signature_valid| {
        verify_fretb_envelope_for_role(
            bytes,
            Some(role),
            Some([1; 16]),
            &MountProfile::default(),
            blake3_128_domain,
            |_, _| signature_valid,
        )
    };
    let total = SafeBytes::new(&stale).u32_le(12).ok_or(INVALID)? as usize;
    let seal = |bytes: &mut [u8]| {
        let digest = blake3_128_domain(
            DOMAIN_CONTENT,
            bytes.get(..FRETB_DIGEST_OFFSET).ok_or(INVALID)?,
            bytes.get(FRETB_HEADER_LEN..total).ok_or(INVALID)?,
        );
        put(bytes, FRETB_DIGEST_OFFSET, &digest);
        Ok::<_, LoadError>(())
    };
    seal(&mut stale)?;
    assert_eq!(
        verify(&stale, BundleRole::Mod, true),
        Err(LoadError::ModForbiddenBinarySection)
    );
    *stale.get_mut(FRETB_ABI_CONTRACT_OFFSET).ok_or(INVALID)? ^= 1;
    assert_eq!(
        verify(&stale, BundleRole::App, true),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    seal(&mut stale)?;
    assert_eq!(
        verify(&stale, BundleRole::App, false),
        Err(LoadError::SignatureRequiredOrInvalid)
    );
    assert_eq!(
        verify(&stale, BundleRole::App, true),
        Err(LoadError::ModForbiddenBinarySection)
    );
    let error = LoadError::IncompatibleAbiFingerprint;
    assert_eq!(verify(&stale, BundleRole::Mod, true), Err(error));
    assert_eq!(error.diagnostic_code(), "E609");

    Ok(())
}

#[test]
fn fretpak_envelope_valid_and_anti_poisoning() -> Result<(), LoadError> {
    let payload0 = b"FRETB_BUNDLE_BYTES_1234";
    let payload1 = b"PNG_ASSET";
    let d0 = fake_digest_payload(payload0);
    let d1 = fake_digest_payload(payload1);

    let dir_end = FRETPAK_HEADER_LEN + 2 * FRETPAK_ENTRY_LEN;
    let off0 = align16(dir_end).ok_or(INVALID)?;
    let off1 = align16(off0 + payload0.len()).ok_or(INVALID)?;
    let total = align16(off1 + payload1.len()).ok_or(INVALID)?;

    let mut pak = vec![0u8; total];
    put(&mut pak, 0, &FRETPAK_MAGIC);
    put(&mut pak, 8, &1u16.to_le_bytes());
    put(&mut pak, 12, &2u32.to_le_bytes());
    put(&mut pak, 16, &(total as u64).to_le_bytes());

    // Entry 0: bundle (kind 0)
    let e0 = FRETPAK_HEADER_LEN;
    put(&mut pak, e0, &d0);
    put(&mut pak, e0 + 16, &(off0 as u64).to_le_bytes());
    put(&mut pak, e0 + 24, &(payload0.len() as u32).to_le_bytes());
    *pak.get_mut(e0 + 28).ok_or(INVALID)? = 0;

    // Entry 1: asset (kind 1)
    let e1 = FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN;
    put(&mut pak, e1, &d1);
    put(&mut pak, e1 + 16, &(off1 as u64).to_le_bytes());
    put(&mut pak, e1 + 24, &(payload1.len() as u32).to_le_bytes());
    *pak.get_mut(e1 + 28).ok_or(INVALID)? = 1;

    let dir_digest = fake_digest_parts(
        DOMAIN_FRETPAK,
        pak.get(0..32).ok_or(INVALID)?,
        pak.get(FRETPAK_HEADER_LEN..dir_end).ok_or(INVALID)?,
    );
    put(&mut pak, 32, &dir_digest);
    put(&mut pak, off0, payload0);
    put(&mut pak, off1, payload1);

    let span = verify_fretpak_envelope(
        &pak,
        MountProfile::default().max_mod_pak_bytes,
        fake_digest_parts,
        fake_digest_payload,
    )?;
    assert_eq!(span, (off0, payload0.len()));

    // Tampered bundle payload fails entry 0 digest check
    let mut bad = pak.clone();
    *bad.get_mut(off0).ok_or(INVALID)? ^= 0xFF;
    assert_eq!(
        verify_fretpak_envelope(
            &bad,
            MountProfile::default().max_mod_pak_bytes,
            fake_digest_parts,
            fake_digest_payload
        ),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    Ok(())
}

#[test]
fn host_bus_bindings_five_tables_including_entry_ports() -> Result<(), LoadError> {
    let mut sec = vec![0u8; HOST_BUS_HEADER_LEN + 5 * HOST_BUS_RECORD_LEN];
    // 1 entry in each of the 5 tables
    for i in 0..5 {
        put(&mut sec, i * 4, &1u32.to_le_bytes());
    }
    let mut off = HOST_BUS_HEADER_LEN;
    // 1) ExternSlotDesc
    put(&mut sec, off, &0x11u64.to_le_bytes());
    put(&mut sec, off + 24, &8u16.to_le_bytes()); // byte_align = 8
    put(&mut sec, off + 26, &EXTERN_FLAG_READONLY.to_le_bytes());
    off += HOST_BUS_RECORD_LEN;
    // 2) ActionDesc
    put(&mut sec, off, &0x22u64.to_le_bytes());
    off += HOST_BUS_RECORD_LEN;
    // 3) ControlWrapDesc
    put(&mut sec, off, &0x33u64.to_le_bytes());
    off += HOST_BUS_RECORD_LEN;
    // 4) MaterialParamLayout (32 B, 16 B aligned)
    put(&mut sec, off, &0x44u64.to_le_bytes());
    put(&mut sec, off + 16, &32u32.to_le_bytes());
    off += HOST_BUS_RECORD_LEN;
    // 5) EntryPortDesc (CompParam, REQUIRED | INOUT)
    put(&mut sec, off, &0x55u64.to_le_bytes());
    put(&mut sec, off + 8, &0x66u64.to_le_bytes());
    put(&mut sec, off + 16, &0x77u64.to_le_bytes());
    *sec.get_mut(off + 24).ok_or(INVALID)? = EntryPortKind::CompParam as u8;
    *sec.get_mut(off + 25).ok_or(INVALID)? = ENTRY_PORT_FLAG_REQUIRED | ENTRY_PORT_FLAG_INOUT;
    put(&mut sec, off + 26, &7u16.to_le_bytes());

    let verified = verify_host_bus_bindings(&sec)?;
    assert_eq!(verified.extern_slot(0).ok_or(INVALID)?.key_hash(), 0x11);
    assert_eq!(verified.action(0).ok_or(INVALID)?.key_hash(), 0x22);
    assert_eq!(
        verified
            .control_wrap(0)
            .ok_or(INVALID)?
            .controller_tag_hash(),
        0x33
    );
    assert_eq!(verified.material(0).ok_or(INVALID)?.byte_size, 32);
    let port = verified.entry_port(0).ok_or(INVALID)?;
    assert_eq!(port.port_kind(), EntryPortKind::CompParam);
    assert_eq!(port.port_id(), 7);

    // Event port with INOUT flag -> rejected
    let mut bad_port = sec.clone();
    *bad_port.get_mut(off + 24).ok_or(INVALID)? = EntryPortKind::Event as u8;
    assert_eq!(
        verify_host_bus_bindings(&bad_port),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Material > 64 B -> rejected
    let mut bad_mat = sec.clone();
    put(
        &mut bad_mat,
        HOST_BUS_HEADER_LEN + 3 * HOST_BUS_RECORD_LEN + 16,
        &80u32.to_le_bytes(),
    );
    assert_eq!(
        verify_host_bus_bindings(&bad_mat),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Non-zero reserved Extern flags or reserved offset +28 -> rejected
    let mut bad_ext = sec.clone();
    put(
        &mut bad_ext,
        HOST_BUS_HEADER_LEN + 26,
        &(1u16 << 1).to_le_bytes(),
    );
    assert_eq!(
        verify_host_bus_bindings(&bad_ext),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let mut bad_ext_reserved = sec.clone();
    put(
        &mut bad_ext_reserved,
        HOST_BUS_HEADER_LEN + 28,
        &1u32.to_le_bytes(),
    );
    assert_eq!(
        verify_host_bus_bindings(&bad_ext_reserved),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    // Non-zero ActionDesc.flags or ControlWrapDesc.flags -> rejected
    let mut bad_action = sec.clone();
    put(
        &mut bad_action,
        HOST_BUS_HEADER_LEN + HOST_BUS_RECORD_LEN + 24,
        &1u32.to_le_bytes(),
    );
    assert_eq!(
        verify_host_bus_bindings(&bad_action),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let mut bad_wrap = sec;
    put(
        &mut bad_wrap,
        HOST_BUS_HEADER_LEN + 2 * HOST_BUS_RECORD_LEN + 20,
        &1u32.to_le_bytes(),
    );
    assert_eq!(
        verify_host_bus_bindings(&bad_wrap),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    Ok(())
}

#[test]
fn gradient_bg_image_and_text_style_verify_and_relocate() -> Result<(), LoadError> {
    let reloc = {
        let mut bases = PoolRelocationBase::default();
        bases.static_ink_base = 10;
        bases.static_grad_base = 20;
        bases.asset_base = 30;
        bases.font_base = 40;
        bases.calc_base = 50;
        bases
    };
    let resolve_tok = |s: u8, slot: u16| Some((s + 5, slot + 100));

    // Valid 2-stop gradient
    let mut g = [0u8; GRADIENT_TEMPLATE_LEN];
    g[0] = 0; // linear
    g[1] = 2; // 2 stops
    put(&mut g, 2, &1u16.to_le_bytes()); // OKLAB_INTERP
    put(&mut g, 16, &InkSlotId::from_static_rgba(2).0.to_le_bytes());
    put(&mut g, 20, &InkSlotId::from_token(2, 3).0.to_le_bytes());
    put(&mut g, 48, &0.0f32.to_bits().to_le_bytes());
    put(&mut g, 52, &1.0f32.to_bits().to_le_bytes());

    let decoded_g = GradientTemplateDesc::decode_verify_and_relocate(&g, 8, &reloc, resolve_tok)?;
    assert_eq!(decoded_g.stops_ink()[0], InkSlotId::from_static_rgba(12));
    assert_eq!(decoded_g.stops_ink()[1], InkSlotId::from_token(7, 103));

    // Nested gradient stop forbidden
    let mut bad_g = g;
    put(
        &mut bad_g,
        16,
        &InkSlotId::from_gradient(0, false).0.to_le_bytes(),
    );
    assert_eq!(
        GradientTemplateDesc::decode_verify_and_relocate(&bad_g, 8, &reloc, resolve_tok),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Valid BgImageTemplateDesc
    let mut bg = [0u8; BG_IMAGE_TEMPLATE_LEN];
    put(&mut bg, 0, &2u32.to_le_bytes());
    put(&mut bg, 4, &InkSlotId::from_static_rgba(1).0.to_le_bytes());
    bg[8] = 1; // fit
    bg[9] = 2; // repeat
    bg[10] = 1; // sampling
    put(&mut bg, 16, &4.0f32.to_bits().to_le_bytes());
    let decoded_bg =
        BgImageTemplateDesc::decode_verify_and_relocate(&bg, 5, 8, &reloc, resolve_tok)?;
    assert_eq!(decoded_bg.asset_id(), 32);
    assert_eq!(decoded_bg.tint(), InkSlotId::from_static_rgba(11));

    // TextStyleTokenSlots anti-micro-font check (0.01px rejected for Mod, 14px ok)
    let mut slots = [[0u32; 4]; 4];
    slots[0][0] = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
    slots[0][1] = 1; // local font 1
    slots[0][2] = 600; // font_weight = 600
    slots[1][0] = LEN_TAG_PX;
    slots[1][1] = 14.0f32.to_bits();
    slots[1][2] = 1.4f32.to_bits();
    let ts = TextStyleTokenSlots::decode_verify_and_relocate(
        slots,
        4,
        4,
        &reloc,
        BundleRole::Mod,
        Some,
        |_| Some((false, false)),
    )?;
    assert_eq!(ts.font_family_id(), 41);

    slots[1][1] = 0.01f32.to_bits();
    assert_eq!(
        TextStyleTokenSlots::decode_verify_and_relocate(
            slots,
            4,
            4,
            &reloc,
            BundleRole::Mod,
            Some,
            |_| Some((false, false)),
        ),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    Ok(())
}

#[test]
fn flat_expr_dag_directory_and_imported_slot_decode() -> Result<(), LoadError> {
    // 1 DAG with 2 ops: 16 B header + 16 B desc + 16 B ops = 48 B
    let mut sec = [0u8; 48];
    put(&mut sec, 0, &1u32.to_le_bytes()); // dag_count = 1
    put(&mut sec, 4, &2u32.to_le_bytes()); // total_ops = 2
    // DagDesc[0]: op_offset = 0, op_len = 2, exp_ty = TY_BOOL_ID, reserved = 0, owner = ModSkin (3)
    put(&mut sec, 16, &0u32.to_le_bytes());
    put(&mut sec, 20, &2u16.to_le_bytes());
    put(&mut sec, 22, &TY_BOOL_ID.to_le_bytes());
    sec[24] = 0;
    sec[25] = DagOwnerKind::ModSkin as u8;

    assert_eq!(
        verify_flat_expr_dag_directory(&sec, BundleRole::Mod),
        Ok((1, 32))
    );
    // Non-zero reserved byte 8 in DagDesc -> E611
    let mut bad_reserved = sec;
    bad_reserved[24] = 1;
    assert_eq!(
        verify_flat_expr_dag_directory(&bad_reserved, BundleRole::Mod),
        Err(LoadError::InvalidExprDagTopology)
    );
    // Role mismatch (App with ModSkin owner) -> E610
    assert_eq!(
        verify_flat_expr_dag_directory(&sec, BundleRole::App),
        Err(LoadError::ModForbiddenBinarySection)
    );
    // Orphan op (total_ops = 3 while desc only uses 2) -> E611
    let mut orphan = [0u8; 56];
    put(&mut orphan, 0, &sec);
    put(&mut orphan, 4, &3u32.to_le_bytes());
    assert_eq!(
        verify_flat_expr_dag_directory(&orphan, BundleRole::Mod),
        Err(LoadError::InvalidExprDagTopology)
    );

    // ImportedTokenSlotDesc::decode_24b round-trip
    let mut raw_imp = [0u8; IMPORTED_TOKEN_SLOT_DESC_LEN];
    put(&mut raw_imp, 0, &0x1234_5678u64.to_le_bytes());
    put(&mut raw_imp, 8, &0xABCD_EF01u64.to_le_bytes());
    put(&mut raw_imp, 16, &4u16.to_le_bytes());
    raw_imp[18] = SLOT_TYPE_TAG_DISCRETE_ENUM;
    put(&mut raw_imp, 20, &35u16.to_le_bytes());
    let dec = ImportedTokenSlotDesc::decode_24b(&raw_imp)?;
    assert_eq!(dec.slot_path_hash, 0x1234_5678);
    assert_eq!(dec.type_abi_hash, 0xABCD_EF01);
    assert_eq!(dec.local_slot, 4);
    assert_eq!(dec.local_type_id, 35);
    assert_eq!(
        verify_imported_token_slot(dec, SLOT_TYPE_TAG_DISCRETE_ENUM, 0xABCD_EF01, |id| {
            (id == 35).then_some(0xABCD_EF01)
        }),
        Ok(())
    );

    Ok(())
}

#[test]
fn load_error_diagnostic_codes_match_spec() {
    assert_eq!(LoadError::InvalidHeaderOrDigest.diagnostic_code(), "E608");
    assert_eq!(
        LoadError::BindingOrVersionMismatch.diagnostic_code(),
        "E609"
    );
    assert_eq!(
        LoadError::ModForbiddenBinarySection.diagnostic_code(),
        "E610"
    );
    assert_eq!(LoadError::InvalidExprDagTopology.diagnostic_code(), "E611");
    assert_eq!(LoadError::TokenAbiMismatch.diagnostic_code(), "E612");
    assert_eq!(
        LoadError::ModPolicyOrBoundsViolation.diagnostic_code(),
        "E613"
    );
    assert_eq!(
        LoadError::SignatureRequiredOrInvalid.diagnostic_code(),
        "E614"
    );
    assert_eq!(LoadError::QuotaExceededFailClosed.diagnostic_code(), "W603");
    assert!(
        LoadError::InvalidHeaderOrDigest
            .to_string()
            .starts_with("E608:")
    );
}

#[test]
fn tracked_bundles_match_the_current_abi() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tracked = std::process::Command::new("git")
        .current_dir(&root)
        .args(["ls-files", "-z", "--", "*.fretb", "*.fretpak"])
        .output()?;
    assert!(
        tracked.status.success(),
        "{}",
        String::from_utf8_lossy(&tracked.stderr)
    );
    assert!(!tracked.stdout.is_empty(), "no binary fixtures found");
    let profile = MountProfile::default();
    for path in std::str::from_utf8(&tracked.stdout)?.split_terminator('\0') {
        let raw = std::fs::read(root.join(path)).map_err(|err| format!("{path}: {err}"))?;
        let header = if path.ends_with(".fretpak") {
            verify_mod_fretpak_bundle(
                &raw,
                None,
                &profile,
                blake3_128_domain,
                blake3_128,
                |_, _| false,
            )
            .map(|pak| pak.header())
        } else {
            verify_fretb_envelope(&raw, None, &profile, blake3_128_domain, |_, _| false)
                .map(|(header, _)| header)
        }
        .map_err(|err| format!("{path}: {err:?}"))?;
        // Pin the fixtures independently of the reader's supported feature set.
        let required_features = match path {
            "crates/fret-base/tests/fixtures/bundle_reload.fretb"
            | "crates/fret-base/tests/fixtures/bundle_reload_layer.fretb"
            | "crates/fret-base/tests/fixtures/bundle_reload_layer_closed.fretb"
            | "crates/fret-base/tests/fixtures/bundle_reload_paint.fretb"
            | "crates/fret-base/tests/fixtures/bundle_reload_reparent.fretb"
            | "crates/fret-base/tests/fixtures/bundle_reload_structure.fretb"
            | "crates/fret-data/src/runtime/binary_fixtures/row-added-state.fretb"
            | "crates/fret-data/src/runtime/binary_fixtures/row-changed-default.fretb"
            | "crates/fret-data/src/runtime/binary_fixtures/row-renamed.fretb"
            | "crates/fret-data/src/runtime/binary_fixtures/row-retyped.fretb"
            | "crates/fret-data/src/runtime/binary_fixtures/scopes.fretb"
            | "crates/fret-data/src/runtime/binary_runtime.fretb" => ABI_FEAT_CONTROLLER_WIRE_TABLE,
            _ => 0,
        };
        assert_eq!(
            header.abi_contract,
            AbiContract {
                abi_major: 1,
                min_reader_minor: 0,
                required_features,
                semantic_epoch: 0,
            },
            "{path}"
        );
    }

    Ok(())
}
