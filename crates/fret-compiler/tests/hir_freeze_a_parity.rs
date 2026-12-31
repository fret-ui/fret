//! Freeze A v1 snapshots and parity between one-shot and persistent query sessions.
#![forbid(unsafe_code)]
#[path = "hir_freeze_a_parity/audit.rs"]
mod audit;
#[path = "hir_freeze_a_parity/frozen.rs"]
mod frozen;

use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, PackageFs, Severity, compile_package,
    compile_package_with_host_contracts,
    hir_lint::{ProofStatus, is_identity},
    query::{QueryDb, QueryError, QueryKind as Q},
};
use fret_loader::{MountProfile, SectionKind, verify_fretb_envelope};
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
    let one_shot = compile_package(fs, root, None, &CompileOptions::default());
    let expected = one_shot
        .fretb
        .unwrap_or_else(|| panic!("{:?}", one_shot.diagnostics));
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
    let one_shot = compile_package(&fs, "host", None, &CompileOptions::default());
    assert_eq!(one_shot.fretb.unwrap(), cold.as_ref());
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
fn p0_7_contrast_prover_never_false_proved() {
    for body in [
        "skin WhiteBg { bg: #eee } skin Panel { color: #fff; bg: #000; ...WhiteBg } export component App() { row(skin: Panel) }",
        "export component App() { text(\"Hi\", color: #fff, bg: #000) { when .hover { bg: #eee } } }",
        "export component App() { row(color: #fff, bg: #000, gradient: linear(0deg, #000, #fff)) }",
        "export component App() { row(color: #fff, bg: #000, bg_image: image(\"x\")) }",
        "export component App() { row(color: #fff, bg: #000, material: blur(4dp)) }",
        "tokens T { fg: Color = #fff; bg: Color = #000 } theme broken for T { bg = #eee } export component App() { text(\"Hi\", color: $T.fg, bg: $T.bg) }",
    ] {
        let mut db = QueryDb::default();
        let package = db.load_package_graph(&app(body), "host", None).unwrap();
        let report = db.lint_package(package.root).unwrap();
        assert!(
            report
                .proofs()
                .iter()
                .all(|proof| proof.status() != ProofStatus::Proved),
            "{body}: {report:?}"
        );
    }
}
#[test]
fn p2_8_duplicate_property_preserves_diagnostics() {
    let mut db = QueryDb::default();
    let package = db
        .load_package_graph(
            &app("export component App() { row(src: \"a\", src: \"b\") }"),
            "host",
            None,
        )
        .unwrap();
    let report = db.lint_package(package.root).unwrap();
    assert_eq!(
        report
            .diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.code == "E205")
            .count(),
        2,
        "{report:?}"
    );
}
#[test]
fn p1_8_hir_lint_full_parity() {
    let fs = app(
        "export component App() { row(direction: .ltr) { when .hover { when .pressed { unknown_property: 1 } } } }",
    );
    let mut db = QueryDb::default();
    let package = db.load_package_graph(&fs, "host", None).unwrap();
    let report = db.lint_package(package.root).unwrap();
    assert!(
        report
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "E205"),
        "{report:?}"
    );
    assert!(
        !report
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "physical_edge_in_rtl_project"),
        "{report:?}"
    );
    let nullable = app(
        "export component App(value: Bool?) { match value { true => { text(\"yes\") } false => { text(\"no\") } null => { text(\"unset\") } } }",
    );
    let mut db = QueryDb::default();
    let package = db.load_package_graph(&nullable, "host", None).unwrap();
    let report = db.lint_package(package.root).unwrap();
    assert!(
        !report
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "unreachable_match_arm"),
        "{report:?}"
    );
}
#[test]
fn zero_cst_leak_gate() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for removed in [
        "cache.rs",
        "cache",
        "linker.rs",
        "linker",
        "typecheck.rs",
        "typecheck",
        "emit/rom.rs",
        "emit/rom",
    ] {
        let path = src.join(removed);
        assert!(
            !path.try_exists().unwrap(),
            "removed compiler path {path:?}"
        );
    }
    let mut stack = vec![src.clone()];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(
                fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        for banned in [
            "typecheck::",
            "crate::typecheck",
            "skip_heavy_lints",
            "OnceLock",
            "CacheStats",
            "compile_package_with_cache",
            "compile_package_with_contracts_and_cache",
            "compile_package_with_host_contracts_and_cache",
            "crate::cache",
            "crate::linker",
            "CompiledPackageCache",
            "emit::rom",
            "emit::frozen_token_tag",
            "crate::emit::encode(",
        ] {
            assert!(!source.contains(banned), "{path:?} leaks {banned}");
        }
        let relative = path.strip_prefix(&src).unwrap();
        let semantic = [
            "hir",
            "sema",
            "query",
            "hir_emit",
            "hir_lint",
            "model",
            "lint_facts.rs",
            "public_interface",
            "public_interface.rs",
        ]
        .iter()
        .any(|scope| relative.starts_with(scope));
        if semantic {
            assert!(
                !source.contains("compile_package("),
                "{path:?} calls back into the package frontend"
            );
        } else if !relative.starts_with("emit") && relative != Path::new("emit.rs") {
            continue;
        }
        if path.starts_with(src.join("model")) {
            for banned in ["fret_syntax", "linker::", "LinkedProgram"] {
                assert!(!source.contains(banned), "{path:?} leaks {banned}");
            }
        }
        if path == src.join("query/frontend.rs") || path == src.join("hir/lower.rs") {
            continue;
        }
        for banned in [
            "SyntaxNode",
            "SyntaxKind",
            "SyntaxToken",
            "SyntaxElement",
            "Green",
            "fret_syntax::Parse",
            "fret_syntax::ast",
        ] {
            assert!(!source.contains(banned), "{path:?} leaks {banned}");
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
        let one_shot = compile_package(&Disk, &root, None, &CompileOptions::default());
        let p = db.load_package_graph(&Disk, &root, None).unwrap();
        let r = db.lint_package(p.root).unwrap();
        eprintln!(
            "{dir} one_shot {} hir {}",
            one_shot.diagnostics.len(),
            r.diagnostics().len()
        );
        assert_eq!(one_shot.diagnostics, r.diagnostics());
    }
}
#[test]
fn t19_scroll_viewport_padded_outside_lint() {
    const RULE: &str = "scroll_viewport_padded_outside";
    for (body, warning) in [
        ("col(overflow_y: .scroll, pad: 8dp) {}", true),
        ("row(overflow_x: .auto, pad_x: spacing) {}", true),
        ("grid(overflow: .scroll, pad_y: (8dp)) {}", true),
        ("col(overflow_y: .auto, pad_top: 8dp) {}", true),
        ("col(overflow_y: .auto, pad_bottom: 8dp) {}", true),
        ("col(overflow_y: .auto, pad_start: 8dp) {}", true),
        ("col(overflow_y: .auto, pad_end: 8dp) {}", true),
        ("col(overflow_y: .auto, pad_left: 8dp) {}", true),
        ("col(overflow_y: .auto, pad_right: 8dp) {}", true),
        ("scroll_view(h: 80dp, pad: 8dp) {}", true),
        ("col(overflow_y: .auto, pad: 0) {}", false),
        ("col(overflow: .scroll, pad: 0px, pad_start: 0%) {}", false),
        ("col(overflow_y: .scroll, pad: 8dp - 8dp) {}", false),
        ("col(overflow_y: .scroll, pad: dynamic) {}", false),
        ("col(overflow_y: .clip, pad: 8dp) {}", false),
        (
            "col(overflow: .scroll, overflow_x: .clip, overflow_y: .visible, pad: 8dp) {}",
            false,
        ),
        (
            "scroll_view(axis: .x, overflow_x: .clip, pad: 8dp) {}",
            false,
        ),
        ("col(pad: 8dp) {}", false),
        ("col(overflow_y: .auto) { col(pad: 8dp) {} }", false),
    ] {
        let mut fs = app(&format!(
            "const spacing: Length = 8dp\nexport component App(dynamic: Length = 0dp) {{ {body} }}"
        ));
        fs.insert_text(
            "host/fret.toml",
            format!("{APP}\n[lints]\nscroll_viewport_padded_outside = \"warn\"\n"),
        );
        let mut db = QueryDb::default();
        let pkg = db
            .load_package_graph(&fs, "host", None)
            .unwrap_or_else(|error| panic!("{body}: {error:?}"));
        let report = db.lint_package(pkg.root).unwrap();
        let findings: Vec<_> = report
            .diagnostics()
            .iter()
            .filter(|diag| diag.code == RULE)
            .collect();
        assert_eq!(findings.len(), usize::from(warning), "{body}: {report:?}");
        for diag in findings {
            assert_eq!(diag.severity, Severity::Warning);
            let source = fs.read_utf8("host/src/main.fret").unwrap();
            let (start, end) = diag.span.unwrap();
            assert!(
                source[start as usize..end as usize].starts_with("pad"),
                "{diag:?}"
            );
        }
    }

    let fs = app("export component App() { col(overflow_y: .scroll, pad: 8dp) {} }");
    let mut db = QueryDb::default();
    let pkg = db.load_package_graph(&fs, "host", None).unwrap();
    let report = db.lint_package(pkg.root).unwrap();
    assert!(report.diagnostics().iter().all(|diag| diag.code != RULE));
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
    let one_shot = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    assert!(one_shot.fretpak.is_some(), "{:?}", one_shot.diagnostics);
    let asset = fs.read_bytes("patch/assets/mark.svg").unwrap();
    assert!(
        one_shot
            .fretpak
            .as_ref()
            .unwrap()
            .windows(asset.len())
            .any(|w| w == asset)
    );
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    assert_eq!(
        one_shot.fretb.unwrap().as_slice(),
        db.emit_package_rom(p.root).unwrap().as_ref()
    );
    assert_eq!(
        one_shot.fretpak.unwrap().as_slice(),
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
    let one_shot = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let expected = one_shot
        .fretb
        .unwrap_or_else(|| panic!("{:?}", one_shot.diagnostics));
    let archive = one_shot.fretpak.unwrap();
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
    let one_shot = compile_package(&fs, "host", None, &CompileOptions::default());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let report = db.lint_package(p.root).unwrap();
    assert_eq!(report.diagnostics(), one_shot.diagnostics);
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
    let one_shot = compile_package(&fs, "patch", None, &opts);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    let rom = db.emit_package_rom(p.root).unwrap();
    assert_eq!(one_shot.fretb.unwrap(), rom.as_ref());
    assert_eq!(
        one_shot.fretpak.unwrap(),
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
        ("E205", "String?", "text(value, w: 100dp, truncate: true)"),
        (
            "E210",
            "Int",
            r#"text(f"{value:.2}", w: 100dp, truncate: true)"#,
        ),
    ] {
        let fs = app(&format!("export component App(value: {ty}) {{ {text} }}"));
        let one_shot = compile_package(&fs, "host", None, &CompileOptions::default());
        let mut db = QueryDb::default();
        let p = db.load_package_graph(&fs, "host", None).unwrap();
        let report = db.lint_package(p.root).unwrap();
        assert!(one_shot.diagnostics.iter().any(|d| d.code == code));
        assert_eq!(report.diagnostics(), one_shot.diagnostics, "{ty}");
    }
}

#[test]
fn security_lints() {
    for (rule, src) in [
        (
            "redundant_coalesce_or_opt_chain",
            r#"export component App(value: String) { text(value ?? "fallback") }"#,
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
            let one_shot = compile_package(&fs, "host", None, &CompileOptions::default());
            let mut db = QueryDb::default();
            let p = db.load_package_graph(&fs, "host", None).unwrap();
            let report = db.lint_package(p.root).unwrap();
            assert_eq!(
                one_shot.diagnostics.iter().any(|d| d.code == rule),
                level != "allow"
            );
            assert_eq!(report.diagnostics(), one_shot.diagnostics, "{rule} {level}");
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
        let one_shot = compile_package(&fs, "host", None, &CompileOptions::default());
        let mut db = QueryDb::default();
        let result = db
            .load_package_graph(&fs, "host", None)
            .and_then(|p| db.lint_package(p.root));
        if !one_shot.diagnostics.iter().any(|d| d.code == rule) || result.is_err() {
            differences.push((rule, one_shot.diagnostics, Vec::new()));
            continue;
        }
        let report = result.unwrap();
        if report.diagnostics() != one_shot.diagnostics {
            differences.push((rule, one_shot.diagnostics, report.diagnostics().to_vec()));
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
            r#"export component App(inout value: String = state("")) { event change(String)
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
        let one_shot = compile_package(&fs, "host", None, &CompileOptions::default());
        let mut db = QueryDb::default();
        let p = db.load_package_graph(&fs, "host", None).unwrap();
        let report = db.lint_package(p.root).unwrap();
        assert_eq!(report.diagnostics(), one_shot.diagnostics, "{label}");
    }
}

// ---------------------------------------------------------------------------
// Plan 91 Wave 3A Pass 1 Audit Counterexample Parity & Early-Cutoff Tests
// ---------------------------------------------------------------------------

fn tiny_png() -> Vec<u8> {
    // Valid 8x8 PNG signature + IHDR header accepted by `asset_size`.
    let mut bytes = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&8u32.to_be_bytes());
    bytes.extend_from_slice(&8u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

fn mod_pair(host_manifest_extra: &str, host_src: &str, mod_src: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("host/fret.toml", format!("{APP}{host_manifest_extra}"));
    fs.insert_text("host/src/main.fret", format!("@fret(1)\n{host_src}\n"));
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
[dependencies]
host={path='../host'}
",
    );
    fs.insert_text("patch/src/main.fret", format!("@fret(1)\n{mod_src}\n"));
    fs
}

fn mod_parity_with(fs: &dyn PackageFs, root: &str, profile: MountProfile) {
    let one_shot = compile_package(
        fs,
        root,
        None,
        &CompileOptions::default()
            .with_mount_profile(profile)
            .with_pack_mod(true),
    );
    let expected_fretb = one_shot
        .fretb
        .unwrap_or_else(|| panic!("one_shot fretb failed: {:?}", one_shot.diagnostics));
    let expected_pak = one_shot
        .fretpak
        .unwrap_or_else(|| panic!("one_shot fretpak failed: {:?}", one_shot.diagnostics));
    let mut db = QueryDb::new(32768);
    db.set_mount_profile(profile);
    let p = db.load_package_graph(fs, root, None).unwrap();
    let actual_fretb = db.emit_package_rom(p.root).unwrap();
    let actual_pak = db.emit_project_archive(p.root).unwrap();
    assert_eq!(expected_fretb.as_slice(), actual_fretb.as_ref());
    assert_eq!(expected_pak.as_slice(), actual_pak.as_ref());
}

#[test]
fn p0_1_lut_enum_variant_colliding_with_pseudo_states() {
    let fs = app(r#"enum Status { Idle, Active, Disabled }
skin Badge(status: Status = .Idle, orient: Orientation = .horizontal) {
    when status == .Active { bg: #00f }
    when status == .Disabled && orient == .vertical { bg: #888 }
}
export component App() { row(skin: Badge(status: .Active, orient: .vertical)) }"#);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let lut = db.theme_skin_lut(p.root).unwrap();
    let table = lut.states.values().next().unwrap();
    assert_eq!(
        table.pseudo_mask, 0,
        "enum variant must not set pseudo_mask"
    );
    assert_eq!(table.entries.len(), 6, "3 Status x 2 Orientation variants");
    // Ensure .Active and .Disabled guards actually activate in the LUT (not folded to false).
    assert!(
        table.rows.iter().any(|row| row.contains(&(0, false))),
        "guard 0 (status == .Active) must activate"
    );
    assert!(
        table.rows.iter().any(|row| row.contains(&(1, false))),
        "guard 1 (status == .Disabled && orient == .vertical) must activate"
    );
    parity(&fs, "host");
}

#[test]
fn p0_2_lut_override_part_guard_alignment() {
    let fs = app(r#"skin Base {
    part thumb {
        bg: #111
        when .hover { bg: #222 }
    }
}
skin Derived {
    ...Base
    part thumb {
        when .hover { bg: #fff }
        when .pressed { bg: #0f0 }
    }
}
component Track() { row(skin: Derived) as export part thumb: Skin<Paint> }
export component App() {
    Track() {
        override part thumb {
            when .hover { bg: #abc }
            when .pressed { bg: #def }
        }
    }
}"#);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let lut = db.theme_skin_lut(p.root).unwrap();
    assert_eq!(lut.states.len(), 2);
    assert!(
        lut.states.values().any(|t| t.guards.len() == 2),
        "Derived skin part thumb must contribute 2 LUT guards"
    );
    parity(&fs, "host");
}

#[test]
fn p0_3_emit_package_rom_fail_closed_error_gating() {
    // (a) E205 unknown built-in property.
    let unknown_prop = app("export component App() { row(bogus_prop: 1) }");
    let one_shot = compile_package(&unknown_prop, "host", None, &CompileOptions::default());
    assert!(one_shot.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&unknown_prop, "host", None).unwrap();
    assert!(matches!(
        db.emit_package_rom(p.root),
        Err(QueryError::PackageLoad(ref ds)) if ds.iter().any(|d| d.code == "E205")
    ));

    // (b) Denied lint (`no_raw_color = 'deny'`).
    let mut denied_lint = MemoryPackageFs::new();
    denied_lint.insert_text(
        "host/fret.toml",
        format!("{APP}\n[lints]\nno_raw_color = 'deny'\n"),
    );
    denied_lint.insert_text(
        "host/src/main.fret",
        "@fret(1)\nexport component App() { row(bg: #ff0000) }\n",
    );
    let one_shot = compile_package(&denied_lint, "host", None, &CompileOptions::default());
    assert!(one_shot.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&denied_lint, "host", None).unwrap();
    assert!(matches!(
        db.emit_package_rom(p.root),
        Err(QueryError::PackageLoad(ref ds)) if ds.iter().any(|d| d.code == "no_raw_color")
    ));

    // (c) Error inside a reachable dependency library.
    let mut dep_err = MemoryPackageFs::new();
    dep_err.insert_text(
        "dep/fret.toml",
        "[package]\nname='dep'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/lib.fret'\n",
    );
    dep_err.insert_text(
        "dep/src/lib.fret",
        "@fret(1)\nexport component Helper() { let bad: Int = \"wrong\"\nrow() }\n",
    );
    dep_err.insert_text(
        "host/fret.toml",
        format!("{APP}\n[dependencies]\ndep={{path='../dep'}}\n"),
    );
    dep_err.insert_text(
        "host/src/main.fret",
        "@fret(1)\nimport { Helper } from \"dep\"\nexport component App() { Helper() }\n",
    );
    let one_shot = compile_package(&dep_err, "host", None, &CompileOptions::default());
    assert!(one_shot.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&dep_err, "host", None).unwrap();
    assert!(matches!(
        db.emit_package_rom(p.root),
        Err(QueryError::PackageLoad(_))
    ));
}

#[test]
fn p0_4_mod_security_bounds_encode_mod_imported_tokens_and_tracks() {
    let host_exports = "[exports]\n'.' = 'src/main.fret'\n";
    let host_src = r#"export enum HostMode { Compact, Cozy }
export struct UnusedHostOnly { a: Int, b: String }
export tokens HostTokens {
    accent: Color = #2266ff
    mode: HostMode = .Compact
}
export component App() {
    row() as export part panel: Skin<Composite, Paint, Motion>
}"#;

    // (a) Valid Mod with imported scalar & discrete-enum tokens, Mod theme override,
    // box_shadow list, backdrop_blur, and 2 motion tracks (`<= 4`).
    let valid = mod_pair(
        host_exports,
        host_src,
        r#"import { HostTokens } from "host"
export theme remix for HostTokens { accent = #ff3388 }
keyframes pulse {
    from { opacity: 0.6 }
    to { opacity: 1.0 }
}
@mod override App {
    part panel {
        bg: $HostTokens.mode == .Cozy ? $HostTokens.accent : #112233
        backdrop_blur: 8dp
        box_shadow: [
            { blur: 4dp, offset_x: 0dp, offset_y: 2dp, color: #00000044 },
            { blur: 6dp, offset_x: 0dp, offset_y: 4dp, color: #00000022 },
        ]
        @transition(prop: .opacity, duration: 120ms)
        @animation(frames: pulse, track: "pulse", duration: 400ms)
    }
}"#,
    );
    mod_parity_with(&valid, "patch", MountProfile::default());

    // (b) Mod exceeding blur bound (> 64dp) fails closed (`E613`) in both one-shot and incremental compilation.
    let too_blurry = mod_pair(
        host_exports,
        host_src,
        r#"@mod override App {
    part panel { backdrop_blur: 80dp }
}"#,
    );
    let one_shot = compile_package(&too_blurry, "patch", None, &CompileOptions::default());
    assert!(one_shot.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&too_blurry, "patch", None).unwrap();
    assert!(db.emit_package_rom(p.root).is_err());

    // (c) Mod exceeding peak > 4 concurrent tracks fails closed (`E613`) in both one-shot and incremental compilation.
    let too_many_tracks = mod_pair(
        host_exports,
        host_src,
        r#"@mod override App {
    part panel {
        @transition(prop: .opacity, duration: 100ms)
        @transition(prop: .bg, duration: 100ms)
        @transition(prop: .color, duration: 100ms)
        @transition(prop: .border_color, duration: 100ms)
        @transition(prop: .radius, duration: 100ms)
    }
}"#,
    );
    let one_shot = compile_package(&too_many_tracks, "patch", None, &CompileOptions::default());
    assert!(one_shot.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db
        .load_package_graph(&too_many_tracks, "patch", None)
        .unwrap();
    assert!(db.emit_package_rom(p.root).is_err());
}

#[test]
fn p0_5_tokens_theme_asset_cursor_font_hdr_and_text_style_fields() {
    let font_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../registries/fret-ui-app/fonts/InterVariable.ttf");
    let font_bytes = fs::read(&font_path).expect("read InterVariable.ttf");

    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "host/fret.toml",
        format!(
            "{APP}
[assets]
include = ['assets/a.svg', 'assets/b.svg', 'assets/a.png', 'assets/b.png']
[assets.cursors.hand]
file = 'assets/c1.png'
hotspot = [0, 0]
[assets.cursors.grab]
file = 'assets/c2.png'
hotspot = [1, 1]
[fonts.families]
'Inter Variable' = {{ files = ['fonts/InterVariable.ttf'], fallback = ['sans-serif'] }}
[i18n]
canonical = 'locales/en.ftl'
locales = ['fr']
"
        ),
    );
    fs.insert_text("host/assets/a.svg", r#"<svg width="8" height="8"/>"#);
    fs.insert_text("host/assets/b.svg", r#"<svg width="16" height="16"/>"#);
    let mut png_b = tiny_png();
    png_b[19] = 16; // distinct digest from tiny_png()
    let mut cur_a = tiny_png();
    cur_a[23] = 12;
    let mut cur_b = tiny_png();
    cur_b[23] = 14;
    fs.insert_bytes("host/assets/a.png", tiny_png());
    fs.insert_bytes("host/assets/b.png", png_b);
    fs.insert_bytes("host/assets/c1.png", cur_a);
    fs.insert_bytes("host/assets/c2.png", cur_b);
    fs.insert_bytes("host/fonts/InterVariable.ttf", font_bytes);
    fs.insert_text("host/locales/en.ftl", "hello = Hello\n");
    fs.insert_text("host/locales/fr.ftl", "hello = Bonjour\n");
    fs.insert_text(
        "host/src/main.fret",
        r#"@fret(1)
export tokens Design {
    icon: AssetRef<Icon> = "assets/a.svg"
    img: AssetRef<Image> = "assets/a.png"
    cur: AssetRef<Cursor> = "assets/c1.png"
    fnt: AssetRef<Font> = "fonts/InterVariable.ttf"
    style: TextStyle = {
        font_family: "Inter Variable",
        font_size: 14dp,
        font_weight: 500,
        line_height: 1.4x,
        font_style: .italic,
        font_numeric: .tabular,
        letter_spacing: 0.5dp,
        lang: "en",
        overflow_wrap: .anywhere,
    }
}
export theme alt for Design {
    icon = "assets/b.svg"
    img = "assets/b.png"
    cur = "assets/c2.png"
    fnt = "fonts/InterVariable.ttf"
    style = {
        font_family: "Inter Variable",
        font_size: 16dp,
        font_weight: 700,
        line_height: 1.5x,
        font_style: .normal,
        font_numeric: .proportional,
        letter_spacing: 1dp,
        lang: "fr",
        overflow_wrap: .normal,
    }
}
export component App() {
    col {
        text(t("hello"), text_style: $Design.style)
        image(src: $Design.img)
        icon($Design.icon)
    }
}
"#,
    );
    parity(&fs, "host");

    // Mod HDR token rejection under default MountProfile, acceptance when allowed.
    let mod_hdr = mod_pair(
        "",
        "export component App() { row() as export part panel: Skin<Paint> }",
        r#"tokens ModPalette { glow: Color = linear_rgba(2.0, 0.2, 0.2, 1.0) }
@mod override App { part panel { bg: $ModPalette.glow } }"#,
    );
    let one_shot_deny = compile_package(&mod_hdr, "patch", None, &CompileOptions::default());
    assert!(one_shot_deny.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&mod_hdr, "patch", None).unwrap();
    assert!(db.emit_package_rom(p.root).is_err());

    let mut hdr_profile = MountProfile::default();
    hdr_profile.allow_mod_hdr_headroom = true;
    mod_parity_with(&mod_hdr, "patch", hdr_profile);
}

#[test]
fn p0_6_bg_image_font_size_calc_inline_text_style_hdr_and_materials() {
    // (a) BgImageTemplateDesc + (b) font_size calc + (c) inline text_style + (d) uses_hdr + (e) materials.
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[assets]\ninclude = ['assets/tile.png']\n"),
    );
    fs.insert_bytes("host/assets/tile.png", tiny_png());
    fs.insert_text(
        "host/src/main.fret",
        r#"@fret(1)
export component App(base: Length = 12dp) {
    col(
        bg_image: {
            src: "assets/tile.png",
            fit: .cover,
            repeat: .none,
            sampling: .linear,
            slice: { top: 4px, bottom: 4px, start: 4px, end: 4px },
            tint: #ffffff,
        },
        bg: linear_rgba(2.0, 0.5, 0.5, 1.0),
    ) @material("glow", params: { intensity: 0.5, radius: 4dp }) {
        row() @material("plain") {}
        text("Folded", font_size: 10dp + 2dp)
        text("Calc", font_size: 10dp + 2px)
        text("Dynamic", font_size: base + 2dp)
        text(
            "Inline",
            text_style: {
                font_size: 16dp,
                font_weight: 600,
                font_style: .italic,
                font_numeric: .tabular,
                letter_spacing: 1dp,
                overflow_wrap: .anywhere,
            },
        )
    }
}
"#,
    );
    parity(&fs, "host");

    // Also verify `$env.hdr_headroom` sets the HDR container flag matching the v1 format.
    let hdr_env =
        app("export component App() { row(opacity: $env.hdr_headroom > 1.0 ? 1.0 : 0.8) }");
    parity(&hdr_env, "host");
}

#[test]
fn p1_1_g06_real_early_cutoff_trivia_and_private_dep_body() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "dep/fret.toml",
        "[package]
name='dep'
version='1.0.0'
role='library'
[exports]
'.'='src/lib.fret'
'./unused'='src/unused.fret'
",
    );
    let dep_lib = "@fret(1)
skin PrivateSkin { opacity: 0.5 }
component PrivateHelper() { row(skin: PrivateSkin, opacity: 0.5) }
export skin PublicSkin { when .hover { opacity: 0.9 } }
export component PublicCard() { row(skin: PublicSkin) }
";
    let dep_unused = "@fret(1)
export component UnusedCard() { row(opacity: 0.3) }
";
    fs.insert_text("dep/src/lib.fret", dep_lib);
    fs.insert_text("dep/src/unused.fret", dep_unused);
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[dependencies]\ndep={{path='../dep'}}\n[lints]\nno_raw_color='warn'\n"),
    );
    let host_src = "@fret(1)
import { PublicCard } from \"dep\"
export component App() {
    col(bg: #123456) { PublicCard() }
}
";
    fs.insert_text("host/src/main.fret", host_src);

    let mut db = QueryDb::new(32768);
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let host_file = p.files_by_path["host/src/main.fret"];
    let dep_lib_file = p.files_by_path["dep/src/lib.fret"];
    let dep_unused_file = p.files_by_path["dep/src/unused.fret"];

    let lut0 = db.theme_skin_lut(p.root).unwrap();
    let lint0 = db.lint_package(p.root).unwrap();
    let rom0 = db.emit_package_rom(p.root).unwrap();
    let span0 = lint0
        .diagnostics()
        .iter()
        .find_map(|d| d.span)
        .expect("expected raw color warning span");

    // 1) Trivia edit in root file: ThemeSkinLut, LintPackage, AND EmitPackageRom MUST all cut off (0 recomputes),
    //    while LintPackage reprojects diagnostic spans to the shifted byte offset!
    let trivia = "/* leading trivia comment */\n";
    db.reset_stats();
    db.set_source(host_file, format!("{trivia}{host_src}").into());
    let lut1 = db.theme_skin_lut(p.root).unwrap();
    let lint1 = db.lint_package(p.root).unwrap();
    let rom1 = db.emit_package_rom(p.root).unwrap();
    assert_eq!(db.stats(Q::ThemeSkinLut).recomputes, 0);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 0);
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 0);
    assert!(Arc::ptr_eq(&lut0, &lut1));
    assert!(Arc::ptr_eq(&rom0, &rom1));
    let span1 = lint1
        .diagnostics()
        .iter()
        .find_map(|d| d.span)
        .expect("reprojected warning span");
    assert_eq!(span1.0, span0.0 + trivia.len() as u32);
    assert_eq!(span1.1, span0.1 + trivia.len() as u32);

    // 2) Private body edit inside imported dependency file preserving public InterfaceHash / PublicCard contract:
    //    ThemeSkinLut, LintPackage, AND EmitPackageRom MUST all cut off (recomputes == 0)!
    db.reset_stats();
    db.set_source(
        dep_lib_file,
        dep_lib.replace("opacity: 0.5", "opacity: 0.25").into(),
    );
    let lut2 = db.theme_skin_lut(p.root).unwrap();
    let lint2 = db.lint_package(p.root).unwrap();
    let rom2 = db.emit_package_rom(p.root).unwrap();
    assert_eq!(db.stats(Q::ThemeSkinLut).recomputes, 0);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 0);
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 0);
    assert!(Arc::ptr_eq(&lut0, &lut2));
    assert!(Arc::ptr_eq(&rom0, &rom2));
    assert_eq!(lint1.diagnostics(), lint2.diagnostics());

    // 3) Edit inside unimported dependency file: recomputes == 0 across all three.
    db.reset_stats();
    db.set_source(dep_unused_file, dep_unused.replace("0.3", "0.7").into());
    let _ = db.theme_skin_lut(p.root).unwrap();
    let _ = db.lint_package(p.root).unwrap();
    let rom3 = db.emit_package_rom(p.root).unwrap();
    assert_eq!(db.stats(Q::ThemeSkinLut).recomputes, 0);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 0);
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 0);
    assert!(Arc::ptr_eq(&rom0, &rom3));

    // Cache eviction reproduces byte-identical ROM.
    db.evict_derived_caches();
    assert_eq!(rom0, db.emit_package_rom(p.root).unwrap());
}

#[test]
fn p1_2_set_file_path_invalidation() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[lints]\nno_raw_color='warn'\n"),
    );
    let src = "@fret(1)
export component Toggle(inout checked: Bool = state(false)) wraps headless::Checkbox {
    row(bg: #112233, value <=>? checked) @wire(headless::Checkbox::Trigger)
}
";
    fs.insert_text("host/src/main.fret", src);

    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let file = p.files_by_path["host/src/main.fret"];

    let _lib0 = db.compiled_library(p.root).unwrap();
    let lint0 = db.lint_package(p.root).unwrap();
    let rom0 = db.emit_package_rom(p.root).unwrap();
    assert!(
        lint0
            .diagnostics()
            .iter()
            .all(|d| d.path == "host/src/main.fret")
    );

    db.reset_stats();
    db.set_file_path(file, "host/src/renamed.fret");
    let _lib1 = db.compiled_library(p.root).unwrap();
    let lint1 = db.lint_package(p.root).unwrap();
    let rom1 = db.emit_package_rom(p.root).unwrap();
    assert_eq!(
        db.stats(Q::CompiledLibrary).recomputes,
        1,
        "set_file_path must invalidate CompiledLibrary"
    );
    assert_eq!(
        db.stats(Q::LintPackage).recomputes,
        1,
        "set_file_path must invalidate LintPackage"
    );
    assert_eq!(
        db.stats(Q::EmitPackageRom).recomputes,
        1,
        "set_file_path must invalidate EmitPackageRom"
    );
    assert!(
        lint1
            .diagnostics()
            .iter()
            .any(|d| d.path == "host/src/renamed.fret")
    );

    // Must match a clean compile whose entry path is `src/renamed.fret`.
    let mut renamed_fs = MemoryPackageFs::new();
    renamed_fs.insert_text(
        "host/fret.toml",
        "[package]\nname='host'\nversion='1.0.0'\nrole='app'\nentry='src/renamed.fret'\n[lints]\nno_raw_color='warn'\n",
    );
    renamed_fs.insert_text("host/src/renamed.fret", src);
    let one_shot = compile_package(&renamed_fs, "host", None, &CompileOptions::default());
    assert_eq!(one_shot.fretb.unwrap().as_slice(), rom1.as_ref());

    // Also verify sema diagnostics inside CompiledLibrary carry the renamed path.
    db.set_source(
        file,
        "@fret(1)\nexport component Toggle() { let bad: Int = \"x\"\nrow() }\n".into(),
    );
    let lib_err = db.compiled_library(p.root).unwrap();
    assert!(
        lib_err
            .diagnostics
            .iter()
            .any(|d| d.path == "host/src/renamed.fret"),
        "CompiledLibrary diagnostics must reflect updated set_file_path: {:?}",
        lib_err.diagnostics
    );
    let _ = rom0;
}

#[test]
fn p1_3_lut_prelude_enum_alias_coalesce_let_path_match_call() {
    let fs = app(r#"enum Mode { Light, Dark }
type ModeAlias = Mode
fn is_vertical(o: Orientation) -> Bool { o == .vertical }
skin Rich(
    orient: Orientation = .horizontal,
    mode: ModeAlias = .Light,
    override_mode: Mode? = null,
) {
    let eff = override_mode ?? mode
    let dark = match eff { Mode::Dark => true, .Light => false }
    when (override_mode ?? .Light) == .Dark && .high_contrast { opacity: 0.95 }
    when dark && is_vertical(orient) { bg: #222 }
}
export component App() {
    row(skin: Rich(orient: .vertical, mode: .Dark))
}"#);
    parity(&fs, "host");

    // Non-unit payload enum as skin parameter must be rejected in LUT specialization.
    let bad = app(r#"enum Payload { A(Int), B }
skin Bad(p: Payload = .B) { when p == .B { opacity: 0.5 } }
export component App() { row(skin: Bad) }"#);
    let one_shot = compile_package(&bad, "host", None, &CompileOptions::default());
    assert!(one_shot.fretb.is_none());
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&bad, "host", None).unwrap();
    assert!(db.theme_skin_lut(p.root).is_err());
}

#[test]
fn p1_4_native_event_binders_and_module_state_set_write_intent() {
    let fs = app(r#"state global_count: Int = 0
state global_name: String = "init"
export component App() {
    state checked: Bool = false
    state level: Number = 0.5
    state tab: String = "a"
    col {
        text_input(value <=>? global_name using .change)
        checkbox(value: checked) {
            on change(next) => {
                set checked = next
                set global_count = global_count + 1
            }
            row @wire(headless::Checkbox::Trigger)
        }
        slider(value: level, min: 0.0, max: 1.0) {
            on change(v) => set level = v
            row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb)
        }
        switch(value: checked) {
            on change(v) => set checked = v
            row @wire(headless::Switch::Trigger)
        }
        tabs(value: tab) {
            on change(next_tab) => set tab = next_tab
            row @wire(headless::Tabs::Tab)
        }
        text(f"{global_count}:{global_name}")
    }
}"#);
    parity(&fs, "host");
}

#[test]
fn scalar_math_signatures_and_lazy_branches() {
    let fs = app(
        r#"export component App(x: Number = sqrt(9), y: Number = hypot(3, 4.0), r: Ratio = ratio(0.5)) {
    let magnitude: Number = hypot(x, r)
    let root: Number = sqrt(r)
    let angle: Angle = atan2(y, magnitude)
    let safe = 1 < 2 ? root : sqrt(-1.0)
    let skip = false && sqrt(-1.0) > 0.0
    row(opacity: skip ? 0.0 : safe + sin(angle) + cos(x))
}"#,
    );
    parity(&fs, "host");
    parity(
        &app(r#"fn sqrt(x: Bool) -> Number = x ? 1.0 : 0.0
export component App(n: Number = sqrt(true)) { row(opacity: sqrt(false) + n) }"#),
        "host",
    );
}

#[test]
fn scalar_math_proofs_use_clamped_ratios_and_ignore_theme_defaults() {
    parity(
        &app("export component App() { row(opacity: sqrt(ratio(-0.5))) }"),
        "host",
    );
    parity(
        &app("export component App() { row(opacity: sqrt(1.0 - ratio(1.5))) }"),
        "host",
    );
    let tokens = r#"tokens Theme { val: Number = -1.0 }
tokens Flags { active: Bool = false }
fn read_val() -> Number = $Theme.val
fn is_active() -> Bool = $Flags.active"#;
    for (binding, value) in [
        ("", "read_val()"),
        ("computed n: Number { $Theme.val }", "n"),
        ("computed n: Number { let x = read_val(); x }", "n"),
    ] {
        parity(
            &app(&format!(
                "{tokens}\nexport component App() {{ {binding}\n row(opacity: sqrt({value})) }}"
            )),
            "host",
        );
    }
    for (binding, condition) in [
        ("", "is_active()"),
        ("computed flag: Bool { $Flags.active }", "flag"),
        ("computed flag: Bool { let x = is_active(); x }", "flag"),
    ] {
        let source = format!(
            "{tokens}\nexport component App() {{ {binding}\n row(opacity: {condition} ? sqrt(-1.0) : 0.0) }}"
        );
        assert_negative_root(&source);
    }
}

fn assert_negative_root(source: &str) {
    let output = compile_package(&app(source), "host", None, &CompileOptions::default());
    assert!(
        output.fretb.is_none()
            && output
                .diagnostics
                .iter()
                .any(|d| d.code == "E205" && d.message.contains("non-negative")),
        "{source}: {:?}",
        output.diagnostics
    );
}

#[test]
fn scalar_math_guard_names_resolve_before_match_bindings() {
    for (binding, expression) in [
        (
            "let flag = true",
            "flag ? 0.0 : match v { flag => sqrt(-1.0) }",
        ),
        (
            "let flag: Number? = 0.0",
            "flag ?? match v { flag => sqrt(-1.0) }",
        ),
        (
            "let flag = false",
            "flag && (match v { flag => sqrt(-1.0) > 0.0 })",
        ),
        (
            "let flag = true",
            "flag || (match v { flag => sqrt(-1.0) > 0.0 })",
        ),
    ] {
        let source =
            format!("export component App(v: Bool) {{ {binding}; let y = {expression}; row() }}");
        parity(&app(&source), "host");
    }
    assert_negative_root(
        "export component App(v: Bool) { let flag = false; let y = flag ? 0.0 : match v { flag => sqrt(-1.0) }; row() }",
    );
}

#[test]
fn non_callable_declarations_do_not_shadow_math_calls() {
    assert_negative_root(
        "const hypot: Number = 1.0\nexport component App() { row(opacity: sqrt(-hypot(3, 4))) }",
    );
}

#[test]
fn scalar_math_rejects_invalid_operands_at_the_source() {
    for call in [
        "sqrt()",
        "sqrt(1, 2)",
        "sqrt(x: 1)",
        "hypot(1)",
        "hypot(1, 2, 3)",
        "hypot(x: 1, y: 2)",
        "sqrt(1px)",
        "sqrt(1rad)",
        "sqrt(1ms)",
        "sqrt(true)",
        "sqrt(size)",
        "sqrt(key)",
        "sqrt(maybe)",
        "hypot(1, maybe)",
        "hypot(1rad, 1)",
        "hypot(1, 1dp)",
        r#"hypot("a", 1)"#,
        "sin(1dp)",
        "cos(1, 2)",
        "atan2(1, 1rad)",
        "sqrt(-1.0)",
        "sqrt(2 - 3)",
        "sqrt(-hypot(3, 4))",
    ] {
        let body = format!(
            "export component App(size: Size, key: u64, maybe: Number?) {{ let invalid = {call}\n row() }}"
        );
        let output = compile_package(&app(&body), "host", None, &CompileOptions::default());
        assert!(output.fretb.is_none(), "{call}");
        let start = "@fret(1)\n".len() + body.find(call).unwrap();
        assert!(
            output.diagnostics.iter().any(|d| d.code == "E205"
                && d.span.is_some_and(|(a, b)| {
                    start <= a as usize && a < b && b as usize <= start + call.len()
                })
                && (call != "sqrt(-1.0)" || d.message.contains("non-negative"))),
            "{call}: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn p1_5_all_twelve_missing_builtins() {
    let fs = app(
        r#"export component App(t: Number = 0.5, x: Number = 0.25, y: Number = 0.75) {
    let a = sin(atan2(y, x)) + cos(1rad)
    let b = lerp(0.0, 10.0, t)
    let c = inverse_lerp(0.0, 10.0, b)
    let d = remap(c, 0.0, 1.0, 0.2, 0.8)
    col(
        bg: srgba(0.2, 0.4, 0.6, 1.0),
        border_color: oklch(0.65, 0.12, 240deg),
        opacity: d + a * 0.0,
    ) {
        grid(cols: [repeat(.auto_fill, 120dp)], rows: [repeat(.auto_fit, 80dp)]) {
            frame(bg: linear_rgba(0.1, 0.2, 0.3, 1.0)) {}
        }
    }
}"#,
    );
    parity(&fs, "host");
}

#[test]
fn p1_6_max_depth_nested_mutual_unused_generic_pure_alias_and_out_port() {
    // (a) Nested `@max_depth` self-recursion using `rem` inside a child container.
    let nested_rec = app(
        r#"component Tree(level: Int = 0) @max_depth(3, remaining as rem) {
    col(opacity: rem == 0 ? 0.5 : 1.0) {
        text(f"d={level},r={rem}")
        if rem > 0 {
            Tree(level: level + 1)
        }
    }
}
export component App() { Tree() }"#,
    );
    parity(&nested_rec, "host");

    // (b) Mutual recursion SCC (`Even` <-> `Odd`) with `@max_depth`.
    let mutual_rec = app(r#"component Even() @max_depth(4, remaining as rem) {
    col {
        text(f"E{rem}")
        if rem > 0 { Odd() }
    }
}
component Odd() @max_depth(4, remaining as rem) {
    col {
        text(f"O{rem}")
        if rem > 0 { Even() }
    }
}
export component App() { Even() }"#);
    parity(&mutual_rec, "host");

    // (c) Uninstantiated exported generic component + PureAlias + user component `out` port read.
    let combined = app(r#"let pad_size = 8dp
export component UnusedBox<T>(v: T) { row() }
component Meter(label: String) {
    out summary: String = label
    text(label)
}
export component App() {
    col(pad: pad_size) {
        Meter &m(label: "ready")
        text(&m.summary)
    }
}"#);
    parity(&combined, "host");
}

#[test]
fn p1_7_dep_glob_assets_pruning_and_virtual_adapter() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "dep/fret.toml",
        "[package]
name='dep'
version='1.0.0'
role='library'
[exports]
'.'='src/lib.fret'
[assets]
include = ['assets/*.png']
",
    );
    let mut unused_png = tiny_png();
    unused_png[19] = 32;
    fs.insert_bytes("dep/assets/used.png", tiny_png());
    fs.insert_bytes("dep/assets/unused.png", unused_png);
    fs.insert_text(
        "dep/src/lib.fret",
        r#"@fret(1)
export component DepImg() { image(src: "assets/used.png") }
"#,
    );
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[dependencies]\ndep={{path='../dep'}}\n"),
    );
    fs.insert_text(
        "host/src/main.fret",
        r#"@fret(1)
import { DepImg } from "dep"
extern feed: VirtualAdapter<String>
export component App() {
    col {
        DepImg()
        scroll_view(h: 80dp) {
            for item in @virtual(feed, extent: 24dp) {
                text(item)
            }
        }
    }
}
"#,
    );
    parity(&fs, "host");
}

#[test]
fn p2_2a_query_db_host_compile_inputs() {
    let fs = mod_pair(
        "",
        "export component App() { row() }",
        "@mod override App { }",
    );
    let catalog = fret_compiler::catalog::ControlCatalog::from_json("[]").unwrap();
    let options = CompileOptions::default().with_pack_mod(false);
    let mut db = QueryDb::default();
    let project = db
        .load_package_graph_with_options(
            &fs,
            "patch",
            None,
            &options,
            Some(catalog),
            &["custom::widget", "custom::widget"],
        )
        .unwrap();
    assert!(!db.pack_mod());
    assert!(project.load_diagnostics.is_empty());
    let revision = db.revision();
    db.set_host_tags(vec!["custom::widget".into()]);
    assert_eq!(
        db.revision(),
        revision,
        "identical tags must not invalidate"
    );
    db.set_pack_mod(true);
    assert!(db.revision() > revision);
}

#[test]
fn p2_2_query_db_mount_profile_input() {
    let fs = mod_pair(
        "",
        "export component App() { row() as export part panel: Skin<Composite, Paint> }",
        "@mod override App { part panel { backdrop_blur: 32dp } }",
    );
    let mut db = QueryDb::default();
    let mut strict = MountProfile::default();
    strict.max_mod_blur_radius_dp = 16.0;
    db.set_mount_profile(strict);
    let p = db.load_package_graph(&fs, "patch", None).unwrap();
    // Fails under strict profile (16dp limit).
    assert!(db.emit_package_rom(p.root).is_err());

    let mut custom = MountProfile::default();
    custom.max_mod_blur_radius_dp = 48.0;
    db.set_mount_profile(custom);
    let rom = db.emit_package_rom(p.root).unwrap();
    let pak = db.emit_project_archive(p.root).unwrap();
    let one_shot = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default()
            .with_mount_profile(custom)
            .with_pack_mod(true),
    );
    assert_eq!(one_shot.fretb.unwrap().as_slice(), rom.as_ref());
    assert_eq!(one_shot.fretpak.unwrap().as_slice(), pak.as_ref());

    // Setting an identical profile must not invalidate memoized emission.
    db.reset_stats();
    db.set_mount_profile(custom);
    assert!(Arc::ptr_eq(&rom, &db.emit_package_rom(p.root).unwrap()));
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 0);
}

#[test]
fn p2_3_signed_int_motion_and_max_lines_casts() {
    let fs = app(
        r#"keyframes fade { from { opacity: 0.4 } to { opacity: 1.0 } }
export component App() {
    col {
        text("Clipped", max_lines: 3)
        row(opacity: 0.5) @animation(frames: fade, track: "fade", duration: 120ms, iterations: 2)
    }
}"#,
    );
    parity(&fs, "host");
}

#[test]
fn p2_4_mod_multipart_override_and_exports_target() {
    // (a) Target component exposed via `spec.exports` (not `entry`) matches the one-shot build byte-for-byte.
    let mut exp_fs = MemoryPackageFs::new();
    exp_fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[exports]\n'./card' = 'src/card.fret'\n"),
    );
    exp_fs.insert_text(
        "host/src/main.fret",
        "@fret(1)\nexport component App() { row() }\n",
    );
    exp_fs.insert_text(
        "host/src/card.fret",
        "@fret(1)\nexport component Card() { row() as export part surface: Skin<Paint> }\n",
    );
    exp_fs.insert_text(
        "patch/fret.toml",
        "[package]\nname='patch'\nversion='1.0.0'\nrole='mod'\nentry='src/main.fret'\n[mod]\ntarget='host'\ntarget_version='>=1.0, <2.0'\n[dependencies]\nhost={path='../host'}\n",
    );
    exp_fs.insert_text(
        "patch/src/main.fret",
        "@fret(1)\n@mod override Card { part surface { opacity: 0.85 } }\n",
    );
    mod_parity_with(&exp_fs, "patch", MountProfile::default());

    // (b) Multi-part `@mod override` assigns distinct `owner_id`s across parts and verifies cleanly.
    let multi = mod_pair(
        "",
        r#"export component App() {
    col {
        row() as export part header: Skin<Paint>
        row() as export part footer: Skin<Paint>
    }
}"#,
        r#"@mod override App {
    part header { opacity: 0.9 }
    part footer { opacity: 0.7 }
}"#,
    );
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&multi, "patch", None).unwrap();
    let rom = db.emit_package_rom(p.root).unwrap();
    let (_, sections) = verify_fretb_envelope(
        rom.as_ref(),
        None,
        &MountProfile::default(),
        fret_compiler::blake3_128_domain,
        |_, _| false,
    )
    .expect("multi-part Mod override bundle must verify cleanly");
    let mod_sec = sections
        .iter()
        .flatten()
        .find(|s| s.kind == SectionKind::ModOverrides)
        .expect("ModOverrides section");
    let bytes =
        &rom[mod_sec.byte_offset as usize..(mod_sec.byte_offset + mod_sec.byte_len) as usize];
    let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    assert_eq!(count, 2);
    // First override header starts at byte 16: name_hash(8) + part_hash(8) + caps(1) + peak(1) + owner_id(2).
    let owner0 = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
    // Verify second override exists with a distinct owner_id by checking FlatExprDag owner_ids!
    let dag_sec = sections
        .iter()
        .flatten()
        .find(|s| s.kind == SectionKind::FlatExprDag)
        .expect("FlatExprDag section");
    let dag_bytes =
        &rom[dag_sec.byte_offset as usize..(dag_sec.byte_offset + dag_sec.byte_len) as usize];
    let dag_count = u32::from_le_bytes(dag_bytes[0..4].try_into().unwrap());
    assert_eq!(dag_count, 2);
    // Dag directory entry (16 bytes each, starting at offset 16):
    // op_offset(4), op_len(2), ty(2), taint(1), owner_kind(1), owner_id(2), const_base(4).
    let dag0_owner = u16::from_le_bytes(dag_bytes[26..28].try_into().unwrap());
    let dag1_owner = u16::from_le_bytes(dag_bytes[42..44].try_into().unwrap());
    assert_eq!(owner0, dag0_owner);
    assert_ne!(
        dag0_owner, dag1_owner,
        "multi-part @mod override parts must receive distinct owner_ids"
    );
}

