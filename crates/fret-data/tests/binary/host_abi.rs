use std::sync::{Arc, Mutex};

use fret_core::{
    ChangeSource, EventKind, FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, TreeId,
    UiAction, UiTree,
};
use fret_data::{
    DataStore, UiValue,
    patch::{
        BundleHostBindings, CompiledBundleOptions, CompiledModule, ReloadDecision,
        ReloadResetReason,
    },
    runtime::{BundleError, BundleMountOptions, FretBundle},
};
use fret_loader::{
    ENTRY_PORT_FLAG_INOUT, EntryPortKind, NULLABLE_TYPE_BIT, NominalTypeKind, TAINT_OUTER_SECRET,
    TY_BOOL_ID, TY_INT_ID, TY_STRING_ID, blake3_64,
};
use fret_render::Color;

const INITIAL: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/host_abi.fretb");
const PAINT: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/host_abi_paint.fretb");
const STRUCTURE: &[u8] =
    include_bytes!("../../src/runtime/binary_fixtures/host_abi_structure.fretb");
const INCOMPATIBLE: &[u8] = include_bytes!("../../src/runtime/binary_runtime.fretb");

fn load(bytes: &[u8]) -> FretBundle {
    FretBundle::from_fretb(bytes, &Default::default()).unwrap()
}

fn host_store() -> (DataStore, [fret_data::PathId; 2]) {
    let mut store = DataStore::new();
    let paths = ["host.contact", "host.enabled"].map(|name| store.path(name));
    assert!(store.set(paths[0], UiValue::List(["Ada".into(), 7.into()].into())));
    assert!(store.set(paths[1], true.into()));
    (store, paths)
}

