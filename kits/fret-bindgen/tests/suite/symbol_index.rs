use std::{fs, path::Path};

use fret_bindgen::{Options, generate, write_symbol_index};
use fret_data::{asset::AssetUri, parse_blueprint};

const SOURCE: &str = include_str!("../fixtures/symbol_index.fret");

#[test]
fn index_links_v1_authored_names_to_wrapped_output_and_overrides() {
    let mut options = Options::default().with(|options| options.module = Some("hud".into()));
    options
        .path_names
        .insert("hud.energy".into(), "power_level".into());
    options
        .action_names
        .insert("hud.confirm".into(), "accept".into());
    let output = generate(&parse_blueprint(SOURCE).unwrap(), &options).unwrap();
    for (kind, symbol, authored, fret_name, host_name, declaration) in [
        (
            "extern",
            "power_level",
            "power: Number",
            "power",
            Some("hud.energy"),
            "pub power_level:",
        ),
        (
            "action",
            "Accept",
            "confirm()",
            "confirm",
            Some("hud.confirm"),
            "Accept,",
        ),
        (
            "component",
            "MAIN",
            "Main()",
            "Main",
            None,
            "pub const MAIN:",
        ),
    ] {
        let anchor = output
            .manifest()
            .symbols()
            .iter()
            .find(|anchor| anchor.symbol() == symbol && anchor.kind() == kind)
            .unwrap();
        assert_eq!(anchor.fret_offset(), SOURCE.find(authored).unwrap());
        assert_eq!(anchor.fret_name(), fret_name);
        assert_eq!(anchor.host_name(), host_name);
        assert!(
            output
                .code()
                .lines()
                .nth(anchor.rust_line() - 1)
                .unwrap()
                .contains(declaration)
        );
    }
}

#[test]
fn inline_index_uses_the_supplied_uri_and_escapes_json_strings() {
    let output = generate(&parse_blueprint(SOURCE).unwrap(), &Options::default()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let uri = AssetUri::new("ui/hud.fret").unwrap();
    let rust = Path::new("generated/with\"quote.rs");
    assert!(write_symbol_index(directory.path(), [(&output, rust, Some(&uri))]).unwrap());
    assert!(!write_symbol_index(directory.path(), [(&output, rust, Some(&uri))]).unwrap());
    let index = fs::read_to_string(directory.path().join(".fret-index.json")).unwrap();
    assert!(index.contains(r#""fret_uri":"ui/hud.fret""#));
    assert!(index.contains(r#""fret_name":"power","host_name":"hud.energy""#));
    assert!(index.contains(r#""rust_path":"generated/with\"quote.rs""#));
    assert!(index.contains(r#""kind":"component""#));
}

#[test]
fn source_only_line_movement_updates_the_index_independently_of_rust_bytes() {
    let prepare =
        |source: &str| generate(&parse_blueprint(source).unwrap(), &Options::default()).unwrap();
    let original = prepare(SOURCE);
    let updated = prepare(&SOURCE.replace("/// Host", "// separate source note\n/// Host"));
    assert_eq!(original.code(), updated.code());
    assert_ne!(original.manifest().symbols(), updated.manifest().symbols());
    let directory = tempfile::tempdir().unwrap();
    let uri = AssetUri::new("hud.fret").unwrap();
    let rust = Path::new("hud.rs");
    assert!(write_symbol_index(directory.path(), [(&original, rust, Some(&uri))]).unwrap());
    assert!(write_symbol_index(directory.path(), [(&updated, rust, Some(&uri))]).unwrap());
}
