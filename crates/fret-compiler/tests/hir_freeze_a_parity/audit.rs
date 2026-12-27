//! Freeze A audit regressions for incremental and one-shot compilation.
use super::*;
use fret_compiler::{
    catalog::ControlCatalog,
    query::{FileId, Manifest, PackageId, QueryKind},
};
use std::collections::{BTreeMap, BTreeSet};

fn compile(fs: &MemoryPackageFs, root: &str) -> CompileOutput {
    compile_package(fs, root, None, &CompileOptions::default())
}
fn has(out: &CompileOutput, code: &str) {
    assert!(
        out.diagnostics.iter().any(|d| d.code == code),
        "missing {code}: {:?}",
        out.diagnostics
    );
}
fn rejected(fs: &MemoryPackageFs, root: &str, code: &str) {
    let out = compile(fs, root);
    has(&out, code);
    assert!(out.fretb.is_none());
}
fn rom(fs: &MemoryPackageFs, root: &str) -> Vec<u8> {
    let out = compile(fs, root);
    out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics))
}
fn set(db: &mut QueryDb, file: FileId, body: &str) {
    db.set_source(file, format!("@fret(1)\n{body}\n").into());
}
fn check_sema(db: &mut QueryDb, file: FileId, code: Option<&str>) {
    let result = db.module_semantics(file).unwrap();
    let errors = result
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        errors,
        code.into_iter().collect(),
        "{:?}",
        result.diagnostics
    );
}
const EXPORTS: &str = "[exports]\n'.'='src/main.fret'\n";
const HOST: &str = "export component App() { row as export part face: Skin<Paint, Motion> }";
const FADE: &str = "keyframes fade { from { opacity: 0.1 } to { opacity: 1.0 } }";
fn patch(extra: &str, attrs: &str) -> MemoryPackageFs {
    mod_pair(
        EXPORTS,
        HOST,
        &format!("{extra}\n@mod override App {{ part face {{ {attrs} }} }}"),
    )
}

#[test]
fn incremental_value_and_imported_field_taint() {
    let main = r#"import { User } from "./facade.fret"
state title: String = "public"
export component App(user: User) { col { text(user.name); text(title) } }"#;
    let mut fs = app(main);
    fs.insert_text(
        "host/src/facade.fret",
        "@fret(1)\nexport { User } from \"./model.fret\"\n",
    );
    let decl = "export struct User { name: String }";
    fs.insert_text("host/src/model.fret", format!("@fret(1)\n{decl}\n"));
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let file = p.files_by_path["host/src/main.fret"];
    let model = p.files_by_path["host/src/model.fret"];
    check_sema(&mut db, file, None);
    set(&mut db, model, &decl.replace("String", "Secret<String>"));
    check_sema(&mut db, file, Some("E501"));
    set(&mut db, model, decl);
    check_sema(&mut db, file, None);
    set(
        &mut db,
        file,
        &main.replace("title: String", "title: Secret<String>"),
    );
    check_sema(&mut db, file, Some("E501"));
    set(&mut db, file, main);
    check_sema(&mut db, file, None);
}

