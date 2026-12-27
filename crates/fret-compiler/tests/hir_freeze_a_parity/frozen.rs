use fret_loader::{SectionKind, blake3_128, blake3_128_domain, verify_fretb_envelope};

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package_with_host_tags};

use super::{Q, QueryDb, assert_compile_output_parity};
use fret_loader::LoadError;
use std::sync::Arc;

const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;

#[test]
fn global_sources_distinguish_packages_with_the_same_module_path() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[dependencies]\nalpha = { path = '../deps/one' }\nbeta = { path = '../deps/two' }\n",
    );
    fs.insert_text(
        "app/main.fret",
        r#"@fret(1)
import "alpha" as a
import "beta" as b
export component Main() { row { a::Panel(); b::Panel() } }
"#,
    );
    for (directory, package) in [("one", "alpha"), ("two", "beta")] {
        fs.insert_text(
            format!("deps/{directory}/fret.toml"),
            format!("[package]\nname = '{package}'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/main.fret'\n"),
        );
        fs.insert_text(
            format!("deps/{directory}/src/main.fret"),
            format!("@fret(1)\nstate title: String = {package:?}\nexport component Panel() {{ text(title) }}\n"),
        );
    }
    let output = QueryDb::new(4096).compile_package_output(
        &fs,
        "app",
        None,
        &CompileOptions::default(),
        None,
        &[],
        false,
    );
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let mut sources: Vec<_> = output.global_sources.values().map(String::as_str).collect();
    sources.sort_unstable();
    assert_eq!(
        sources,
        [
            "alpha\0deps/one/src/main.fret",
            "beta\0deps/two/src/main.fret"
        ]
    );
    let standalone = |package: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            format!("[package]\nname = '{package}'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n"),
        );
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nstate count: Int = 0\nexport component Main() { text(f\"{count}\") }\n",
        );
        QueryDb::new(4096)
            .compile_package_output(
                &fs,
                "app",
                None,
                &CompileOptions::default(),
                None,
                &[],
                false,
            )
            .global_sources
            .into_values()
            .collect::<Vec<_>>()
    };
    assert_eq!(standalone("alpha"), ["alpha\0app/src/main.fret"]);
    assert_eq!(standalone("beta"), ["beta\0app/src/main.fret"]);
}

fn template_hashes(source: &str, host_tags: &[&str]) -> Result<([u8; 16], [u8; 16]), LoadError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'snapshot'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text("main.fret", source);
    let options = CompileOptions::default();
    let output = compile_package_with_host_tags(&fs, "", None, &options, host_tags);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let bytes = output.fretb.ok_or(INVALID)?;
    let (header, sections) = verify_fretb_envelope(
        &bytes,
        None,
        &options.mount_profile,
        blake3_128_domain,
        |_, _| false,
    )?;
    let rom = sections
        .iter()
        .flatten()
        .find(|entry| entry.kind == SectionKind::TemplateRom)
        .and_then(|entry| entry.slice(&bytes))
        .ok_or(INVALID)?;
    Ok((blake3_128(rom), header.presentation_hash))
}

#[test]
fn keyed_loop_preserves_v1_template_bytes_and_presentation_hash() -> Result<(), LoadError> {
    let (rom, presentation) = template_hashes(
        r#"@fret(1)
export struct Item { id: RowKey, label: String }
export component Screen(items: List<Item>) {
    column {
        for item in items key item.id {
            text(item.label, selectable: false)
        }
    }
}
"#,
        &["column"],
    )?;
    // The frozen fixture uses an explicitly supplied host tag and keeps its loop source identity.
    assert_eq!(
        rom,
        [
            0x0d, 0x16, 0xe5, 0x7b, 0x35, 0xe4, 0xb0, 0xcc, 0x6d, 0xeb, 0xa6, 0xf4, 0x53, 0xec,
            0x10, 0x5b
        ]
    );
    assert_eq!(
        presentation,
        [
            0xa1, 0xe4, 0xc4, 0xa5, 0x88, 0x49, 0xbc, 0x90, 0xb6, 0xde, 0x3c, 0xa8, 0x0c, 0xd6,
            0x7d, 0x3b
        ]
    );
    Ok(())
}

