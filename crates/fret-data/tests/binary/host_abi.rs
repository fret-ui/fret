use std::sync::{Arc, Mutex};

use fret_core::{
    ChangeSource, EventKind, FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, TreeId,
    UiAction, UiTree,
};
use fret_data::{
    ActionWireEnvelope, ActionWireError, DataStore, UiValue,
    patch::{
        BundleHostBindings, CompiledBundleOptions, CompiledModule, ReloadDecision,
        ReloadResetReason,
    },
    runtime::{BundleError, BundleMountOptions, FretBundle},
};
use fret_loader::{
    ENTRY_PORT_FLAG_INOUT, EntryPortKind, NULLABLE_TYPE_BIT, NominalTypeKind, TY_BOOL_ID,
    TY_INT_ID, TY_STRING_ID, blake3_64,
};
use fret_render::Color;

const INITIAL: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/host_abi.fretb");
const PAINT: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/host_abi_paint.fretb");
const STRUCTURE: &[u8] =
    include_bytes!("../../src/runtime/binary_fixtures/host_abi_structure.fretb");
const INCOMPATIBLE: &[u8] = include_bytes!("../../src/runtime/binary_runtime.fretb");
const NULLABLE_PORTS: &[u8] = include_bytes!("fixtures/nullable_ports.fretb");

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
    let binary_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/runtime/binary_fixtures");
    for (file, text, bytes) in [
        ("host_abi.fretb", source.clone(), INITIAL),
        (
            "host_abi_paint.fretb",
            source.replace("#102030", "#405060"),
            PAINT,
        ),
        (
            "host_abi_structure.fretb",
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
        if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
            std::fs::write(binary_dir.join(file), output.fretb.as_deref().unwrap()).unwrap();
            continue;
        }
        assert!(
            output.fretb.as_deref() == Some(bytes),
            "{:?}",
            output.diagnostics
        );
    }
}

fn check_nullable_ports(image: &FretBundle) {
    let ports = image.entry_ports("Main").unwrap();
    let port = |name| ports.iter().find(|port| port.name() == Some(name)).unwrap();
    let externs = image.externs().unwrap();
    let contact = externs
        .iter()
        .find(|external| external.name() == "host.contact")
        .unwrap();
    let nullable = externs
        .iter()
        .find(|external| external.name() == "host.maybe_contact")
        .unwrap();
    assert_eq!(nullable.type_id(), contact.type_id() | NULLABLE_TYPE_BIT);
    assert_ne!(
        nullable.descriptor().type_layout_hash(),
        contact.descriptor().type_layout_hash()
    );
    for name in ["person", "shared"] {
        assert_eq!(port(name).type_id(), Some(nullable.type_id()));
        assert_eq!(
            port(name).descriptor().type_layout_hash(),
            nullable.descriptor().type_layout_hash()
        );
    }
    assert_eq!(port("shared").descriptor().port_kind(), EntryPortKind::Out);
    assert_eq!(port("changed").event_fields(), [(None, nullable.type_id())]);
    assert_eq!(port("changed").type_id(), Some(nullable.type_id()));
    for (name, variants) in [("mode", 2), ("unread", 1)] {
        assert!(port(name).descriptor().type_layout_hash() != 0);
        let ty = port(name).type_id().unwrap();
        assert_ne!(ty & NULLABLE_TYPE_BIT, 0, "{name}");
        assert_eq!(
            image.nominal_kind(ty),
            Some(NominalTypeKind::Enum),
            "{name}"
        );
        assert_eq!(image.child_count(ty), Some(variants), "{name}");
    }
    assert!(port("selected").descriptor().type_layout_hash() != 0);
    assert_eq!(port("selected").type_id(), None);
    assert_eq!(
        port("selected").descriptor().port_kind(),
        EntryPortKind::Out
    );
    assert_eq!(
        port("selected").descriptor().type_layout_hash(),
        port("mode").descriptor().type_layout_hash()
    );
    assert_ne!(
        port("unread").descriptor().type_layout_hash(),
        port("mode").descriptor().type_layout_hash()
    );
}

#[test]
fn nullable_entry_ports_reflect_only_proven_declared_types() {
    check_nullable_ports(&load(NULLABLE_PORTS));
}

#[cfg(feature = "source")]
#[test]
fn nullable_entry_port_reflection_matches_the_compiler_abi() {
    let output = super::compile_fixture(include_str!("fixtures/nullable_ports.fret"));
    if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/binary/fixtures/nullable_ports.fretb");
        std::fs::write(path, output.fretb.as_deref().unwrap()).unwrap();
    } else {
        assert!(
            output.fretb.as_deref() == Some(NULLABLE_PORTS),
            "{:?}",
            output.diagnostics
        );
    }
    let compiled = load(output.fretb.as_deref().unwrap());
    check_nullable_ports(&compiled);
    let read = compiled.entry_ports("Main").unwrap();
    let bus = compiled.host_bus().unwrap();
    assert_eq!(
        read.iter()
            .map(|port| port.descriptor())
            .collect::<Vec<_>>(),
        (0..bus.header.entry_port_count as usize)
            .map(|index| bus.entry_port(index).unwrap())
            .collect::<Vec<_>>()
    );
}