#[test]
fn imported_keyframes_invalidate_capabilities() {
    let mut fs = app(r#"import { fade } from "./frames.fret"
component Child() { row as export part face: Skin<Paint, Motion> }
export component App() { Child { override part face { @animation(frames: fade, duration: 100ms, track: "a") } } }"#);
    fs.insert_text("host/src/frames.fret", format!("@fret(1)\nexport {FADE}\n"));
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let file = p.files_by_path["host/src/main.fret"];
    let frames = p.files_by_path["host/src/frames.fret"];
    check_sema(&mut db, file, None);
    set(
        &mut db,
        frames,
        "export keyframes fade { from { w: 1dp } to { w: 4dp } }",
    );
    check_sema(&mut db, file, Some("E412"));
    set(&mut db, frames, &format!("export {FADE}"));
    check_sema(&mut db, file, None);
}

#[test]
fn record_spread_checks_field_assignments() {
    for (ty, code) in [("Secret<String>", "E501"), ("Int", "E205")] {
        for spread in ["user", "{ name: user.name }"] {
            let src = format!(
                "struct User {{ name: {ty} }}\nstruct PublicUser {{ name: String }}\nexport component App(user: User) {{ let copy: PublicUser = {{ ...{spread} }}\n text(copy.name) }}"
            );
            rejected(&app(&src), "host", code);
        }
    }
}

#[test]
fn secret_width_requires_proven_containment() {
    for (decl, width, parent) in [
        ("tokens T { fit_size: Size = .fit }", "$T.fit_size", "200dp"),
        ("const bound: Length = 50%", "bound", ".fit"),
        ("const extent_size: Size = .fit", "extent_size", "200dp"),
        ("", "width", ".fit"),
        ("", "extent", "200dp"),
    ] {
        let src = format!(
            "{decl}\nexport component App(value: Secret<String>, width: Length, extent: Size) {{ row(w: {parent}) {{ text(value, w: {width}, truncate: true) }} }}"
        );
        rejected(&app(&src), "host", "E501");
    }
    rom(
        &app(
            "const bound: Length = 12dp\nexport component App(value: Secret<String>) { row(w: .fit) { text(value, w: bound, truncate: true) } }",
        ),
        "host",
    );
}

#[test]
fn mod_role_matrix_and_dynamic_aliases() {
    let body = format!("{HOST}\n@mod override App {{ part face {{ opacity: 0.4 }} }}");
    rejected(&app(&body), "host", "E507");
    let mut lib = app(&body);
    lib.insert_text(
        "host/fret.toml",
        format!("[package]\nname='host'\nversion='1.0.0'\nrole='library'\n{EXPORTS}"),
    );
    rejected(&lib, "host", "E507");
    for decl in [
        "@story(\"demo\")",
        "let input = $view.w",
        "const label: String = t(\"x\")",
        "let ref_value = &panel",
        "state count: Int = 0",
        "component Bad() { row }",
    ] {
        rejected(&patch(decl, "opacity: 0.8"), "patch", "E507");
    }
}

#[test]
fn override_alias_identity_and_motion_grants() {
    let imports = "import { App as Widget } from \"host\"\nimport \"host\" as ui";
    for target in ["Widget", "ui::App"] {
        let src =
            format!("{imports}\n{FADE}\n@mod override {target} {{ part face {{ opacity: 0.4 }} }}");
        rom(&mod_pair(EXPORTS, HOST, &src), "patch");
        for attr in [
            "@transition(prop: .w, duration: 100ms)",
            "@animation(frames: fade, duration: 100ms, track: \"x\")",
        ] {
            let bad = src
                .replace("opacity: 0.4", attr)
                .replace("opacity: 0.1", "w: 1dp")
                .replace("opacity: 1.0", "w: 3dp");
            rejected(&mod_pair(EXPORTS, HOST, &bad), "patch", "E412");
        }
    }
    for names in [
        "@mod override Widget {}\n@mod override ui::App {}",
        "@mod override Missing {}",
    ] {
        rejected(
            &mod_pair(EXPORTS, HOST, &format!("{imports}\n{names}")),
            "patch",
            "E412",
        );
    }
}

#[test]
fn g05_small_lru_matches_cold_workspace() {
    let mut fs = app("");
    let mut source = String::from("@fret(1)\n");
    let mut children = String::new();
    for n in 0..24 {
        fs.insert_text(
            format!("host/src/c{n}.fret"),
            format!("@fret(1)\nexport component Child{n}() {{ row(w: {n}dp) }}\n"),
        );
        source.push_str(&format!("import {{ Child{n} }} from \"./c{n}.fret\"\n"));
        children.push_str(&format!("Child{n}()\n"));
    }
    fs.insert_text(
        "host/src/main.fret",
        format!("{source}export component App() {{ col {{ {children} }} }}\n"),
    );
    let cold = rom(&fs, "host");
    for size in [32, 256] {
        let mut db = QueryDb::new(size);
        for _ in 0..2 {
            let output = db.compile_package_output(
                &fs,
                "host",
                None,
                &CompileOptions::default(),
                None,
                &[],
                false,
            );
            assert!(!output.diagnostics.iter().any(|d| d.code == "W603"));
            assert_eq!(
                output.fretb.as_ref(),
                Some(&cold),
                "{:?}",
                output.diagnostics
            );
        }
    }
}

const KNOB: &str = r#"{"schema":1,"package":"studio","key":"knob","properties":[{"key":"gain","type":"Number","required":true,"nullable":false,"modes":["fixed"]}],"parts":[],"events":[],"outputs":[],"variants":[],"types":[]}"#;
#[test]
fn warm_catalog_and_host_tag_setters() {
    let mut fs = app("export component App() { col { studio::knob(gain: 0.5); custom_box } }");
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}[controls]\ncatalog='controls.json'\n"),
    );
    fs.insert_text("host/controls.json", KNOB);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    assert!(db.emit_package_rom(p.root).is_err());
    db.set_host_tags(vec!["custom_box".into()]);
    let original = db.emit_package_rom(p.root).unwrap();
    db.set_control_catalog(Some(ControlCatalog::from_json("[]").unwrap()));
    assert!(db.emit_package_rom(p.root).is_err());
    let rev = db.revision();
    db.set_control_catalog(Some(ControlCatalog::from_json("[]").unwrap()));
    assert_eq!(rev, db.revision());
    db.set_control_catalog(None);
    assert_eq!(original, db.emit_package_rom(p.root).unwrap());
    db.set_host_tags(vec![]);
    assert!(db.emit_package_rom(p.root).is_err());
}