#[test]
fn choreo_condition_preserves_v1_template_bytes_and_presentation_hash() -> Result<(), LoadError> {
    let (rom, presentation) = template_hashes(
        r#"@fret(1)
extern readonly ready: Bool = "ready"
extern readonly paused: Bool = "paused"
keyframes reveal { from { opacity: 0 } to { opacity: 1 } }
export component Screen() {
    choreography flow(ready && !paused) {
        from false -> true {
            &panel { play reveal duration: 160ms curve: .linear }
        }
    }
    frame &panel(w: 100px, h: 40px)
}
"#,
        &[],
    )?;
    // Captured from the v1 compiler before tightening ROM verification.
    assert_eq!(
        rom,
        [
            0x73, 0x35, 0xae, 0x4b, 0xe8, 0xeb, 0xcd, 0x5b, 0x63, 0x7e, 0x2a, 0xc8, 0x75, 0x61,
            0xec, 0xb2,
        ]
    );
    assert_eq!(
        presentation,
        [
            0xac, 0x0a, 0x06, 0xc8, 0xc1, 0x25, 0xbd, 0xf3, 0x04, 0xf9, 0xc2, 0x36, 0x7a, 0x18,
            0x40, 0x63,
        ]
    );
    Ok(())
}

#[test]
fn retained_dependency_skin_matches_local_mod_property_bounds() {
    let mut db = QueryDb::new(4096);
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "host/fret.toml",
        "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("host/src/main.fret", "@fret(1)\nexport component Main() { row as export part surface: Skin<Transform, Paint> }\n");
    fs.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n[dependencies]\nstyles = { path = '../styles' }\n");
    fs.insert_text("styles/fret.toml", "[package]\nname = 'styles'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/main.fret'\n");
    for (property, valid, invalid) in [
        ("scale", "1.25", "2.0"),
        ("rotate", "10deg", "20deg"),
        (
            "outline",
            "{ width: 2dp, color: #fff }",
            "{ width: 9dp, color: #fff }",
        ),
    ] {
        for (value, fails) in [(valid, false), (invalid, true)] {
            for dependency in [false, true] {
                let skin = format!("skin Accent {{ {property}: {value} }}");
                fs.insert_text("styles/src/main.fret", format!("@fret(1)\nexport {skin}\n"));
                let declaration = if dependency {
                    "export { Accent } from \"styles\"".to_owned()
                } else {
                    format!("export {skin}")
                };
                fs.insert_text("patch/src/main.fret", format!("@fret(1)\n{declaration}\n@mod override Main {{ part surface {{ opacity: 0.5 }} }}\n"));
                let output = db.compile_package_output(
                    &fs,
                    "patch",
                    None,
                    &CompileOptions::default(),
                    None,
                    &[],
                    false,
                );
                assert_eq!(
                    output.fretb.is_none(),
                    fails,
                    "{property}={value}, dependency={dependency}: {:?}",
                    output.diagnostics
                );
                if fails {
                    assert!(
                        output
                            .diagnostics
                            .iter()
                            .any(|diagnostic| diagnostic.code == "E613"
                                && diagnostic.message
                                    == format!("`{property}` exceeds the Mod property bounds")),
                        "{:?}",
                        output.diagnostics
                    );
                }
            }
        }
    }
}

fn app_with_library(lib_source: &str, app_source: &str, lib_lints: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "lib/fret.toml",
        format!(
            "[package]\nname = \"@test/ui\"\nversion = \"1.0.0\"\nrole = \"library\"\n[exports]\n\".\" = \"src/index.fret\"\n{lib_lints}"
        ),
    );
    fs.insert_text("lib/src/index.fret", lib_source);
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n[dependencies]\n\"@test/ui\" = { path = \"../lib\" }\n",
    );
    fs.insert_text("app/src/main.fret", app_source);
    fs
}

