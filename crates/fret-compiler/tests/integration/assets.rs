use std::collections::{BTreeMap, BTreeSet};

use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, PackageFs, Severity, blake3_128,
    compile_package,
};
use fret_loader::{BundleRole, MountProfile, SafeBytes, SectionKind, StaticAdmissionSummary};

use crate::support::Bundle;

const ATLAS: &str = "assets/status.atlas.json";
const TILE: &str = "assets/status.atlas.json/tile";
const OTHER: &str = "assets/status.atlas.json/other";
const BOTH_SPRITES: &str = r#"
export component App() {
    col {
        sprite(texture: "status.atlas.json/tile")
        viewport(texture: asset("status.atlas.json/other"))
        image("status.atlas.json/tile")
    }
}
"#;

#[derive(Default)]
struct AtlasFs {
    files: MemoryPackageFs,
    extents: BTreeMap<&'static str, (u32, u32)>,
}

impl PackageFs for AtlasFs {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        self.files.list_dir(dir)
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.files.read_bytes(path)
    }

    fn asset_image_extent(&self, path: &str) -> Option<(u32, u32)> {
        self.extents.get(path).copied()
    }

    fn is_symlink_escape(&self, path: &str) -> bool {
        self.files.is_symlink_escape(path)
    }
}

fn package(files: &mut MemoryPackageFs, root: &str, manifest: &str, source: &str) {
    files.insert_text(
        format!("{root}/fret.toml"),
        format!("[package]\nname = '{root}'\nversion = '1.0.0'\n{manifest}\n"),
    );
    files.insert_text(format!("{root}/main.fret"), format!("@fret(1)\n{source}\n"));
}

fn app_files(source: &str, manifest: &str) -> MemoryPackageFs {
    let mut files = MemoryPackageFs::new();
    package(
        &mut files,
        "app",
        &format!("role = 'app'\nentry = 'main.fret'\n{manifest}"),
        source,
    );
    files
}

pub(super) fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes
}

fn packed_hash(width: u32, height: u32) -> String {
    format!(
        r#"{{"meta":{{"size":{{"w":{width},"h":{height}}}}},"frames":{{
            "tile":{{"frame":{{"x":0,"y":0,"w":{width},"h":{height}}}}},
            "other":{{"frame":{{"x":0,"y":0,"w":{width},"h":{height}}}}}
        }}}}"#,
    )
}

fn app(fs: &dyn PackageFs) -> CompileOutput {
    compile_package(fs, "app", None, &CompileOptions::default())
}

#[track_caller]
fn clean(output: &CompileOutput) {
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
}

#[track_caller]
fn reject(output: &CompileOutput, code: &str, message: &str) {
    assert!(output.fretb.is_none() && output.fretpak.is_none());
    assert!(
        output.diagnostics.iter().any(|item| {
            item.code == code && item.severity == Severity::Error && item.message.contains(message)
        }),
        "expected {code} with {message:?}, got {:#?}",
        output.diagnostics
    );
}

fn bundle(output: &CompileOutput, role: BundleRole) -> Bundle<'_> {
    Bundle::verify(output.fretb.as_deref().unwrap(), role, None)
}

fn texture_bytes(bundle: &Bundle<'_>) -> u32 {
    StaticAdmissionSummary::decode_48b(
        bundle.require_section(SectionKind::StaticAdmission),
        bundle.header.role,
    )
    .unwrap()
    .texture_atlas_bytes
}

fn paths<const N: usize>(paths: [&str; N]) -> BTreeSet<String> {
    paths.into_iter().map(str::to_owned).collect()
}

#[test]
fn manifest_font_and_cursor_errors_precede_container_emission() {
    let mut fs = app_files(
        "export component App() { row }",
        r#"
[fonts.families]
"Panel" = { files = ["regular.ttf", "missing.ttf", "broken.ttf"] }
[assets.cursors.pointer]
file = "missing.png"
hotspot = [0, 0]
"#,
    );
    fs.insert_bytes("app/regular.ttf", super::exemplars::metrics_font());
    fs.insert_bytes("app/broken.ttf", vec![0; 16]);
    let output = app(&fs);
    for path in ["missing.ttf", "broken.ttf", "missing.png"] {
        reject(&output, "E606", path);
    }
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|d| d.code == "E606")
            .count(),
        3
    );
    assert!(output.diagnostics.iter().all(|d| d.code != "E608"));
}

