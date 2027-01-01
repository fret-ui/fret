use std::{ffi::OsStr, path::Path};

use fret_bindgen::Generated;
use fret_core::{NodeId, UiTree};
use fret_data::{patch::CompiledModule, runtime::FretBundle};

pub fn bundle(compiled: &CompiledModule) -> FretBundle {
    FretBundle::from_fretb(compiled.fretb_bytes().unwrap(), &Default::default()).unwrap()
}

pub fn text(tree: &UiTree, node: NodeId) -> &str {
    match tree.text_content(node).unwrap() {
        fret_core::text::TextContent::Plain(text) => text,
        _ => panic!("expected plain text"),
    }
}

pub fn without_lint_attributes(generated: Generated) -> Generated {
    let (code, dependencies, manifest) = generated.into_parts();
    let code = code
        .replace("#[allow(dead_code)]\n", "")
        .replace("#[allow(deprecated)]\n", "");
    Generated::new(code, dependencies, manifest)
}

pub fn assert_fixture(name: &str, generated: &Generated) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    if std::env::var_os("FRET_SYNC_BINDINGS").as_deref() == Some(OsStr::new("1")) {
        generated.write_if_changed(&path).unwrap();
    }
    // Git may convert fixture line endings on checkout.
    assert_eq!(
        std::fs::read_to_string(path).unwrap().replace("\r\n", "\n"),
        generated.code()
    );
}