#[test]
fn app_edit_reuses_unchanged_dependency_with_exact_parity() {
    let lib = r#"@fret(1)
export tokens UiTokens {
    pad: Length = 8dp
    ink: Color = #ffffff
}
export component Badge(label: String) {
    frame(pad: $UiTokens.pad) { text(label, color: $UiTokens.ink) }
}
"#;
    let app_a = r#"@fret(1)
import { Badge } from "@test/ui"
export component Main() { Badge(label: "A") }
"#;
    let app_b = r#"@fret(1)
import { Badge } from "@test/ui"
export component Main() { Badge(label: "B") }
"#;

    let mut db = QueryDb::new(4096);
    let opts = CompileOptions::default();
    let fs_a = app_with_library(lib, app_a, "");
    let project = db.load_package_graph(&fs_a, "app", None).unwrap();
    let dep = project.packages_by_root["lib"];
    let library = db.compiled_library(dep).unwrap();
    assert_eq!(db.stats(Q::CompiledLibrary).recomputes, 1);
    assert_eq!(db.stats(Q::CompiledLibrary).hits, 0);
    let cold_a = db.compile_loaded_project_output(&project, &opts, false);
    assert!(cold_a.fretb.is_some(), "{:#?}", cold_a.diagnostics);
    assert!(cold_a.diagnostics.is_empty(), "{:#?}", cold_a.diagnostics);
    assert_eq!(db.stats(Q::Parse).recomputes, 2);

    db.reset_stats();
    let fs_b = app_with_library(lib, app_b, "");
    let warm_b = db.compile_package_output(&fs_b, "app", None, &opts, None, &[], false);
    assert!(warm_b.fretb.is_some(), "{:#?}", warm_b.diagnostics);
    assert!(warm_b.diagnostics.is_empty(), "{:#?}", warm_b.diagnostics);
    assert_ne!(cold_a.fretb, warm_b.fretb);
    assert_eq!(db.stats(Q::Parse).recomputes, 1);
    assert_eq!(
        db.stats(Q::CompiledLibrary).recomputes,
        0,
        "a changed label preserves both package summaries"
    );
    assert_eq!(db.stats(Q::EmitPackageRom).recomputes, 1);
    assert!(Arc::ptr_eq(&library, &db.compiled_library(dep).unwrap()));
    assert!(db.stats(Q::CompiledLibrary).hits > 0);
    let cold_b = fret_compiler::compile_package(&fs_b, "app", None, &opts);
    assert_compile_output_parity("app edit", &cold_b, &warm_b);
    db.evict_derived_caches();
    let rebuilt = db.compile_package_output(&fs_b, "app", None, &opts, None, &[], false);
    assert_compile_output_parity("evicted", &cold_b, &rebuilt);
}

