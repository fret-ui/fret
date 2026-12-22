//! Validate the browser modules on the host side of the compiler boundary.
#![cfg(not(target_arch = "wasm32"))]
mod host;

use fret_base::CONTROL_TAGS;
use fret_tooling::{
    DocumentIndex,
    catalog::{ProjectCatalog, TagScope},
    source_diagnostics,
};
use std::{fs, path::Path};

#[test]
fn browser_controllers() {
    let demos = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/demos");
    let project = ProjectCatalog::default();
    let catalog = project.descriptors();
    let mut failures = Vec::new();
    for directory in ["gallery/stories", "playground/presets"] {
        for entry in fs::read_dir(demos.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "fret") {
                continue;
            }
            let source = fs::read_to_string(&path).unwrap();
            let index = DocumentIndex::new("demo.fret", &source);
            for issue in source_diagnostics(&index, catalog, &TagScope::default()) {
                let diagnostic = issue.into_diagnostic();
                if diagnostic.code == "descriptor.unknown-controller" {
                    failures.push(format!("{}: {diagnostic:?}", path.display()));
                }
            }
            let result = if directory == "gallery/stories" {
                // The viewer's Rust excerpt doubles as the real mount probe.
                host::mount_story(
                    &source,
                    &mut Default::default(),
                    &mut fret_core::UiTree::new(),
                    &mut fret_data::DataStore::new(),
                )
                .map(|_| ())
            } else {
                fret_data::blueprint::parse_blueprint_with_tags(&source, CONTROL_TAGS).map(|_| ())
            };
            if let Err(error) = result {
                failures.push(format!("{}: {error:?}", path.display()));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