#[test]
fn shared_library_uses_active_root_catalog() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "dep/fret.toml",
        "[package]\nname='dep'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='lib.fret'\n",
    );
    fs.insert_text(
        "dep/lib.fret",
        "@fret(1)\nexport component Widget() { studio::knob(gain: 0.5) }\n",
    );
    for root in ["alpha", "beta"] {
        fs.insert_text(
            format!("{root}/fret.toml"),
            format!(
                "{}[controls]\ncatalog='controls.json'\n[dependencies]\ndep={{path='../dep'}}\n",
                APP.replace("host", root)
            ),
        );
        fs.insert_text(
            format!("{root}/src/main.fret"),
            "@fret(1)\nimport { Widget } from \"dep\"\nexport component App() { Widget() }\n",
        );
        fs.insert_text(
            format!("{root}/controls.json"),
            if root == "alpha" {
                KNOB.into()
            } else {
                KNOB.replace("gain", "threshold")
            },
        );
    }
    let mut db = QueryDb::default();
    let a = db.load_package_graph(&fs, "alpha", None).unwrap();
    let b = db.load_package_graph(&fs, "beta", None).unwrap();
    assert_eq!(
        a.files_by_path["dep/lib.fret"],
        b.files_by_path["dep/lib.fret"]
    );
    for _ in 0..2 {
        db.emit_package_rom(a.root).unwrap();
        let error = db.emit_package_rom(b.root).unwrap_err();
        assert!(format!("{error:?}").contains("threshold"), "{error:?}");
    }
}

#[test]
fn generic_instantiation_depth_fails_closed() {
    let mut source = String::from("component C0<T>(x: T) { row }\n");
    for n in 1..9 {
        source.push_str(&format!("component C{n}<T>(x: T) {{ C{}(x: x) }}\n", n - 1));
    }
    source.push_str("export component App() { C8(x: true) }");
    rejected(&app(&source), "host", "E216");
}

#[test]
fn lut_revalidates_reexported_target_contract() {
    let mut fs = mod_pair(
        &format!("{EXPORTS}[dependencies]\ndep={{path='../dep'}}\n"),
        "export { App as Window } from \"dep\"",
        "@mod override Window { part face { opacity: 0.5 } }",
    );
    fs.insert_text(
        "dep/fret.toml",
        format!("[package]\nname='dep'\nversion='1.0.0'\nrole='library'\n{EXPORTS}"),
    );
    fs.insert_text("dep/src/main.fret", format!("@fret(1)\n{HOST}\n"));
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    db.theme_skin_lut(p.root).unwrap();
    let f = p.files_by_path["dep/src/main.fret"];
    set(&mut db, f, &HOST.replace("Paint, Motion", "Layout"));
    let err = db.theme_skin_lut(p.root).unwrap_err();
    assert!(format!("{err:?}").contains("E412"));
    set(&mut db, f, HOST);
    db.theme_skin_lut(p.root).unwrap();
}

#[test]
fn removed_function_import_skips_broken_source() {
    let mut fs = app(
        "import { pick } from \"./dep.fret\"\nexport component App() { row(visible: pick(true)) }",
    );
    fs.insert_text(
        "host/src/dep.fret",
        "@fret(1)\nexport fn pick<T>(v: T) -> Bool = true\n",
    );
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let main = p.files_by_path["host/src/main.fret"];
    check_sema(&mut db, main, None);
    set(
        &mut db,
        main,
        "export component App() { row(visible: true) }",
    );
    set(&mut db, p.files_by_path["host/src/dep.fret"], "fn broken(");
    check_sema(&mut db, main, None);
}

#[test]
fn normalized_asset_paths_match_canonical_rom() {
    let build = |path: &str| {
        let mut fs = app(&format!(
            "export component App() {{ image(src: {path:?}) }}"
        ));
        fs.insert_text(
            "host/fret.toml",
            format!("{APP}[assets]\ninclude=['assets/*.png']\n"),
        );
        fs.insert_bytes("host/assets/icon.png", tiny_png());
        parity(&fs, "host");
        rom(&fs, "host")
    };
    assert_eq!(build("./assets//icon.png"), build("assets/icon.png"));
}

