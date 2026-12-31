use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_loader::{
    DOMAIN_ED25519, DOMAIN_FRETPAK, DagVerification, FIRST_NOMINAL_TYPE_ID, FRETPAK_ENTRY_LEN,
    FRETPAK_HEADER_LEN, OP_BRANCH_FALSE, OP_CONST_COLOR, OP_CONST_SCALAR, OP_LOAD_PARAM,
    OP_PHI_MERGE, OP_RICH_SPAN, SafeBytes, TY_BOOL_ID, TY_STRING_ID, blake3_128,
    verify_flat_expr_dag_directory, verify_single_flat_expr_dag,
};

use super::*;

use fret_loader::{
    DOMAIN_CONTENT, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, LoadError, blake3_128_domain,
};

const APP: &str =
    "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n";
const COMPONENT: &str =
    "@fret(1)\nexport component App(active: Bool = true) {\n    text(active ? \"λ\" : \"\")\n}\n";

fn build_app(source: &str) -> Result<Vec<u8>, BundleError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", APP);
    fs.insert_text("src/main.fret", source);
    let compiled = fret_compiler::compile_package(&fs, "", None, &CompileOptions::default());
    compiled
        .fretb
        .ok_or(BundleError::Compile(compiled.diagnostics))
}

fn reseal(bytes: &mut [u8]) -> Result<(), LoadError> {
    let total = SafeBytes(bytes).u32_le(12).ok_or(INVALID)? as usize;
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        bytes.get(..FRETB_DIGEST_OFFSET).ok_or(INVALID)?,
        bytes.get(FRETB_HEADER_LEN..total).ok_or(INVALID)?,
    );
    bytes
        .get_mut(FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN)
        .ok_or(INVALID)?
        .copy_from_slice(&digest);
    Ok(())
}

const STATIC_OVERRIDE: &str = "@fret(1)\n@mod override App { part card { bg: #fff } }\n";
const ONLY_BUNDLE_OFFSET: usize = FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN;

#[test]
fn i18n_catalog_rejects_invalid_empty_and_truncated_package_domains() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", format!("{APP}[i18n]\ncanonical = 'en.ftl'\n"));
    fs.insert_text(
        "src/main.fret",
        "@fret(1)\nexport component Main() {\n    col {\n        text(t(\"hello\"))\n        text(\"\")\n    }\n}\n",
    );
    fs.insert_text("en.ftl", "hello = Hello\n");
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    let catalog = bundle.section(SectionKind::I18nCatalog).unwrap();
    let raw_symbols = bundle.section(SectionKind::StringAndSymPool).unwrap();
    let symbols = &bundle.0.verified.symbols;
    let decode = |bytes: &[u8]| catalog::Catalog::decode(Some((bytes, 1)), symbols, raw_symbols);
    let domain_at = 20 + 12;
    assert!(decode(catalog).is_ok());
    for end in domain_at..domain_at + 4 {
        assert!(decode(catalog.get(..end).unwrap()).is_err());
    }
    let mut changed = catalog.to_vec();
    changed
        .get_mut(domain_at..domain_at + 4)
        .unwrap()
        .copy_from_slice(&(u32::MAX - 1).to_le_bytes());
    assert!(decode(&changed).is_err());
    let empty = (0..SafeBytes(raw_symbols).u32_le(0).unwrap())
        .find(|&id| symbols.string(raw_symbols, id) == Some(""))
        .unwrap();
    changed
        .get_mut(domain_at..domain_at + 4)
        .unwrap()
        .copy_from_slice(&empty.to_le_bytes());
    assert!(decode(&changed).is_err());
    changed
        .get_mut(domain_at..domain_at + 4)
        .unwrap()
        .copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode(&changed).is_ok());
}