#[test]
fn compile_package_reports_asset_paths_for_app_and_library() {
    let mut fs = app_files(
        r#"
import { Widget } from "widgets"
export component App() {
    col {
        image("assets/cover.png")
        Widget()
    }
}
"#,
        "[dependencies]\nwidgets = { path = '../widgets' }",
    );
    package(
        &mut fs,
        "widgets",
        r#"role = 'library'
[exports]
'.' = 'main.fret'
[assets]
include = ['assets/*.atlas.json']
[fonts.families]
"Panel" = { files = ['assets/panel.ttf'], fallback = ['Panel Fallback'] }
"#,
        r#"
const click_cue: AssetRef<Cue> = "assets/click.wav"
export component Widget() {
    col {
        image("assets/duplicate.png")
        sprite(texture: "status.atlas.json/tile")
        icon("assets/mark.svg")
        button(cue_asset: click_cue) as part trigger { text("Start", font_family: "Panel") }
    }
}
"#,
    );
    let image = png_header(1, 2);
    fs.insert_bytes("app/assets/cover.png", image.clone());
    fs.insert_bytes("widgets/assets/duplicate.png", image);
    fs.insert_text(format!("widgets/{ATLAS}"), packed_hash(8, 6));
    fs.insert_text("widgets/assets/mark.svg", "<svg/>");
    fs.insert_bytes("widgets/assets/click.wav", super::exemplars::CUE.to_vec());
    fs.insert_bytes("widgets/assets/panel.ttf", super::exemplars::metrics_font());

    let widget_assets = paths([
        TILE,
        "assets/duplicate.png",
        "assets/mark.svg",
        "assets/click.wav",
        "assets/panel.ttf",
    ]);
    let library = compile_package(&fs, "widgets", None, &CompileOptions::default());
    clean(&library);
    assert!(library.fretb.is_none());
    assert_eq!(
        library.asset_paths,
        BTreeMap::from([("widgets".into(), widget_assets.clone())])
    );

    let output = app(&fs);
    clean(&output);
    assert!(output.fretb.is_some());
    assert!(output.component_contracts.is_empty());
    assert_eq!(
        output.asset_paths,
        BTreeMap::from([
            ("app".into(), paths(["assets/cover.png"])),
            ("widgets".into(), widget_assets),
        ])
    );
}

