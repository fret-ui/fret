use std::collections::BTreeMap;

use fret_core::{InputEvent, UiTree};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleError, BundleMountOptions, EntryParameterError, FretBundle},
};
use fret_loader::{NULLABLE_TYPE_BIT, NominalTypeKind, TY_INT_ID};

const IMAGE: &[u8] = include_bytes!("fixtures/entry_parameters.fretb");

fn bundle() -> FretBundle {
    FretBundle::from_fretb(IMAGE, &Default::default()).unwrap()
}

#[track_caller]
fn assert_rejected(error: BundleError, name: &str, reason: EntryParameterError) {
    assert_entry_rejected(error, "Main", name, reason);
}

#[track_caller]
fn assert_entry_rejected(
    error: BundleError,
    entry_name: &str,
    name: &str,
    reason: EntryParameterError,
) {
    assert_eq!(error.diagnostic_code(), "E408");
    assert!(error.to_string().contains(name), "{error}");
    assert!(
        matches!(error, BundleError::EntryParameter { entry, parameter, issue }
        if entry == entry_name && parameter == name && issue == reason)
    );
}

#[cfg(feature = "source")]
#[test]
fn entry_parameter_fixture_matches_the_compiler() {
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'app'\nversion = '0.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    for (path, source) in [
        (
            "src/main.fret",
            include_str!("fixtures/entry_parameters_facade.fret"),
        ),
        (
            "src/panel.fret",
            include_str!("fixtures/entry_parameters.fret"),
        ),
    ] {
        fs.insert_text(path, source.replace("\r\n", "\n"));
    }
    let output = fret_compiler::compile_package(&fs, "", None, &Default::default());
    assert_eq!(
        output.fretb.as_deref(),
        Some(IMAGE),
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn original_component_name_and_public_alias_enforce_the_same_arguments() {
    use EntryParameterError::*;

    let bundle = bundle();
    assert_eq!(bundle.entry_names().unwrap(), ["Main", "Sidebar"]);
    let reflected_types = |entry| {
        bundle
            .entry_ports(entry)
            .unwrap()
            .into_iter()
            .map(|port| (port.name, port.type_id, port.descriptor.flags))
            .collect::<Vec<_>>()
    };
    assert_eq!(reflected_types("Panel"), reflected_types("Sidebar"));
    for entry in ["Panel", "Sidebar"] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let parameters = [("title", "Inspector".into()), ("subtitle", UiValue::Null)];
        let mut mounted = bundle
            .mount(
                entry,
                &mut tree,
                &mut store,
                BundleMountOptions {
                    parameters: &parameters,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = mounted.root();
        let caption = mounted.named_node("caption").unwrap();
        assert_eq!(tree.text_content(caption).unwrap().as_str(), "Inspector");
        for (value, issue) in [
            (None, MissingRequired),
            (Some(UiValue::Null), TypeMismatch),
            (Some(17.into()), TypeMismatch),
        ] {
            let mut parameters = vec![("subtitle", UiValue::Null)];
            parameters.extend(value.map(|value| ("title", value)));
            let options = BundleMountOptions {
                parameters: &parameters,
                ..Default::default()
            };
            let nodes = tree.node_ids().count();
            assert_entry_rejected(
                bundle
                    .mount(entry, &mut tree, &mut store, options)
                    .err()
                    .unwrap(),
                entry,
                "title",
                issue,
            );
            assert_entry_rejected(
                mounted
                    .reload(&bundle, entry, &mut tree, &mut store, options)
                    .unwrap_err(),
                entry,
                "title",
                issue,
            );
            assert_eq!(tree.node_ids().count(), nodes);
            assert_eq!(mounted.root(), root);
            assert_eq!(tree.text_content(caption).unwrap().as_str(), "Inspector");
        }
    }
}

#[test]
fn nominal_nullable_arguments_use_the_compiled_parameter_type_without_externs() {
    let bundle = bundle();
    assert!(bundle.externs().unwrap().is_empty());
    let ty = bundle
        .entry_ports("Main")
        .unwrap()
        .into_iter()
        .find(|port| port.name == Some("detail"))
        .unwrap()
        .type_id
        .unwrap();
    assert_ne!(ty & NULLABLE_TYPE_BIT, 0);
    assert_eq!(bundle.nominal_kind(ty), Some(NominalTypeKind::Struct));
    assert_eq!(bundle.child_type(ty, 0), Some(TY_INT_ID));
    let fields = [(ty & !NULLABLE_TYPE_BIT, ["count"].as_slice())];
    for allow_incomplete_parameters in [false, true] {
        for (detail, expected) in [
            (UiValue::Null, Some("0")),
            (
                UiValue::from(BTreeMap::from([("count".into(), 17.into())])),
                Some("17"),
            ),
            (
                UiValue::from(BTreeMap::from([("count".into(), "17".into())])),
                None,
            ),
            (
                UiValue::from(BTreeMap::from([("wrong".into(), 17.into())])),
                None,
            ),
            ("wrong".into(), None),
        ] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let mounted = bundle.mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    parameters: &[
                        ("title", "Inspector".into()),
                        ("subtitle", UiValue::Null),
                        ("detail", detail),
                    ],
                    allow_incomplete_parameters,
                    record_fields: &fields,
                    ..Default::default()
                },
            );
            if let Some(expected) = expected {
                let count = mounted.unwrap().named_node("count").unwrap();
                assert_eq!(tree.text_content(count).unwrap().as_str(), expected);
            } else {
                assert_rejected(
                    mounted.err().unwrap(),
                    "detail",
                    EntryParameterError::TypeMismatch,
                );
                assert_eq!(tree.node_ids().count(), 0);
            }
        }
    }
}

