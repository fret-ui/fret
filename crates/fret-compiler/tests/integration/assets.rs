use std::collections::{BTreeMap, BTreeSet};

use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, PackageFs, Severity, blake3_128,
    compile_package,
};
use fret_loader::{
    ASSET_TABLE_FLAG_FACE_INDICES, BundleRole, MountProfile, SafeBytes, SectionKind,
    StaticAdmissionSummary,
};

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
    let descriptors = SafeBytes::new(bundle.require_section(SectionKind::AssetAndFontTable));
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
    let edited = SafeBytes::new(edited.require_section(SectionKind::AssetAndFontTable));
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
        SafeBytes::new(
            bundle(output, BundleRole::App).require_section(SectionKind::AssetAndFontTable),
        )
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
    let descriptor = SafeBytes::new(
        bundle(&packed, BundleRole::Mod).require_section(SectionKind::AssetAndFontTable),
    );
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

fn metrics_font_with(units: u16, ascender: i16, descender: i16, line_gap: i16) -> Vec<u8> {
    let mut bytes = vec![0u8; 136];
    bytes[..12].copy_from_slice(b"\0\x01\0\0\0\x02\0\x20\0\x01\0\0");
    bytes[12..16].copy_from_slice(b"head");
    bytes[20..24].copy_from_slice(&44u32.to_be_bytes());
    bytes[24..28].copy_from_slice(&54u32.to_be_bytes());
    bytes[28..32].copy_from_slice(b"hhea");
    bytes[36..40].copy_from_slice(&100u32.to_be_bytes());
    bytes[40..44].copy_from_slice(&36u32.to_be_bytes());
    bytes[44..52].copy_from_slice(b"\0\x01\0\0\0\x01\0\0");
    bytes[56..60].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    bytes[62..64].copy_from_slice(&units.to_be_bytes());
    bytes[100..104].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    bytes[104..106].copy_from_slice(&ascender.to_be_bytes());
    bytes[106..108].copy_from_slice(&descender.to_be_bytes());
    bytes[108..110].copy_from_slice(&line_gap.to_be_bytes());
    bytes[134..136].copy_from_slice(&1u16.to_be_bytes());
    bytes
}