#[test]
fn round_trips_text_constants_and_exact_source_types() -> Result<(), BundleError> {
    let bundle = FretBundle::compile_single_module(COMPONENT)?;
    let bytes = build_app(COMPONENT)?;
    let loaded = FretBundle::from_fretb(&bytes, &MountProfile::default())?;
    assert_eq!(loaded.header().role, BundleRole::App);
    assert_eq!(loaded.host_bus().ok_or(INVALID)?.header.entry_port_count, 1);
    assert!(std::ptr::eq(
        loaded.text_bytes(),
        loaded.clone().text_bytes()
    ));

    let dag = (0..bundle
        .section_entry(SectionKind::FlatExprDag)
        .ok_or(INVALID)?
        .elem_count)
        .filter_map(|id| bundle.dag(id))
        .find(|dag| dag.result_ty == TY_STRING_ID)
        .ok_or(INVALID)?;
    let source = dag
        .sources()
        .find(|source| source.opcode == OP_LOAD_PARAM)
        .ok_or(INVALID)?;
    assert_eq!(source.ty, TY_BOOL_ID);
    assert_eq!(
        dag.source_type(source.opcode, source.a, source.b),
        Some(TY_BOOL_ID)
    );
    assert_eq!(dag.reg_types.len(), dag.ops.len() / 8);
    let reg_type = |opcode| {
        dag.ops
            .as_chunks::<8>()
            .0
            .iter()
            .zip(dag.reg_types)
            .find_map(|(&[code, ..], &ty)| (code == opcode).then_some(ty))
    };
    assert_eq!(reg_type(OP_BRANCH_FALSE), Some(TY_BOOL_ID));
    assert_eq!(reg_type(OP_PHI_MERGE), Some(TY_STRING_ID));
    assert!(bundle.dag(u32::MAX).is_none());

    let text = (0..bundle.0.verified.symbols.constant_count())
        .filter_map(|id| bundle.constant(id))
        .find_map(|c| match c.value {
            ConstantValue::String(text) if text.len != 0 => Some(text),
            _ => None,
        })
        .ok_or(INVALID)?;
    assert_eq!(
        SafeBytes(bundle.text_bytes()).slice(text.byte_offset(), text.len as usize),
        Some("λ".as_bytes())
    );
    Ok(())
}

#[test]
fn standalone_and_runtime_reject_the_same_unused_rich_span_operands() -> Result<(), BundleError> {
    let mut bytes = build_app(
        "@fret(1)\nexport component App(label: String) { rich_text(rich([span(label)])) }\n",
    )?;
    let profile = MountProfile::default();
    let bundle = FretBundle::from_fretb(&bytes, &profile)?;
    let entry = bundle
        .section_entry(SectionKind::FlatExprDag)
        .ok_or(INVALID)?;
    let (id, dag, span_index) = (0..entry.elem_count)
        .filter_map(|id| Some((id, bundle.dag(id)?)))
        .find_map(|(id, dag)| {
            let span = dag
                .ops
                .as_chunks::<8>()
                .0
                .iter()
                .position(|&[opcode, ..]| opcode == OP_RICH_SPAN)?;
            Some((id, dag, span))
        })
        .ok_or(INVALID)?;
    let section = entry.slice(&bytes).ok_or(INVALID)?;
    let (_, ops_base) = verify_flat_expr_dag_directory(section, BundleRole::App)?;
    let start_op = SafeBytes(section)
        .u32_le(16 + id as usize * 16)
        .ok_or(INVALID)? as usize;
    let start = entry.byte_offset as usize + ops_base + start_op * 8;
    let span = start + span_index * 8;
    let [_, flags, _, _, unused @ ..] = bytes.get_mut(span..span + 8).ok_or(INVALID)? else {
        return Err(INVALID.into());
    };
    *flags &= !0b110;
    unused.fill(0);
    reseal(&mut bytes)?;

    let verify_standalone = |candidate: &[u8]| {
        verify_single_flat_expr_dag(
            candidate.get(start..start + dag.ops.len()).ok_or(INVALID)?,
            DagVerification {
                role: BundleRole::App,
                owner_kind: dag.kind,
                allow_mod_hdr_headroom: false,
                expected_result_ty_id: dag.result_ty,
            },
            &bundle.0.verified.types,
            |opcode, a, b| match opcode {
                OP_CONST_SCALAR | OP_CONST_COLOR => Some(
                    bundle
                        .constant(dag.const_base.checked_add(u32::from(a))?)?
                        .ty,
                ),
                _ => dag.source_type(opcode, a, b),
            },
            |_, _, _, _| None,
        )
        .map(|_| ())
    };
    verify_standalone(&bytes)?;
    FretBundle::from_fretb(&bytes, &profile)?;

    for field in [4, 6] {
        let mut corrupt = bytes.clone();
        *corrupt.get_mut(span + field).ok_or(INVALID)? = 1;
        reseal(&mut corrupt)?;
        let invalid = LoadError::InvalidExprDagTopology;
        assert_eq!(verify_standalone(&corrupt), Err(invalid));
        assert!(
            matches!(FretBundle::from_fretb(&corrupt, &profile), Err(BundleError::Load(error)) if error == invalid)
        );
    }
    Ok(())
}