#[test]
fn broken_import_cycle_clears_all_members() {
    let mut db = QueryDb::default();
    let pkg = PackageId::new(1);
    let [a, b, c] = [1, 2, 3].map(FileId::new);
    for (file, next) in [(a, b), (b, c), (c, a)] {
        db.set_manifest(
            file,
            Manifest::new(pkg, BTreeMap::from([("next".into(), next)])),
        );
        set(
            &mut db,
            file,
            "import \"next\" as next\nfn value() -> Int = 1",
        );
    }
    assert!(
        db.module_scope(a)
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.code == "E602")
    );
    assert!(
        db.module_scope(c)
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.code == "E602")
    );
    set(&mut db, b, "fn value() -> Int = 2");
    assert!(
        !db.module_scope(c)
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.code == "E602")
    );
}

#[test]
fn mod_motion_requires_static_timing() {
    let source = format!("{FADE}\ntokens ModTokens {{ dur: Duration = 10ms }}");
    for arg in [
        "duration: $ModTokens.dur",
        "duration: $env.prefers_reduced_motion ? 50000ms : 50000ms",
        "duration: 1ms, delay: $ModTokens.dur",
        "duration: 1ms, phase: $env.prefers_reduced_motion ? .exit : .enter",
        "duration: 1ms, iterations: $env.prefers_reduced_motion ? 2 : 3",
        "duration: 1ms, reduced_motion: $env.prefers_reduced_motion ? .keep : .reduce",
        "delay: 5ms",
    ] {
        let fs = patch(
            &source,
            &format!("@animation(frames: fade, track: \"x\", {arg})"),
        );
        let code = if arg.contains("phase:") || arg.contains("reduced_motion:") {
            "E205"
        } else if arg.starts_with("delay:") {
            "E101"
        } else {
            "E613"
        };
        rejected(&fs, "patch", code);
    }
    rom(
        &patch(
            &source,
            "@animation(frames: fade, track: \"x\", duration: 10ms + 5ms)",
        ),
        "patch",
    );
}

#[test]
fn mod_track_keys_and_guarded_concurrency() {
    for arg in [
        "",
        ", track: \"\"",
        ", track: $env.prefers_reduced_motion ? \"x\" : \"y\"",
    ] {
        let code = if arg.is_empty() { "E101" } else { "E613" };
        rejected(
            &patch(
                FADE,
                &format!("@animation(frames: fade, duration: 50ms{arg})"),
            ),
            "patch",
            code,
        );
    }
    let tracks = (0..5)
        .map(|k| format!("@animation(frames: fade, duration: 50ms, track: \"t{k}\")\n"))
        .collect::<Vec<_>>();
    let body = format!("{}when .hover {{ opacity: 0.8 }}", tracks.concat());
    let fs = patch(FADE, &body);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    assert!(
        db.module_semantics(p.files_by_path["patch/src/main.fret"])
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.code == "E613")
    );
    rejected(&fs, "patch", "E613");
    let exclusive = format!(
        "when .hover {{ {} }}\nwhen !.hover {{ {} }}",
        tracks[..3].concat(),
        tracks[3..].concat()
    );
    rom(&patch(FADE, &exclusive), "patch");
}

#[test]
fn animation_checks_keyframe_write_intent() {
    let fs = app(
        r#"keyframes flash { from { emit write_intent(unbound, 1) } }
skin Bad { @animation(frames: flash, track: "x", duration: 100ms) }
export component App() { row }"#,
    );
    let out = compile(&fs, "host");
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "E504" && d.message.contains("cannot reference")),
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn mod_reexport_cannot_admit_emitting_frames() {
    let host =
        format!("action tick()\nexport keyframes flash {{ from {{ emit tick() }} }}\n{HOST}");
    let src = "export { flash } from \"host\"\n@mod override App { part face { opacity: 0.8 } }";
    rejected(&mod_pair(EXPORTS, &host, src), "patch", "E613");
    rom(
        &mod_pair(EXPORTS, &host.replace("emit tick()", "opacity: 0.5"), src),
        "patch",
    );
}