#[test]
fn texture_takes_image_literals_asset_calls_and_null() {
    for tag in ["sprite", "viewport", "nine_slice"] {
        let compile = |value: &str| {
            let source = format!("export component App() {{ {tag}(texture: {value}) }}");
            let mut fs = app_files(&source, "");
            fs.insert_bytes("app/a.png", png_header(2, 3));
            app(&fs)
        };
        let literal = compile(r#""a.png""#);
        let call = compile(r#"asset("a.png")"#);
        clean(&literal);
        clean(&call);
        assert_eq!(texture_bytes(&bundle(&literal, BundleRole::App)), 24);
        assert_eq!(literal.fretb, call.fretb);
        assert_eq!(
            literal.asset_paths,
            BTreeMap::from([("app".into(), paths(["a.png"]))])
        );
        let null = compile("null");
        clean(&null);
        assert_eq!(texture_bytes(&bundle(&null, BundleRole::App)), 0);
        for value in ["42", "asset(42)"] {
            reject(&compile(value), "E205", "expression type");
        }
    }
}

#[test]
fn media_texture_bindings_are_typed_and_read_only() {
    for tag in ["sprite", "viewport", "nine_slice"] {
        for property in ["texture", "fallback_texture"] {
            let compile = |ty: &str, actual: &str| {
                let source = format!(
                    "export component App(inout source: {ty}) {{ {tag}({property}{actual}) }}"
                );
                app(&app_files(&source, ""))
            };
            clean(&compile("AssetRef<Image>?", ": source"));
            reject(&compile("Int", ": source"), "E205", "expression type");
            for operator in ["<=>", "<=>?"] {
                reject(
                    &compile("AssetRef<Image>?", &format!(" {operator} source")),
                    "E407",
                    &format!("{property} is a read-only property"),
                );
            }
            reject(
                &compile("AssetRef<Image>?", " => source"),
                "E101",
                "expected RParen",
            );
        }
    }
    let component = app_files(
        "component Media(inout texture: Int) { text(f\"{texture}\") }
         export component App(inout source: Int) { Media(texture <=> source) }",
        "",
    );
    clean(&app(&component));
}

#[test]
fn asset_calls_require_one_positional_argument() {
    for args in ["", r#""a.png", "b.png""#, r#"path: "a.png""#] {
        let source = format!("export component App() {{ sprite(texture: asset({args})) }}");
        let mut fs = app_files(&source, "");
        fs.insert_bytes("app/a.png", png_header(1, 1));
        reject(
            &app(&fs),
            "E205",
            "asset requires exactly one positional argument",
        );
    }
}

#[test]
fn atlas_descriptor_does_not_shadow_an_included_image_short_name() {
    let mut fs = app_files(
        r#"export component App() { image("banner.atlas") }"#,
        "[assets]\ninclude = ['assets/*.png']",
    );
    fs.insert_text("app/assets/banner.atlas.json", packed_hash(8, 6));
    fs.insert_bytes("app/assets/banner.atlas.png", png_header(3, 2));
    let output = app(&fs);
    clean(&output);
    assert_eq!(
        output.asset_paths["app"],
        paths(["assets/banner.atlas.png"])
    );
    assert_eq!(texture_bytes(&bundle(&output, BundleRole::App)), 3 * 2 * 4);
}

#[test]
fn native_sprite_keys_are_exact_but_standalone_images_accept_short_names() {
    let compile = |reference: &str, descriptor: bool| {
        let source =
            format!("export component App() {{ sprite(texture: asset(\"{reference}\")) }}");
        let mut fs = app_files(
            &source,
            "[assets]\ninclude = ['assets/*.atlas.json', 'assets/*.atlas.json/*.png']",
        );
        if descriptor {
            fs.insert_text(
                format!("app/{ATLAS}"),
                packed_hash(8, 6).replace("\"tile\"", "\"tile.png\""),
            );
        } else {
            fs.insert_bytes(format!("app/{TILE}.png"), png_header(3, 2));
        }
        app(&fs)
    };
    reject(
        &compile("status.atlas.json/tile", true),
        "E606",
        "missing atlas sprite",
    );
    clean(&compile("status.atlas.json/tile.png", true));
    let exact = compile("status.atlas.json/tile.png", false);
    let short = compile("status.atlas.json/tile", false);
    clean(&exact);
    clean(&short);
    assert_eq!(short.fretb, exact.fretb);
    assert_eq!(
        short.asset_paths["app"],
        paths(["assets/status.atlas.json/tile.png"])
    );
}

#[test]
fn atlas_globs_and_descriptors_preserve_sprite_identity() {
    let mut fs = app_files(
        BOTH_SPRITES,
        "[assets]\ninclude = ['assets/*.atlas.json', 'assets/*.atlas.json/*']",
    );
    let json = packed_hash(8, 6);
    fs.insert_text(format!("app/{ATLAS}"), &json);
    let output = app(&fs);
    clean(&output);
    assert_eq!(
        output.usage.used_asset_globs,
        paths(["assets/*.atlas.json", "assets/*.atlas.json/*"])
    );
    assert_eq!(
        output.asset_paths,
        BTreeMap::from([("app".into(), paths([TILE, OTHER]))])
    );
    assert_eq!(output.fretb, app(&fs).fretb);
    let bundle = bundle(&output, BundleRole::App);
    let descriptors = SafeBytes(bundle.require_section(SectionKind::AssetAndFontTable));
    assert_eq!(descriptors.u32_le(0), Some(2));
    assert_eq!(texture_bytes(&bundle), 2 * 8 * 6 * 4);
    for (offset, sprite) in [(16, TILE), (48, OTHER)] {
        let mut record = b"\xfffret-atlas-sprite-v1\0app\0\x01\0\0\0\0\0".to_vec();
        record.extend_from_slice(&8u32.to_le_bytes());
        record.extend_from_slice(&6u32.to_le_bytes());
        record.push(1);
        record.extend_from_slice(&blake3_128(json.as_bytes()));
        record.extend_from_slice(sprite.as_bytes());
        assert_eq!(descriptors.bytes16(offset), Some(blake3_128(&record)));
        assert_eq!(descriptors.u32_le(offset + 20), Some(record.len() as u32));
        assert_eq!(descriptors.u32_le(offset + 24), Some(8 * 6 * 4));
        assert_eq!(descriptors.u8_at(offset + 28), Some(2));
    }
    assert_ne!(descriptors.bytes16(16), descriptors.bytes16(48));

    let mut sub_uri_only = app_files(
        BOTH_SPRITES,
        "[assets]\ninclude = ['assets/*.atlas.json/*']",
    );
    sub_uri_only.insert_text(format!("app/{ATLAS}"), &json);
    let sub_uri_only = app(&sub_uri_only);
    clean(&sub_uri_only);
    assert_eq!(sub_uri_only.fretb, output.fretb);
    assert_eq!(sub_uri_only.asset_paths, output.asset_paths);

    fs.insert_text(format!("app/{ATLAS}"), format!("{json}\n"));
    let edited = app(&fs);
    clean(&edited);
    let edited = Bundle::verify(edited.fretb.as_deref().unwrap(), BundleRole::App, None);
    let edited = SafeBytes(edited.require_section(SectionKind::AssetAndFontTable));
    assert_ne!(
        descriptors.bytes16(16).unwrap(),
        edited.bytes16(16).unwrap()
    );
}

#[test]
fn atlas_reference_uses_package_identity_independent_of_its_location() {
    let compile = |root: &str, name: &str, version: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            format!("{root}/fret.toml"),
            format!("[package]\nname = '{name}'\nversion = '{version}'\nrole = 'app'\nentry = 'main.fret'\n"),
        );
        fs.insert_text(
            format!("{root}/main.fret"),
            format!("@fret(1)\nexport component App() {{ image(\"{TILE}\") }}"),
        );
        fs.insert_text(format!("{root}/{ATLAS}"), packed_hash(8, 6));
        let output = compile_package(&fs, root, None, &CompileOptions::default());
        clean(&output);
        output
    };
    let original = compile("project", "project", "1.0.0");
    let moved = compile("relocated/workspace/project", "project", "1.0.0");
    assert_eq!(original.fretb, moved.fretb);
    let digest = |output: &CompileOutput| {
        SafeBytes(bundle(output, BundleRole::App).require_section(SectionKind::AssetAndFontTable))
            .bytes16(16)
            .unwrap()
    };
    assert_ne!(
        digest(&original),
        digest(&compile("project", "another", "1.0.0"))
    );
    assert_ne!(
        digest(&original),
        digest(&compile("project", "project", "1.1.0"))
    );
}