#[test]
fn type_table_rejects_nonzero_reserved_header_byte() -> Result<(), LoadError> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    for (kind, child_offset) in [(NominalTypeKind::List, 0u32), (NominalTypeKind::Struct, 1)] {
        bytes.extend_from_slice(&[kind as u8, 0, 0, 0]);
        bytes.extend_from_slice(&child_offset.to_le_bytes());
        bytes.extend_from_slice(&[1, 0, 0, 0]);
    }
    bytes.extend_from_slice(&(FIRST_NOMINAL_TYPE_ID + 1).to_le_bytes());
    bytes.extend_from_slice(&FIRST_NOMINAL_TYPE_ID.to_le_bytes());
    bytes.push(0);

    let _ = types::TypeTable::decode(Some((&bytes, 2)), BundleRole::App, |_| None)?;
    for reserved_offset in [17, 29] {
        let mut corrupt = bytes.clone();
        *corrupt.get_mut(reserved_offset).ok_or(INVALID)? = 1;
        assert!(matches!(
            types::TypeTable::decode(Some((&corrupt, 2)), BundleRole::App, |_| None),
            Err(LoadError::InvalidHeaderOrDigest)
        ));
    }
    Ok(())
}

fn build_archive(
    source: &str,
    image: Option<&[u8]>,
    profile: MountProfile,
) -> Result<Vec<u8>, BundleError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'mod']\n");
    fs.insert_text(
        "app/fret.toml",
        format!("{APP}[exports]\n'.' = 'src/main.fret'\n"),
    );
    fs.insert_text(
        "app/src/main.fret",
        "@fret(1)\nexport component App() { row as export part card: Skin<Paint> }\n",
    );
    fs.insert_text(
        "mod/fret.toml",
        "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n[assets]\ninclude = ['assets/*']\n",
    );
    fs.insert_text("mod/src/main.fret", source);
    if let Some(image) = image {
        fs.insert_bytes("mod/assets/tile.png", image.to_vec());
    }
    let options = CompileOptions::default().with_mount_profile(profile);
    let output = fret_compiler::compile_package(&fs, "mod", None, &options);
    output
        .fretpak
        .ok_or(BundleError::Compile(output.diagnostics))
}