fn pack_ttc(faces: &[&[u8]], version: u32) -> Vec<u8> {
    let num_fonts = faces.len() as u32;
    let header_len = 12 + faces.len() * 4 + if version == 0x0002_0000 { 12 } else { 0 };
    let mut dirs = Vec::new();
    let mut payloads = Vec::new();
    let mut dir_offsets = Vec::with_capacity(faces.len());

    let mut dir_cursor = header_len;
    for face in faces {
        let num_tables = u16::from_be_bytes([face[4], face[5]]) as usize;
        dir_offsets.push(dir_cursor as u32);
        dir_cursor += 12 + num_tables * 16;
    }
    let payload_base = (dir_cursor + 3) & !3;

    for face in faces {
        let num_tables = u16::from_be_bytes([face[4], face[5]]) as usize;
        dirs.extend_from_slice(&face[..12]);
        for i in 0..num_tables {
            let rec = &face[12 + i * 16..12 + (i + 1) * 16];
            let src_off = u32::from_be_bytes(rec[8..12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(rec[12..16].try_into().unwrap()) as usize;
            let abs_off = (payload_base + payloads.len()) as u32;
            dirs.extend_from_slice(&rec[0..8]);
            dirs.extend_from_slice(&abs_off.to_be_bytes());
            dirs.extend_from_slice(&(len as u32).to_be_bytes());
            payloads.extend_from_slice(&face[src_off..src_off + len]);
            let pad = (4 - (len & 3)) & 3;
            payloads.resize(payloads.len() + pad, 0);
        }
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"ttcf");
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&num_fonts.to_be_bytes());
    for off in dir_offsets {
        out.extend_from_slice(&off.to_be_bytes());
    }
    if version == 0x0002_0000 {
        out.extend_from_slice(&[0u8; 12]);
    }
    out.extend_from_slice(&dirs);
    out.resize(payload_base, 0);
    out.extend_from_slice(&payloads);
    out
}

#[test]
fn ttc_shared_asset_deduplicates_bytes_and_emits_face_indices_flag() {
    let face0 = metrics_font_with(1_000, 800, -200, 100);
    let face1 = metrics_font_with(2_048, 1_800, -400, 200);
    let ttc = pack_ttc(&[&face0, &face1], 0x0002_0000);

    let mut fs = app_files(
        r#"
export component App() {
    col {
        text("SC", font_family: "CJK-SC")
        text("TC", font_family: "CJK-TC")
    }
}
"#,
        r#"
[fonts.families]
"CJK-SC" = { files = [{ path = "fonts/cjk.ttc", face_index = 0 }], fallback = ["CJK-TC"] }
"CJK-TC" = { files = [{ path = "fonts/cjk.ttc", face_index = 1 }], fallback = ["CJK-SC"] }
"#,
    );
    fs.insert_bytes("app/fonts/cjk.ttc", ttc.clone());

    let output = app(&fs);
    clean(&output);
    assert_eq!(
        output.asset_paths,
        BTreeMap::from([("app".into(), paths(["fonts/cjk.ttc"]))])
    );

    let b = bundle(&output, BundleRole::App);
    let section = SafeBytes::new(b.require_section(SectionKind::AssetAndFontTable));
    assert_eq!(
        section.u32_le(0),
        Some(1),
        "shared .ttc must deduplicate to 1 asset"
    );
    assert_eq!(section.u32_le(4), Some(2), "two distinct font families");
    assert_eq!(section.u32_le(8), Some(ASSET_TABLE_FLAG_FACE_INDICES));
    assert_eq!(section.u32_le(12), Some(0));

    // Asset 0 descriptor carries the .ttc digest, length, and kind == 4.
    assert_eq!(section.bytes16(16), Some(blake3_128(&ttc)));
    assert_eq!(section.u32_le(16 + 20), Some(ttc.len() as u32));
    assert_eq!(section.u8_at(16 + 28), Some(4));

    // Metrics table at offset 16 + 32 = 48 holds distinct per-face BakedFontMetrics.
    let m0 = [
        section.f32_le(48).unwrap(),
        section.f32_le(52).unwrap(),
        section.f32_le(56).unwrap(),
        section.f32_le(60).unwrap(),
    ];
    let m1 = [
        section.f32_le(64).unwrap(),
        section.f32_le(68).unwrap(),
        section.f32_le(72).unwrap(),
        section.f32_le(76).unwrap(),
    ];
    assert_eq!(m0, [0.8, 0.2, 0.1, 1_000.0]);
    assert_eq!(
        m1,
        [1_800.0 / 2_048.0, 400.0 / 2_048.0, 200.0 / 2_048.0, 2_048.0]
    );

    // Font records start at 48 + 32 = 80.
    // Family 0 ("CJK-SC"): files=1, fallbacks=1, file_ids=[0], face_indices=[0], fallback_ids=[..]
    assert_eq!(section.u32_le(84), Some(1));
    assert_eq!(section.u32_le(88), Some(1));
    assert_eq!(section.u32_le(92), Some(0));
    assert_eq!(section.u32_le(96), Some(0));
    // Family 1 ("CJK-TC") starts at 80 + 12 + 4 + 4 + 4 = 104:
    assert_eq!(section.u32_le(108), Some(1));
    assert_eq!(section.u32_le(112), Some(1));
    assert_eq!(section.u32_le(116), Some(0));
    assert_eq!(section.u32_le(120), Some(1));

    // When all face_index values are 0 (even for .otc / .ttc), flags stays 0 for wire parity.
    let mut zero_fs = app_files(
        r#"export component App() { text("SC", font_family: "CJK") }"#,
        r#"
[fonts.families]
"CJK" = { files = ["fonts/cjk.OTC"], fallback = ["CJK"] }
"#,
    );
    zero_fs.insert_bytes("app/fonts/cjk.OTC", ttc);
    let zero_out = app(&zero_fs);
    clean(&zero_out);
    let zero_sec = SafeBytes::new(
        bundle(&zero_out, BundleRole::App).require_section(SectionKind::AssetAndFontTable),
    );
    assert_eq!(zero_sec.u32_le(0), Some(1));
    assert_eq!(zero_sec.u32_le(4), Some(1));
    assert_eq!(zero_sec.u32_le(8), Some(0));
    assert_eq!(zero_sec.u32_le(12), Some(0));
}

#[test]
fn ttc_oob_and_invalid_manifest_face_index_fail_cleanly() {
    let face0 = metrics_font_with(1_000, 800, -200, 100);
    let face1 = metrics_font_with(2_048, 1_800, -400, 200);
    let ttc = pack_ttc(&[&face0, &face1], 0x0001_0000);

    // Out-of-range face_index in .ttc fails cleanly with E606.
    let mut oob_fs = app_files(
        r#"export component App() { text("Hi", font_family: "CJK") }"#,
        r#"
[fonts.families]
"CJK" = { files = [{ path = "fonts/cjk.ttc", face_index = 2 }], fallback = ["CJK"] }
"#,
    );
    oob_fs.insert_bytes("app/fonts/cjk.ttc", ttc);
    reject(&app(&oob_fs), "E606", "face index 2");

    // Non-zero face_index on a standalone .ttf fails cleanly with E606.
    let mut ttf_fs = app_files(
        r#"export component App() { text("Hi", font_family: "UI") }"#,
        r#"
[fonts.families]
"UI" = { files = [{ path = "fonts/ui.ttf", face_index = 1 }], fallback = ["UI"] }
"#,
    );
    ttf_fs.insert_bytes("app/fonts/ui.ttf", face0);
    reject(&app(&ttf_fs), "E606", "face index 1");

    // Negative, float, string, and unknown-field entries in fret.toml fail cleanly with E608.
    for bad_entry in [
        r#"{ path = "fonts/cjk.ttc", face_index = -1 }"#,
        r#"{ path = "fonts/cjk.ttc", face_index = 1.5 }"#,
        r#"{ path = "fonts/cjk.ttc", face_index = "1" }"#,
        r#"{ path = "fonts/cjk.ttc", face_index = 0, bogus = true }"#,
    ] {
        let fs = app_files(
            "export component App() { row }",
            &format!("[fonts.families]\n\"CJK\" = {{ files = [{bad_entry}] }}\n"),
        );
        reject(&app(&fs), "E608", "invalid fret.toml syntax");
    }
}

#[test]
fn ttc_unselected_invalid_face_zero_does_not_fail_app_or_library_selecting_face_one() {
    // Construct a 2-face TTC where face 0 has an invalid table count (0 tables) while face 1
    // is a completely valid SFNT face.
    let valid_face1 = metrics_font_with(2_048, 1_800, -400, 200);
    let mut ttc = Vec::new();
    ttc.extend_from_slice(b"ttcf");
    ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    ttc.extend_from_slice(&2u32.to_be_bytes());
    // Header ends at 20. Face 0 dir at 20 (12 bytes, num_tables = 0). Face 1 dir at 32.
    ttc.extend_from_slice(&20u32.to_be_bytes());
    ttc.extend_from_slice(&32u32.to_be_bytes());
    // Face 0: broken (0 tables).
    ttc.extend_from_slice(b"\0\x01\0\0\0\0\0\0\0\0\0\0");
    // Face 1: valid 2-table SFNT (`head` + `hhea`) with payloads starting at 32 + 12 + 32 = 76.
    let payload_base = 32 + 12 + 32;
    ttc.extend_from_slice(&valid_face1[..12]);
    let mut payloads = Vec::new();
    for i in 0..2 {
        let rec = &valid_face1[12 + i * 16..12 + (i + 1) * 16];
        let src_off = u32::from_be_bytes(rec[8..12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(rec[12..16].try_into().unwrap()) as usize;
        let abs_off = (payload_base + payloads.len()) as u32;
        ttc.extend_from_slice(&rec[..8]);
        ttc.extend_from_slice(&abs_off.to_be_bytes());
        ttc.extend_from_slice(&(len as u32).to_be_bytes());
        payloads.extend_from_slice(&valid_face1[src_off..src_off + len]);
        let pad = (4 - (len & 3)) & 3;
        payloads.resize(payloads.len() + pad, 0);
    }
    ttc.extend_from_slice(&payloads);

    // 1. App selecting only face 1 succeeds cleanly without force-validating face 0.
    let mut app_fs = app_files(
        r#"export component App() { text("TC", font_family: "CJK-TC") }"#,
        r#"
[fonts.families]
"CJK-TC" = { files = [{ path = "fonts/partial.ttc", face_index = 1 }], fallback = ["CJK-TC"] }
"#,
    );
    app_fs.insert_bytes("app/fonts/partial.ttc", ttc.clone());
    let app_out = app(&app_fs);
    clean(&app_out);
    assert!(app_out.fretb.is_some());

    // 2. Library selecting only face 1 succeeds cleanly in `check_library_resources`.
    let mut lib_fs = MemoryPackageFs::new();
    package(
        &mut lib_fs,
        "libpkg",
        r#"role = 'library'
[exports]
'.' = 'main.fret'
[fonts.families]
"CJK-TC" = { files = [{ path = "fonts/partial.ttc", face_index = 1 }], fallback = ["CJK-TC"] }
"#,
        r#"export component Label() { text("TC", font_family: "CJK-TC") }"#,
    );
    lib_fs.insert_bytes("libpkg/fonts/partial.ttc", ttc.clone());
    let lib_out = compile_package(&lib_fs, "libpkg", None, &CompileOptions::default());
    clean(&lib_out);
    assert_eq!(
        lib_out.asset_paths,
        BTreeMap::from([("libpkg".into(), paths(["fonts/partial.ttc"]))])
    );

    // 3. Selecting the broken face 0 is still rejected with E606.
    let mut bad_app_fs = app_files(
        r#"export component App() { text("SC", font_family: "CJK-SC") }"#,
        r#"
[fonts.families]
"CJK-SC" = { files = [{ path = "fonts/partial.ttc", face_index = 0 }], fallback = ["CJK-SC"] }
"#,
    );
    bad_app_fs.insert_bytes("app/fonts/partial.ttc", ttc);
    reject(&app(&bad_app_fs), "E606", "fonts/partial.ttc");
}

#[test]
fn font_family_spec_pairs_paths_and_face_indices_atomically() {
    use fret_compiler::{FontFamilySpec, FontFileSpec, parse_manifest};

    let spec = FontFamilySpec::new(
        vec![
            FontFileSpec::new("fonts/latin.ttf", 0),
            FontFileSpec::new("fonts/cjk.ttc", 2),
        ],
        vec!["Fallback".into()],
    );
    assert_eq!(spec.entries().len(), 2);
    assert_eq!(
        spec.file_entries().collect::<Vec<_>>(),
        vec![("fonts/latin.ttf", 0), ("fonts/cjk.ttc", 2)]
    );
    assert_eq!(
        spec.file_paths().collect::<Vec<_>>(),
        vec!["fonts/latin.ttf", "fonts/cjk.ttc"]
    );
    assert!(spec.contains_file("fonts/cjk.ttc"));
    assert!(!spec.contains_file("fonts/other.ttc"));
    assert_eq!(spec.fallback(), &["Fallback".to_owned()]);

    let fs = MemoryPackageFs::new();
    let (manifest, _, diags) = parse_manifest(
        &fs,
        "",
        r#"
[package]
name = "demo"
version = "1.0.0"
role = "app"
entry = "main.fret"

[fonts.families]
"Mixed" = { files = ["fonts/latin.ttf", { path = "fonts/cjk.ttc", face_index = 2 }], fallback = ["Fallback"] }
"#,
        None,
    );
    assert!(diags.is_empty(), "{diags:#?}");
    assert_eq!(manifest.unwrap().font_families()["Mixed"], spec);
}

fn minimal_png() -> Vec<u8> {
    // 1x1 PNG header + IHDR (sufficient for asset_size extent validation)
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&1u32.to_be_bytes());
    png.extend_from_slice(&1u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0]);
    png.extend_from_slice(&[0u8; 4]);
    png
}

fn minimal_wav() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&36u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&[1, 0, 1, 0]);
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&88200u32.to_le_bytes());
    wav.extend_from_slice(&[2, 0, 16, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&0u32.to_le_bytes());
    wav
}

