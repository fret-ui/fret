use std::{
    fs,
    path::{Path, PathBuf},
};

use tempfile::TempDir;

pub fn temp_workspace() -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(directory.path()).unwrap();
    (directory, root)
}

pub fn package(root: &Path, manifest: &str, modules: &[(&str, &str)]) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("fret.toml"), manifest).unwrap();
    for (name, text) in modules {
        fs::write(root.join("src").join(name), text).unwrap();
    }
}

pub const TILE_MANIFEST: &str = r#"[package]
name = "@vendor/tile"
version = "1.0.0"
role = "library"
[exports]
"." = "src/tile.fret"
"#;

pub const APP_MANIFEST: &str = r#"[package]
name = "app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
"#;

pub fn app_with_tile(path: &str) -> String {
    format!("{APP_MANIFEST}[dependencies]\n\"@vendor/tile\" = {{ path = {path:?} }}\n")
}