fn reseal_bundle_only_archive(archive: &mut [u8]) -> Result<(), LoadError> {
    let length = u64::try_from(archive.len()).map_err(|_| INVALID)?;
    let (directory, bundle) = archive
        .split_at_mut_checked(ONLY_BUNDLE_OFFSET)
        .ok_or(INVALID)?;
    if SafeBytes(directory).u32_le(12) != Some(1) {
        return Err(INVALID);
    }
    reseal(bundle)?;
    let entry_len = u32::try_from(bundle.len()).map_err(|_| INVALID)?;
    let (header, entry) = directory
        .split_at_mut_checked(FRETPAK_HEADER_LEN)
        .ok_or(INVALID)?;
    header
        .get_mut(16..24)
        .ok_or(INVALID)?
        .copy_from_slice(&length.to_le_bytes());
    entry
        .get_mut(..16)
        .ok_or(INVALID)?
        .copy_from_slice(&blake3_128(bundle));
    entry
        .get_mut(24..28)
        .ok_or(INVALID)?
        .copy_from_slice(&entry_len.to_le_bytes());
    let digest = blake3_128_domain(DOMAIN_FRETPAK, header.get(..32).ok_or(INVALID)?, entry);
    header
        .get_mut(32..FRETPAK_HEADER_LEN)
        .ok_or(INVALID)?
        .copy_from_slice(&digest);
    Ok(())
}

#[test]
fn verifies_asset_payloads_in_a_compiler_mod_archive() -> Result<(), BundleError> {
    let profile = MountProfile::default();
    let image = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x02";
    let mut archive = build_archive(STATIC_OVERRIDE, Some(image), profile)?;
    let loaded = ModArchive::from_fretpak(&archive, &profile)?;
    assert_eq!(loaded.bundle().header().role, BundleRole::Mod);
    let descriptor = loaded.bundle().asset(0).ok_or(INVALID)?;
    assert_eq!(
        loaded.asset(descriptor.kind, &descriptor.digest),
        Some(image.as_slice())
    );
    let tighter = profile.with(|profile| profile.max_texture_dimension = 1);
    assert!(matches!(
        ModArchive::from_fretpak(&archive, &tighter),
        Err(BundleError::Load(LoadError::ModPolicyOrBoundsViolation))
    ));
    assert!(matches!(
        loaded.enforce_profile(&tighter),
        Err(BundleError::Load(LoadError::ModPolicyOrBoundsViolation))
    ));
    let exact = profile.with(|profile| {
        profile.max_mod_pak_bytes = archive.len() as u64;
        profile.max_mod_bundle_bytes = loaded.bundle().header().total_byte_len;
        profile.max_texture_dimension = 2;
    });
    loaded.enforce_profile(&exact)?;
    for tighter in [
        exact.with(|profile| profile.max_mod_pak_bytes = exact.max_mod_pak_bytes - 1),
        exact.with(|profile| profile.max_mod_bundle_bytes = exact.max_mod_bundle_bytes - 1),
    ] {
        assert!(matches!(
            loaded.enforce_profile(&tighter),
            Err(BundleError::Load(LoadError::InvalidHeaderOrDigest))
        ));
    }

    let payload_offset = SafeBytes(&archive)
        .u64_le(FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN + 16)
        .ok_or(INVALID)? as usize;
    *archive.get_mut(payload_offset).ok_or(INVALID)? ^= 1;
    assert!(matches!(
        ModArchive::from_fretpak(&archive, &profile),
        Err(BundleError::Load(LoadError::InvalidHeaderOrDigest))
    ));
    Ok(())
}

#[test]
fn rechecks_the_signature_state_under_a_tighter_profile() -> Result<(), BundleError> {
    let optional = MountProfile::default();
    let required = optional.with(|profile| profile.require_ed25519_signature = true);
    let skip_verification = optional.with(|profile| profile.verify_optional_signature = false);
    let mut bytes = build_archive(STATIC_OVERRIDE, None, optional)?;
    let unsigned = ModArchive::from_fretpak(&bytes, &skip_verification)?;
    unsigned.enforce_profile(&optional)?;
    assert!(matches!(
        unsigned.enforce_profile(&required),
        Err(BundleError::Load(LoadError::SignatureRequiredOrInvalid))
    ));

    let signature = [7; 64];
    *bytes.get_mut(ONLY_BUNDLE_OFFSET + 9).ok_or(INVALID)? |= 1;
    bytes.extend_from_slice(&signature);
    reseal_bundle_only_archive(&mut bytes)?;
    let unverified = ModArchive::from_fretpak(&bytes, &skip_verification)?;
    for profile in [optional, required] {
        assert!(matches!(
            unverified.enforce_profile(&profile),
            Err(BundleError::Load(LoadError::SignatureRequiredOrInvalid))
        ));
    }
    let verified =
        ModArchive::from_fretpak_with_signature_verifier(&bytes, &optional, |message, sig| {
            message.starts_with(DOMAIN_ED25519) && sig == &signature
        })?;
    verified.enforce_profile(&required)?;
    assert!(matches!(
        verified.enforce_profile(&required.with(|profile| {
            profile.max_mod_bundle_bytes = verified.bundle().header().total_byte_len;
        })),
        Err(BundleError::Load(LoadError::InvalidHeaderOrDigest))
    ));
    Ok(())
}

