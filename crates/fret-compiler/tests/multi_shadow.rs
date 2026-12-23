use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, compile_package};

fn compile(body: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("app/src/main.fret", format!("@fret(1)\n{body}\n"));
    compile_package(&fs, "app", None, &CompileOptions::default())
}

#[test]
fn shadow_shapes_can_switch_in_skins_and_expressions() {
    let output = compile(
        r#"
struct Layer { color: Color, offset_x: Length }
skin Surface() {
    box_shadow: { color: #123 }
    when .hover { box_shadow: [{ color: #123, blur: 1dp }, { inset: true, color: #fff }] }
    when .pressed { box_shadow: [] }
    when .disabled { box_shadow: null }
}
export component Main(enabled: Bool = true, layers: List<Layer> = []) {
    col(skin: Surface()) {
        frame(box_shadow: [{ color: #111 }, { color: #222 }, { color: #333 }, { color: #444 }])
        frame(box_shadow: enabled ? { color: #000 } : [{ color: #fff, spread: 2px }])
        frame(box_shadow: enabled ? [] : null)
        frame(box_shadow: enabled ? layers : [])
        frame(box_shadow: match enabled { true => [{ color: #000 }], false => { color: #fff } })
    }
}"#,
    );
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
}

#[test]
fn invalid_layers_are_rejected_even_in_later_slots_and_branches() {
    for value in [
        "[{color:#111}, {color:#222}, {color:#333}, {color:#444}, {color:#555}]",
        "[{color:#111}, {color:#222, typo: 1px}]",
        "[{color:#111}, {blur: 2px}]",
        "[{color:#111}, {color:#222, inset: 1px}]",
        "[{color:#111}, null]",
        "[[{color:#111}]]",
        "enabled ? [] : [{color:#111, spread: false}]",
        "[1, 2]",
    ] {
        let output = compile(&format!(
            "export component Main(enabled: Bool = true) {{ frame(box_shadow: {value}) }}"
        ));
        assert!(
            output.fretb.is_none() && output.diagnostics.iter().any(|d| d.code == "E205"),
            "{value}: {:#?}",
            output.diagnostics
        );
    }
}

#[test]
fn typed_lists_require_shadow_records() {
    for fields in ["blur: Length", "color: Color, extra: Length", "color: Bool"] {
        let output = compile(&format!(
            "struct Layer {{ {fields} }}\nexport component Main(layers: List<Layer> = []) {{ frame(box_shadow: layers) }}"
        ));
        assert!(
            output.diagnostics.iter().any(|d| d.code == "E205"),
            "{fields}: {:#?}",
            output.diagnostics
        );
    }
}