#[test]
fn horizontal_asset_collection_covers_sprite_nine_slice_themes_png_cursors_and_branches() {
    let png = minimal_png();
    let wav = minimal_wav();
    let mut fs = app_files(
        r#"
tokens Palette {
    hero: AssetRef<Image> = "art/hero_light.png"
}
theme Dark for Palette {
    hero = "art/hero_dark.png"
}
export component App(dark: Bool) {
    choreography tone(dark) {
        from * -> true {
            cue(dark ? "sfx/dark.wav" : "sfx/light.wav") at 0ms
        }
    }
    col(
        cursor: asset("cursors/aim.png"),
        bg_image: {
            src: dark ? "art/bg_dark.png" : "art/bg_light.png",
        },
    ) {
        sprite(src: "art/spr.png")
        nine_slice(src: "art/frame.png")
    }
}
"#,
        "",
    );
    for path in [
        "app/art/hero_light.png",
        "app/art/hero_dark.png",
        "app/art/bg_dark.png",
        "app/art/bg_light.png",
        "app/art/spr.png",
        "app/art/frame.png",
        "app/cursors/aim.png",
    ] {
        fs.insert_bytes(path, png.clone());
    }
    for path in ["app/sfx/dark.wav", "app/sfx/light.wav"] {
        fs.insert_bytes(path, wav.clone());
    }

    let output = app(&fs);
    clean(&output);
    let collected = output.asset_paths.get("app").expect("app asset paths");
    for expected in [
        "art/hero_light.png",
        "art/hero_dark.png",
        "art/bg_dark.png",
        "art/bg_light.png",
        "art/spr.png",
        "art/frame.png",
        "cursors/aim.png",
        "sfx/dark.wav",
        "sfx/light.wav",
    ] {
        assert!(
            collected.contains(expected),
            "expected `{expected}` in collected assets: {collected:?}"
        );
    }

    // Verify `cursors/aim.png` is emitted with cursor asset kind == 5.
    let b = bundle(&output, BundleRole::App);
    let section = SafeBytes::new(b.require_section(SectionKind::AssetAndFontTable));
    let asset_count = section.u32_le(0).expect("asset count") as usize;
    let mut saw_cursor_kind = false;
    for idx in 0..asset_count {
        let base = 16 + idx * 32;
        if section.u8_at(base + 28) == Some(5) {
            saw_cursor_kind = true;
        }
    }
    assert!(
        saw_cursor_kind,
        "PNG cursor asset must be emitted with kind == 5 (Cursor)"
    );
}