#[test]
fn rechecks_hdr_colors_and_environment_reads_even_without_the_header_hint()
-> Result<(), BundleError> {
    let sdr = MountProfile::default();
    let hdr = sdr.with(|profile| profile.allow_mod_hdr_headroom = true);
    for red in ["2.0", "$env.hdr_headroom"] {
        let source = format!(
            "@fret(1)\n@mod override App {{ part card {{ bg: linear_rgba({red}, 0.1, 0.1, 1.0) }} }}\n"
        );
        let mut bytes = build_archive(&source, None, hdr)?;
        *bytes.get_mut(ONLY_BUNDLE_OFFSET + 9).ok_or(INVALID)? &= !2;
        reseal_bundle_only_archive(&mut bytes)?;
        let loaded = ModArchive::from_fretpak(&bytes, &hdr)?;
        assert!(!loaded.bundle().header().uses_hdr_color);
        assert!(matches!(
            loaded.enforce_profile(&sdr),
            Err(BundleError::Load(LoadError::ModPolicyOrBoundsViolation))
        ));
    }
    Ok(())
}

fn synth_sfnt(units: u16, ascender: i16, descender: i16, line_gap: i16) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(136);
    bytes.extend_from_slice(b"\0\x01\0\0\0\x02\0\x20\0\x01\0\0");
    // head table record (offset 44, length 54)
    bytes.extend_from_slice(b"head");
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(&44u32.to_be_bytes());
    bytes.extend_from_slice(&54u32.to_be_bytes());
    // hhea table record (offset 100, length 36)
    bytes.extend_from_slice(b"hhea");
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(&100u32.to_be_bytes());
    bytes.extend_from_slice(&36u32.to_be_bytes());
    // head payload (54 bytes + 2 bytes alignment padding)
    bytes.extend_from_slice(b"\0\x01\0\0\0\x01\0\0");
    bytes.extend_from_slice(&[0u8; 4]);
    bytes.extend_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    bytes.extend_from_slice(&[0u8; 2]);
    bytes.extend_from_slice(&units.to_be_bytes());
    bytes.extend_from_slice(&[0u8; 36]);
    // hhea payload (36 bytes)
    bytes.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    bytes.extend_from_slice(&ascender.to_be_bytes());
    bytes.extend_from_slice(&descender.to_be_bytes());
    bytes.extend_from_slice(&line_gap.to_be_bytes());
    bytes.extend_from_slice(&[0u8; 24]);
    bytes.extend_from_slice(&1u16.to_be_bytes());
    debug_assert_eq!(bytes.len(), 136);
    bytes
}

fn read_be_u16(bytes: &[u8], offset: usize) -> u16 {
    let raw: [u8; 2] = bytes
        .get(offset..offset + 2)
        .and_then(|slice| slice.try_into().ok())
        .expect("be u16 in range");
    u16::from_be_bytes(raw)
}

fn read_be_u32(bytes: &[u8], offset: usize) -> u32 {
    let raw: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.try_into().ok())
        .expect("be u32 in range");
    u32::from_be_bytes(raw)
}

