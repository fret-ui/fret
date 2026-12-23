#[allow(dead_code)]
mod support;
use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, compile_package};
use fret_loader::{BundleRole, SectionKind, StaticAdmissionSummary};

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

#[test]
fn six_field_typed_shadow_list_shares_coalesced_receiver() {
    let output = compile(
        r#"struct Layer { offset_y: Length, color: Color, inset: Bool, spread: Length, blur: Length, offset_x: Length }
export component Main(primary: List<Layer>? = null, secondary: List<Layer>? = null, fallback: List<Layer> = [
    { offset_y: 1px, color: #f00, inset: true, spread: 2px, blur: 3px, offset_x: 4px },
    { offset_y: 5px, color: #00f, inset: false, spread: 6px, blur: 7px, offset_x: 8px },
]) {
    frame &panel(box_shadow: primary ?? (secondary ?? fallback))
}"#,
    );
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let bundle = support::Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    let dags = bundle.require_section(SectionKind::FlatExprDag);
    let (_, ops_start) =
        fret_loader::verify_flat_expr_dag_directory(dags, BundleRole::App).unwrap();
    let (descriptors, _) = dags[16..ops_start].as_chunks::<16>();
    let longest = descriptors
        .iter()
        .map(|desc| u16::from_le_bytes([desc[4], desc[5]]))
        .max()
        .unwrap();
    assert!(longest < 100, "longest DAG has {longest} operations");
}

#[test]
fn mod_counts_local_and_imported_shadow_keyframes_once_per_binding() {
    let frames = r#"keyframes lift {
        from { box_shadow: [{ color: #000, blur: 3dp }, { color: #fff, inset: true, blur: 7dp }] }
        to { box_shadow: [{ color: #000, blur: 4dp }, { color: #fff }] }
    }"#;
    for imported in [false, true] {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "fret.toml",
            "[workspace]
members = ['host', 'motion', 'overlay']",
        );
        fs.insert_text(
            "host/fret.toml",
            "[package]
name = 'host'
version = '1.0.0'
role = 'app'
entry = 'src/main.fret'
[exports]
'.' = 'src/main.fret'",
        );
        fs.insert_text(
            "host/src/main.fret",
            "@fret(1)
export component Main() { frame as export part panel: Skin<Paint, Composite, Motion> }",
        );
        fs.insert_text(
            "motion/fret.toml",
            "[package]
name = 'motion'
version = '1.0.0'
role = 'library'
[exports]
'.' = 'src/main.fret'",
        );
        fs.insert_text(
            "motion/src/main.fret",
            format!(
                "@fret(1)
export {frames}
export {}",
                frames.replace("lift", "unused")
            ),
        );
        fs.insert_text(
            "overlay/fret.toml",
            "[package]
name = 'overlay'
version = '1.0.0'
role = 'mod'
entry = 'src/main.fret'
[mod]
target = 'host'
target_version = '>=1.0, <2.0'
[dependencies]
motion = { path = '../motion' }",
        );
        let declaration = if imported {
            r#"import { lift } from "motion""#
        } else {
            frames
        };
        fs.insert_text(
            "overlay/src/main.fret",
            format!(
                r#"@fret(1)
{declaration}
@mod override Main {{ part panel {{ @animation(frames: lift, track: "lift", duration: 100ms) }} }}"#
            ),
        );
        let output = compile_package(&fs, "overlay", None, &CompileOptions::default());
        let bytes = output
            .fretb
            .as_deref()
            .unwrap_or_else(|| panic!("imported={imported}: {:#?}", output.diagnostics));
        let bundle = support::Bundle::verify(bytes, BundleRole::Mod, None);
        let summary = StaticAdmissionSummary::decode_48b(
            bundle.require_section(SectionKind::StaticAdmission),
            BundleRole::Mod,
        )
        .unwrap();
        assert_eq!(
            (summary.offscreen_layers, summary.max_blur_radius_dp),
            (3, 7.)
        );
    }
}