fn section(rom: &[u8], kind: SectionKind) -> &[u8] {
    let (_, sections) = verify_fretb_envelope(
        rom,
        None,
        &MountProfile::default(),
        fret_compiler::blake3_128_domain,
        |_, _| false,
    )
    .unwrap();
    let section = sections.iter().flatten().find(|s| s.kind == kind).unwrap();
    &rom[section.byte_offset as usize..(section.byte_offset + section.byte_len) as usize]
}
fn slots(src: &str) -> BTreeSet<u16> {
    let bytes = rom(&app(src), "host");
    let dags = section(&bytes, SectionKind::FlatExprDag);
    let count = u32::from_le_bytes(dags[..4].try_into().unwrap()) as usize;
    dags[16 + 16 * count..]
        .as_chunks::<8>()
        .0
        .iter()
        .filter(|op| op[0] == fret_loader::OP_LOAD_STATE)
        .map(|op| u16::from_le_bytes([op[2], op[3]]))
        .collect()
}

const HANDLER: &str = r#"export component App() {
    state local: Int = 1
    col {
        text &count(f"{global_b}")
        frame &increment { on click => { match local { 1 => { set global_b = global_b + 1 } _ => {} } } }
    }
}
state global_b: Int = 10"#;
#[test]
fn globals_precede_match_and_split_scratch_slots() {
    assert_eq!(slots(HANDLER), BTreeSet::from([0, 1, 2]));
    let mut body = String::from("let v0 = global_b\n");
    for n in 1..19 {
        body.push_str(&format!("let v{n} = flag ? v{} : {n}\n", n - 1));
    }
    let src = format!(
        "export component App(flag: Bool) {{ computed result: Int {{\n{body}flag ? v18 : 0\n}}\ntext(f\"{{result}}\") }}\nstate global_b: Int = 10"
    );
    assert_eq!(slots(&src), BTreeSet::from([0, 1, 2]));
}

#[test]
fn text_style_locale_pool_includes_tokens_themes_and_records() {
    let source = r#"export tokens Tones { body: TextStyle = { font_size: 14dp, lang: "ko-KR" } }
export theme alternate for Tones { body = { font_size: 15dp, lang: "fr-FR" } }
export component App() { col { text("one", text_style: $Tones.body); text("two", text_style: { font_size: 14dp, lang: "ja-JP" }) } }"#;
    let bytes = rom(&app(source), "host");
    let resources = section(&bytes, SectionKind::AssetAndFontTable);
    for locale in ["ko-KR", "fr-FR", "ja-JP"] {
        assert!(bytes.windows(locale.len()).any(|s| s == locale.as_bytes()));
    }
    assert!(!resources.is_empty());
}

#[test]
fn mod_does_not_encode_reexported_host_theme() {
    let host = format!(
        "export tokens Design {{ ink: Color = #fff }}\nexport theme dark for Design {{ ink = #000 }}\n{HOST}"
    );
    let src = "export { dark } from \"host\"\n@mod override App { part face { opacity: 0.8 } }";
    let bytes = rom(&mod_pair(EXPORTS, &host, src), "patch");
    let table = section(&bytes, SectionKind::RawTokenTables);
    assert_eq!(&table[4..8], &0u32.to_le_bytes());
}

#[test]
fn grouped_exports_preserve_host_slot_relay() {
    let src = r#"component Leaf() { row as export part face: Skin<Paint> { slot content {} } }
component Relay() { Leaf { export part { face }; fill content => slot content } }
export component App() { Relay { fill content { host_slot(key: "sidebar") } } }"#;
    let snapshot = |src| {
        let out = compile(&app(src), "host");
        out.abi_snapshot
            .unwrap_or_else(|| panic!("{:?}", out.diagnostics))
            .host_slots
    };
    let slots = snapshot(src);
    assert_eq!(
        slots[&("App".into(), "sidebar".into())],
        fret_compiler::HostSlotPresence::Unconditional
    );
    assert_eq!(
        slots,
        snapshot(&src.replace("export part { face }", "export part face"))
    );
}

fn lint(src: &str, rule: &str) -> CompileOutput {
    let mut fs = app(src);
    fs.insert_text("host/fret.toml", format!("{APP}[lints]\n{rule}='warn'\n"));
    compile(&fs, "host")
}
#[test]
fn fallback_selection_is_not_an_independent_read() {
    let src = r#"export component App(inout checked: Bool = state(false)) {
        state local: Bool = false
        toggle(checked: is_provided(checked) ? checked : local) {
            on change(v) => { set local = v; emit write_intent(checked, v) }
        }
    }"#;
    let rule = "W_REDUNDANT_INOUT_SHADOW_STATE";
    has(&lint(src, rule), rule);
    assert!(
        !lint(
            &src.replace("toggle(checked:", "text(f\"{local}\")\n toggle(checked:"),
            rule
        )
        .diagnostics
        .iter()
        .any(|d| d.code == rule)
    );
}