#[test]
fn cooked_manifests_keep_host_declarations_and_report_unavailable_source_contracts() {
    let image = load(INITIAL);
    let hash = image.host_schema_hash().unwrap();
    let module = super::module(INITIAL, Default::default());
    assert_eq!(module.host_schema_hash_bytes(), Some(hash));
    assert_eq!(
        module.host_schema_hash(),
        u64::from_le_bytes(hash[..8].try_into().unwrap())
    );
    let manifest = module.manifest_all().unwrap();
    let names = |entries: &[fret_data::blueprint::ManifestEntry]| {
        entries
            .iter()
            .map(|entry| entry.name().clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(manifest.templates()), ["Main"]);
    assert_eq!(
        names(manifest.read_paths()),
        ["host.contact", "host.credential", "host.enabled"]
    );
    assert_eq!(names(manifest.write_paths()), ["host.enabled"]);
    assert_eq!(names(manifest.actions()), ["host.choose", "host.fault"]);
    assert!(
        !module
            .analyze_with_tokens(["palette.color"])
            .analysis_available
    );

    let mut actions = fret_data::ActionInterner::default();
    let known = actions.intern("host.unused");
    let unknown = actions.intern("host.missing");
    assert!(matches!(
        ActionWireEnvelope::from_action_with_schema(&actions, known, None, &module),
        Err(ActionWireError::SchemaUnavailable)
    ));
    assert!(matches!(
        ActionWireEnvelope::from_action_with_schema(&actions, unknown, None, &module),
        Err(ActionWireError::UnknownAction)
    ));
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
        assert_eq!(decl.name(), name);
        assert_eq!(decl.descriptor().key_hash(), blake3_64(name.as_bytes()));
        assert_ne!(decl.descriptor().type_layout_hash(), 0);
    }
    assert!(contact.is_read_only() && !contact.allows_writeback());
    assert!(credential.is_read_only() && !credential.allows_writeback());
    assert_eq!(credential.type_id(), TY_STRING_ID);
    assert_eq!(enabled.type_id(), TY_BOOL_ID);
    assert!(!enabled.is_read_only() && enabled.allows_writeback());
    assert_eq!(
        module.public_bundle_externs().unwrap(),
        [
            ("host.contact", true, contact.type_id()),
            ("host.credential", true, TY_STRING_ID),
            ("host.enabled", false, TY_BOOL_ID),
        ]
    );
    let record = module.bundle_host_type(contact.type_id()).unwrap();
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
    assert_eq!(choose.name(), Some("host.choose"));
    assert_eq!(choose.payload_type(), Some(TY_INT_ID | NULLABLE_TYPE_BIT));
    assert_eq!(
        module.bundle_action_type("host.choose"),
        choose.payload_type()
    );
    assert_eq!(fault.name(), Some("host.fault"));
    assert_eq!(fault.payload_type(), None);
    assert_eq!(unused.name(), None);
    assert_ne!(unused.descriptor().payload_layout_hash(), 0);
    assert_eq!(
        module.action_descriptor("host.unused"),
        Some(unused.descriptor())
    );
    assert_eq!(module.action_descriptor("host.missing"), None);

    let ports = image.entry_ports("Main").unwrap();
    assert_eq!(
        ports
            .iter()
            .map(|port| port.name().unwrap())
            .collect::<Vec<_>>(),
        ["limit", "selected", "selection", "total"]
    );
    let [limit, selected, selection, total] = ports.as_slice() else {
        panic!("unexpected port table {ports:?}");
    };
    for port in &ports {
        assert_eq!(port.descriptor().comp_name_hash(), blake3_64(b"Main"));
        assert_eq!(
            port.descriptor().port_name_hash(),
            blake3_64(port.name().unwrap().as_bytes())
        );
    }
    assert_eq!(limit.descriptor().port_kind(), EntryPortKind::CompParam);
    assert_eq!(limit.type_id(), Some(TY_INT_ID));
    assert_eq!(selected.descriptor().flags(), ENTRY_PORT_FLAG_INOUT);
    assert_eq!(selected.type_id(), Some(TY_BOOL_ID));
    assert_eq!(selection.descriptor().port_kind(), EntryPortKind::Event);
    assert_eq!(
        selection.event_fields(),
        [(Some("name"), TY_STRING_ID), (Some("count"), TY_INT_ID)]
    );
    assert_eq!(total.descriptor().port_kind(), EntryPortKind::Out);
    assert_eq!(total.type_id(), Some(TY_INT_ID));

    let mut tree = UiTree::new();
    let (mut store, paths) = host_store();
    let mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with_actions(&["host.choose"])
                .with(|options| options.host_schema_hash = Some(hash)),
        )
        .unwrap();
    assert_eq!(mount.entry_name(), "Main");
    assert_eq!(mount.host_schema_hash(), hash);
    assert_eq!(mount.externs().unwrap(), externs);
    assert_eq!(mount.actions(), actions);
    assert_eq!(mount.reflected_entry_ports().unwrap(), ports);
    assert_eq!(
        mount.entry_ports(),
        ports.iter().map(|p| p.descriptor()).collect::<Vec<_>>()
    );
    assert_eq!(
        mount.extern_path(contact.descriptor().slot_id().try_into().unwrap()),
        Some(paths[0])
    );
    assert_eq!(
        mount.writeback_channel(contact.descriptor().slot_id().try_into().unwrap()),
        None
    );
    assert_eq!(
        mount.writeback_channel(enabled.descriptor().slot_id().try_into().unwrap()),
        Some(paths[1])
    );
    assert!(mount.action(choose.descriptor().action_id()).is_some());
    assert!(mount.action(fault.descriptor().action_id()).is_none());
    assert_eq!(mount.output(total.descriptor().port_id()), Some(&9.into()));
}