#[test]
fn query_db_invalidates_on_library_edit_lint_override_and_external_theme() {
    let lib_clean = r#"@fret(1)
export tokens UiTokens {
    pad: Length = 8dp
    ink: Color = #ffffff
}
export component Badge(label: String) {
    frame(pad: $UiTokens.pad) { text(label, color: $UiTokens.ink) }
}
"#;
    let lib_warning = r#"@fret(1)
export tokens UiTokens {
    pad: Length = 8dp
    ink: Color = #ffffff
}
export component Badge(label: String) {
    frame(pad: $UiTokens.pad) { text(label, color: #ff0000) }
}
"#;
    let app_plain = r#"@fret(1)
import { Badge } from "@test/ui"
export component Main() { Badge(label: "A") }
"#;
    let app_with_theme = r#"@fret(1)
import { Badge, UiTokens } from "@test/ui"
theme custom for UiTokens {
    pad = 12dp
}
export component Main() { frame @theme(apply: custom) { Badge(label: "A") } }
"#;

    let mut db = QueryDb::new(4096);
    let opts = CompileOptions::default();
    let compile = |db: &mut QueryDb, lib, app, lints| {
        let fs = app_with_library(lib, app, lints);
        db.reset_stats();
        let warm = db.compile_package_output(&fs, "app", None, &opts, None, &[], false);
        let cold = fret_compiler::compile_package(&fs, "app", None, &opts);
        assert_compile_output_parity("library invalidation", &cold, &warm);
        warm
    };
    let warn = "[lints]\nno_raw_color = 'warn'\n";
    let clean = compile(&mut db, lib_clean, app_plain, warn);
    assert!(clean.diagnostics.is_empty(), "{:#?}", clean.diagnostics);
    assert_eq!(db.stats(Q::CompiledLibrary).recomputes, 2);
    let warning = compile(&mut db, lib_warning, app_plain, warn);
    assert!(
        warning
            .diagnostics
            .iter()
            .any(|d| d.code == "no_raw_color" && d.severity == super::Severity::Warning),
        "{:#?}",
        warning.diagnostics
    );
    assert_eq!(db.stats(Q::Parse).recomputes, 1);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 1);
    let repeated = compile(&mut db, lib_warning, app_plain, warn);
    assert_eq!(warning.diagnostics, repeated.diagnostics);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 0);

    let denied = compile(
        &mut db,
        lib_warning,
        app_plain,
        "[lints]\nno_raw_color = 'deny'\n",
    );
    assert!(denied.fretb.is_none());
    assert!(
        denied
            .diagnostics
            .iter()
            .any(|d| d.code == "no_raw_color" && d.severity == super::Severity::Error)
    );
    assert_eq!(db.stats(Q::Parse).recomputes, 0);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 1);

    // External themes invalidate the consuming package's specialization and lint report.
    let plain = compile(&mut db, lib_clean, app_plain, "");
    let themed = compile(&mut db, lib_clean, app_with_theme, "");
    assert!(themed.fretb.is_some(), "{:#?}", themed.diagnostics);
    assert_ne!(plain.fretb, themed.fretb);
    assert_eq!(db.stats(Q::ThemeSkinLut).recomputes, 1);
    assert_eq!(db.stats(Q::LintPackage).recomputes, 1);
}