#[test]
fn override_and_forward_fallback_run_property_lints() {
    let rule = "large_px_layout_literal";
    let mut fs = mod_pair(
        EXPORTS,
        HOST,
        "@mod override App { part face { radius: 30px } }",
    );
    let manifest = fs.read_utf8("patch/fret.toml").unwrap();
    fs.insert_text(
        "patch/fret.toml",
        format!("{manifest}[lints]\n{rule}='warn'\n"),
    );
    has(&compile(&fs, "patch"), rule);
    let src = "component Leaf() { row { slot content {} } }\nexport component App() { Leaf { fill content => slot content { row(w: 300px) } } }";
    has(&lint(src, rule), rule);
}

#[test]
fn usage_tracks_theme_consume_and_private_bus_members() {
    let mut fs = app(r#"import { Tokens, base, density } from "./values.fret"
theme dark for Tokens extends base { ink = #333 }
bus Local { extern title: String; extern unused: String; action save() }
export component App() { consume density as gap
text(Local::title, pad: gap) }"#);
    fs.insert_text("host/src/values.fret","@fret(1)\nexport tokens Tokens { ink: Color = #fff }\nexport theme base for Tokens { ink = #000 }\nexport context density: Length = 4dp\n");
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}[lints]\nunused_import='warn'\nunused_extern='warn'\ndead_action='warn'\n"),
    );
    let out = compile(&fs, "host");
    assert!(out.fretb.is_some(), "{:?}", out.diagnostics);
    assert!(
        !out.diagnostics.iter().any(|d| d.code == "unused_import"),
        "{:?}",
        out.diagnostics
    );
    for (code, member) in [
        ("unused_extern", "Local::unused"),
        ("dead_action", "Local::save"),
    ] {
        let found = out
            .diagnostics
            .iter()
            .filter(|d| d.code == code)
            .collect::<Vec<_>>();
        assert_eq!(found.len(), 1, "{:?}", out.diagnostics);
        assert!(found[0].message.contains(member));
    }
}

#[test]
fn exit_choreography_includes_track_offset() {
    let src = format!(
        "{FADE}\nexport component App(active: Bool) {{ choreography flow(active) {{ from true -> false {{ &panel {{ play fade duration: 490ms phase: .exit at 20ms }} }} }}\nframe &panel }}"
    );
    let rule = "exit_snapshot_long_duration";
    has(&lint(&src, rule), rule);
    assert!(
        !lint(&src.replace("20ms", "10ms"), rule)
            .diagnostics
            .iter()
            .any(|d| d.code == rule)
    );
}

#[test]
fn library_digest_tracks_parameter_and_part_contracts() {
    let digest = |src: &str| {
        let mut fs = app(src);
        fs.insert_text(
            "host/fret.toml",
            format!("[package]\nname='host'\nversion='1.0.0'\nrole='library'\n{EXPORTS}"),
        );
        let mut db = QueryDb::default();
        let p = db.load_package_graph(&fs, "host", None).unwrap();
        let lib = db.compiled_library(p.root).unwrap();
        assert!(!lib.has_errors(), "{:?}", lib.diagnostics);
        lib.digest
    };
    let f = "export fn choose(x: Int) -> Bool = true";
    assert_ne!(digest(f), digest(&f.replace("Int", "String")));
    let skin = "export skin Face(dim: Bool = false) { part face { opacity: 0.5 } }";
    assert_ne!(digest(skin), digest(&skin.replace("dim", "dark")));
    assert_ne!(
        digest(skin),
        digest(&skin.replace("opacity: 0.5", "w: 5dp"))
    );
}

#[test]
fn diagnostic_reprojection_moves_grant_and_primary_together() {
    let src = "import { Child } from \"./child.fret\"\nexport component App() { Child { override part face { w: 10dp } } }";
    let grant = "export component Child() { row as export part face: Skin<Paint> }";
    let mut fs = app(src);
    fs.insert_text("host/src/child.fret", format!("@fret(1)\n{grant}\n"));
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let main = p.files_by_path["host/src/main.fret"];
    let child = p.files_by_path["host/src/child.fret"];
    let spans = |db: &mut QueryDb| {
        let sema = db.module_semantics(main).unwrap();
        let d = sema.diagnostics.iter().find(|d| d.code == "E412").unwrap();
        (d.span.unwrap(), d.related_spans[0].span)
    };
    let ((a, b), (c, d)) = spans(&mut db);
    set(&mut db, main, &format!("// a\n{src}"));
    set(&mut db, child, &format!("// abc\n{grant}"));
    assert_eq!(spans(&mut db), ((a + 5, b + 5), (c + 7, d + 7)));
}