#[test]
fn valid_entry_arguments_distinguish_nullable_values_and_defaults() {
    let bundle = bundle();
    for (subtitle, expected) in [("Tools".into(), "Tools"), (UiValue::Null, "No subtitle")] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    parameters: &[("title", "Inspector".into()), ("subtitle", subtitle)],
                    host_schema_hash: bundle.host_schema_hash(),
                    ..Default::default()
                },
            )
            .unwrap();
        for (node, expected) in [
            ("caption", "Inspector"),
            ("subheading", expected),
            ("count", "0"),
        ] {
            assert_eq!(
                tree.text_content(mount.named_node(node).unwrap())
                    .unwrap()
                    .as_str(),
                expected
            );
        }
    }
}

#[test]
fn strict_mount_rejects_omissions_and_bad_supplied_arguments() {
    use EntryParameterError::*;

    let bundle = bundle();
    let invalid = [
        (vec![("subtitle", UiValue::Null)], "title", MissingRequired),
        (
            vec![("title", "Inspector".into())],
            "subtitle",
            MissingRequired,
        ),
        (vec![("titel", "Inspector".into())], "titel", Unknown),
        (
            vec![("title", "A".into()), ("title", "B".into())],
            "title",
            Duplicate,
        ),
        (
            vec![("subtitle", UiValue::Null), ("title", UiValue::I64(17))],
            "title",
            TypeMismatch,
        ),
        (
            vec![("subtitle", UiValue::Null), ("title", UiValue::Null)],
            "title",
            TypeMismatch,
        ),
    ];
    for (parameters, name, issue) in invalid {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let error = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    parameters: &parameters,
                    ..Default::default()
                },
            )
            .err()
            .unwrap();
        assert_rejected(error, name, issue);
        assert_eq!(tree.node_ids().count(), 0);
    }
}

#[test]
fn partial_preview_allows_omission_and_strict_reload_checks_it_again() {
    let bundle = bundle();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions {
        parameters: &[("title", "Preview".into())],
        allow_incomplete_parameters: true,
        ..Default::default()
    };
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let caption = mount.named_node("caption").unwrap();
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Preview");
    mount
        .reload(&bundle, "Main", &mut tree, &mut store, options)
        .unwrap();
    let error = mount
        .reload(
            &bundle,
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                allow_incomplete_parameters: false,
                ..options
            },
        )
        .unwrap_err();
    assert_rejected(error, "subtitle", EntryParameterError::MissingRequired);
    assert_eq!(mount.named_node("caption"), Some(caption));
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Preview");

    let error = mount
        .reload(
            &bundle,
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                parameters: &[("title", 17.into())],
                ..options
            },
        )
        .unwrap_err();
    assert_rejected(error, "title", EntryParameterError::TypeMismatch);
}

#[test]
fn rejected_reload_keeps_the_mounted_tree_focus_and_uncommitted_draft() {
    let bundle = bundle();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions {
        parameters: &[("title", "Inspector".into()), ("subtitle", UiValue::Null)],
        host_schema_hash: bundle.host_schema_hash(),
        ..Default::default()
    };
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let root = mount.root();
    let editor = mount.named_node("editor").unwrap();
    let caption = mount.named_node("caption").unwrap();
    let occupant = tree.occupant_id(editor).unwrap();
    assert!(tree.set_focus_in(root, editor));
    assert!(
        tree.dispatch(
            root,
            InputEvent::TextCommit(" draft".into()),
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "Original draft");
    let nodes = tree.node_ids().collect::<Vec<_>>();
    let generation = mount.structure_generation();
    let revision = store.value_revision();

    let error = mount
        .reload(
            &bundle,
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                parameters: &[("title", "New title".into())],
                ..options
            },
        )
        .unwrap_err();
    assert_rejected(error, "subtitle", EntryParameterError::MissingRequired);
    assert_eq!(mount.root(), root);
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(tree.node_ids().collect::<Vec<_>>(), nodes);
    assert_eq!(tree.focused(), Some(editor));
    assert!(occupant.is_live_in(&tree));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "Original draft");
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Inspector");
}