#[test]
fn dynamic_string_texture_keys_compile_on_media_primitives_and_loops() {
    let source = r#"
struct Item {
    id: String,
    icon: String,
    uv: (Number, Number, Number, Number),
}

export component App(
    key: String,
    maybe_key: String?,
    fallback_key: String?,
    is_boss: Bool,
    items: List<Item>,
) {
    col {
        image(key, fallback_texture: fallback_key)
        image(src: maybe_key, fallback_texture: fallback_key)
        image(image: maybe_key ?? "fallback_icon")
        image(texture: f"portraits/{key}")
        sprite(texture: key, fallback_texture: fallback_key, sampling: .nearest)
        sprite(src: is_boss ? "boss_portrait" : key)
        sprite(texture: is_boss ? key : "hero_portrait")
        nine_slice(texture: key, nine_slice: (8px, 8px, 8px, 8px), fallback_texture: fallback_key)
        nine_slice(src: maybe_key, nine_slice: { start: 4px, top: 4px, end: 4px, bottom: 4px })
        for item in items key item.id {
            sprite(
                texture: item.icon,
                uv: item.uv,
                sampling: .nearest,
                fallback_texture: fallback_key,
            )
        }
    }
}
"#;
    let output = app(&app_files(source, ""));
    clean(&output);
    assert!(output.fretb.is_some());
    assert!(
        output.asset_paths.values().all(BTreeSet::is_empty),
        "dynamic string texture keys must not require compile-time package assets: {:?}",
        output.asset_paths
    );

    // Non-string / non-AssetRef types must still be rejected.
    let bad_src = app(&app_files(
        "export component App(n: Int) { image(src: n) }",
        "",
    ));
    reject(&bad_src, "E205", "expression type");

    let bad_tex = app(&app_files(
        "export component App(n: Int) { sprite(texture: n) }",
        "",
    ));
    reject(&bad_tex, "E205", "expression type");

    let bad_fb = app(&app_files(
        "export component App(flag: Bool) { nine_slice(fallback_texture: flag) }",
        "",
    ));
    reject(&bad_fb, "E205", "expression type");
}