#[test]
fn p2_5_malformed_input_fails_closed_without_panicking() {
    for src in [
        "export component App() { row(bg: ) }",
        "export component App() { UnknownComp(a: 1) }",
        "skin Broken(x: UndefinedEnum = .A) { when x == .A { bg: #fff } }\nexport component App() { row(skin: Broken) }",
    ] {
        let fs = app(src);
        let mut db = QueryDb::default();
        if let Ok(p) = db.load_package_graph(&fs, "host", None) {
            assert!(db.emit_package_rom(p.root).is_err());
        }
    }
}

#[test]
fn p2_6_unused_dep_skin_does_not_burn_lut_budget() {
    let params = (0..6)
        .map(|i| format!("p{i}: Bool = false"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "dep/fret.toml",
        "[package]\nname='dep'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/lib.fret'\n",
    );
    fs.insert_text(
        "dep/src/lib.fret",
        format!(
            "@fret(1)
export skin HugeUnused({params}) {{
    when .hover && .pressed && .invalid && .rtl {{ opacity: 0.5 }}
}}
export skin SmallUsed {{ when .hover {{ opacity: 0.8 }} }}
"
        ),
    );
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[dependencies]\ndep={{path='../dep'}}\n"),
    );
    fs.insert_text(
        "host/src/main.fret",
        "@fret(1)\nimport { SmallUsed } from \"dep\"\nexport component App() { row(skin: SmallUsed) }\n",
    );
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let lut = db.theme_skin_lut(p.root).unwrap();
    assert_eq!(
        lut.states.len(),
        1,
        "only reachable SmallUsed should be specialized, not HugeUnused"
    );
    assert!(db.emit_package_rom(p.root).is_ok());
}

