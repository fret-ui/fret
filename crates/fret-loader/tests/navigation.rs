#![forbid(unsafe_code)]

use fret_loader::*;
use std::collections::BTreeSet;

mod support;
use support::{build_fretb, fake_digest_parts};

// The bindgen navigation test recompiles this fixture and compares the entire image.
const APP: &[u8] = include_bytes!("fixtures/navigation.fretb");

fn sections() -> Vec<SectionEntry> {
    let (header, entries) = verify_fretb_envelope(
        APP,
        None,
        &MountProfile::default(),
        blake3_128_domain,
        |_, _| false,
    )
    .unwrap();
    assert_eq!(header.role, BundleRole::App);
    entries.into_iter().flatten().collect()
}

fn section(entries: &[SectionEntry], kind: SectionKind) -> &[u8] {
    entries
        .iter()
        .find(|e| e.kind == kind)
        .unwrap()
        .slice(APP)
        .unwrap()
}

#[test]
fn mod_cannot_supply_navigation_actions_templates_or_app_expressions() {
    let entries = sections();
    let bus = verify_host_bus_bindings(section(&entries, SectionKind::HostBusBindings)).unwrap();
    assert_eq!(bus.header.action_count, 2);
    assert_eq!(bus.header.extern_count, 1);
    assert_eq!(bus.extern_slot(0).unwrap().flags(), EXTERN_FLAG_READONLY);
    let admission = [0; STATIC_ADMISSION_LEN];
    for kind in [SectionKind::HostBusBindings, SectionKind::TemplateRom] {
        let entry = entries.iter().find(|e| e.kind == kind).unwrap();
        let image = build_fretb(
            BundleRole::Mod,
            0,
            [0; 16],
            &[
                (SectionKind::StaticAdmission, 1, &admission),
                (SectionKind::StringAndSymPool, 1, b"mod"),
                (kind, entry.elem_count, entry.slice(APP).unwrap()),
                (SectionKind::ModOverrides, 0, &[0; 16]),
            ],
            None,
        );
        assert_eq!(
            verify_fretb_envelope(
                &image,
                None,
                &MountProfile::default(),
                fake_digest_parts,
                |_, _| false
            ),
            Err(LoadError::ModForbiddenBinarySection)
        );
    }
    assert_eq!(
        verify_flat_expr_dag_directory(
            section(&entries, SectionKind::FlatExprDag),
            BundleRole::Mod
        ),
        Err(LoadError::ModForbiddenBinarySection)
    );
}

#[test]
fn typed_routes_lower_to_frozen_v1_records_and_opcodes() {
    assert_eq!(&APP[..8], b"FRETB\x00\x01\x00");
    let entries = sections();
    assert!(
        entries
            .iter()
            .all(|e| e.version == 1 && (1..=14).contains(&(e.kind as u16)))
    );
    let rom = section(&entries, SectionKind::TemplateRom);
    let count = |off| u32::from_le_bytes(rom[off..off + 4].try_into().unwrap()) as usize;
    let mut bytes = &rom[16..];
    let mut tags = BTreeSet::new();
    for (skip, owners) in [(0, count(0)), (24 * (count(4) + count(8)), count(12))] {
        bytes = &bytes[skip..];
        for _ in 0..owners {
            let header = RomOwnerHeader::read(&mut bytes, DagOwnerKind::AppComponent).unwrap();
            let mut tree = RomTree::new(&mut bytes, header.binding_count).unwrap();
            for _ in 0..tree.record_count() {
                tags.insert(tree.read_record().unwrap().tag as u16);
            }
            bytes = &bytes[20 * header.binding_count..];
        }
    }
    assert!(bytes.is_empty());
    // Pin the actual wire values independently of the loader's enum definitions.
    assert_eq!(
        tags,
        BTreeSet::from([
            101, 107, 108, 136, 137, 140, 143, 145, 146, 148, 155, 166, 167, 169, 171, 172, 173,
            174, 178, 179, 187, 188, 189, 191, 193, 210
        ])
    );
    let dag = section(&entries, SectionKind::FlatExprDag);
    let (_, start) = verify_flat_expr_dag_directory(dag, BundleRole::App).unwrap();
    let opcodes: BTreeSet<_> = dag[start..]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|op| op[0])
        .collect();
    assert_eq!(
        opcodes,
        BTreeSet::from([0x01, 0x0a, 0x0d, 0x0e, 0x10, 0x12, 0x13, 0x14, 0x15, 0x20])
    );
}