fn write_le_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), LoadError> {
    bytes
        .get_mut(offset..offset + 4)
        .ok_or(INVALID)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn synth_ttc(faces: &[&[u8]]) -> Vec<u8> {
    let num_fonts = faces.len() as u32;
    let header_len = 12 + faces.len() * 4;
    let mut dir_cursor = header_len;
    let mut dir_offsets = Vec::with_capacity(faces.len());
    for face in faces {
        let num_tables = read_be_u16(face, 4) as usize;
        dir_offsets.push(dir_cursor as u32);
        dir_cursor += 12 + num_tables * 16;
    }
    let payload_base = (dir_cursor + 3) & !3;
    let mut dirs = Vec::new();
    let mut payloads = Vec::new();
    for face in faces {
        let num_tables = read_be_u16(face, 4) as usize;
        dirs.extend_from_slice(face.get(..12).expect("sfnt header"));
        for i in 0..num_tables {
            let rec = face
                .get(12 + i * 16..12 + (i + 1) * 16)
                .expect("table record");
            let src_off = read_be_u32(rec, 8) as usize;
            let len = read_be_u32(rec, 12) as usize;
            let abs_off = (payload_base + payloads.len()) as u32;
            dirs.extend_from_slice(rec.get(..8).expect("table tag and checksum"));
            dirs.extend_from_slice(&abs_off.to_be_bytes());
            dirs.extend_from_slice(&(len as u32).to_be_bytes());
            payloads.extend_from_slice(face.get(src_off..src_off + len).expect("table payload"));
            let pad = (4 - (len & 3)) & 3;
            payloads.resize(payloads.len() + pad, 0);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"ttcf");
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&num_fonts.to_be_bytes());
    for off in dir_offsets {
        out.extend_from_slice(&off.to_be_bytes());
    }
    out.extend_from_slice(&dirs);
    out.resize(payload_base, 0);
    out.extend_from_slice(&payloads);
    out
}

#[test]
fn ttc_bundle_round_trips_shared_asset_families_metrics_and_face_indices() -> Result<(), BundleError>
{
    let face0 = synth_sfnt(1_000, 800, -200, 100);
    let face1 = synth_sfnt(2_048, 1_800, -400, 200);
    let latin = synth_sfnt(1_000, 750, -250, 50);
    let ttc = synth_ttc(&[&face0, &face1]);

    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        format!(
            "{APP}\n[fonts.families]\n\"Alpha\" = {{ files = [{{ path = \"fonts/cjk.ttc\", face_index = 0 }}], fallback = [\"Beta\"] }}\n\"Beta\" = {{ files = [{{ path = \"fonts/cjk.ttc\", face_index = 1 }}], fallback = [\"Gamma\"] }}\n\"Gamma\" = {{ files = [\"fonts/latin.ttf\", {{ path = \"fonts/cjk.ttc\", face_index = 1 }}], fallback = [\"Alpha\"] }}\n"
        ),
    );
    fs.insert_text(
        "src/main.fret",
        "@fret(1)\nexport component App() {\n    col {\n        text(\"a\", font_family: \"Alpha\")\n        text(\"b\", font_family: \"Beta\")\n        text(\"c\", font_family: \"Gamma\")\n    }\n}\n",
    );
    fs.insert_bytes("fonts/cjk.ttc", ttc);
    fs.insert_bytes("fonts/latin.ttf", latin.clone());

    let compiled = fret_compiler::compile_package(&fs, "", None, &CompileOptions::default());
    let bytes = compiled
        .fretb
        .ok_or(BundleError::Compile(compiled.diagnostics))?;
    let loaded = FretBundle::from_fretb(&bytes, &MountProfile::default())?;

    assert_eq!(loaded.asset_count(), 2, "cjk.ttc deduplicated + latin.ttf");
    assert_eq!(loaded.font_count(), 3);
    assert_eq!(loaded.font_family(0), Some("Alpha"));
    assert_eq!(loaded.font_family(1), Some("Beta"));
    assert_eq!(loaded.font_family(2), Some("Gamma"));
    assert_eq!(loaded.font_family(3), None);

    let alpha_faces = loaded.font_asset_faces(0).ok_or(INVALID)?;
    let beta_faces = loaded.font_asset_faces(1).ok_or(INVALID)?;
    let gamma_faces = loaded.font_asset_faces(2).ok_or(INVALID)?;
    assert_eq!(alpha_faces, vec![FontAssetRef::new(0, 0)]);
    assert_eq!(beta_faces, vec![FontAssetRef::new(0, 1)]);
    assert_eq!(
        gamma_faces,
        vec![FontAssetRef::new(1, 0), FontAssetRef::new(0, 1)]
    );
    assert!(loaded.font_asset_faces(3).is_none());

    assert_eq!(loaded.font_metrics(0), Some([0.8, 0.2, 0.1, 1_000.0]));
    assert_eq!(
        loaded.font_metrics(1),
        Some([1_800.0 / 2_048.0, 400.0 / 2_048.0, 200.0 / 2_048.0, 2_048.0])
    );
    assert_eq!(loaded.font_metrics(2), Some([0.75, 0.25, 0.05, 1_000.0]));

    // Non-TTC bundle keeps flags == 0 and still returns face_index == 0 via font_asset_faces.
    let mut non_ttc_fs = MemoryPackageFs::new();
    non_ttc_fs.insert_text(
        "fret.toml",
        format!("{APP}\n[fonts.families]\n\"UI\" = {{ files = [\"fonts/latin.ttf\"], fallback = [\"UI\"] }}\n"),
    );
    non_ttc_fs.insert_text(
        "src/main.fret",
        "@fret(1)\nexport component App() { text(\"hi\", font_family: \"UI\") }\n",
    );
    non_ttc_fs.insert_bytes("fonts/latin.ttf", latin);
    let non_ttc = FretBundle::compile_package(&non_ttc_fs, "", None, &CompileOptions::default())?;
    let raw_non_ttc = non_ttc
        .section(SectionKind::AssetAndFontTable)
        .ok_or(INVALID)?;
    assert_eq!(SafeBytes(raw_non_ttc).u32_le(8), Some(0));
    assert_eq!(non_ttc.font_family(0), Some("UI"));
    assert_eq!(
        non_ttc.font_asset_faces(0),
        Some(vec![FontAssetRef::new(0, 0)])
    );
    Ok(())
}

