use fret_bindgen::{Options, compile_package};
use std::{fs, path::Path};

fn copy_sources(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let source = entry.unwrap().path();
        let dest = dest.join(source.file_name().unwrap());
        if source.is_dir() {
            copy_sources(&source, &dest);
        } else {
            fs::copy(source, dest).unwrap();
        }
    }
}

#[test]
fn table_showcase_matches_the_compiled_package() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let example = repo.join("crates/fret-host/examples/table_showcase");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    copy_sources(&repo.join("registries/fret-ui-app"), &root.join("app"));
    copy_sources(
        &repo.join("registries/fret-ui-icons"),
        &root.join("fret-ui-icons"),
    );
    fs::create_dir(root.join("src")).unwrap();
    fs::copy(
        example.join("showcase.fret"),
        root.join("src/showcase.fret"),
    )
    .unwrap();
    let manifest = root.join("fret.toml");
    fs::write(
        &manifest,
        r#"[package]
name = "host_example"
version = "1.0.0"
role = "app"
entry = "src/showcase.fret"
[dependencies]
"@fret_ui/app" = { path = "app" }
"#,
    )
    .unwrap();
    let generated = compile_package(manifest, &Options::default()).unwrap();
    let path = example.join("bindings.rs");
    if std::env::var("FRET_SYNC_BINDINGS").as_deref() == Ok("1") {
        generated.write_if_changed(&path).unwrap();
    }
    assert!(
        fs::read(path).unwrap() == generated.code().as_bytes(),
        "stale table_showcase bindings, regenerate with FRET_SYNC_BINDINGS=1"
    );
}
