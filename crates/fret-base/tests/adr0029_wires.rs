//! Exercise the production loader with explicit wire rows while Freeze A sources
//! still use the original visual part syntax.
use fret_base::{BaseRuntime, CONTROL_TAGS, MountedParts};
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package_with_host_tags};
use fret_core::UiTree;
use fret_data::{
    DataStore, WireAttachment,
    patch::{CompiledModule, MountOptions},
    runtime::{BundleMountOptions, FretBundle},
};

fn wired() -> FretBundle {
    let source = r#"@fret(1)
component Card() {
    col { frame &surface(key: "visual") as export part panel: Skin<Paint> }
}
component Badge() {
    col { frame &surface(key: "decoy") as export part trigger: Skin<Paint> }
}
export component Main(){
    col {
        tabs &outer(key: "outer", default_value: "a") {
            row &a(key: "a")
            col &pane(key: "p", item_key: "a") {
                Card()
                tabs &inner(key: "inner", default_value: "b") {
                    row &b(key: "b")
                    col &page(key: "q", item_key: "b")
                }
            }
        }
        menu &popup(key: "popup") {
            row &toggle(key: "toggle", display: .contents) { button &action(key: "action", value: "Open") }
            col &body(key: "body") { Badge() }
        }
    }
}
"#;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", source);
    let names: Vec<_> = CONTROL_TAGS.iter().map(|s| s.tag).collect();
    let options = CompileOptions::default();
    let out = compile_package_with_host_tags(&fs, "", None, &options, &names);
    let mut bytes = out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics));
    let mut rows = Vec::new();
    for node in &out.node_sources {
        let (controller, role) = match node.handle.as_deref() {
            Some("a" | "b") => (26, 2),
            Some("pane" | "page") => (26, 3),
            Some("toggle") => (27, 1),
            Some("body") => (27, 3),
            _ => continue,
        };
        rows.push((
            node.owner,
            node.record,
            WireAttachment::from_present(controller, role).unwrap(),
        ));
    }
    rows.sort_unstable();
    assert_eq!(rows.len(), 6);
    let mut section = vec![0u8; 16];
    section[..4].copy_from_slice(&6u32.to_le_bytes());
    for (owner, record, wire) in rows {
        section.extend(owner.to_le_bytes());
        section.extend(wire.to_u16().to_le_bytes());
        section.extend(record.to_le_bytes());
    }
    let count = u16::from_le_bytes([bytes[10], bytes[11]]);
    let end = 64 + usize::from(count) * 16;
    for row in bytes[64..end].as_chunks_mut::<16>().0 {
        let offset = u32::from_le_bytes(row[8..12].try_into().unwrap());
        row[8..12].copy_from_slice(&(offset + 16).to_le_bytes());
    }
    let mut entry = Vec::new();
    entry.extend(15u16.to_le_bytes());
    entry.extend(1u16.to_le_bytes());
    entry.extend(6u32.to_le_bytes());
    entry.extend((bytes.len() as u32 + 16).to_le_bytes());
    entry.extend((section.len() as u32).to_le_bytes());
    bytes.splice(end..end, entry);
    bytes.extend(section);
    let len = bytes.len() as u32;
    bytes[10..12].copy_from_slice(&(count + 1).to_le_bytes());
    bytes[12..16].copy_from_slice(&len.to_le_bytes());
    let digest = fret_compiler::blake3_128_domain(b"fretb-v1-content", &bytes[..48], &bytes[64..]);
    bytes[48..64].copy_from_slice(&digest);
    FretBundle::from_fretb(&bytes, &options.mount_profile).unwrap()
}

#[test]
fn nominal_roles_isolate_visual_exports_and_nested_controllers() {
    let bundle = wired();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let program = CompiledModule::from_verified_bundle(bundle.clone(), CONTROL_TAGS).unwrap();
    let mut mount = program
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach(&mut tree, &mut store, &mount).unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let id = |name| tree.find_by_key(mount.root(), name).unwrap();
    assert_eq!(
        tree.control_semantics(id("action"))
            .and_then(|s| s.has_popup),
        Some(fret_core::semantics::HasPopup::Menu)
    );
    let parts = MountedParts::new(&tree, &mount, id("outer"), &CONTROL_TAGS[25]);
    let panel = WireAttachment::from_present(26, 3).unwrap();
    assert!(parts.wire_nodes(&mount, panel).eq([id("p")]));
    assert_eq!(mount.wire_owner(id("q")), Some(id("inner")));
    assert_eq!(mount.part(id("visual")), Some("panel"));
    assert_eq!(mount.controller_part(id("visual")), None);
    assert_eq!(mount.controller_part(id("decoy")), None);
    assert!(base.part_owner(id("visual")).is_none());
    assert!(base.part_owner(id("decoy")).is_none());
    assert_ne!(
        base.part_owner(id("p")).unwrap().control,
        base.part_owner(id("q")).unwrap().control
    );
    assert_eq!(base.part_owner(id("toggle")).unwrap().part.0, "trigger");
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let id = |name| tree.find_by_key(mount.root(), name).unwrap();
    assert_eq!(mount.wire_attachment(id("p")), Some(panel));
    assert_eq!(base.part_owner(id("toggle")).unwrap().part.0, "trigger");
    assert!(base.part_owner(id("visual")).is_none());
}

#[test]
fn clearing_mounted_parts_detaches_all_wire_queries() {
    let bundle = wired();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let program = CompiledModule::from_verified_bundle(bundle, CONTROL_TAGS).unwrap();
    let mount = program
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let root = tree.find_by_key(mount.root(), "outer").unwrap();
    let mut parts = MountedParts::new(&tree, &mount, root, &CONTROL_TAGS[25]);
    let panel = WireAttachment::from_present(26, 3).unwrap();
    let pane = tree.find_by_key(mount.root(), "p").unwrap();
    assert_eq!(parts.wire_attachment(&mount, pane), Some(panel));
    assert!(parts.wire_nodes(&mount, panel).next().is_some());
    let projector = fret_base::ControlProjector::new(&mut tree);
    parts.clear(&mut tree, &projector);
    assert_eq!(parts.wire_attachment(&mount, pane), None);
    assert_eq!(parts.wire_nodes(&mount, panel).count(), 0);
}

#[test]
fn nested_same_kind_wires_ignore_visual_parts_and_keep_distinct_owners() {
    let bundle = wired();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let outer = tree.find_by_key(mount.root(), "outer").unwrap();
    let inner = tree.find_by_key(mount.root(), "inner").unwrap();
    let visual = tree.find_by_key(mount.root(), "visual").unwrap();
    let page = tree.find_by_key(mount.root(), "q").unwrap();
    assert_eq!(mount.wire_owner(page), Some(inner));
    assert_ne!(mount.wire_owner(page), Some(outer));
    assert_eq!(mount.part(visual), Some("panel"));
    assert_eq!(mount.controller_part(visual), None);
}