#[test]
fn app_projection_preserves_the_frozen_host_section_and_entry_tables() -> Result<(), &'static str> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("app/fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[dependencies]\nwidgets = { path = '../widgets' }\n");
    fs.insert_text("widgets/fret.toml", "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/library.fret'\n[assets]\ninclude = ['assets/*.png']\n");
    fs.insert_text(
        "app/src/main.fret",
        r#"@fret(1)
export { Panel as Sidebar, Empty } from "widgets"
extern readonly active: Bool
action save()
export component Main() {
    col {
        Sidebar()
        if active { row { on click => emit save() } }
    }
}
"#,
    );
    fs.insert_text(
        "widgets/src/library.fret",
        r#"@fret(1)
component Input(value: String = "") wraps headless::TextInput { row(w: 120dp) }
component Main(value: Secret<String>) wraps headless::TextInput { row(w: 120dp) }
component InternalRow() { text("row") }
component Preview(row_template: String) { row }
export component Empty() { frame }
export component Panel() {
    col {
        Preview(row_template: "InternalRow")
        host_slot(key: "details")
    }
}
skin Unused { @animation(frames: unused_frames, duration: 80ms, track: "unused") }
keyframes unused_frames { to { opacity: 0.5 } }
"#,
    );
    fs.insert_bytes(
        "widgets/assets/unused.png",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x02".to_vec(),
    );

    let options = CompileOptions::default();
    let mut db = QueryDb::new(4096);
    let output = db.compile_package_output(&fs, "app", None, &options, None, &[], true);
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.severity != super::Severity::Error),
        "{:?}",
        output.diagnostics
    );
    let bytes = output.fretb.as_deref().ok_or("missing App")?;
    let (header, sections) = verify_fretb_envelope(
        bytes,
        None,
        &options.mount_profile,
        blake3_128_domain,
        |_, _| false,
    )
    .map_err(|_| "invalid App envelope")?;
    let section = |kind| {
        sections
            .iter()
            .flatten()
            .find(|entry| entry.kind == kind)
            .and_then(|entry| entry.slice(bytes))
            .ok_or("missing section")
    };
    let bus = section(SectionKind::HostBusBindings)?;
    // Frozen before removing the unprojected v1 encoder.
    assert_eq!(
        header.binding_hash,
        [
            162, 41, 119, 6, 14, 246, 9, 144, 32, 181, 48, 206, 246, 171, 173, 47
        ]
    );
    assert_eq!(
        blake3_128(bus),
        [
            141, 180, 155, 71, 185, 194, 86, 42, 57, 32, 211, 225, 55, 151, 224, 171
        ]
    );
    assert_eq!(
        fret_loader::SafeBytes(bus).u32_le(8),
        Some(2),
        "both wrap descriptors must survive"
    );
    assert_eq!(
        fret_loader::SafeBytes(section(SectionKind::AssetAndFontTable)?).u32_le(0),
        Some(0)
    );
    for site in &output.projected_sources {
        if site.path == "widgets/src/library.fret" {
            let source = super::PackageFs::read_utf8(&fs, &site.path).unwrap();
            let decl = &source[site.span.0 as usize..site.span.1 as usize];
            for unused in [
                "skin Unused",
                "keyframes unused_frames",
                "component Input",
                "component Main",
            ] {
                assert!(!decl.contains(unused), "retained {decl}");
            }
        }
    }
    assert_eq!(
        output.row_templates,
        [fret_compiler::RowTemplateEntry {
            path: "widgets/src/library.fret".into(),
            reference: "InternalRow".into(),
            rom_entry: "widgets::InternalRow".into()
        }]
    );
    assert_eq!(output.internal_row_entries, ["widgets::InternalRow"]);
    let snapshot = output.abi_snapshot.ok_or("missing ABI snapshot")?;
    assert_eq!(
        snapshot.public_entries,
        Some(["Empty", "Main", "Sidebar"].map(str::to_owned).into())
    );
    assert_eq!(snapshot.host_schema_hash, header.binding_hash);
    assert_eq!(
        snapshot.host_slots,
        ["Main", "Sidebar"]
            .map(|name| (
                (name.into(), "details".into()),
                fret_compiler::HostSlotPresence::Unconditional
            ))
            .into()
    );
    Ok(())
}

fn lower(source: String) -> Arc<fret_compiler::hir::HirModule> {
    let mut db = QueryDb::new(4096);
    let file = fret_compiler::query::FileId::new(1);
    db.set_source(file, source.into());
    db.lower_hir(file).unwrap()
}