#[cfg(feature = "source")]
#[test]
fn host_abi_fixtures_match_the_compiler() {
    let source =
        include_str!("../../src/runtime/binary_fixtures/host_abi.fret").replace("\r\n", "\n");
    for (text, bytes) in [
        (source.clone(), INITIAL),
        (source.replace("#102030", "#405060"), PAINT),
        (
            source
                .replace("text &obsolete(\"Old\")", "frame &added(w: 12px)")
                .replace(
                    "emit choose(contact.count)",
                    "emit choose(contact.count + 1)",
                ),
            STRUCTURE,
        ),
    ] {
        let mut fs = fret_compiler::MemoryPackageFs::new();
        fs.insert_text(
            "fret.toml",
            "[package]\nname = 'app'\nversion = '0.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        fs.insert_text("src/main.fret", &text);
        let output = fret_compiler::compile_package(&fs, "", None, &Default::default());
        assert!(
            output.fretb.as_deref() == Some(bytes),
            "{:?}",
            output.diagnostics
        );
    }
}

#[test]
fn binary_tables_reflect_unbound_declarations_and_mounted_authority() {
    let image = load(INITIAL);
    let module = CompiledModule::from_verified_bundle(image.clone(), &[]).unwrap();
    let hash = image.host_schema_hash().unwrap();
    assert_eq!(hash, image.header().binding_hash);
    assert_eq!(image.entry_names().unwrap(), ["Main"]);
    assert!(image.entry_ports("Missing").is_err());

    let externs = image.externs().unwrap();
    let [contact, credential, enabled] = externs.as_slice() else {
        panic!("unexpected extern table {externs:?}");
    };
    for (decl, name) in externs
        .iter()
        .zip(["host.contact", "host.credential", "host.enabled"])
    {
        assert_eq!(decl.name, name);
        assert_eq!(decl.descriptor.key_hash, blake3_64(name.as_bytes()));
        assert_ne!(decl.descriptor.type_layout_hash, 0);
    }
    assert!(contact.is_read_only());
    assert!(!contact.is_secret() && !contact.allows_writeback());
    assert!(credential.is_secret() && !credential.allows_writeback());
    assert_eq!(image.taint(credential.type_id), Some(TAINT_OUTER_SECRET));
    assert!(module.bundle_host_type(credential.type_id).is_none());
    assert_eq!(enabled.type_id, TY_BOOL_ID);
    assert!(!enabled.is_read_only() && enabled.allows_writeback());
    assert_eq!(
        module.public_bundle_externs().unwrap(),
        [
            ("host.contact", true, contact.type_id),
            ("host.enabled", false, TY_BOOL_ID),
        ]
    );
    let record = module.bundle_host_type(contact.type_id).unwrap();
    assert_eq!(record.kind(), Some(NominalTypeKind::Struct));
    assert_eq!(record.child_count(), Some(2));
    assert_eq!(record.child_type(0), Some(TY_STRING_ID));
    assert_eq!(record.child_type(1), Some(TY_INT_ID));
    assert_eq!(record.child_type(2), None);
    assert!(record.name().is_none() && record.child_name(0).is_none());

    let actions = image.actions();
    let [choose, fault, unused] = actions.as_slice() else {
        panic!("unexpected action table {actions:?}");
    };
    assert_eq!(choose.name, Some("host.choose"));
    assert_eq!(choose.payload_type, Some(TY_INT_ID | NULLABLE_TYPE_BIT));
    assert_eq!(
        module.bundle_action_type("host.choose"),
        choose.payload_type
    );
    assert_eq!(fault.name, Some("host.fault"));
    assert_eq!(fault.payload_type, None);
    assert_eq!(unused.name, None);
    assert_ne!(unused.descriptor.payload_layout_hash, 0);
    assert_eq!(
        module.action_descriptor("host.unused"),
        Some(unused.descriptor)
    );
    assert_eq!(module.action_descriptor("host.missing"), None);

    let ports = image.entry_ports("Main").unwrap();
    assert_eq!(
        ports
            .iter()
            .map(|port| port.name.unwrap())
            .collect::<Vec<_>>(),
        ["limit", "selected", "selection", "total"]
    );
    let [limit, selected, selection, total] = ports.as_slice() else {
        panic!("unexpected port table {ports:?}");
    };
    for port in &ports {
        assert_eq!(port.descriptor.comp_name_hash, blake3_64(b"Main"));
        assert_eq!(
            port.descriptor.port_name_hash,
            blake3_64(port.name.unwrap().as_bytes())
        );
    }
    assert_eq!(limit.descriptor.port_kind, EntryPortKind::CompParam);
    assert_eq!(limit.type_id, Some(TY_INT_ID));
    assert_eq!(selected.descriptor.flags, ENTRY_PORT_FLAG_INOUT);
    assert_eq!(selected.type_id, Some(TY_BOOL_ID));
    assert_eq!(selection.descriptor.port_kind, EntryPortKind::Event);
    assert_eq!(
        selection.event_fields,
        [(Some("name"), TY_STRING_ID), (Some("count"), TY_INT_ID)]
    );
    assert_eq!(total.descriptor.port_kind, EntryPortKind::Out);
    assert_eq!(total.type_id, Some(TY_INT_ID));

    let mut tree = UiTree::new();
    let (mut store, paths) = host_store();
    let mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &paths,
                actions: &["host.choose"],
                host_schema_hash: Some(hash),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(mount.entry_name(), "Main");
    assert_eq!(mount.host_schema_hash(), hash);
    assert_eq!(mount.externs().unwrap(), externs);
    assert_eq!(mount.actions(), actions);
    assert_eq!(mount.reflected_entry_ports().unwrap(), ports);
    assert_eq!(
        mount.entry_ports(),
        ports.iter().map(|p| p.descriptor).collect::<Vec<_>>()
    );
    assert_eq!(
        mount.extern_path(contact.descriptor.slot_id.try_into().unwrap()),
        Some(paths[0])
    );
    assert_eq!(
        mount.writeback_channel(contact.descriptor.slot_id.try_into().unwrap()),
        None
    );
    assert_eq!(
        mount.writeback_channel(enabled.descriptor.slot_id.try_into().unwrap()),
        Some(paths[1])
    );
    assert!(mount.action(choose.descriptor.action_id).is_some());
    assert!(mount.action(fault.descriptor.action_id).is_none());
    assert_eq!(mount.output(total.descriptor.port_id), Some(&9.into()));
}

#[test]
fn binary_hot_swap_reports_paint_and_structural_impact_and_rejects_bad_images() {
    let (initial, paint, structure) = (load(INITIAL), load(PAINT), load(STRUCTURE));
    let hash = initial.host_schema_hash();
    assert_eq!(hash, paint.host_schema_hash());
    assert_eq!(hash, structure.host_schema_hash());
    let mut tree = UiTree::new();
    let (mut store, paths) = host_store();
    let options = BundleMountOptions {
        extern_paths: &paths,
        actions: &["host.choose"],
        ..Default::default()
    };
    let mut mount = initial
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let root = mount.root();
    let [accent, editor, obsolete, choose] =
        ["accent", "editor", "obsolete", "choose"].map(|name| mount.named_node(name).unwrap());
    let generation = mount.structure_generation();
    let occupant = tree.occupant_id(editor).unwrap();
    let paint_report = mount
        .reload_with_impact(
            &paint,
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                host_schema_hash: hash,
                ..options
            },
        )
        .unwrap();
    assert_eq!(
        tree.style(accent).unwrap().background,
        Color::from_hex("#405060").unwrap()
    );
    assert_eq!(mount.structure_generation(), generation);
    assert!(paint_report.entering.is_empty());
    assert!(
        paint_report
            .survivors
            .iter()
            .all(|item| item.current == Some(item.previous)
                && item.decision == ReloadDecision::Preserve
                && item.resources.event_route == ReloadDecision::Preserve
                && item.current_site.is_none())
    );

    assert!(tree.trigger(choose, &EventKind::Click, ChangeSource::Programmatic));
    let report = mount
        .reload_with_impact(&structure, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.root(), root);
    assert_eq!(mount.named_node("editor"), Some(editor));
    assert_eq!(tree.occupant_id(editor), Some(occupant));
    assert_eq!(tree.kind(obsolete), None);
    assert_eq!(report.entering, [mount.named_node("added").unwrap()]);
    let removed = report
        .survivors
        .iter()
        .find(|item| item.previous == obsolete)
        .unwrap();
    assert_eq!(removed.decision, ReloadDecision::Remove);
    assert_eq!(removed.current, None);
    let route = report
        .survivors
        .iter()
        .find(|item| item.previous == choose)
        .unwrap();
    assert_eq!(route.current, Some(choose));
    assert_eq!(
        route.resources.event_route,
        ReloadDecision::Reset(ReloadResetReason::RouteChanged)
    );
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions
            .is_empty()
    );

    let revision = store.value_revision();
    let children = tree.children(root).to_vec();
    let count = tree.len();
    let generation = mount.structure_generation();
    let err = mount
        .reload(&load(INCOMPATIBLE), "Main", &mut tree, &mut store, options)
        .unwrap_err();
    assert_eq!(err.diagnostic_code(), "E609");
    let err = mount
        .reload(&structure, "Missing", &mut tree, &mut store, options)
        .unwrap_err();
    assert_eq!(err.diagnostic_code(), "E408");
    let mut corrupt = STRUCTURE.to_vec();
    corrupt[40] ^= 1;
    let reload = (|| -> Result<(), BundleError> {
        let candidate = FretBundle::from_fretb(&corrupt, &Default::default())?;
        mount.reload(&candidate, "Main", &mut tree, &mut store, options)
    })();
    assert!(reload.is_err());
    assert_eq!(store.value_revision(), revision);
    assert_eq!(mount.host_schema_hash(), hash.unwrap());
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(tree.children(root), children);
    assert_eq!(tree.len(), count);
    assert_eq!(tree.occupant_id(editor), Some(occupant));
    assert!(tree.trigger(choose, &EventKind::Click, ChangeSource::Programmatic));
    assert!(matches!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>()
            .as_slice(),
        [UiAction::Trigger {
            payload: Some(UiValue::I64(8)),
            ..
        }]
    ));
}