#[test]
fn binary_hot_swap_reports_paint_and_structural_impact_and_rejects_bad_images() {
    let (initial, paint, structure) = (load(INITIAL), load(PAINT), load(STRUCTURE));
    let hash = initial.host_schema_hash();
    assert_eq!(hash, paint.host_schema_hash());
    assert_eq!(hash, structure.host_schema_hash());
    let mut tree = UiTree::new();
    let (mut store, paths) = host_store();
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_actions(&["host.choose"]);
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
            options.with(|options| options.host_schema_hash = hash),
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
            .all(|item| item.current() == Some(item.previous())
                && item.decision() == ReloadDecision::Preserve
                && item.resources().event_route() == ReloadDecision::Preserve
                && item.evidence().instance().is_none()
                && item.current_site().is_none())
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
        .find(|item| item.previous() == obsolete)
        .unwrap();
    assert_eq!(removed.decision(), ReloadDecision::Remove);
    assert_eq!(removed.current(), None);
    let route = report
        .survivors
        .iter()
        .find(|item| item.previous() == choose)
        .unwrap();
    assert_eq!(route.current(), Some(choose));
    assert_eq!(route.evidence().instance(), None);
    assert_eq!(
        route.resources().event_route(),
        ReloadDecision::Reset(ReloadResetReason::RouteChanged)
    );
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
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
            CompiledBundleOptions::default().with(|config| {
                config.bindings = BundleHostBindings::default().with(|options| {
                    options.externs = vec!["host.contact".into(), "host.enabled".into()];
                    options.actions = vec!["host.choose".into(), "host.fault".into()];
                    options.host_schema_hash = pin;
                })
            }),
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
    assert_eq!(Some(mount.host_schema_hash()), hash);
    assert_eq!(
        mount.reflected_entry_ports().unwrap(),
        load(INITIAL).entry_ports("Main").unwrap()
    );
    assert_eq!(mount.source_span(caption), None);
    assert!(mount.node_source_key(caption).is_some());
    assert_eq!(mount.property_source(caption, "content"), None);
    mount
        .inspect_style(&mut tree, &store, Some(caption))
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
            .all(|item| item.current_site().is_none())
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
    assert!(Arc::ptr_eq(mount.module().unwrap(), &next));
    assert_eq!(mount.reload_impact(), Some(&report));
    assert_eq!(store.get(path), Some(&"Edited".into()));

    assert_eq!(mount.named_node("fault"), Some(fault));
    assert!(tree.trigger(fault, &EventKind::Click, ChangeSource::Programmatic));
    assert!(
        store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .actions()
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

#[test]
fn public_constructors_preserve_blueprint_and_action_wire_formats() {
    use fret_data::{ActionWirePayload, BlueprintEntry, BlueprintNode, PropExpr, SourceSpan};

    let span = SourceSpan {
        file_id: 2,
        start: 7,
        len: 3,
    };
    let entry = BlueprintEntry::new(
        Some("enabled".into()),
        PropExpr::Literal(UiValue::Bool(true)),
        span,
    );
    let node = BlueprintNode::new("button".into(), Arc::from([entry]), span).with_exported(true);
    let wire = concat!(
        r#"{"tag":"button","entries":[{"name":"enabled","value":{"Literal":{"Bool":true}},"#,
        r#""span":{"file_id":2,"start":7,"len":3}}],"span":{"file_id":2,"start":7,"len":3},"exported":true}"#,
    );
    assert_eq!(serde_json::to_string(&node).unwrap(), wire);
    assert_eq!(serde_json::from_str::<BlueprintNode>(wire).unwrap(), node);
    let action = ActionWireEnvelope::new(
        "save".into(),
        ActionWirePayload::Payload(UiValue::Bool(true)),
    );
    let json = r#"{"action":"save","payload":{"value":true}}"#;
    assert_eq!(action.to_json().unwrap(), json);
    assert_eq!(ActionWireEnvelope::from_json(json).unwrap(), action);
}