#[test]
fn dynamic_string_mixes_with_literal_match_and_nested_ternary_but_rejects_explicit_asset() {
    let mixed_literals = app(&app_files(
        r#"
enum Mode { Boss, Elite, Hero }

export component App(mode: Mode, a: Bool, b: Bool, dynamic_key: String, maybe_key: String?) {
    col {
        image(src: match mode {
            .Boss => "boss.png",
            .Elite => "elite.png",
            .Hero => dynamic_key,
        })
        image(src: match mode {
            .Hero => dynamic_key,
            .Boss => "boss.png",
            .Elite => null,
        })
        image(src: a ? (b ? "a.png" : "b.png") : dynamic_key)
        sprite(texture: a ? dynamic_key : (b ? "a.png" : "b.png"))
        sprite(texture: (maybe_key ?? "fallback.png"))
    }
}
"#,
        "",
    ));
    clean(&mixed_literals);
    assert!(mixed_literals.fretb.is_some());
    assert!(
        mixed_literals.asset_paths.values().all(BTreeSet::is_empty),
        "mixed literal + dynamic String branches must compile as dynamic String: {:?}",
        mixed_literals.asset_paths
    );

    // Explicit `asset("...")` must never silently downgrade to dynamic String in either arm order.
    let fs_with_asset = |source: &str| {
        let mut fs = app_files(source, "");
        fs.insert_bytes("app/hero.png", png_header(2, 2));
        app(&fs)
    };
    for source in [
        r#"export component App(c: Bool, k: String) { sprite(texture: c ? k : asset("hero.png")) }"#,
        r#"export component App(c: Bool, k: String) { sprite(texture: c ? asset("hero.png") : k) }"#,
        r#"export component App(k: String?) { sprite(texture: k ?? asset("hero.png")) }"#,
        r#"
enum Mode { A, B }
export component App(m: Mode, k: String) {
    image(src: match m { .A => k, .B => asset("hero.png") })
}
"#,
        r#"
enum Mode { A, B }
export component App(m: Mode, k: String) {
    image(src: match m { .A => asset("hero.png"), .B => k })
}
"#,
    ] {
        reject(&fs_with_asset(source), "E205", "incompatible types");
    }
}