#[test]
fn recursive_generic_interface_keeps_distinct_instantiations() {
    let mut fs = app(
        "export struct Node<T> { value: T; next: List<Node<T>> }\nexport component Tree<T>(node: Node<T>) { row }\nexport component Roots(a: Node<String>, b: Node<Int>) { row }",
    );
    fs.insert_text(
        "host/fret.toml",
        format!("[package]\nname='host'\nversion='1.0.0'\nrole='library'\n{EXPORTS}"),
    );
    let out = compile(&fs, "host");
    let interface = out
        .public_interface
        .unwrap_or_else(|| panic!("{:?}", out.diagnostics));
    let root = interface.entry(".", "Roots").unwrap();
    assert_ne!(root.parameters["a"].ty, root.parameters["b"].ty);
    assert!(interface.entry(".", "Tree").is_some());
}

#[test]
fn unreachable_patterns_use_structural_keys_and_bool_domains() {
    let rule = "unreachable_match_arm";
    for src in [
        "export component App(x: Bool) { match x { true => { row } false => { row } _ => { row } } }",
        "enum Mode { A, B, C }\nexport component App(x: Mode) { match x { .A | .B => { row } Mode::B => { row } _ => { row } } }",
        "export component App(x: (Int, Bool)) { match x { (1, true) => { row } (1, true) => { row } _ => { row } } }",
        "export component App(x: String) { match x { \"same\" => { row } r#\"same\"# => { row } _ => { row } } }",
    ] {
        let out = lint(src, rule);
        assert_eq!(
            out.diagnostics.iter().filter(|d| d.code == rule).count(),
            1,
            "{src} {:?}",
            out.diagnostics
        );
    }
}

#[test]
fn repeated_gradient_checks_reordered_dynamic_arguments() {
    let rule = "hot_list_dynamic_gradient";
    let src = "export component App(angle: Angle) { col { for item in [1,2] key item { row(bg: linear_gradient(stops: [(#fff,0%), (#000,100%)], angle: angle)) } } }";
    has(&lint(src, rule), rule);
    let fixed = lint(&src.replace("angle: angle", "angle: 0deg"), rule);
    assert!(
        !fixed.diagnostics.iter().any(|d| d.code == rule),
        "{:?}",
        fixed.diagnostics
    );
}

#[test]
fn inferred_alias_and_computed_taint_invalidate_readers() {
    let src = "state value: String = \"ok\"\nlet label = value\ncomputed other: String = value\nexport component App() { col { text(label); text(other) } }";
    let fs = app(src);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let file = p.files_by_path["host/src/main.fret"];
    check_sema(&mut db, file, None);
    set(&mut db, file, &src.replace(": String", ": Secret<String>"));
    check_sema(&mut db, file, Some("E501"));
    let table = db.module_item_table(file).unwrap();
    assert_eq!(table.values.len(), 3);
    assert!(
        table
            .values
            .values()
            .all(|(ty, t, _)| ty == "Secret<String>" && *t == fret_compiler::Taint::OuterSecret),
        "{:?}",
        table.values
    );
}

#[test]
fn themed_constant_cannot_prove_fixed_width() {
    let src = "tokens Layout { extent: Size = 20dp }\ntheme small for Layout { extent = .fit }\nconst fixed: Size = $Layout.extent\nexport component App(value: Secret<String>) { row(w: 100dp) { text(value, w: fixed, truncate: true) } }";
    rejected(&app(src), "host", "E501");
}

#[test]
fn library_material_scale_is_not_a_length() {
    let mut fs =
        app("export component App() { frame @material(\"glow\", params: { factor: 1.5x }) }");
    fs.insert_text(
        "host/fret.toml",
        format!("[package]\nname='host'\nversion='1.0.0'\nrole='library'\n{EXPORTS}"),
    );
    let out = compile(&fs, "host");
    assert_eq!(out.material_shaders.len(), 1, "{:?}", out.diagnostics);
    assert_eq!(
        out.material_shaders[0].params[0].ty,
        fret_compiler::MaterialShaderParamType::RatioScale
    );
}