#[test]
fn atlas_native_parsing_validates_geometry_and_finds_untrimmed_size() {
    let mut fs = app_files(
        r#"export component App() { image("assets/status.atlas.json/tile") }"#,
        "",
    );
    let descriptor = format!("app/{ATLAS}");
    reject(&app(&fs), "E606", "missing or invalid atlas");
    for json in [
        r#"{"pages":[{"id":7,"width":8,"height":8,"frames":[
            {"key":"tile","frame":{"x":1,"y":2,"w":4,"h":2},"rotated":true,
            "trimmed":true,"sourceSize":{"w":6,"h":8},
            "spriteSourceSize":{"x":3,"y":4,"w":2,"h":4}}
        ]}]}"#,
        r#"{"pages":[{"image":"assets/status.png","size":[8,8]}],"sprites":{
            "tile":{"page":0,"frame":{"x":1,"y":2,"w":4,"h":2},
            "source_size":[6,8],"trim_offset":[3,4],"rotated":true}
        }}"#,
    ] {
        fs.insert_text(&descriptor, json);
        let output = app(&fs);
        clean(&output);
        assert_eq!(texture_bytes(&bundle(&output, BundleRole::App)), 6 * 8 * 4);
    }
    fs.insert_text(
        &descriptor,
        packed_hash(8, 6).replace("\"tile\"", "\"unused\""),
    );
    reject(&app(&fs), "E606", "missing atlas sprite");
    for corrupt in [
        "{",
        r#"{"frames":{"tile":{"frame":{"x":1,"y":0,"w":8,"h":8}}},"meta":{"size":{"w":8,"h":8}}}"#,
        r#"{"pages":[{"size":[8,8]}],"sprites":{"tile":{"page":1,"frame":{"x":0,"y":0,"w":8,"h":8},"source_size":[8,8],"trim_offset":[0,0],"rotated":false}}}"#,
        &packed_hash(0, 8),
        &packed_hash(8, 8).replace("\"other\"", "\"tile\""),
        &packed_hash(8, 8).replace("\"w\":8", "\"w\":4294967296"),
        &packed_hash(8, 8).replace("\"w\":8", "\"w\":-1"),
    ] {
        fs.insert_text(&descriptor, corrupt);
        reject(&app(&fs), "E606", "invalid atlas");
    }
    fs.insert_text(&descriptor, packed_hash(8, 6));
    fs.mark_symlink_escape(&descriptor);
    reject(&app(&fs), "E604", "escapes the package");
}