#[test]
fn asset_and_font_table_rejects_unknown_flags_reserved_and_truncated_face_indices()
-> Result<(), BundleError> {
    let face0 = synth_sfnt(1_000, 800, -200, 100);
    let face1 = synth_sfnt(2_048, 1_800, -400, 200);
    let ttc = synth_ttc(&[&face0, &face1]);

    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        format!(
            "{APP}\n[fonts.families]\n\"SC\" = {{ files = [{{ path = \"fonts/cjk.ttc\", face_index = 0 }}], fallback = [\"TC\"] }}\n\"TC\" = {{ files = [{{ path = \"fonts/cjk.ttc\", face_index = 1 }}], fallback = [\"SC\"] }}\n"
        ),
    );
    fs.insert_text(
        "src/main.fret",
        "@fret(1)\nexport component App() { col { text(\"a\", font_family: \"SC\"); text(\"b\", font_family: \"TC\") } }\n",
    );
    fs.insert_bytes("fonts/cjk.ttc", ttc);

    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default())?;
    let raw_section = bundle
        .section(SectionKind::AssetAndFontTable)
        .ok_or(INVALID)?;
    let raw_symbols = bundle
        .section(SectionKind::StringAndSymPool)
        .ok_or(INVALID)?;
    let symbols = &bundle.0.verified.symbols;
    let strings = |id| symbols.string(raw_symbols, id);
    let asset_count = bundle.asset_count();

    assert!(pools::AssetPool::decode(Some((raw_section, asset_count)), strings).is_ok());

    // Unknown flag bits in bytes 8..12 must be rejected.
    for bad_flags in [2u32, 3, 1 << 31] {
        let mut mutated = raw_section.to_vec();
        write_le_u32(&mut mutated, 8, bad_flags)?;
        assert_eq!(
            pools::AssetPool::decode(Some((&mutated, asset_count)), strings).err(),
            Some(LoadError::InvalidHeaderOrDigest)
        );
    }

    // Non-zero reserved bytes 12..16 must be rejected.
    let mut bad_reserved = raw_section.to_vec();
    *bad_reserved.get_mut(12).ok_or(INVALID)? = 1;
    assert_eq!(
        pools::AssetPool::decode(Some((&bad_reserved, asset_count)), strings).err(),
        Some(LoadError::InvalidHeaderOrDigest)
    );

    // Clearing flags without removing face_indices leaves trailing bytes -> rejected.
    let mut cleared_flags = raw_section.to_vec();
    write_le_u32(&mut cleared_flags, 8, 0)?;
    assert_eq!(
        pools::AssetPool::decode(Some((&cleared_flags, asset_count)), strings).err(),
        Some(LoadError::InvalidHeaderOrDigest)
    );

    // Truncating face_indices bytes must be rejected.
    for trim in [1usize, 4, 8] {
        let truncated = raw_section
            .get(..raw_section.len().checked_sub(trim).ok_or(INVALID)?)
            .ok_or(INVALID)?;
        assert_eq!(
            pools::AssetPool::decode(Some((truncated, asset_count)), strings).err(),
            Some(LoadError::InvalidHeaderOrDigest)
        );
    }

    // End-to-end resealed .fretb with unknown flag bit in AssetAndFontTable fails FretBundle::from_fretb.
    let mut fretb = bundle.as_fretb().ok_or(INVALID)?.to_vec();
    let entry = bundle
        .section_entry(SectionKind::AssetAndFontTable)
        .ok_or(INVALID)?;
    let flag_off = entry.byte_offset as usize + 8;
    write_le_u32(&mut fretb, flag_off, 3)?;
    reseal(&mut fretb)?;
    assert!(matches!(
        FretBundle::from_fretb(&fretb, &MountProfile::default()),
        Err(BundleError::Load(LoadError::InvalidHeaderOrDigest))
    ));

    // P2-5: AssetPool::decode enforces `face_index < MAX_TTC_FONTS` (1024).
    // Locate family 0's face_index word inside AssetAndFontTable:
    // header(16) + 1*asset(32) + 2*metrics(32) + font_hdr(12) + 1*file_id(4) = offset 96.
    let face_idx_off = 16 + 32 + 32 + 12 + 4;
    let mut max_valid = raw_section.to_vec();
    write_le_u32(&mut max_valid, face_idx_off, fret_loader::MAX_TTC_FONTS - 1)?;
    assert!(pools::AssetPool::decode(Some((&max_valid, asset_count)), strings).is_ok());
    for bad_face_index in [fret_loader::MAX_TTC_FONTS, u32::MAX] {
        let mut oob_face = raw_section.to_vec();
        write_le_u32(&mut oob_face, face_idx_off, bad_face_index)?;
        assert_eq!(
            pools::AssetPool::decode(Some((&oob_face, asset_count)), strings).err(),
            Some(LoadError::ModPolicyOrBoundsViolation)
        );
    }

    // P1-1: Stale/old ABI fingerprint triggers IncompatibleAbiFingerprint (`E609`) for PsoCache recompile.
    let mut stale_fp = bundle.as_fretb().ok_or(INVALID)?.to_vec();
    *stale_fp
        .get_mut(fret_loader::FRETB_ABI_FINGERPRINT_OFFSET)
        .ok_or(INVALID)? ^= 0x01;
    reseal(&mut stale_fp)?;
    let err = FretBundle::from_fretb(&stale_fp, &MountProfile::default()).unwrap_err();
    assert!(matches!(
        err,
        BundleError::Load(LoadError::IncompatibleAbiFingerprint)
    ));
    assert_eq!(err.diagnostic_code(), "E609");
    Ok(())
}