#[derive(Default)]
struct Diagnostics(Mutex<Vec<FrameDiagnosticRecord>>);

impl FrameDiagnosticSink for Diagnostics {
    fn on_stage_boundary(
        &self,
        _: TreeId,
        _: u64,
        _: FrameStage,
        records: &[FrameDiagnosticRecord],
    ) {
        self.0.lock().unwrap().extend_from_slice(records);
    }
}

#[test]
fn source_free_facade_reloads_and_inspects_without_source_locations() {
    let hash = load(INITIAL).host_schema_hash();
    let module = |bytes, pin| {
        CompiledModule::from_verified_bundle_with_options(
            load(bytes),
            &[],
            CompiledBundleOptions {
                bindings: BundleHostBindings {
                    externs: vec!["host.contact".into(), "host.enabled".into()],
                    actions: vec!["host.choose".into(), "host.fault".into()],
                    host_schema_hash: pin,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap()
    };
    let mut tree = UiTree::new();
    let diagnostics = Arc::new(Diagnostics::default());
    tree.set_diagnostic_sink(Some(diagnostics.clone()));
    let (mut store, paths) = host_store();
    let mut mount = module(INITIAL, hash)
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let [caption, fault] = ["caption", "fault"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(mount.host_schema_hash(), hash);
    assert_eq!(
        mount.reflected_entry_ports().unwrap(),
        load(INITIAL).entry_ports("Main").unwrap()
    );
    assert_eq!(mount.source_span(caption), None);
    assert!(
        mount
            .mounted_bundle()
            .unwrap()
            .node_source_key(caption)
            .is_some()
    );
    assert_eq!(mount.property_source(caption, "content"), None);
    mount
        .inspect_style(&mut tree, &mut store, Some(caption))
        .unwrap();
    assert!(mount.style_trace(&tree, &store, caption).unwrap().any(|(_, value, _, reads)|
        value == Some(&UiValue::from("Ada")) && reads == [paths[0]]));

    let instance = mount.root_instance();
    assert!(mount.set_local(&mut store, instance, "draft", "Edited".into()));
    let path = mount.local_path(instance, "draft").unwrap();
    let next = module(STRUCTURE, None);
    mount
        .reload_module(&mut tree, &mut store, Arc::clone(&next))
        .unwrap();
    let report = mount.reload_impact().unwrap().clone();
    assert_eq!(report.entering, [mount.named_node("added").unwrap()]);
    assert!(
        report
            .survivors
            .iter()
            .all(|item| item.current_site.is_none())
    );
    assert_eq!(mount.local_path(instance, "draft"), Some(path));
    assert_eq!(store.get(path), Some(&"Edited".into()));
    assert_eq!(mount.named_node("caption"), Some(caption));
    assert!(
        mount
            .reload_module(&mut tree, &mut store, module(INCOMPATIBLE, None))
            .unwrap_err()
            .to_string()
            .contains("E609")
    );
    assert!(Arc::ptr_eq(mount.module(), &next));
    assert_eq!(mount.reload_impact(), Some(&report));
    assert_eq!(store.get(path), Some(&"Edited".into()));

    assert_eq!(mount.named_node("fault"), Some(fault));
    assert!(tree.trigger(fault, &EventKind::Click, ChangeSource::Programmatic));
    assert!(
        store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .actions
            .is_empty()
    );
    tree.flush_diagnostics(1, FrameStage::Publication);
    let records = diagnostics.0.lock().unwrap();
    let faults: Vec<_> = records
        .iter()
        .filter(|record| matches!(record, FrameDiagnosticRecord::Fault { .. }))
        .collect();
    assert!(
        matches!(faults.as_slice(), [FrameDiagnosticRecord::Fault {
        node, span: None, message: "expression value has an incompatible type", ..
    }] if *node == fault),
        "{faults:?}"
    );
}