#[test]
fn multi_root_heterogeneous_and_empty_catalogs_coexist_without_revision_thrashing() {
    let mut fs = MemoryPackageFs::new();
    // Shared library using a custom control tag supplied by each root's own manifest catalog.
    fs.insert_text(
        "shared/fret.toml",
        "[package]\nname='shared'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/lib.fret'\n",
    );
    fs.insert_text(
        "shared/src/lib.fret",
        "@fret(1)\nexport component Meter() { studio::knob(gain: 0.5) }\n",
    );
    // Shared plain library using only built-in elements (shared across empty-catalog roots).
    fs.insert_text(
        "plain/fret.toml",
        "[package]\nname='plain'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/lib.fret'\n",
    );
    fs.insert_text(
        "plain/src/lib.fret",
        "@fret(1)\nexport component Badge() { row { text(\"ok\") } }\n",
    );

    let catalog_num = KNOB;
    let catalog_str = KNOB.replace("\"Number\"", "\"String\"");

    // App A declares `studio::knob(gain: Number)` -> valid.
    fs.insert_text(
        "app_a/fret.toml",
        "[package]\nname='app_a'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n[controls]\ncatalog='controls.json'\n[dependencies]\nshared={ path = '../shared' }\n",
    );
    fs.insert_text("app_a/controls.json", catalog_num);
    fs.insert_text(
        "app_a/src/main.fret",
        "@fret(1)\nimport { Meter } from \"shared\"\nexport component App() { Meter() }\n",
    );

    // App B declares `studio::knob(gain: String)` -> shared::Meter must fail with E205.
    fs.insert_text(
        "app_b/fret.toml",
        "[package]\nname='app_b'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n[controls]\ncatalog='controls.json'\n[dependencies]\nshared={ path = '../shared' }\n",
    );
    fs.insert_text("app_b/controls.json", catalog_str);
    fs.insert_text(
        "app_b/src/main.fret",
        "@fret(1)\nimport { Meter } from \"shared\"\nexport component App() { Meter() }\n",
    );

    // App C & App D have empty root catalogs and share `plain`.
    for name in ["app_c", "app_d"] {
        fs.insert_text(
            format!("{name}/fret.toml"),
            format!("[package]\nname='{name}'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n[dependencies]\nplain={{ path = '../plain' }}\n"),
        );
        fs.insert_text(
            format!("{name}/src/main.fret"),
            "@fret(1)\nimport { Badge } from \"plain\"\nexport component App() { Badge() }\n",
        );
    }

    let opts = CompileOptions::default();
    let mut db = QueryDb::new(4096);
    let proj_a = db.load_package_graph(&fs, "app_a", None).unwrap();
    let proj_b = db.load_package_graph(&fs, "app_b", None).unwrap();
    let proj_c = db.load_package_graph(&fs, "app_c", None).unwrap();
    let proj_d = db.load_package_graph(&fs, "app_d", None).unwrap();

    // Cold compile both heterogeneous roots.
    let out_a = db.compile_loaded_project_output(&proj_a, &opts, false);
    assert!(out_a.fretb.is_some(), "{:?}", out_a.diagnostics);
    let out_b = db.compile_loaded_project_output(&proj_b, &opts, false);
    assert!(out_b.fretb.is_none());
    has(&out_b, "E205");

    // Alternating App A <-> App B must NOT bump revision or recompute any semantic/ROM query!
    let rev_before = db.revision();
    db.reset_stats();
    let out_a2 = db.compile_loaded_project_output(&proj_a, &opts, false);
    let out_b2 = db.compile_loaded_project_output(&proj_b, &opts, false);
    let out_a3 = db.compile_loaded_project_output(&proj_a, &opts, false);
    assert_eq!(out_a2.fretb, out_a.fretb);
    assert_eq!(out_a3.fretb, out_a.fretb);
    has(&out_b2, "E205");
    assert_eq!(
        db.revision(),
        rev_before,
        "alternating root reads must never mutate QueryDb revision"
    );
    for kind in [
        QueryKind::ModuleSemantics,
        QueryKind::ComponentSummary,
        QueryKind::CompiledLibrary,
        QueryKind::EmitPackageRom,
    ] {
        assert_eq!(
            db.stats(kind).recomputes,
            0,
            "heterogeneous root switch thrashed cache for {kind:?}"
        );
    }

    // Two empty-catalog roots share `plain::Badge` memos via `CatalogCtxId::EMPTY`.
    let out_c = db.compile_loaded_project_output(&proj_c, &opts, false);
    assert!(out_c.fretb.is_some(), "{:?}", out_c.diagnostics);
    db.reset_stats();
    let out_d = db.compile_loaded_project_output(&proj_d, &opts, false);
    assert!(out_d.fretb.is_some(), "{:?}", out_d.diagnostics);
    // Only app_d's own component `App` should recompute (1), NOT `plain::Badge`!
    assert_eq!(db.stats(QueryKind::ComponentSummary).recomputes, 1);
}
