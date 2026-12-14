use fret_compiler::{
    AbiSnapshot, CompileOptions, CompileOutput, MaterialShaderParamType as ParamType,
    MemoryPackageFs, Severity, blake3_64, compile_package, compile_package_with_contracts,
    diff_app_abi,
};
use fret_loader::BundleRole;

const APP: &str = "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n";

fn app(source: &str) -> MemoryPackageFs {
    let mut files = MemoryPackageFs::new();
    files.insert_text("app/fret.toml", APP);
    files.insert_text("app/main.fret", source);
    files
}

#[track_caller]
fn clean(output: &CompileOutput) {
    assert!(
        output
            .diagnostics
            .iter()
            .all(|item| item.severity != Severity::Error),
        "{:#?}",
        output.diagnostics
    );
}

#[test]
fn reflects_resolved_material_fields_and_all_finite_shader_choices() {
    let mut files = app(r#"@fret(1)
struct Defaults {
    bias: Number? = null
    gain: Number = 0.5
}
extern readonly alternate: Bool
const ink: String = "ink"
const grain: AssetRef<Image> = "grain.png"
export component Main() {
    let defaults: Defaults = {}
    frame @material(alternate ? ink : "wash", params: defaults)
    frame @material("spectrum", params: {axes: (1.0, 2.0), tint: #102030, texture: grain})
    frame @material("transform", params: {offset: 0.25, normal: (1.0, 0.0, 0.0), plane: (1, 0, 0, 0)})
}
"#);
    files.insert_bytes("app/grain.png", super::exemplars::PNG.to_vec());
    let output = compile_package(&files, "app", None, &Default::default());
    clean(&output);
    assert!(output.fretb.is_some());
    let [ink, spectrum, transform, wash] = output.material_shaders.as_slice() else {
        panic!("{:?}", output.material_shaders);
    };
    assert_eq!(
        [
            ink.name.as_str(),
            spectrum.name.as_str(),
            transform.name.as_str(),
            wash.name.as_str()
        ],
        ["ink", "spectrum", "transform", "wash"]
    );
    assert_eq!(ink.params, wash.params);
    assert_eq!(ink.sites, wash.sites);
    assert_eq!(
        ink.params
            .iter()
            .map(|p| (p.name.as_str(), &p.ty, p.nullable, p.has_default))
            .collect::<Vec<_>>(),
        [
            ("bias", &ParamType::Number, true, true),
            ("gain", &ParamType::Number, false, true),
        ]
    );
    for (shader, expected) in [
        (
            spectrum,
            [
                ("axes", ParamType::Vec2),
                ("texture", ParamType::Image),
                ("tint", ParamType::Color),
            ],
        ),
        (
            transform,
            [
                ("normal", ParamType::Vec3),
                ("offset", ParamType::Number),
                ("plane", ParamType::Vec4),
            ],
        ),
    ] {
        assert_eq!(
            shader
                .params
                .iter()
                .map(|p| (p.name.as_str(), p.ty.clone()))
                .collect::<Vec<_>>(),
            expected
        );
        assert!(shader.params.iter().all(|p| !p.nullable && !p.has_default));
    }
    assert!(output.asset_paths["app"].contains("grain.png"));
}

#[test]
fn material_wire_identity_matches_the_binary_and_semver_reports_the_shader() {
    let compile = |params: &str| {
        let output = compile_package(
            &app(&format!(
                r#"@fret(1)
export component Main() {{
    frame @material("glow", params: {{ {params} }})
    frame @material("unrelated")
}}
"#
            )),
            "app",
            None,
            &Default::default(),
        );
        clean(&output);
        let snapshot = output.abi_snapshot.as_ref().unwrap();
        let verified = crate::support::Bundle::verify(
            output.fretb.as_deref().unwrap(),
            BundleRole::App,
            Some(snapshot.host_schema_hash),
        );
        let bus = verified.host_bus();
        for shader in &output.material_shaders {
            let layout = (0..bus.header.material_count as usize)
                .find_map(|index| {
                    bus.material(index).filter(|layout| {
                        layout.material_name_hash == blake3_64(shader.name.as_bytes())
                    })
                })
                .unwrap();
            assert_eq!(shader.param_schema_hash, layout.param_schema_hash);
            assert_eq!(shader.byte_size, layout.byte_size);
            assert_eq!(
                snapshot.materials.as_ref().unwrap()[&shader.name],
                shader.abi()
            );
        }
        assert_eq!(output.material_shaders[1].param_schema_hash, 0);
        assert_eq!(output.material_shaders[1].byte_size, 0);
        output
    };
    let old = compile("axis: (1.0, 2.0), gain: 0.9");
    let old_snapshot = old.abi_snapshot.as_ref().unwrap();
    assert_eq!(
        old.material_shaders[0].params[0].wire_type,
        "(Number, Number)"
    );
    assert_eq!(old.material_shaders[0].byte_size, 32);
    let diff =
        |new: &AbiSnapshot| diff_app_abi(old_snapshot, new, &Default::default(), "app/fret.toml");
    let mut hashes = std::collections::BTreeSet::from([old.material_shaders[0].param_schema_hash]);
    for (axis, wire_type) in [
        ("(1, 2)", "(Int, Int)"),
        ("{ x: 1.0, y: 2.0 }", "{x: Number, y: Number}"),
    ] {
        let new = compile(&format!("axis: {axis}, gain: 0.9"));
        let shader = &new.material_shaders[0];
        assert_eq!(shader.params[0].ty, ParamType::Vec2);
        assert_eq!(shader.params[0].wire_type, wire_type);
        assert_eq!(shader.byte_size, 32);
        assert!(hashes.insert(shader.param_schema_hash));
        let diagnostics = diff(new.abi_snapshot.as_ref().unwrap());
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].code, "app_material_abi_changed");
        assert!(diagnostics[0].message.contains("`glow`"));
        assert_eq!(diagnostics[1].code, "host_schema_hash_changed");
    }
    for params in ["gain: 0.9, axis: (1.0, 2.0)", "axis: (3.0, 4.0), gain: 0.5"] {
        let new = compile(params);
        assert_eq!(new.material_shaders[0].abi(), old.material_shaders[0].abi());
        assert_eq!(
            new.material_shaders[0].params,
            old.material_shaders[0].params
        );
        assert!(diff(new.abi_snapshot.as_ref().unwrap()).is_empty());
    }
}

#[test]
fn material_wire_types_show_enum_discriminant_order_and_payload_layout() {
    let mut hashes = std::collections::BTreeSet::new();
    for (variants, wire_type) in [
        ("Off, Level(Int)", "enum app::Mode {Off, Level: Int}?"),
        ("Level(Int), Off", "enum app::Mode {Level: Int, Off}?"),
        ("Off, Level(Number)", "enum app::Mode {Off, Level: Number}?"),
    ] {
        let files = app(&format!(
            r#"@fret(1)
enum Mode {{ {variants} }}
struct Settings {{ mode: Mode? }}
const settings: Settings = {{ mode: .Off }}
export component Main() {{ frame @material("glow", params: {{ settings: settings }}) }}
"#
        ));
        let output = compile_package(&files, "app", None, &Default::default());
        clean(&output);
        let [shader] = output.material_shaders.as_slice() else {
            panic!("{:?}", output.material_shaders);
        };
        assert!(hashes.insert(shader.param_schema_hash));
        assert_eq!(
            shader.params[0].wire_type,
            format!("app::Settings {{mode: {wire_type}}}")
        );
    }
}

#[test]
fn deduplicates_linked_materials_across_branches_skins_and_imports() {
    let mut files = app(r#"@fret(1)
import { Widget } from "widgets"
extern readonly show: Bool
export component Main() {
    if show { Widget() } else { frame @material("shared", params: {gain: 0.1}) }
    Widget()
}
"#);
    files.insert_text(
        "app/fret.toml",
        format!("{APP}\n[dependencies]\nwidgets = {{ path = '../widgets' }}\n"),
    );
    files.insert_text("widgets/fret.toml", "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/index.fret'\n");
    files.insert_text(
        "widgets/src/index.fret",
        "@fret(1)\nexport { Widget } from \"./widget.fret\"\n",
    );
    let widget = r#"@fret(1)
skin Glowing {
    when .hover { @material("hover-glow") }
}
export component Widget() {
    frame(skin: Glowing) @material("shared", params: {gain: 1.0})
}
"#;
    files.insert_text("widgets/src/widget.fret", widget);
    let options = CompileOptions::default();
    let library = compile_package(&files, "widgets", None, &options);
    let plain = compile_package(&files, "app", None, &options);
    let contracts = compile_package_with_contracts(&files, "app", None, &options);
    for output in [&library, &plain, &contracts] {
        clean(output);
    }
    assert!(library.fretb.is_none() && plain.fretb.is_some());
    assert_eq!(plain.material_shaders, contracts.material_shaders);
    let [hover, shared] = plain.material_shaders.as_slice() else {
        panic!("{:?}", plain.material_shaders)
    };
    assert_eq!(
        (hover.name.as_str(), shared.name.as_str()),
        ("hover-glow", "shared")
    );
    assert_eq!(*hover, library.material_shaders[0]);
    assert_eq!(hover.sites.len(), 1);
    assert_eq!(
        shared
            .sites
            .iter()
            .map(|s| s.path.as_str())
            .collect::<Vec<_>>(),
        ["app/main.fret", "widgets/src/widget.fret"]
    );
    let site = shared.sites.last().unwrap();
    assert!(widget[site.span.0 as usize..site.span.1 as usize].starts_with("@material(\"shared\""));

    files.insert_text(
        "widgets/src/widget.fret",
        widget.replace("gain: 1.0", "gain: #102030"),
    );
    let conflict = compile_package(&files, "app", None, &options);
    assert!(conflict.fretb.is_none());
    assert!(
        conflict.diagnostics.iter().any(|item| item.code == "E205"
            && item
                .message
                .contains("`shared` uses incompatible parameter signatures")),
        "{:?}",
        conflict.diagnostics
    );
}

#[test]
fn mod_material_metadata_uses_the_overlay_source_site() {
    let mut files = app(
        "@fret(1)\nexport component Main() { frame as export part surface: Skin<Composite> @material(\"base\") }\n",
    );
    files.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
    files.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n");
    files.insert_text(
        "patch/main.fret",
        r#"@fret(1)
struct Params { z: Number, a: Color }
const highlight: Params = {a: #102030, z: 0.5}
@mod override Main {
    part surface {
        when .hover { @material("highlight", params: highlight) }
    }
}
"#,
    );
    let output = compile_package(&files, "patch", None, &Default::default());
    clean(&output);
    assert!(output.fretb.is_some());
    let [shader] = output.material_shaders.as_slice() else {
        panic!("{:?}", output.material_shaders)
    };
    assert_eq!(shader.name, "highlight");
    assert_eq!(
        shader
            .params
            .iter()
            .map(|p| (p.name.as_str(), &p.ty))
            .collect::<Vec<_>>(),
        [("a", &ParamType::Color), ("z", &ParamType::Number)]
    );
    assert_eq!(shader.sites.first().unwrap().path, "patch/main.fret");
}

#[test]
fn uninstantiated_generic_library_materials_export_concrete_signatures() {
    let mut files = app(r#"@fret(1)
import { Card } from "cards"
export component Main() { Card::<Number>(value: 0.5) }
"#);
    files.insert_text(
        "app/fret.toml",
        format!("{APP}\n[dependencies]\ncards = {{ path = '../cards' }}\n"),
    );
    files.insert_text("cards/fret.toml", "[package]\nname = 'cards'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'index.fret'\n");
    let generic = r#"@fret(1)
export component Card<T>(value: T) {
    frame @material("glow")
    frame @material("outline", params: {width: 0.5})
    frame @material("specialized", params: {value: value})
}
"#;
    files.insert_text("cards/index.fret", generic);
    let options = CompileOptions::default();
    let library = compile_package(&files, "cards", None, &options);
    let contracts = compile_package_with_contracts(&files, "cards", None, &options);
    let app = compile_package(&files, "app", None, &options);
    for output in [&library, &contracts, &app] {
        clean(output);
    }
    assert!(library.fretb.is_none());
    assert_eq!(library.material_shaders, contracts.material_shaders);
    let [glow, outline] = library.material_shaders.as_slice() else {
        panic!("{:?}", library.material_shaders);
    };
    assert_eq!(glow.name, "glow");
    assert!(glow.params.is_empty());
    assert_eq!(outline.name, "outline");
    assert_eq!(outline.params[0].ty, ParamType::Number);
    assert_eq!(app.material_shaders[..2], library.material_shaders);
    assert_eq!(app.material_shaders[2].name, "specialized");
    assert_eq!(app.material_shaders[2].params[0].ty, ParamType::Number);

    files.insert_text("cards/index.fret", format!("{generic}\nexport component Other() {{ frame @material(\"outline\", params: {{width: #102030}}) }}"));
    let conflict = compile_package(&files, "cards", None, &options);
    assert!(conflict.diagnostics.iter().any(|item| {
        item.code == "E205"
            && item
                .message
                .contains("`outline` uses incompatible parameter signatures")
    }));
}

#[test]
fn rejects_unbounded_shader_names() {
    let files = app(
        "@fret(1)\nextern readonly shader: String\nexport component Main() { frame @material(shader) }\n",
    );
    let output = compile_package(&files, "app", None, &Default::default());
    assert!(output.fretb.is_none());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|item| item.code == "E205" && item.message.contains("statically resolvable")),
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn material_shader_candidates_exclude_null_consumed_by_coalescing() {
    let files = app(r#"@fret(1)
extern readonly flag: Bool
export component Main() {
    frame @material((flag ? "ink" : null) ?? "wash")
    frame @material(((flag ? "ink" : null) ?? null) ?? "wash")
}
"#);
    let output = compile_package(&files, "app", None, &Default::default());
    clean(&output);
    assert!(output.fretb.is_some());
    assert_eq!(
        output
            .material_shaders
            .iter()
            .map(|shader| (shader.name.as_str(), shader.sites.len()))
            .collect::<Vec<_>>(),
        [("ink", 2), ("wash", 2)]
    );
}
