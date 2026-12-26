//! Freeze A differential gates.
#![forbid(unsafe_code)]
use fret_compiler::{
    CompileOptions, MemoryPackageFs, PackageFs, compile_package,
    hir_lint::{ProofStatus, is_identity},
    query::{QueryDb, QueryKind as Q},
};
use std::{fs, path::Path, sync::Arc};
const APP: &str = "[package]
name='host'
version='1.0.0'
role='app'
entry='src/main.fret'
";
fn app(body: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("host/fret.toml", APP);
    fs.insert_text(
        "host/src/main.fret",
        format!(
            "@fret(1)
{body}
"
        ),
    );
    fs
}
fn parity(fs: &dyn PackageFs, root: &str) {
    let legacy = compile_package(fs, root, None, &CompileOptions::default());
    let expected = legacy
        .fretb
        .unwrap_or_else(|| panic!("{:?}", legacy.diagnostics));
    let mut db = QueryDb::new(32768);
    let p = db.load_package_graph(fs, root, None).unwrap();
    let actual = db.emit_package_rom(p.root).unwrap();
    eprintln!("{root}: {} B", expected.len());
    assert_eq!(expected.as_slice(), actual.as_ref());
    let file = p.files_by_path["host/src/main.fret"];
    let source = fs.read_utf8("host/src/main.fret").unwrap();
    db.reset_stats();
    assert!(Arc::ptr_eq(&actual, &db.emit_package_rom(p.root).unwrap()));
    db.set_source(
        file,
        format!("{source}// unchanged declaration graph\n").into(),
    );
    assert!(Arc::ptr_eq(&actual, &db.emit_package_rom(p.root).unwrap()));
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 0);
    db.evict_derived_caches();
    assert_eq!(actual, db.emit_package_rom(p.root).unwrap());
}
#[test]
fn empty_template() {
    parity(&app("export component App() { row() }"), "host");
}
#[test]
fn text_and_size() {
    parity(
        &app(r#"export component App() { row(w: 24dp) { text("Hi") } }"#),
        "host",
    );
}
#[test]
fn expressions() {
    parity(
        &app("export component App(show: Bool = false) { row(opacity: show ? 0.3 : 0.8) }"),
        "host",
    );
}
#[test]
fn skin() {
    parity(
        &app("skin Panel { when .hover { bg: #fff } }
export component App() { row(skin: Panel) }"),
        "host",
    );
}
#[test]
fn incremental() {
    let fs = app("export component App() { row(opacity: 0.8) }");
    let mut db = QueryDb::new(4096);
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let file = p.files_by_path["host/src/main.fret"];
    let original = fs.read_utf8("host/src/main.fret").unwrap();
    let cold = db.emit_package_rom(p.root).unwrap();
    let legacy = compile_package(&fs, "host", None, &CompileOptions::default());
    assert_eq!(legacy.fretb.unwrap(), cold.as_ref());
    db.reset_stats();
    assert!(Arc::ptr_eq(&cold, &db.emit_package_rom(p.root).unwrap()));
    db.set_source(file, original.replace("row", "/* trivial */ row").into());
    assert!(Arc::ptr_eq(&cold, &db.emit_package_rom(p.root).unwrap()));
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 0);
    assert_eq!(db.stats(Q::ThemeSkinLut).recomputes, 0);
    db.evict_derived_caches();
    assert_eq!(cold, db.emit_package_rom(p.root).unwrap());
    db.set_source(file, original.replace("0.8", "0.5").into());
    assert_ne!(cold, db.emit_package_rom(p.root).unwrap());
    db.set_source(file, original.into());
    assert_eq!(cold, db.emit_package_rom(p.root).unwrap());
}
#[test]
fn identities_and_dynamic_backdrop() {
    for s in [
        "0",
        "0dp",
        "0px",
        "0deg",
        "0ms",
        "100%",
        "1fr",
        ".transparent",
    ] {
        assert!(is_identity(s));
    }
    for s in ["3dp", "1ms", "99%", "2fr", ".hover"] {
        assert!(!is_identity(s));
    }
    let fs = app(
        "export component App(bg_color: Color) { row(w: 100%, h: 1fr, radius: 0dp, bg: bg_color) }",
    );
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let r = db.lint_package(p.root).unwrap();
    assert!(r.diagnostics().is_empty(), "{r:?}");
    assert!(
        r.proofs()
            .iter()
            .any(|p| p.status() == ProofStatus::Unknown)
    );
}
#[test]
fn zero_cst_leak_gate() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = ["sema", "query", "hir_emit", "hir_lint"]
        .map(|d| src.join(d))
        .to_vec();
    while let Some(dir) = stack.pop() {
        for f in fs::read_dir(dir).unwrap() {
            let p = f.unwrap().path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs") || p == src.join("query/frontend.rs") {
                continue;
            }
            let s = fs::read_to_string(&p).unwrap();
            for banned in [
                "SyntaxNode",
                "SyntaxKind",
                "SyntaxToken",
                "SyntaxElement",
                "Green",
                "fret_syntax::Parse",
                "fret_syntax::ast",
                "skip_heavy_lints",
                "compile_package(",
                "typecheck::check(",
            ] {
                assert!(!s.contains(banned), "{p:?} leaks {banned}");
            }
        }
    }
}
struct Disk;
impl PackageFs for Disk {
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path),
        )
        .ok()
    }
    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        let mut files = fs::read_dir(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path),
        )
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect::<Vec<_>>();
        files.sort();
        Some(files)
    }
}
#[test]
fn registries() {
    let mut db = QueryDb::new(32768);
    for dir in [
        "fret-ui-icons",
        "fret-ui-app",
        "fret-ui-studio",
        "fret-ui-game",
        "recipes/hud",
        "stories",
    ] {
        let root = format!("registries/{dir}");
        let legacy = compile_package(&Disk, &root, None, &CompileOptions::default());
        let p = db.load_package_graph(&Disk, &root, None).unwrap();
        let r = db.lint_package(p.root).unwrap();
        eprintln!(
            "{dir} legacy {} hir {}",
            legacy.diagnostics.len(),
            r.diagnostics().len()
        );
        assert_eq!(legacy.diagnostics, r.diagnostics());
    }
}
#[test]
fn theme_aliases() {
    let fs = app("export tokens Palette { base: Color = #112233
 alias: Color = $Palette.base }
export theme dark for Palette { base = #000 }
skin Paint { bg: $Palette.alias }
export component App() { row(skin: Paint) }");
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let lut = db.theme_skin_lut(p.root).unwrap();
    assert_eq!(lut.styles.len(), 2);
    let mut rows = lut.styles.values();
    let base = rows.next().unwrap()[0].value().unwrap();
    let dark = rows.next().unwrap()[0].value().unwrap();
    assert_ne!(base, dark);
    parity(&fs, "host");
}
#[test]
fn mod_archive() {
    let mut fs = app("export component App() { row() }");
    fs.insert_text(
        "patch/fret.toml",
        "[package]
name='patch'
version='1.0.0'
role='mod'
entry='src/main.fret'
[mod]
target='host'
target_version='>=1.0, <2.0'
[assets]
include=['assets/mark.svg']
",
    );
    fs.insert_text("patch/assets/mark.svg", r#"<svg width="8" height="8"/>"#);
    fs.insert_text(
        "patch/src/main.fret",
        "@fret(1)
skin Overlay { opacity: 0.8 }
",
    );
    let legacy = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    assert!(legacy.fretpak.is_some(), "{:?}", legacy.diagnostics);
    let asset = fs.read_bytes("patch/assets/mark.svg").unwrap();
    assert!(
        legacy
            .fretpak
            .as_ref()
            .unwrap()
            .windows(asset.len())
            .any(|w| w == asset)
    );
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    assert_eq!(
        legacy.fretb.unwrap().as_slice(),
        db.emit_package_rom(p.root).unwrap().as_ref()
    );
    assert_eq!(
        legacy.fretpak.unwrap().as_slice(),
        db.emit_project_archive(p.root).unwrap().as_ref()
    );
}
#[test]
fn motion() {
    parity(
        &app(
            "export component App() { row(opacity: 0.5) @transition(prop: .opacity, duration: 120ms) }",
        ),
        "host",
    );
}

#[test]
fn catalog() {
    let mut fs = app(r#"export component App() { text(t("greeting")) }"#);
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[i18n]\ncanonical='locales/en.ftl'\nlocales=['fr']\n"),
    );
    fs.insert_text("host/locales/en.ftl", "greeting = Hello\n");
    fs.insert_text("host/locales/fr.ftl", "greeting = Bonjour\n");
    parity(&fs, "host");
}
struct Consumer {
    patch: String,
    manifest: String,
    entry: String,
}
impl PackageFs for Consumer {
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        match path {
            "patch/src/main.fret" => Some(self.patch.as_bytes().to_vec()),
            "patch/fret.toml" => Some(
                b"[package]
name='patch'
version='1.0.0'
role='mod'
entry='src/main.fret'
[mod]
target='host'
target_version='>=1.0, <2.0'
[dependencies]
host={path='../host'}
"
                .to_vec(),
            ),
            "host/fret.toml" => Some(self.manifest.as_bytes().to_vec()),
            "host/src/main.fret" => Some(self.entry.as_bytes().to_vec()),
            _ => Disk.read_bytes(path),
        }
    }
    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        match path {
            "host" | "patch" => Some(vec!["fret.toml".into(), "src".into()]),
            "host/src" | "patch/src" => Some(vec!["main.fret".into()]),
            _ => Disk.list_dir(path),
        }
    }
}
fn consumer(name: &str, dir: &str, source: &str) -> Consumer {
    Consumer {
        patch: String::new(),
        manifest: format!(
            "{APP}\n[dependencies]\n'@fret_ui/{name}'={{path='../registries/{dir}'}}\n"
        ),
        entry: format!("@fret(1)\n{source}\n"),
    }
}
#[test]
fn icons_consumer() {
    parity(
        &consumer(
            "icons",
            "fret-ui-icons",
            r#"import { Icons } from "@fret_ui/icons"
export component App() { row(bg: $Icons.default_color) }"#,
        ),
        "host",
    );
}
#[test]
fn lut_budget() {
    let params = (0..6)
        .map(|i| format!("p{i}: Bool = false"))
        .collect::<Vec<_>>()
        .join(", ");
    for (extra, passes) in [("", true), (" && .rtl", false)] {
        let fs = app(&format!(
            "skin Bounded({params}) {{ when .hover && .pressed && .invalid{extra} {{ opacity: 0.9 }} }}"
        ));
        let mut db = QueryDb::default();
        let p = db.load_package_graph(&fs, "host", None).unwrap();
        let result = db.theme_skin_lut(p.root);
        if passes {
            assert_eq!(
                result
                    .unwrap()
                    .states
                    .values()
                    .next()
                    .unwrap()
                    .entries
                    .len(),
                512
            );
        } else {
            assert!(
                matches!(result,Err(fret_compiler::query::QueryError::PackageLoad(d)) if d[0].code=="E416"&&d[0].message.contains("1024"))
            );
        }
    }
}
#[test]
fn game_consumer() {
    parity(
        &consumer(
            "game",
            "fret-ui-game",
            r#"import { GameTokens } from "@fret_ui/game/tokens"
export component App() { row(bg: $GameTokens.panel) }"#,
        ),
        "host",
    );
}
#[test]
fn app_consumer() {
    parity(
        &consumer(
            "app",
            "fret-ui-app",
            r#"import { AppTokens } from "@fret_ui/app/themes"
export component App() { row(bg: $AppTokens.surface.base) }"#,
        ),
        "host",
    );
}
#[test]
fn studio_context_consumer() {
    parity(
        &consumer(
            "studio",
            "fret-ui-studio",
            r#"import { StudioTokens } from "@fret_ui/studio/themes"
export component App() { row(bg: $StudioTokens.surface.frame) }"#,
        ),
        "host",
    );
}
#[test]
fn hud_context_consumer() {
    parity(
        &consumer(
            "hud_recipes",
            "recipes/hud",
            r#"import { HudCueTokens } from "@fret_ui/hud_recipes"
export component App() { row(bg: $HudCueTokens.click) }"#,
        ),
        "host",
    );
}
#[test]
fn stories_context_consumer() {
    parity(
        &consumer(
            "stories",
            "stories",
            r#"import { Story } from "@fret_ui/stories/game/transition_curtain.fret"
export component App() { row() }"#,
        ),
        "host",
    );
}
#[test]
fn library_consumer() {
    let mut fs = app(r#"import { Title } from "widgets"
export component App() { Title() }"#);
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[dependencies]\nwidgets={{path='../widgets'}}\n"),
    );
    fs.insert_text("widgets/fret.toml", "[package]\nname='widgets'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n");
    fs.insert_text(
        "widgets/src/index.fret",
        "@fret(1)\nexport component Title() { text(\"Hello\") }\n",
    );
    parity(&fs, "host");
}
fn registry_mod(name: &str, dir: &str, sub: &str, component: &str, part: &str) {
    let mut fs = consumer(
        name,
        dir,
        &format!(r#"export {{ {component} }} from "@fret_ui/{name}{sub}""#),
    );
    fs.patch = format!("@fret(1)\n@mod override {component} {{ part {part} {{ bg: #fff }} }}\n");
    let legacy = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let expected = legacy
        .fretb
        .unwrap_or_else(|| panic!("{:?}", legacy.diagnostics));
    let archive = legacy.fretpak.unwrap();
    let mut db = QueryDb::new(32768);
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    let actual = db.emit_package_rom(p.root).unwrap();
    assert_eq!(expected, actual.as_ref());
    let packed = db.emit_project_archive(p.root).unwrap();
    assert_eq!(archive, packed.as_ref());
    let file = p.files_by_path["patch/src/main.fret"];
    db.reset_stats();
    assert!(Arc::ptr_eq(
        &packed,
        &db.emit_project_archive(p.root).unwrap()
    ));
    db.set_source(
        file,
        format!(
            "{}// trivia
",
            fs.patch
        )
        .into(),
    );
    assert!(Arc::ptr_eq(&actual, &db.emit_package_rom(p.root).unwrap()));
    assert!(Arc::ptr_eq(
        &packed,
        &db.emit_project_archive(p.root).unwrap()
    ));
    for kind in [Q::ThemeSkinLut, Q::EmitPackageRom, Q::EmitProjectArchive] {
        assert_eq!(db.stats(kind).recomputes, 0, "{name}: {kind:?}");
    }
    db.evict_derived_caches();
    assert_eq!(actual, db.emit_package_rom(p.root).unwrap());
    assert_eq!(packed, db.emit_project_archive(p.root).unwrap());
    db.set_source(file, fs.patch.replace("#fff", "#123456").into());
    assert_ne!(actual, db.emit_package_rom(p.root).unwrap());
    assert_ne!(packed, db.emit_project_archive(p.root).unwrap());
    db.set_source(file, fs.patch.into());
    assert_eq!(actual, db.emit_package_rom(p.root).unwrap());
    assert_eq!(packed, db.emit_project_archive(p.root).unwrap());
    eprintln!(
        "{name} {component}.{part} {} {}",
        expected.len(),
        archive.len()
    );
}
#[test]
fn registry_mod_icons() {
    registry_mod("icons", "fret-ui-icons", "", "Icon", "root");
}
#[test]
fn registry_mod_game() {
    registry_mod("game", "fret-ui-game", "", "PauseMenuShell", "root");
}
#[test]
fn registry_mod_app() {
    registry_mod("app", "fret-ui-app", "/gallery", "Gallery", "root");
}
#[test]
fn registry_mod_studio() {
    registry_mod(
        "studio",
        "fret-ui-studio",
        "",
        "WorkbenchTitlebar",
        "titlebar",
    );
}
#[test]
fn registry_mod_hud() {
    registry_mod("hud_recipes", "recipes/hud", "", "WorldMarkerPool", "root");
}
#[test]
fn registry_mod_stories() {
    registry_mod(
        "stories",
        "stories",
        "/studio/workspace.fret",
        "Gallery",
        "workspace",
    );
}
#[test]
fn host_bus() {
    parity(
        &app(r#"extern readonly active: Bool = "host.active"
export component App() { row(visible: active) }"#),
        "host",
    );
}
#[test]
fn animation() {
    parity(
        &app(
            r#"keyframes fade { from { opacity: 0.0 } 50% { opacity: 0.5 } to { opacity: 1.0 } }
export component App() { frame @animation(frames: fade, duration: 120ms, track: "visibility", phase: .enter) }"#,
        ),
        "host",
    );
}

#[test]
fn contrast_proofs_and_guard_budget() {
    let fs = app("skin Good { color: #fff; bg: #000 }
        skin Poor { color: #fff; bg: #eee }
        skin Capped { color: #fff; bg: #000
            when .hover { bg: #112233 }
            when .pressed { bg: #223344 }
            when .disabled { bg: #334455 }
            when .focused { bg: #445566 }
            when .selected { bg: #556677 }
        }
        export component App() { row() }");
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let report = db.lint_package(p.root).unwrap();
    for status in [
        ProofStatus::Proved,
        ProofStatus::Failed,
        ProofStatus::Unknown,
    ] {
        assert!(
            report.proofs().iter().any(|v| v.status() == status),
            "{report:?}"
        );
    }
}

#[test]
fn configured_literals_and_source_positions() {
    let mut fs = app(
        "export component App() { row(radius: 4dp, bg: #aabbcc) @transition(prop: .opacity, duration: 120ms) }",
    );
    fs.insert_text(
        "host/fret.toml",
        format!(
            "{APP}\n[lints]\nno_raw_color='deny'\nno_raw_radius='deny'\nno_raw_duration='deny'\n"
        ),
    );
    let legacy = compile_package(&fs, "host", None, &CompileOptions::default());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let report = db.lint_package(p.root).unwrap();
    assert_eq!(report.diagnostics(), legacy.diagnostics);
    assert_eq!(report.diagnostics().len(), 3);
    let source = fs.read_utf8("host/src/main.fret").unwrap();
    let shifted = source.replace("export component", "/* note */ export component");
    fs.insert_text("host/src/main.fret", &shifted);
    db.set_source(p.files_by_path["host/src/main.fret"], shifted.into());
    let updated = db.lint_package(p.root).unwrap();
    assert_ne!(updated.diagnostics(), report.diagnostics());
    assert_eq!(
        updated.diagnostics(),
        compile_package(&fs, "host", None, &CompileOptions::default()).diagnostics
    );
    db.set_source(p.files_by_path["host/src/main.fret"],"@fret(1)\nexport component App() { row(radius: 0dp, w: 100%, h: 1fr, bg: .transparent) @transition(prop: .opacity, duration: 0ms) }\n".into());
    let clean = db.lint_package(p.root).unwrap();
    assert!(clean.diagnostics().is_empty(), "{clean:?}");
}

#[test]
fn override_guard_buckets() {
    // From integration/structure.rs, including the non-conjunctive fallback.
    let fs=Consumer{
        manifest: APP.into(),
        entry:"@fret(1)\nexport component Host() { row as export part card: Skin<Paint, Motion> { row as part private } }\n".into(),
        patch:"@fret(1)\n@mod override Host {
            part card {
                when .hover && !(.disabled) { opacity: 0.9 }
                when .hover || .invalid { bg: #fff }
            }
        }\n".into(),
    };
    let opts = CompileOptions::default().with_pack_mod(true);
    let legacy = compile_package(&fs, "patch", None, &opts);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    let rom = db.emit_package_rom(p.root).unwrap();
    assert_eq!(legacy.fretb.unwrap(), rom.as_ref());
    assert_eq!(
        legacy.fretpak.unwrap(),
        db.emit_project_archive(p.root).unwrap().as_ref()
    );
}
#[test]
fn context_channels() {
    parity(
        &app("context density: Length = 4dp
export component App() { provide density: 6dp
 consume density as inset: Length = 2dp
 row(pad: inset) }"),
        "host",
    );
}
#[test]
fn context_default() {
    parity(
        &app("context active: Bool = false
export component App() { consume active as is_active
 row(visible: is_active) }"),
        "host",
    );
}
#[test]
fn control_descriptor() {
    parity(
        &app("export component Tap() wraps headless::Button { button() }"),
        "host",
    );
}
#[test]
fn nominal_graph() {
    parity(
        &app("enum Mode { On, Off }
struct Config { enabled: Bool
 mode: Mode
 labels: List<String?> }
context mode: Mode = .Off
export component App() { row() }"),
        "host",
    );
}

#[test]
fn redaction_diagnostics() {
    for (code, ty, text) in [
        ("E506", "Secret<Secret<String>>", "row"),
        ("E501", "Secret<String>", "text(value, truncate: true)"),
        (
            "E205",
            "Secret<String>?",
            "text(value, w: 100dp, truncate: true)",
        ),
        (
            "E205",
            "Secret<String?>",
            "text(value, w: 100dp, truncate: true)",
        ),
        (
            "E210",
            "Secret<Int>",
            r#"text(f"{value:.2}", w: 100dp, truncate: true)"#,
        ),
    ] {
        let fs = app(&format!("export component App(value: {ty}) {{ {text} }}"));
        let legacy = compile_package(&fs, "host", None, &CompileOptions::default());
        let mut db = QueryDb::default();
        let p = db.load_package_graph(&fs, "host", None).unwrap();
        let report = db.lint_package(p.root).unwrap();
        assert!(legacy.diagnostics.iter().any(|d| d.code == code));
        assert_eq!(report.diagnostics(), legacy.diagnostics, "{ty}");
    }
}

#[test]
fn security_lints() {
    for (rule, src) in [
        (
            "overbroad_secret_struct",
            "struct User { id: Int, name: String }\nexport component App(value: Secret<User>) { row }",
        ),
        (
            "redundant_coalesce_or_opt_chain",
            r#"export component App(value: String) { text(value ?? "fallback") }"#,
        ),
        (
            "redundant_secret_wrap",
            "export component App(value: Secret<String>) { text(secret(value), w: 100dp, truncate: true) }",
        ),
        (
            "unreachable_match_arm",
            r#"export component App(value: Bool) { text(match value { true => "yes", true => "duplicate", false => "no" }) }"#,
        ),
    ] {
        for level in ["allow", "deny", "warn"] {
            let mut fs = app(src);
            fs.insert_text(
                "host/fret.toml",
                format!("{APP}\n[lints]\n{rule}='{level}'\n"),
            );
            let legacy = compile_package(&fs, "host", None, &CompileOptions::default());
            let mut db = QueryDb::default();
            let p = db.load_package_graph(&fs, "host", None).unwrap();
            let report = db.lint_package(p.root).unwrap();
            assert_eq!(
                legacy.diagnostics.iter().any(|d| d.code == rule),
                level != "allow"
            );
            assert_eq!(report.diagnostics(), legacy.diagnostics, "{rule} {level}");
        }
    }
}

#[test]
fn conditional_flow() {
    parity(
        &app(r#"export component App(active: Bool) { if active { text("On") } else { row() } }"#),
        "host",
    );
}
#[test]
fn conditional_binding() {
    parity(
        &app(r#"export component App(value: String?) { if let name = value { text(name) } }"#),
        "host",
    );
}
#[test]
fn slot_fill() {
    parity(
        &app(
            r#"component Panel() { row() as export part root: Skin<Paint> { slot content { row() } } }
export component App() { Panel() { fill content { text("Hello") } } }"#,
        ),
        "host",
    );
}
#[test]
fn local_expression() {
    parity(
        &app(r#"export component App(value: Bool) { let active = !value
row(visible: active) }"#),
        "host",
    );
}

#[test]
fn loop_template() {
    parity(
        &app(
            r#"export component App(values: List<String>) { col { for value, index in values key index { text(value) } } }"#,
        ),
        "host",
    );
}
#[test]
fn state_expression() {
    parity(
        &app(r#"export component App() { state active: Bool = true
row(visible: active) }"#),
        "host",
    );
}

#[test]
fn match_expression() {
    parity(
        &app(
            r#"export component App(active: Bool) { text(match active { true => "On", false => "Off" }) }"#,
        ),
        "host",
    );
}
#[test]
fn match_template() {
    parity(
        &app(
            r#"export component App(active: Bool) { match active { true => { text("On") } false => { row() } } }"#,
        ),
        "host",
    );
}
#[test]
fn set_handler() {
    parity(
        &app(r#"export component App() { state active: Bool = true
button() { on click => set active = !active } }"#),
        "host",
    );
}
#[test]
fn formatted_text() {
    parity(
        &app(r#"export component App(value: Number) { text(f"Value {value:.2}") }"#),
        "host",
    );
}
#[test]
fn named_icon() {
    parity(
        &consumer(
            "icons",
            "fret-ui-icons",
            r#"import { NamedIcon } from "@fret_ui/icons"
export component App() { NamedIcon(name: "home") }"#,
        ),
        "host",
    );
}

#[test]
fn virtual_template() {
    parity(
        &app(
            r#"export component App(items: VirtualAdapter<String>) { scroll_view(h: 80dp) { for item in @virtual(items, extent: 24dp) { text(item) } } }"#,
        ),
        "host",
    );
}
#[test]
fn portal_template() {
    parity(
        &app(
            r#"export component App() { row &root @portal_host(space: .local, clip: .panel, modal: .local) { frame @portal(to: &root) } }"#,
        ),
        "host",
    );
}
#[test]
fn craft_diagnostics() {
    let mut differences = Vec::new();
    for (rule, src) in [
        ("rtl_mirrored_rotated_icon",r#"
skin Rotated { rotate: -45deg }
skin Paired { ...Rotated; when .rtl { rotate: 45deg } }
skin RtlOnly { when .rtl { rotate: 0deg } }
skin Unpaired { when .hover || .rtl { rotate: 90deg } }
skin Mirrored { mirror_rtl: true; rotate: 0.25turn }
skin HighContrastOnlyRtl {
    rotate: 90deg
    when .rtl && .high_contrast { rotate: -90deg }
}
export component App(angle: Angle = 45deg, show: Bool = false) {
    row {
        icon(mirror_rtl: true, rotate: 90deg)
        icon(mirror_rtl: true) { when .hover { rotate: -90deg } }
        icon(mirror_rtl: true, skin: Rotated)
        icon(mirror_rtl: true, skin: Unpaired)
        icon(skin: Mirrored)
        icon(mirror_rtl: false, skin: Mirrored)
        icon(mirror_rtl: true, rotate: 1rad)
        icon(mirror_rtl: true, rotate: 0deg)
        icon(mirror_rtl: true, rotate: 180deg)
        icon(mirror_rtl: true, rotate: -180deg)
        icon(mirror_rtl: true, rotate: -0.5turn)
        icon(mirror_rtl: true, rotate: angle)
        icon(mirror_rtl: false, rotate: 90deg)
        icon(mirror_rtl: true, skin: Paired)
        icon(mirror_rtl: true, rotate: 90deg, skin: RtlOnly)
        icon(mirror_rtl: true, skin: Rotated) { when .rtl { transform: { rotate: 45deg } } }
        icon(mirror_rtl: true, skin: Rotated, rotate: 0deg)
        icon(mirror_rtl: true, rotate: 45deg) {
            when .rtl && show { rotate: -45deg }
        }
        icon(mirror_rtl: true, skin: HighContrastOnlyRtl)
        icon(mirror_rtl: true, rotate: 45deg) {
            when .rtl && show { rotate: -45deg }
            when .rtl && !show { rotate: -30deg }
        }
    }
}
"#),
        ("recursive_component_without_portal", "export component App() @max_depth(3, remaining as rem) { col { if rem > 0 { Child() } } }
component Child() @max_depth(3, remaining as rem) { col { if rem > 0 { App() } } }"),
        ("no_raw_interactive_shell", "action run()\nexport component App() { row { on click => emit run() } }"),
        ("non_square_icon_button", "export component App() { button(w: 48dp) }"),
        ("redundant_high_contrast_param", "export component App(high_contrast: Bool) { row }"),
        ("fixed_virtual_row_extent", "export component App() { tree_view(row_height: 24) }"),
        ("duplicate_or_shadowed_key", "export component App() { col { for item in [1, 2] key 1 { frame } } }"),
        ("no_raw_font_size", r#"export component App() { text("Hello", font_size: 16dp) }"#),
        ("nested_interactive_control", "export component App() { button { button } }"),
        ("icon_only_control_missing_a11y_label", "export component App() { button() }"),
        ("dead_hit_none_pseudo", "export component App() { col(hit: .none) { row { when .hover { opacity: 0.5 } } } }"),
        ("visual_from_shadows_interactive_pseudo", "export component App() { col { button &source; button @visual_from(&source, .hover) } }"),
        ("border_color_without_border_width", "export component App() { row(border_color: #fff) }"),
        ("physical_edge_in_rtl_project", "export component App() { row(pad_left: 4dp) }"),
        ("no_hardcoded_builtin_copy", r#"export component App() { text("Open settings") }"#),
        ("conditional_builtin_copy", r#"export component App(open: Bool) { text(open ? "Close settings" : "Open settings") }"#),
        (
            "dead_press_on_primitive",
            "action choose()\nexport component App() { row { on press => emit choose() } }",
        ),
        (
            "implicit_icon_color",
            "export component Icon(size: Length = 16dp, color: Color? = #757575) { frame(w: size, h: size) }\nexport component App() { Icon(size: 14dp) }",
        ),
        (
            "border_start_text_clearance",
            r#"export component App() { row(border_start: { width: 2px, color: #3b82f6 }) { text("Exposure") } }"#,
        ),
        (
            "resize_handle_discoverability",
            "export component App() { frame(w: 8dp, h: 100%, bg: #555, cursor: .col_resize) }",
        ),
        (
            "overlay_in_pane_surface",
            "component Modal() { stack {} } export component Panel() { stack { Modal() } }",
        ),
        (
            "state_border_width_shift",
            "export component App() { row { when .hover { border_width: 2dp } } }",
        ),
        (
            "pressed_shadowed_by_selection",
            "export component App() { row { when .pressed { bg: #fff }; when .selected { bg: #000 } } }",
        ),
        (
            "pressed_shadowed_by_state",
            "export component App() { row { when .pressed { bg: #fff }; when .hover { bg: #000 } } }",
        ),
        (
            "border_color_masked_by_gradient",
            "export component App() { row(border_width: 2dp, border_gradient: linear_gradient(0deg, [(#fff, 0%), (#000, 100%)])) { when .hover { border_color: #fff } } }",
        ),
        (
            "unbounded_popup_width",
            "export component App() { frame(w: 200dp, role: .dialog) }",
        ),
        (
            "unbounded_popup_content_width",
            "export component App() { frame(w: 200dp, role: .listbox) }",
        ),
        (
            "theme_geom_invalidation_hotspot",
            r#"tokens Palette as palette { space: Length = 8dp; paint: Color = #fff }
theme large for Palette { space = 16dp }
export component App(large_type: Bool) {
    col(w: 1fr, h: 1fr) @theme(apply: large_type ? large : Palette) {
        for item in [1, 2] key item { row(w: $palette.space) }
    }
}"#,
        ),
        (
            "desynced_bg_color_transition",
            "skin TabSkin { color: #1f1f1f; @transition(prop: .bg, duration: 80ms, curve: .ease_out)\n when .selected { bg: #242424; color: #ffffff } }\nexport component App() { row(skin: TabSkin) }",
        ),
        (
            "empty_stretch_in_fit",
            "export component App() { col(w: .fit) { row(w: 1fr) } }",
        ),
        (
            "split_scope_unbounded_lead",
            "export component App() { col(w: 1fr, split_scope: { ratio: 0.5, min: 48dp }) }",
        ),
        (
            "non_hc_disabled_dashed_border",
            "skin Disabled { when .disabled { border_style: .dashed } }\nexport component App() { frame(skin: Disabled) }",
        ),
        (
            "hover_overrides_selection_state",
            "skin Paint { when .checked { border: { color: #fff } }; when .hover { border_color: #000 } }\nexport component App() { frame(skin: Paint) }",
        ),
        (
            "manual_rtl_scale_flip_on_icon",
            "export component App() { icon { when .rtl { transform: { scale_x: -1.0 } } } }",
        ),
        (
            "invalid_a11y_relation_ref",
            r##"export component App() { row(labelled_by: "#field_label") }"##,
        ),
        (
            "dead_disabled_child_color",
            r#"export component App() { button { when .disabled { color: #666 }; text("Label", color: #fff) } }"#,
        ),
        (
            "unprojected_control_pseudo",
            "export component App() { row { when .checked { bg: #fff } } }",
        ),
        (
            "stale_change_prop_emit",
            "export component App(value: String) { event changed(String); text_input(value: value) { on change(next) => emit self::changed(value) } }",
        ),
        (
            "stacked_frame_control_children",
            r#"export component App() { listbox { text("One"); text("Two") } }"#,
        ),
        (
            "overlay_dismiss_deadlock",
            r#"export component App(open: Bool) { stack &host @portal_host(space: .surface, clip: .surface, modal: .surface) { box(open: open) @portal(to: &host) { text("Locked") } } }"#,
        ),
        (
            "incompatible_controller_topology",
            "export component Split() wraps headless::SplitPane { flow { box; box } }",
        ),
        (
            "misplaced_controller_config",
            "export component Charge() wraps headless::HoldButton { out hold_duration: Duration = 700ms\n row }",
        ),
        (
            "hot_list_dynamic_gradient",
            "export component App(active: Bool) { col { for item in [1,2] key item { row(bg: linear_gradient(0deg, [(active ? #fff : #000, 0%), (#fff, 100%)])) } } }",
        ),
        (
            "narrow_single_line_text",
            "export component App(title: String) { row(h: 40dp) { text(title) } }",
        ),
        (
            "clipped_fixed_dp_text_container",
            r#"export component App() { row(h: 32dp,overflow: .clip) { text("Hello") } }"#,
        ),
        (
            "unaligned_sized_container",
            r#"export component App() { button(h: 56dp) { text("Hello") } }"#,
        ),
        (
            "for_missing_stable_key",
            "export component App(items: List<String>) { for item, idx in items key idx { frame } }",
        ),
        (
            "unbounded_scroll_for_loop",
            "export component App(items: List<String>) { scroll_view(h: 80dp) { for item in items key item { frame } } }",
        ),
        (
            "truncate_with_inline_margin",
            r#"export component App() { col { text("label", truncate: true, margin_start: 4dp) } }"#,
        ),
        (
            "unbounded_scroll_viewport",
            "export component App() { col(h: .fit) { scroll_view { row } } }",
        ),
        (
            "shrinkable_scroll_child",
            r#"export component App() { scroll_view(axis: .y, h: 80dp) { col { text("Row") } } }"#,
        ),
        (
            "redundant_accessible_role",
            "export component App() { row(role: .button) { row(role: .button) } }",
        ),
        (
            "nested_scroll_missing_overscroll",
            "export component App() { scroll_view(h: 80dp) { scroll_view(h: 50dp) { row } } }",
        ),
        (
            "unemitted_component_event",
            "export component App() { event submit()\nrow() }",
        ),
        (
            "stretched_text_leaf",
            r#"export component App() { text("Hello", self_align_y: .stretch) }"#,
        ),
        (
            "exit_snapshot_long_duration",
            r#"keyframes fade { from { opacity: 0.0 } to { opacity: 1.0 } }
export component App() { frame @animation(frames: fade, duration: 601ms, phase: .exit, track: "fade") }"#,
        ),
        (
            "string_semantic_prop",
            "export component App(variant: String) { row }",
        ),
        (
            "large_px_layout_literal",
            "export component App() { row(w: 300px) }",
        ),
        (
            "small_coarse_touch_target",
            "export component App() { button(w: 30dp) }",
        ),
        (
            "deprecated_aria_hidden_prop",
            "export component App() { row(aria_hidden: true) }",
        ),
        (
            "aspect_ratio_overconstrained",
            "export component App() { row(w: 20dp, h: 20dp, aspect_ratio: 1.0) }",
        ),
        (
            "fixed_height_text_leaf",
            r#"export component App() { text("Hello", h: 18dp) }"#,
        ),
        (
            "live_region_label_masks_body",
            r#"export component App() { col(role: .status, a11y_label: "Updates") { text("a")
text("b") } }"#,
        ),
    ] {
        let mut fs = app(src);
        let manifest = if matches!(rule,"no_hardcoded_builtin_copy"|"conditional_builtin_copy"|"physical_edge_in_rtl_project") {
            fs.insert_text("host/locales/en.ftl","# No messages yet\n");
            "[package]\nname='host'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/main.fret'\n[i18n]\ncanonical='locales/en.ftl'\nlocales=[]\n"
        } else {APP};
        fs.insert_text("host/fret.toml", format!("{manifest}\n[lints]\n{rule}='deny'\n"));
        let legacy = compile_package(&fs, "host", None, &CompileOptions::default());
        let mut db = QueryDb::default();
        let result = db
            .load_package_graph(&fs, "host", None)
            .and_then(|p| db.lint_package(p.root));
        if !legacy.diagnostics.iter().any(|d| d.code == rule) || result.is_err() {
            differences.push((rule, legacy.diagnostics, Vec::new()));
            continue;
        }
        let report = result.unwrap();
        if report.diagnostics() != legacy.diagnostics {
            differences.push((rule, legacy.diagnostics, report.diagnostics().to_vec()));
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
}

#[test]
fn studio_editor() {
    parity(
        &consumer(
            "studio",
            "fret-ui-studio",
            r#"import { CodeEditorBody } from "@fret_ui/studio"
export component App() { CodeEditorBody() { text("Editor") } }"#,
        ),
        "host",
    );
}
#[test]
fn story_root() {
    parity(
        &consumer(
            "stories",
            "stories",
            r#"import { Story } from "@fret_ui/stories/game/transition_curtain.fret"
export component App() { Story() }"#,
        ),
        "host",
    );
}
#[test]
fn gallery_root() {
    parity(
        &consumer(
            "app",
            "fret-ui-app",
            r#"import { Gallery } from "@fret_ui/app/gallery"
export component App() { Gallery() }"#,
        ),
        "host",
    );
}

#[test]
fn local_event() {
    parity(
        &app(r#"export component App() { event press()
button() { on click => emit self::press() } }"#),
        "host",
    );
}
#[test]
fn scalar_calls() {
    parity(
        &app(
            r#"export component App(size: Length, n: Int, alpha: Number) { row(w: clamp(0dp, .fit, size * max(1,n) * 0.65), opacity: clamp(0.0,alpha,1.0)) }"#,
        ),
        "host",
    );
}
#[test]
fn skin_spread() {
    parity(
        &app(r#"skin Base { bg: #fff }
skin Panel { ...Base }
export component App() { row(skin: Panel) }"#),
        "host",
    );
}

#[test]
fn nominal_host_bus() {
    parity(
        &app(r#"struct Choice { label: String, value: Int }
extern readonly choices: List<Choice>? = "host.choices"
action choose(Choice) = "host.choose"
export component App() { row() }"#),
        "host",
    );
}
#[test]
fn action_payload() {
    parity(
        &app(r#"action choose(Int) = "host.choose"
export component App() { button() { on click => emit choose(7) } }"#),
        "host",
    );
}

#[test]
fn dynamic_function() {
    parity(
        &app(
            r#"fn backing(c: Color, active: Bool) -> Color { active ? c : with_alpha(c, 0.98) }
export component App(c: Color, active: Bool) { row(bg: backing(c, active)) }"#,
        ),
        "host",
    );
}
#[test]
fn border_edge() {
    parity(
        &app("export component App() { row(border: {width: 1px, color: #fff}) }"),
        "host",
    );
}

#[test]
fn text_metrics() {
    parity(
        &app(
            r#"export component App(){ text("Hello",font_weight: 600, text_align: .center, font_size: 16dp, line_height: 1.5x, overflow_wrap: .anywhere) }"#,
        ),
        "host",
    );
}

#[test]
fn skin_arguments() {
    parity(
        &app(
            r#"skin Base(active: Bool = false) { when active { opacity: 0.8 } }
skin Panel(active: Bool = false) { ...Base(active: active) }
export component App() { row(skin: Panel(active: true)) }"#,
        ),
        "host",
    );
}
#[test]
fn preference_guards() {
    parity(
        &app(
            "skin Panel { when .high_contrast { opacity: 1.0 } when .reduced_motion { opacity: 0.7 } }\nexport component App() { row(skin: Panel) }",
        ),
        "host",
    );
}

#[test]
fn forward_slot() {
    parity(
        &app(
            "component Panel() { row { slot body {} } }\nexport component App() { Panel() { fill body => slot body } }",
        ),
        "host",
    );
}
#[test]
fn forward_part() {
    parity(
        &app(
            "component Panel() { row as export part root: Skin<Paint> }\nexport component App() { Panel() { export part caption = root } }",
        ),
        "host",
    );
}

#[test]
fn match_payload() {
    parity(
        &app(r#"enum Tone { Primary, Accent, Custom(Color) }
fn ink(tone: Tone) -> Color { match tone { .Primary | .Accent => #fff, Tone::Custom(color) => color } }
export component App(tone: Tone = .Primary) { row(bg: ink(tone)) }"#),
        "host",
    );
}

#[test]
fn slot_payload() {
    parity(
        &app(
            r#"component Panel(active: Bool) { row { slot labels(item: active) } }
export component App() { Panel(active: true) { fill labels(item: visible) { row(visible: visible) } } }"#,
        ),
        "host",
    );
}

#[test]
fn handler_conditional() {
    parity(
        &app(r#"export component App(active: Bool) { event press()
button { on click => { if active { emit self::press() } } } }"#),
        "host",
    );
}
#[test]
fn forward_channel() {
    parity(
        &app(
            r#"export component App(inout value: String = "") { event change(String)
text_input(value <=>? value using .change) { on change(next) => emit self::change(next) } }"#,
        ),
        "host",
    );
}

#[test]
fn game_pause_menu() {
    parity(
        &consumer(
            "game",
            "fret-ui-game",
            r#"import { PauseMenuShell } from "@fret_ui/game"
export component App() { PauseMenuShell(title: "Paused") }"#,
        ),
        "host",
    );
}
#[test]
fn hud_dialog() {
    parity(
        &consumer(
            "hud_recipes",
            "recipes/hud",
            r#"import { TypewriterDialog } from "@fret_ui/hud_recipes"
export component App() { TypewriterDialog(speaker: "Pilot", line: "Ready") }"#,
        ),
        "host",
    );
}

#[test]
fn native_property_validation_parity() {
    for (label, src) in [
        (
            "wrapped_root_controller_prop",
            "export component Check(val: Bool = false) wraps headless::Checkbox { row(value: val, disabled: false) }",
        ),
        (
            "wrapped_root_unknown_prop",
            "export component BadRoot() wraps headless::Checkbox { row(bogus_prop: 1) }",
        ),
        (
            "wrapped_child_unknown_prop",
            "export component BadChild() wraps headless::Checkbox { row { col(bogus_prop: 1) } }",
        ),
        (
            "translate_aliases",
            "export component Shifted() { row(translate_x: 4dp, translate_y: 8dp) }",
        ),
        (
            "layout_container_src",
            r#"export component BadSrc() { row(src: "hero.png") }"#,
        ),
        (
            "menu_actual_value_port",
            "export component MenuHost() wraps headless::Menu { col(value: 0u64) }",
        ),
        (
            "native_actual_value_port",
            "export component RowValue() { row(value: 0u64) }",
        ),
        (
            "wrapped_spread_unknown_prop",
            "export component BadSpread(...root: Props<Layout, Paint>) wraps headless::Checkbox { row(bogus_prop: 1, ...root) }",
        ),
    ] {
        let fs = app(src);
        let legacy = compile_package(&fs, "host", None, &CompileOptions::default());
        let mut db = QueryDb::default();
        let p = db.load_package_graph(&fs, "host", None).unwrap();
        let report = db.lint_package(p.root).unwrap();
        assert_eq!(report.diagnostics(), legacy.diagnostics, "{label}");
    }
}
