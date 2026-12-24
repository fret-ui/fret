use fret_core::UiTree;
use fret_data::runtime::FretBundle;
use fret_data::{
    DataStore,
    patch::{CompiledBundleOptions, CompiledModule, MountOptions},
};
#[cfg(feature = "source")]
use {fret_data::UiBlueprint, std::sync::Arc};

#[test]
fn mount_row_template_admits_internal_and_entry_templates_and_rejects_unknown() {
    let bytes = include_bytes!("../../src/runtime/binary_fixtures/scopes.fretb");
    let bundle = FretBundle::from_fretb(bytes, &fret_loader::MountProfile::default()).unwrap();
    let internal = "scopes::Row";
    let options = CompiledBundleOptions {
        internal_row_entries: vec![internal.into()],
        ..Default::default()
    };
    let module = CompiledModule::from_verified_bundle_with_options(bundle, &[], options).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());

    assert!(
        module
            .mount(&mut tree, &mut store, internal, MountOptions::default())
            .is_err()
    );
    let mut row = module
        .mount_row_template(&mut tree, &mut store, internal, MountOptions::default())
        .unwrap();
    row.unmount(&mut tree, &mut store);

    let mut entry = module
        .mount_row_template(&mut tree, &mut store, "Row", MountOptions::default())
        .unwrap();
    entry.unmount(&mut tree, &mut store);

    assert!(
        module
            .mount_row_template(&mut tree, &mut store, "MissingRow", MountOptions::default())
            .is_err()
    );
}

#[cfg(feature = "source")]
#[test]
fn mount_row_template_admits_package_exported_row_and_rejects_unreferenced_package_component() {
    let files = vec![
            (
                "app/fret.toml".into(),
                b"[package]\nname = \"row_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/widgets.fret".into(),
                br#"@fret(1)
export(package) component PoolRow() {
    frame
}
export(package) component HiddenHelper() {
    frame
}
export component Host(row_template: String = "PoolRow") {
    frame
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".into(),
                br#"@fret(1)
import { Host } from "./widgets.fret"
export component Main() {
    Host()
}
"#
                .to_vec(),
            ),
        ];
    let module = UiBlueprint::from_package_files("app", files)
        .unwrap()
        .compile(&[])
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let row_entry = "row_test::PoolRow";

    assert!(
        module
            .mount(&mut tree, &mut store, row_entry, MountOptions::default())
            .is_err()
    );
    let mut row = module
        .mount_row_template(&mut tree, &mut store, row_entry, MountOptions::default())
        .unwrap();
    // Reloading a row-template mount preserves row-pool admission (same & updated module).
    row.reload_module(&mut tree, &mut store, Arc::clone(&module))
        .unwrap();
    let updated_files = vec![
            (
                "app/fret.toml".into(),
                b"[package]\nname = \"row_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/widgets.fret".into(),
                br#"@fret(1)
export(package) component PoolRow() {
    frame(w: 12dp)
}
export component Host(row_template: String = "PoolRow") {
    frame
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".into(),
                br#"@fret(1)
import { Host } from "./widgets.fret"
export component Main() {
    Host()
}
"#
                .to_vec(),
            ),
        ];
    let updated = UiBlueprint::from_package_files("app", updated_files)
        .unwrap()
        .compile(&[])
        .unwrap();
    row.reload_module(&mut tree, &mut store, updated).unwrap();
    // Reloading fails if the replacement drops the row template reference.
    let unreferenced_files = vec![
            (
                "app/fret.toml".into(),
                b"[package]\nname = \"row_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/widgets.fret".into(),
                br#"@fret(1)
export(package) component PoolRow() {
    frame
}
export component Host() {
    frame
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".into(),
                br#"@fret(1)
import { Host } from "./widgets.fret"
export component Main() {
    Host()
}
"#
                .to_vec(),
            ),
        ];
    let unreferenced = UiBlueprint::from_package_files("app", unreferenced_files)
        .unwrap()
        .compile(&[])
        .unwrap();
    assert!(
        row.reload_module(&mut tree, &mut store, unreferenced)
            .is_err()
    );
    row.unmount(&mut tree, &mut store);

    for rejected in [
        "row_test::HiddenHelper",
        "HiddenHelper",
        "PoolRow",
        "Unknown",
    ] {
        assert!(
            module
                .mount_row_template(&mut tree, &mut store, rejected, MountOptions::default())
                .is_err(),
            "expected `{rejected}` to be rejected"
        );
    }
}