#[test]
fn atlas_host_extent_takes_precedence_and_preserves_sub_uri() {
    let mut fs = AtlasFs {
        files: app_files(
            r#"export component App() { image("status.atlas.json/tile") }"#,
            "",
        ),
        extents: BTreeMap::from([("app/status.atlas.json/tile", (12, 4))]),
    };
    let output = app(&fs);
    clean(&output);
    assert_eq!(
        output.asset_paths,
        BTreeMap::from([("app".into(), paths(["status.atlas.json/tile"]))])
    );
    assert_eq!(texture_bytes(&bundle(&output, BundleRole::App)), 12 * 4 * 4);
    assert_eq!(output.fretb, app(&fs).fretb);

    fs.files
        .insert_text("app/status.atlas.json", packed_hash(8, 6));
    fs.extents.insert("app/status.atlas.json/tile", (0, 4));
    reject(&app(&fs), "E606", "invalid or oversized atlas sprite");
    fs.extents.clear();
    let from_json = app(&fs);
    clean(&from_json);
    assert_ne!(from_json.fretb, output.fretb);

    fs.extents.insert("app/status.atlas.json/tile", (8, 6));
    let from_host = app(&fs);
    clean(&from_host);
    assert_eq!(from_host.fretb, from_json.fretb);
    fs.files
        .insert_text("app/status.atlas.json", format!("{}\n", packed_hash(8, 6)));
    let edited = app(&fs);
    clean(&edited);
    assert_ne!(from_host.fretb, edited.fretb);
}

#[test]
fn atlas_dimensions_and_rgba_overflow_are_checked_for_both_sources() {
    let mut fs = AtlasFs {
        files: app_files(
            r#"export component App() { image("assets/status.atlas.json/tile") }"#,
            "",
        ),
        extents: BTreeMap::new(),
    };
    for (width, height, max_texture_dimension, valid) in [
        (16, 12, 16, true),
        (12, 16, 16, true),
        (16, 12, 15, false),
        (12, 16, 15, false),
        (0, 1, 16, false),
        (1, 0, 16, false),
        (32768, 32768, 32768, false), // RGBA byte count overflows.
        (65536, 65536, 65536, false), // Pixel count overflows.
    ] {
        fs.files
            .insert_text(format!("app/{ATLAS}"), packed_hash(width, height));
        for from_host in [false, true] {
            fs.extents.clear();
            if from_host {
                fs.extents
                    .insert("app/assets/status.atlas.json/tile", (width, height));
            }
            let output = compile_package(
                &fs,
                "app",
                None,
                &CompileOptions::default().with_mount_profile(
                    MountProfile::default()
                        .with(|profile| profile.max_texture_dimension = max_texture_dimension),
                ),
            );
            if valid {
                clean(&output);
                assert_eq!(
                    texture_bytes(&bundle(&output, BundleRole::App)),
                    width * height * 4
                );
            } else {
                reject(&output, "E606", TILE);
            }
        }
    }
}

fn patch_files() -> MemoryPackageFs {
    let mut files = app_files(
        "export component Host() { row as export part card: Skin<Paint> }",
        "",
    );
    files.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
    package(
        &mut files,
        "patch",
        "role = 'mod'\nentry = 'main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n[lints]\nmod_quota_near_default_profile = 'allow'",
        r#"
@mod override Host {
    part card { bg_image: { src: "assets/status.atlas.json/tile" } }
}
"#,
    );
    files
}