#[test]
fn p2_7_const_referencing_themed_token_no_stale_cache() {
    let fs = app(r#"export tokens Palette { base: Color = #112233 }
export theme dark for Palette { base = #000000 }
const panel_bg: Color = $Palette.base
skin Card { bg: panel_bg }
export component App() { row(skin: Card) }"#);
    let mut db = QueryDb::default();
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let lut = db.theme_skin_lut(p.root).unwrap();
    assert_eq!(lut.styles.len(), 2);
    let mut values = lut.styles.values().map(|s| s[0].value().cloned());
    let base = values.next().unwrap();
    let dark = values.next().unwrap();
    assert!(base.is_some());
    assert!(dark.is_some());
    assert_ne!(
        base, dark,
        "const_cache must not pin baseline token value under theme overlay"
    );
    parity(&fs, "host");
}

fn assert_compile_output_parity(label: &str, one_shot: &CompileOutput, actual: &CompileOutput) {
    assert_eq!(
        actual.diagnostics, one_shot.diagnostics,
        "{label}: diagnostics"
    );
    assert_eq!(actual.fretb, one_shot.fretb, "{label}: fretb");
    assert_eq!(actual.fretpak, one_shot.fretpak, "{label}: fretpak");
    assert_eq!(
        actual.abi_snapshot, one_shot.abi_snapshot,
        "{label}: abi_snapshot"
    );
    assert_eq!(
        actual.library_api_snapshot, one_shot.library_api_snapshot,
        "{label}: library API"
    );
    if let (Some(a), Some(l)) = (&actual.library_api_snapshot, &one_shot.library_api_snapshot) {
        assert_eq!(
            fret_compiler::diff_library_api(l, a, &actual.lints, "fret.toml"),
            Vec::new(),
            "{label}: diff_library_api(one_shot -> actual) must be empty"
        );
        assert_eq!(
            fret_compiler::diff_library_api(a, l, &actual.lints, "fret.toml"),
            Vec::new(),
            "{label}: diff_library_api(actual -> one_shot) must be empty"
        );
    }
    assert_eq!(
        actual.public_interface.is_some(),
        one_shot.public_interface.is_some(),
        "{label}: public_interface presence"
    );
    if let (Some(a), Some(l)) = (&actual.public_interface, &one_shot.public_interface) {
        assert_eq!(
            a.host_bus_namespaces(),
            l.host_bus_namespaces(),
            "{label}: public_interface.host_bus_namespaces"
        );
        assert_eq!(a.types(), l.types(), "{label}: public_interface.types");
        assert_eq!(
            a.nominal_types(),
            l.nominal_types(),
            "{label}: public_interface.nominal_types"
        );
        let a_mounts: std::collections::BTreeMap<_, _> = a.mounts().collect();
        let l_mounts: std::collections::BTreeMap<_, _> = l.mounts().collect();
        assert_eq!(a_mounts, l_mounts, "{label}: public_interface.mounts");
        let a_facades: std::collections::BTreeMap<_, _> =
            a.facade_entries().map(|(p, n, i)| ((p, n), i)).collect();
        let l_facades: std::collections::BTreeMap<_, _> =
            l.facade_entries().map(|(p, n, i)| ((p, n), i)).collect();
        assert_eq!(
            a_facades, l_facades,
            "{label}: public_interface.facade_entries"
        );
        let a_roots: std::collections::BTreeMap<_, _> =
            a.forwarded_roots().map(|(p, s, r)| ((p, s), r)).collect();
        let l_roots: std::collections::BTreeMap<_, _> =
            l.forwarded_roots().map(|(p, s, r)| ((p, s), r)).collect();
        assert_eq!(
            a_roots, l_roots,
            "{label}: public_interface.forwarded_roots"
        );
    }
    assert_eq!(
        actual.component_contracts, one_shot.component_contracts,
        "{label}: component_contracts"
    );
    assert_eq!(
        actual.source_links, one_shot.source_links,
        "{label}: source_links"
    );
    assert_eq!(
        actual.asset_paths, one_shot.asset_paths,
        "{label}: asset_paths"
    );
    assert_eq!(
        actual.material_shaders, one_shot.material_shaders,
        "{label}: material_shaders"
    );
    assert_eq!(actual.lints, one_shot.lints, "{label}: lints");
    assert_eq!(
        actual.host_types, one_shot.host_types,
        "{label}: host_types"
    );
    assert_eq!(
        actual.node_sources, one_shot.node_sources,
        "{label}: node_sources"
    );
    assert_eq!(
        actual.global_sources, one_shot.global_sources,
        "{label}: global_sources"
    );
    assert_eq!(
        actual.projected_sources, one_shot.projected_sources,
        "{label}: projected_sources"
    );
    assert_eq!(
        actual.emit_sources, one_shot.emit_sources,
        "{label}: emit_sources"
    );
    assert_eq!(
        actual.row_templates, one_shot.row_templates,
        "{label}: row_templates"
    );
    assert_eq!(
        actual.internal_row_entries, one_shot.internal_row_entries,
        "{label}: internal_row_entries"
    );
    assert_eq!(
        actual.usage.used_dependencies, one_shot.usage.used_dependencies,
        "{label}: usage.used_dependencies"
    );
    assert_eq!(
        actual.usage.used_font_families, one_shot.usage.used_font_families,
        "{label}: usage.used_font_families"
    );
    assert_eq!(
        actual.usage.used_asset_globs, one_shot.usage.used_asset_globs,
        "{label}: usage.used_asset_globs"
    );
    assert_eq!(
        actual.usage.used_i18n_keys, one_shot.usage.used_i18n_keys,
        "{label}: usage.used_i18n_keys"
    );
    assert_eq!(
        actual.usage.declared_i18n_keys, one_shot.usage.declared_i18n_keys,
        "{label}: usage.declared_i18n_keys"
    );
    assert_eq!(
        actual.icon_assets, one_shot.icon_assets,
        "{label}: icon_assets"
    );
}

#[test]
fn w3b_2a_rich_app_full_compile_output_parity() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "widgets/fret.toml",
        "[package]\nname='widgets'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n",
    );
    fs.insert_text(
        "widgets/src/index.fret",
        r#"@fret(1)
export struct RowData {
    id: Int
    label: String
}
export component InternalRow(item: RowData) {
    row(w: 120dp) { text(item.label) }
}
"#,
    );
    fs.insert_text(
        "host/fret.toml",
        r#"[package]
name = 'host'
version = '1.2.3'
role = 'app'
entry = 'src/main.fret'
[dependencies]
widgets = { path = '../widgets' }
[assets]
include = ['assets/*.svg']
[i18n]
canonical = 'locales/en.ftl'
locales = ['fr']
"#,
    );
    fs.insert_text("host/assets/mark.svg", r#"<svg width="16" height="16"/>"#);
    fs.insert_text("host/locales/en.ftl", "hello = Hello\n");
    fs.insert_text("host/locales/fr.ftl", "hello = Bonjour\n");
    fs.insert_text(
        "host/src/main.fret",
        r#"@fret(1)
import { RowData, InternalRow } from "widgets"

export enum Mode { Idle, Active(Int) }
export struct GlowParams {
    intensity: Number = 0.5
    tint: Color
}

export(package) bus AppBus {
    extern readonly rows: VirtualAdapter<RowData>
    action pick(id: Int, mode: Mode)
}

export tokens Palette {
    accent: Color = #1188ff
    body: TextStyle = { font_size: 14dp }
}

state counter: Int = 0
computed doubled: Int = counter * 2

component Preview(row_template: String) {
    frame {}
}

export component App(show_extra: Bool = false) {
    let glow: GlowParams = { intensity: 0.75, tint: #ff8800 }
    col &panel(bg: $Palette.accent) as export part root: Skin<Paint> @material("glow", params: glow) {
        icon("mark", w: 16dp, h: 16dp)
        text(t("hello"))
        button &trigger() {
            on click => {
                emit AppBus::pick(id: doubled, mode: .Active(counter))
            }
            text("Go")
        }
        host_slot(key: "primary")
        if show_extra {
            host_slot(key: "optional")
        }
        Preview(row_template: "InternalRow")
        scroll_view(h: 120dp) {
            for item in @virtual(AppBus::rows, extent: 24dp) {
                InternalRow(item: item)
            }
        }
    }
}
"#,
    );

    let opts = CompileOptions::default();
    let one_shot = compile_package_with_host_contracts(&fs, "host", None, &opts, None, &[]);
    assert!(one_shot.fretb.is_some(), "{:?}", one_shot.diagnostics);
    assert!(!one_shot.host_types.nominal.is_empty());
    assert!(!one_shot.host_types.actions.is_empty());
    assert!(!one_shot.node_sources.is_empty());
    assert!(!one_shot.global_sources.is_empty());
    assert!(!one_shot.projected_sources.is_empty());
    assert!(!one_shot.emit_sources.is_empty());
    assert!(!one_shot.row_templates.is_empty());
    assert!(!one_shot.internal_row_entries.is_empty());
    assert!(!one_shot.material_shaders.is_empty());
    assert!(!one_shot.icon_assets.is_empty());

    let mut db = QueryDb::new(32768);
    let actual = db.compile_package_output(&fs, "host", None, &opts, None, &[], true);
    assert_compile_output_parity("rich_app", &one_shot, &actual);

    // Verify persistent QueryDb early-cutoff on trivia edits while re-projecting shifted spans.
    let project = db
        .load_package_graph_with_options(&fs, "host", None, &opts, None, &[])
        .unwrap();
    let warm = db.compile_loaded_project_output(&project, &opts, true);
    assert_compile_output_parity("rich_app_loaded", &one_shot, &warm);
    let main_file = project.files_by_path["host/src/main.fret"];
    let shifted = format!(
        "// leading comment line 1\n{}",
        fs.read_utf8("host/src/main.fret").unwrap()
    );
    fs.insert_text("host/src/main.fret", &shifted);
    let one_shot_shifted = compile_package_with_host_contracts(&fs, "host", None, &opts, None, &[]);
    db.reset_stats();
    db.set_source(main_file, shifted.into());
    let actual_shifted = db.compile_loaded_project_output(&project, &opts, true);
    assert_eq!(
        db.stats(Q::EmitPackageRom).recomputes,
        0,
        "trivia edit must cut off Q::EmitPackageRom while re-projecting shifted spans"
    );
    assert_compile_output_parity("rich_app_shifted", &one_shot_shifted, &actual_shifted);
}

#[test]
fn w3b_2a_library_full_compile_output_parity() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "core_types/fret.toml",
        "[package]\nname='core_types'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n",
    );
    fs.insert_text(
        "core_types/src/index.fret",
        r#"@fret(1)
export struct Tag {
    key: String
    weight: Int = 1
}
export type TagList = List<Tag>
"#,
    );
    fs.insert_text(
        "ui_lib/fret.toml",
        r#"[package]
name = 'ui_lib'
version = '1.0.0'
role = 'library'
[dependencies]
core_types = { path = '../core_types' }
[exports]
'.' = 'src/index.fret'
'./sub' = 'src/sub.fret'
[assets]
include = ['assets/*.svg']
"#,
    );
    fs.insert_text("ui_lib/assets/star.svg", r#"<svg width="12" height="12"/>"#);
    fs.insert_text(
        "ui_lib/src/sub.fret",
        r#"@fret(1)
export enum Tone { Neutral, Accent(Int) }
export skin Pill(active: Bool = false) {
    when active { opacity: 0.9 }
}
export fn double(x: Int = 2) -> Int = x * 2
"#,
    );
    fs.insert_text(
        "ui_lib/src/index.fret",
        r#"@fret(1)
import { Tag, TagList } from "core_types"
export import "./sub.fret" as sub

export tokens LibTokens {
    bg: Color = #223344
}
export theme dark for LibTokens {
    bg = #111111
}
export context active_tag: Tag? = null
export const default_gap: NonPercentLength = 8dp

export component Badge() {
    icon("star", w: 12dp, h: 12dp)
}

export component Card<T>(
    ...root: Props<Layout, Paint>,
    items: List<T>,
    tags: TagList = [],
    inout open: Bool = state(false),
) {
    out count: Int = 0
    event selected(index: Int)
    col(...root, bg: $LibTokens.bg) as export part header: Skin<Paint> @material("card_fx", params: { strength: 0.5 }) {
        slot header(title: "Title")
    }
}
"#,
    );

    let opts = CompileOptions::default();
    let one_shot = compile_package_with_host_contracts(&fs, "ui_lib", None, &opts, None, &[]);
    assert!(
        one_shot.library_api_snapshot.is_some(),
        "{:?}",
        one_shot.diagnostics
    );
    let mut db = QueryDb::new(32768);
    let actual = db.compile_package_output(&fs, "ui_lib", None, &opts, None, &[], true);
    assert_compile_output_parity("library", &one_shot, &actual);
}

#[test]
fn w3b_2a_mod_full_compile_output_parity_and_near_quota() {
    let mut fs = app(
        "export component Card() {\n    frame as export part surface: Skin<Paint, Composite> {}\n}",
    );
    fs.insert_text(
        "patch/fret.toml",
        r#"[package]
name = 'patch'
version = '1.0.0'
role = 'mod'
entry = 'src/main.fret'
[mod]
target = 'host'
target_version = '>=1.0, <2.0'
[dependencies]
host = { path = '../host' }
[assets]
include = ['assets/*.svg']
[lints]
mod_quota_near_default_profile = 'warn'
"#,
    );
    fs.insert_text("patch/assets/badge.svg", r#"<svg width="8" height="8"/>"#);
    fs.insert_text(
        "patch/src/main.fret",
        r#"@fret(1)
skin Gloss {
    opacity: 0.9
}
@mod override Card {
    part surface {
        bg: #112233
        backdrop_blur: 56dp
    }
}
"#,
    );

    for pack_mod in [true, false] {
        let opts = CompileOptions::default().with_pack_mod(pack_mod);
        let one_shot = compile_package_with_host_contracts(&fs, "patch", None, &opts, None, &[]);
        assert!(one_shot.fretb.is_some(), "{:?}", one_shot.diagnostics);
        assert_eq!(one_shot.fretpak.is_some(), pack_mod);
        assert!(
            one_shot
                .diagnostics
                .iter()
                .any(|d| d.code == "mod_quota_near_default_profile"),
            "expected >80% default blur radius warning: {:?}",
            one_shot.diagnostics
        );
        let mut db = QueryDb::new(32768);
        let actual = db.compile_package_output(&fs, "patch", None, &opts, None, &[], true);
        assert_compile_output_parity(&format!("mod_pack_{pack_mod}"), &one_shot, &actual);
    }
}

#[test]
fn w3b_2a_official_registries_full_compile_output_parity() {
    let opts = CompileOptions::default();
    let mut db = QueryDb::new(65536);
    for dir in [
        "fret-ui-icons",
        "fret-ui-app",
        "fret-ui-studio",
        "fret-ui-game",
        "recipes/hud",
        "stories",
    ] {
        let root = format!("registries/{dir}");
        let one_shot = compile_package_with_host_contracts(&Disk, &root, None, &opts, None, &[]);
        let actual = db.compile_package_output(&Disk, &root, None, &opts, None, &[], true);
        assert_compile_output_parity(&format!("registry_{dir}"), &one_shot, &actual);
    }
}

#[test]
fn shared_query_firewall_recovers_after_secondary_owner_errors() {
    let mut fs = app("import { Title } from \"widgets\"\nexport component App() { Title() }");
    fs.insert_text(
        "host/fret.toml",
        format!("{APP}\n[dependencies]\nwidgets={{path='../widgets'}}\n"),
    );
    fs.insert_text("widgets/fret.toml", "[package]\nname='widgets'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n");
    let file = "widgets/src/index.fret";
    let good = "@fret(1)\nexport component Title() { row }\n";
    fs.insert_text(file, good);
    let mut db = QueryDb::new(32768);
    let p = db.load_package_graph(&fs, "host", None).unwrap();
    let id = p.files_by_path[file];
    let cold = db.emit_package_rom(p.root).unwrap();
    for bad in [
        "fn unused() -> Length { true }",
        "component Unused() { row(gap: false) }",
        "skin Broken { gap: true }",
        "component Broken() { row as export part surface: Skin<Paint> { when .hover { color: true } } }",
    ] {
        let broken = format!("{good}{bad}\n");
        fs.insert_text(file, broken.clone());
        db.set_source(id, broken.into());
        let out = compile_package(&fs, "host", None, &CompileOptions::default());
        assert!(
            out.fretb.is_none() && out.diagnostics.iter().any(|d| d.code == "E205"),
            "{bad}: {:?}",
            out.diagnostics
        );
        let err = db.emit_package_rom(p.root).unwrap_err();
        assert!(
            matches!(&err, QueryError::PackageLoad(ds) if ds.iter().any(|d| d.code=="E205")),
            "{bad}: {err:?}"
        );
        fs.insert_text(file, good);
        db.set_source(id, good.into());
        assert_eq!(db.emit_package_rom(p.root).unwrap(), cold);
        assert_eq!(
            compile_package(&fs, "host", None, &CompileOptions::default())
                .fretb
                .unwrap(),
            cold.as_ref()
        );
    }
}

#[test]
fn hud_scale_has_numeric_layout_domain_on_containers_and_leaves() {
    for (expr, valid) in [
        ("1.5", true),
        ("$view.hud_scale", true),
        ("true", false),
        ("10dp", false),
    ] {
        let source = format!(
            "export component Main() {{ col(hud_scale: {expr}) {{ frame(hud_scale: {expr}) }} }}"
        );
        let output = compile_package(&app(&source), "host", None, &Default::default());
        assert_eq!(
            output.fretb.is_some(),
            valid,
            "{expr}: {:?}",
            output.diagnostics
        );
        if !valid {
            assert!(
                output.diagnostics.iter().any(|d| d.code == "E205"),
                "{:?}",
                output.diagnostics
            );
        }
    }
}

#[test]
fn hud_scale_requires_a_node_and_data_only_guards() {
    for body in [
        "skin Zoom { hud_scale: 2.0 } export component App() { col(skin: Zoom) }",
        "component Child() { col as export part face: Skin<Layout> } export component App() { Child() { override part face { hud_scale: 2.0 } } }",
        "export component App() { col { when .hover { hud_scale: 2.0 } } }",
        "export component App() { col { when .hover { opacity: 0.5 } else { hud_scale: 2.0 } } }",
        "export component App() { col(w: 100px) @container(axis: .inline) { col { when container.w > 20px { hud_scale: 2.0 } } } }",
    ] {
        let result = compile_package(&app(body), "host", None, &CompileOptions::default());
        assert!(
            result.fretb.is_none()
                && result
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "E205" && d.message.contains("hud_scale")),
            "{body}: {:?}",
            result.diagnostics
        );
    }
    let mut fs = app("export component App() { col as export part face: Skin<Layout> }");
    fs.insert_text("patch/fret.toml", "[package]\nname='patch'\nversion='1.0.0'\nrole='mod'\nentry='src/main.fret'\n[mod]\ntarget='host'\ntarget_version='>=1.0, <2.0'\n");
    for body in [
        "skin Zoom { hud_scale: 2.0 }",
        "@mod override App { part face { hud_scale: 2.0 } }",
    ] {
        fs.insert_text("patch/src/main.fret", format!("@fret(1)\n{body}"));
        let result = compile_package(&fs, "patch", None, &CompileOptions::default());
        assert!(
            result.fretb.is_none()
                && result
                    .diagnostics
                    .iter()
                    .any(|d| d.message.contains("hud_scale")),
            "{body}: {:?}",
            result.diagnostics
        );
    }
}