// Each case pins the v1 loop header, both sibling hashes and their ordered correspondence.
#[test]
fn green_digests_match_rom_hashes_and_sibling_correspondence() {
    use fret_compiler::hir::{DigestSite, ExactDigest};
    for (content, header, loops, correspondence) in [
        (
            r#"if active { if ready { for x in xs key x { text(f"{{{x}}}") } } else { for x in xs key x { row } } }"#,
            0x8224476e723288ed,
            [0xeb2c3b7fee739441, 0xc4604feb8c7c8952],
            "05a6876cbbcbcd7336ca7650d13da3c9",
        ),
        (
            "match state { .Ready => { for x in xs key x { row } } .Idle => { for x in xs key x { frame } } }",
            0x8224476e723288ed,
            [0xc4604feb8c7c8952, 0x2f20ce07f0dc246b],
            "54c924850099041deb3b852b96f3bf21",
        ),
        (
            "slot item(value: active) { for x in xs key x { row }; for x in xs key x { frame } }",
            0x8224476e723288ed,
            [0xdcf65ab9bbb436f5, 0x2f20ce07f0dc246b],
            "31dcbade78c63ac8f45065df2cc260af",
        ),
        (
            "Child { fill item { for x in xs key x { row }; for x in xs key x { frame } } }",
            0x8224476e723288ed,
            [0xdcf65ab9bbb436f5, 0x2f20ce07f0dc246b],
            "95cb4d289654c66ccb0f817e09efee0f",
        ),
        (
            "for x in @virtual(xs, extent: 24dp) { row }; for x in @virtual(xs, extent: 24dp) { frame }",
            0xc16f6791d6d4bfc4,
            [0x90992235dfd7b974, 0xad2ddb9bd96a7df5],
            "9cc487e6b0b6ddd2ce4ab8218930ca77",
        ),
    ] {
        let src = format!(
            r#"@fret(1)
export component Panel(title: String = (("a\nb"))) {{ {content} }}"#
        );

        let hir = lower(src);
        let body = hir.bodies().first().unwrap().as_ref();
        let hashes = |site| {
            body.digests()
                .iter()
                .filter(|d| d.site == site)
                .map(|d| d.digest.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(hashes(DigestSite::LoopHeader), [header; 2], "{content}");
        assert_eq!(hashes(DigestSite::Loop), loops, "{content}");
        assert_eq!(
            hashes(DigestSite::Default),
            [0x3e8afe59f7b9848b],
            "{content}"
        );
        let mut group = fret_compiler::Blake3Hasher::new();
        let mut count = 0;
        for d in body.exact() {
            if let ExactDigest::Correspondence(_, value) = d {
                group.update(value);
                count += 1;
            }
        }
        assert_eq!(count, 2);
        assert_eq!(hex_prefix(&group.finalize()), correspondence, "{content}");
    }
}

fn hex_prefix(bytes: &[u8; 32]) -> String {
    bytes.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

#[test]
fn green_default_digests_match_the_ungrouped_public_syntax() {
    use fret_compiler::hir::ExactDigest;
    for (expr, expected) in [
        (r#"(("a\nb"))"#, "e54b28b45463a8e7735cb546e8910523"),
        (r##"r#"plain"#"##, "319fcb2bef9c50c435a8626533b0431a"),
        (r#"(f"{{x}} {value}")"#, "9e85f9024eefabf39446100aa5601deb"),
        ("([1, 2,])", "6edfd89e786781d6edbf948b08ac57cf"),
    ] {
        let hir = lower(format!(
            "@fret(1)\nexport fn show(value: Int, title: String = {expr}) -> String = title"
        ));
        let actual = hir
            .bodies()
            .first()
            .unwrap()
            .as_ref()
            .exact()
            .iter()
            .find_map(|d| match d {
                ExactDigest::PublicDefault(_, bytes) => Some(hex_prefix(bytes)),
                _ => None,
            })
            .unwrap();
        assert_eq!(actual, expected, "{expr}");
    }
}

#[test]
fn virtual_asset_leaves_preserve_icon_tokens_in_the_query_rom() {
    struct VirtualFs(MemoryPackageFs);
    impl super::PackageFs for VirtualFs {
        fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
            self.0.read_bytes(path)
        }
        fn list_dir(&self, path: &str) -> Option<Vec<String>> {
            Some(self.0.list_dir(path).unwrap_or_default())
        }
    }
    let mut fs = super::app(
        r#"export tokens Icons { mark: AssetRef<Icon> = "assets/icons/mark.svg" }
export component Main() { icon($Icons.mark) }"#,
    );
    fs.insert_text(
        "host/fret.toml",
        format!("{}[assets]\ninclude = ['assets/icons/*.svg']\n", super::APP),
    );
    fs.insert_text("host/assets/icons/mark.svg", "<svg/>");
    let expected = super::compile_package(&fs, "host", None, &CompileOptions::default());
    let virtual_fs = VirtualFs(fs);
    let mut db = QueryDb::new(4096);
    let project = db.load_package_graph(&virtual_fs, "host", None).unwrap();
    let rom = db.emit_package_rom(project.root).unwrap();
    assert_eq!(expected.fretb.as_deref(), Some(rom.as_ref()));
}