#[test]
fn atlas_mod_cannot_bypass_texture_quota_or_archive_validation() {
    let mut fs = AtlasFs {
        files: patch_files(),
        extents: BTreeMap::new(),
    };
    fs.files
        .insert_text(format!("patch/{ATLAS}"), packed_hash(16, 12));
    let byte_limit = 16 * 12 * 4;
    let check = |fs: &AtlasFs, max_mod_texture_atlas_bytes, pack_mod| {
        compile_package(
            fs,
            "patch",
            None,
            &CompileOptions::default()
                .with_mount_profile(MountProfile::default().with(|profile| {
                    profile.max_mod_texture_atlas_bytes = max_mod_texture_atlas_bytes
                }))
                .with_pack_mod(pack_mod),
        )
    };
    for from_host in [false, true] {
        if from_host {
            fs.extents
                .insert("patch/assets/status.atlas.json/tile", (16, 12));
        }
        let output = check(&fs, byte_limit, false);
        clean(&output);
        assert_eq!(texture_bytes(&bundle(&output, BundleRole::Mod)), byte_limit);
        assert_eq!(
            output.asset_paths,
            BTreeMap::from([("patch".into(), paths([TILE]))])
        );
        reject(&check(&fs, byte_limit - 1, false), "W603", "");
        reject(
            &check(&fs, byte_limit, true),
            "E606",
            "requires a standalone encoded image",
        );
    }
    // Existing byte-providing hosts can still pack a standalone raster at the sub-URI.
    let mut fs = AtlasFs {
        files: patch_files(),
        extents: BTreeMap::new(),
    };
    fs.files
        .insert_bytes(format!("patch/{TILE}"), super::exemplars::PNG.to_vec());
    let packed = check(&fs, 4, true);
    clean(&packed);
    assert_eq!(texture_bytes(&bundle(&packed, BundleRole::Mod)), 4);
    let descriptor =
        SafeBytes(bundle(&packed, BundleRole::Mod).require_section(SectionKind::AssetAndFontTable));
    assert_eq!(
        descriptor.bytes16(16),
        Some(blake3_128(super::exemplars::PNG))
    );
    let archive = packed.fretpak.as_deref().unwrap();
    fret_loader::verify_fretpak_envelope(
        archive,
        MountProfile::default().max_mod_pak_bytes,
        fret_compiler::blake3_128_domain,
        blake3_128,
    )
    .unwrap();

    let mut short = AtlasFs {
        files: patch_files(),
        extents: BTreeMap::new(),
    };
    let manifest = short.files.read_utf8("patch/fret.toml").unwrap();
    short.files.insert_text(
        "patch/fret.toml",
        format!("{manifest}\n[assets]\ninclude = ['assets/*.atlas.json/*.png']\n"),
    );
    let source = short.files.read_utf8("patch/main.fret").unwrap();
    short
        .files
        .insert_bytes(format!("patch/{TILE}.png"), super::exemplars::PNG.to_vec());
    short.files.insert_text(
        "patch/main.fret",
        source.replace(TILE, &format!("{TILE}.png")),
    );
    let exact = check(&short, 4, true);
    clean(&exact);
    short.files.insert_text(
        "patch/main.fret",
        source.replace(TILE, "status.atlas.json/tile"),
    );
    let short = check(&short, 4, true);
    clean(&short);
    assert!(short.fretpak.is_some());
    assert_eq!(short.fretb, exact.fretb);
    assert_eq!(short.fretpak, exact.fretpak);
    assert_eq!(
        short.asset_paths["patch"],
        paths(["assets/status.atlas.json/tile.png"])
    );
}

#[test]
fn atlas_rejects_accumulated_decoded_byte_overflow() {
    let mut fs = AtlasFs {
        files: app_files(BOTH_SPRITES, "[assets]\ninclude = ['assets/*.atlas.json']"),
        extents: BTreeMap::new(),
    };
    fs.files
        .insert_text(format!("app/{ATLAS}"), packed_hash(32768, 16384));
    for from_host in [false, true] {
        if from_host {
            fs.extents.extend([
                ("app/assets/status.atlas.json/tile", (32768, 16384)),
                ("app/assets/status.atlas.json/other", (32768, 16384)),
            ]);
        }
        let output = compile_package(
            &fs,
            "app",
            None,
            &CompileOptions::default().with_mount_profile(
                MountProfile::default().with(|profile| profile.max_texture_dimension = 32768),
            ),
        );
        reject(
            &output,
            "W603",
            "decoded assets exceed the ABI atlas byte limit",
        );
    }
}