#[test]
fn mod_overrides_cannot_bind_dynamic_string_texture_keys() {
    let mut fs = app_files(
        "export component Card() { sprite(w: 32px, h: 32px) as export part icon }",
        "",
    );
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
    package(
        &mut fs,
        "patch",
        "role = 'mod'\nentry = 'main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n",
        "@mod override Card { part icon { texture: \"dynamic_key\" } }\n",
    );
    let output = compile_package(&fs, "patch", None, &CompileOptions::default());
    reject(&output, "E412", "unknown built-in property `texture`");
}

#[test]
fn text_box_trim_keywords_validate_at_compile_time() {
    let ok = app(&app_files(
        r#"
export component App(flag: Bool) {
    col {
        text("A", text_box_trim: .auto)
        text("B", text_box_trim: .none)
        text("C", text_box_trim: .cap_alphabetic)
        text("D", text_box_trim: .cap_baseline)
        text("E", text_box_trim: null)
        text("F", text_box_trim: flag ? .cap_alphabetic : .none)
    }
}
"#,
        "",
    ));
    clean(&ok);
    assert!(ok.fretb.is_some());

    let bad_kw = app(&app_files(
        r#"export component App() { text("A", text_box_trim: .bogus) }"#,
        "",
    ));
    reject(&bad_kw, "E205", "invalid keyword for text_box_trim");

    let bad_str = app(&app_files(
        r#"export component App() { text("A", text_box_trim: "cap_alphabetic") }"#,
        "",
    ));
    reject(&bad_str, "E205", "expression type");
}
