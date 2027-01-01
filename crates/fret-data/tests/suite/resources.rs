use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::text::TextLayoutCache;
use fret_core::{NodeKind, NodeStyle, TextureResource, UiTree};
use fret_data::asset::{
    AssetBytes, AssetProvider, AssetRef, AssetStatus, AssetUri, CompositeAssetProvider,
    LoadOutcome, MemoryAssetProvider, load_blueprint_with_policy, poll_asset,
};
use fret_data::runtime::{BundleMountOptions, FontAssetRef, FretBundle};
use fret_data::{DataStore, MountProfile, ResourceStatus, SandboxPolicy, TextureResolution};
use fret_loader::blake3_128;
use fret_render::{Color, DrawCmd, DrawList, TextureId, UvRect};

const HERO_IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x02";
const NEXT_IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x03\0\0\0\x02";

fn image_package(source: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"
[package]
name = "images"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[assets]
include = ["assets/hero.png"]
"#,
    );
    fs.insert_text("src/main.fret", source);
    fs.insert_bytes("assets/hero.png", HERO_IMAGE.to_vec());
    fs.insert_bytes("assets/next.png", NEXT_IMAGE.to_vec());
    fs
}

#[test]
fn texture_literals_use_the_image_schema() {
    let source = r#"@fret(1)
export component Main() {
    image &hero("assets/hero.png", w: 20px, h: 20px)
    text("assets/next.png")
}
"#;
    let fs = image_package(source);
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    assert_eq!(bundle.asset_count(), 1);
    let asset = bundle.asset(0).unwrap();
    assert_eq!(asset.kind(), 2);
    assert_eq!(bundle.string(asset.path_id()), Some("assets/hero.png"));
    assert_eq!(asset.digest(), blake3_128(HERO_IMAGE));

    for wrong in [r#"row(src: "assets/hero.png")"#, "image(123)"] {
        let fs = image_package(&format!("@fret(1)\nexport component Main() {{ {wrong} }}"));
        let error =
            FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap_err();
        assert!(error.diagnostic_code().starts_with("E20"), "{error:?}");
    }
}

#[test]
fn background_image_clears_on_null_condition_skin_and_reload() {
    const SOURCE: &str = r#"@fret(1)
extern readonly clear: Bool = "clear"
skin Artwork {
    bg_image: { src: "assets/hero.png" }
    when .hover { bg_image: null }
}
export component Main() {
    col {
        row &direct(size: 10px, bg_image: null)
        row &conditional(size: 10px, bg_image: clear ? null : { src: "assets/next.png" })
        row &styled(size: 10px, skin: Artwork)
        row &retained(size: 10px, bg_image: { src: "assets/hero.png" })
    }
}
"#;
    let compile = |src| {
        FretBundle::compile_package(&image_package(src), "", None, &CompileOptions::default())
            .unwrap()
    };
    let prior = compile(SOURCE);
    let next =
        compile(&SOURCE.replace("bg_image: { src: \"assets/hero.png\" })", "bg_image: null)"));
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let clear = store.path("clear");
    assert!(store.set(clear, false.into()));
    let paths = [clear];
    let textures = [
        (blake3_128(HERO_IMAGE), TextureId(9)),
        (blake3_128(NEXT_IMAGE), TextureId(14)),
    ];
    let options = BundleMountOptions::default()
        .with_textures(&textures)
        .with_extern_paths(&paths);
    let mut mounted = prior.mount("Main", &mut tree, &mut store, options).unwrap();
    let retained = mounted.named_node("retained").unwrap();
    let styled = mounted.named_node("styled").unwrap();
    let root = mounted.root();
    let images = |tree: &mut UiTree| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([80., 80.])));
        let mut list = DrawList::new();
        extract_draw_list(
            tree,
            root,
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            1.,
            &mut list,
        );
        list.commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::Sprite { texture, .. } => Some(texture.0),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(images(&mut tree), [14, 9, 9]);
    assert!(store.set(clear, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(images(&mut tree), [9, 9]);
    tree.set_pseudo_state(styled, fret_core::PseudoState::HOVERED, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(images(&mut tree), [9]);
    mounted
        .reload(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mounted.named_node("retained"), Some(retained));
    assert!(images(&mut tree).is_empty());
    assert_eq!(mounted.lower_fault_count(), 0);
}

#[test]
fn general_asset_properties_enter_the_bundle_resource_table() {
    let fs = image_package(
        r#"@fret(1)
import { Card } from "./panels/card.fret"
export component Main() { Card(); image("assets/hero.png") }
"#,
    );
    let mut fs = fs;
    fs.insert_text(
        "src/panels/card.fret",
        r#"@fret(1)
export component Card() { row(bg_image: { src: "assets/next.png" }) }
"#,
    );
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    let mut assets: Vec<_> = (0..bundle.asset_count())
        .map(|id| {
            let asset = bundle.asset(id).unwrap();
            (
                bundle.string(asset.path_id()).unwrap(),
                asset.kind(),
                asset.decoded_bytes(),
                asset.digest(),
            )
        })
        .collect();
    assets.sort_unstable();
    assert_eq!(
        assets,
        [
            ("assets/hero.png", 2, 16, blake3_128(HERO_IMAGE)),
            ("assets/next.png", 2, 24, blake3_128(NEXT_IMAGE)),
        ]
    );
    assert_eq!(bundle.admission().texture_atlas_bytes, 40);
}

#[test]
fn scheme_paths_are_canonical_and_stay_within_their_root() {
    let base = AssetUri::new("plugin+media.v2-1://ui/./views//main.fret").unwrap();
    assert_eq!(base.scheme(), Some("plugin+media.v2-1"));
    assert_eq!(base.scheme_path(), Some("ui/views/main.fret"));
    assert_eq!(base.package_id(), None);
    assert_eq!(base.as_str(), "plugin+media.v2-1://ui/views/main.fret");
    assert_eq!(
        base.resolve(&AssetRef::new("../sprites/hero.png").unwrap())
            .unwrap()
            .as_str(),
        "plugin+media.v2-1://ui/sprites/hero.png"
    );
    assert_eq!(
        base.resolve(&AssetRef::new("@kit/assets/hero.png").unwrap())
            .unwrap()
            .as_str(),
        "@kit/assets/hero.png"
    );
    assert!(
        base.resolve(&AssetRef::new("../../hero.png").unwrap())
            .is_err()
    );
    assert_eq!(
        AssetUri::new("@kit/assets/hero.png").unwrap().scheme_path(),
        None
    );
    let scope = AssetUri::new("rt://preview").unwrap();
    assert_eq!(scope.scheme_path(), Some("preview"));
    assert_eq!(
        scope
            .resolve(&AssetRef::new("asset.fret").unwrap())
            .unwrap()
            .as_str(),
        "rt://preview/asset.fret"
    );
    assert!(
        scope
            .resolve(&AssetRef::new("../escape.fret").unwrap())
            .is_err()
    );

    for invalid in [
        "://image",
        "Asset://image",
        "1asset://image",
        "as_set://image",
        "asset://",
        "asset:///absolute",
        "asset://@org/pkg/icon.png",
        "asset://image/../escape",
        "asset://image/%2E%2E/escape",
        "asset://image\\file",
        "asset://image\0file",
        "asset://image\u{0085}file",
        "asset://image?query",
        "asset://image#fragment",
    ] {
        assert!(AssetRef::new(invalid).is_err(), "{invalid:?}");
        assert!(AssetUri::new(invalid).is_err(), "{invalid:?}");
    }
}

#[derive(Default)]
struct Probe {
    assets: MemoryAssetProvider,
    schemes: &'static [&'static str],
    fetched: Vec<String>,
}

impl AssetProvider for Probe {
    fn supports_scheme(&self, scheme: &str) -> bool {
        self.schemes.contains(&scheme)
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        self.fetched.push(uri.to_owned());
        self.assets.fetch(uri)
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        self.assets.revision(uri)
    }
}

#[test]
fn provider_status_maps_to_the_resource_lifecycle() {
    for (status, expected) in [
        (AssetStatus::Pending, ResourceStatus::Loading),
        (
            AssetStatus::Ready {
                bytes: AssetBytes::Static(b"image"),
                rev: 1,
            },
            ResourceStatus::Ready,
        ),
        (AssetStatus::NotFound, ResourceStatus::Error),
        (
            AssetStatus::Error("invalid image".into()),
            ResourceStatus::Error,
        ),
    ] {
        assert_eq!(status.resource_status(), expected);
    }
}

#[test]
fn unsupported_schemes_do_not_reach_provider_layers() {
    let uri = AssetUri::new("asset://sprites/hero.png").unwrap();
    let mut plain = Probe::default();
    assert!(matches!(
        poll_asset(&mut plain, &uri),
        AssetStatus::Error(_)
    ));
    assert!(plain.fetched.is_empty());
    let mut memory = MemoryAssetProvider::default();
    memory
        .insert(uri.as_str(), AssetBytes::Static(b"image"))
        .unwrap();
    let mut combined = CompositeAssetProvider::new(plain, memory).unwrap();
    assert!(matches!(
        poll_asset(&mut combined, &uri),
        AssetStatus::Ready { bytes, .. } if bytes.as_ref() == b"image"
    ));
    assert!(combined.primary_mut().fetched.is_empty());
}

#[test]
fn sandbox_authorizes_the_source_scheme_before_transitive_provider_fetches() {
    let mut provider = Probe {
        schemes: &["asset", "plugin+media.v2-1"],
        ..Probe::default()
    };
    let main = br#"@fret(1)
import { Card } from "./views/./library.fret"
export component Main() { Card() }
"#;
    let library = br#"@fret(1)
export import { Card } from "./card.fret"
"#;
    let card = br#"@fret(1)
export component Card() { row(w: 20px) }
"#;
    for scheme in ["asset", "plugin+media.v2-1"] {
        let entry = AssetUri::new(&format!("{scheme}://ui/main.fret")).unwrap();
        let library_uri = format!("{scheme}://ui/views/library.fret");
        let card_uri = format!("{scheme}://ui/views/card.fret");
        for (uri, bytes) in [
            (entry.as_str(), main.as_slice()),
            (&library_uri, library.as_slice()),
            (&card_uri, card.as_slice()),
        ] {
            provider
                .assets
                .insert(uri, AssetBytes::Static(bytes))
                .unwrap();
        }
        let mut policy = SandboxPolicy::default();
        policy
            .allow_asset(entry.as_str())
            .allow_scheme(format!("{scheme}://"));
        let error = load_blueprint_with_policy(&mut provider, &entry, &policy).unwrap_err();
        assert!(error.message.contains(entry.as_str()));
        assert!(provider.fetched.is_empty());

        policy.allow_scheme(scheme);
        let LoadOutcome::Ready(document) =
            load_blueprint_with_policy(&mut provider, &entry, &policy).unwrap()
        else {
            panic!("expected the authorized source graph");
        };
        let uris = [entry.as_str(), library_uri.as_str(), card_uri.as_str()];
        assert_eq!(std::mem::take(&mut provider.fetched), uris);
        assert_eq!(
            document
                .dependencies
                .iter()
                .map(|dep| dep.uri().as_str())
                .collect::<Vec<_>>(),
            uris
        );
    }
}

#[test]
fn a_tightened_source_policy_cannot_add_scheme_permissions() {
    let mut provider = Probe {
        schemes: &["asset", "rt"],
        ..Probe::default()
    };
    const SOURCE: &[u8] = b"@fret(1)\nexport component Main() { row }";
    let original = AssetUri::new("asset://ui/main.fret").unwrap();
    let replacement = AssetUri::new("rt://preview/main.fret").unwrap();
    for uri in [&original, &replacement] {
        provider
            .assets
            .insert(uri.as_str(), AssetBytes::Static(SOURCE))
            .unwrap();
    }
    let mut initial = SandboxPolicy::default();
    initial.allow_scheme("asset");
    let mut proposed = initial.clone();
    proposed.allow_scheme("rt");
    let tightened = MountProfile::sandboxed(initial)
        .tightened(&MountProfile::sandboxed(proposed))
        .to_sandbox_policy();
    assert!(matches!(
        load_blueprint_with_policy(&mut provider, &original, &tightened).unwrap(),
        LoadOutcome::Ready(_)
    ));
    let rejected = load_blueprint_with_policy(&mut provider, &replacement, &tightened).unwrap_err();
    assert!(
        rejected
            .message
            .contains("asset scheme `rt` is not allowed"),
        "{rejected}"
    );
    assert_eq!(provider.fetched, [original.as_str()]);
}

#[test]
fn sprite_and_viewport_paint_loading_ready_and_error_without_unresolved_handles() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut style = NodeStyle::default();
    style.width = Length::Px(20.0);
    style.height = Length::Px(20.0);
    let sprite = tree
        .spawn_child(
            root,
            NodeKind::Sprite {
                texture: TextureId(0),
                uv: UvRect::FULL,
                nine_slice: None,
            },
            style.clone(),
        )
        .unwrap();
    let viewport = tree
        .spawn_child(root, NodeKind::viewport(None, UvRect::FULL, false), style)
        .unwrap();
    let children = [sprite, viewport];
    let image = AssetUri::new("asset://sprites/hero.png").unwrap();
    let placeholder = store.key::<Color>("placeholder");
    let color = store.path("placeholder");
    for id in children {
        store.replace_bindings(&tree, id, [("fallback-color".into(), color, None)]);
    }
    let publish = |tree: &mut UiTree, resolution, fallback_texture| {
        for id in children {
            let fallback_color = tree
                .texture_resource(id)
                .and_then(|resource| resource.fallback_color);
            tree.set_texture_asset_resource(
                id,
                Some(image.as_str()),
                TextureResource::default().with(|resource| {
                    resource.resolution = Some(resolution);
                    resource.fallback_texture = fallback_texture;
                    resource.fallback_color = fallback_color;
                }),
            )
            .unwrap();
            assert_eq!(tree.resource_status(id), Some(resolution.status()));
        }
    };
    publish(&mut tree, TextureResolution::Loading, None);
    tree.layout(LayoutPass::new(ViewportMetrics::new([80.0, 80.0])));
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut list = DrawList::new();
    let mut commands = |tree: &UiTree| {
        extract_draw_list(tree, root, &mut text, &mut paint, 1.0, &mut list);
        list.commands().to_vec()
    };
    let assert_color = |commands: &[DrawCmd], color| {
        assert!(
            matches!(commands,
            [DrawCmd::SdfQuad { fill: first, .. }, DrawCmd::SdfQuad { fill: second, .. }]
            if *first == color && *second == color),
            "{commands:?}"
        );
    };
    let assert_texture = |commands: &[DrawCmd], texture| {
        assert!(
            matches!(commands,
            [DrawCmd::Sprite { texture: first, .. }, DrawCmd::ExternalTexture { texture: second, .. }]
            if *first == texture && *second == texture),
            "{commands:?}"
        );
    };

    assert!(store.set_typed(placeholder, Color::WHITE));
    store.flush(&mut tree);
    assert_color(&commands(&tree), Color::WHITE);
    assert!(store.set_typed(placeholder, Color::BLACK));
    store.flush(&mut tree);
    assert_color(&commands(&tree), Color::BLACK);

    let fallback = Some(TextureId(12));
    publish(&mut tree, TextureResolution::Loading, fallback);
    assert_texture(&commands(&tree), TextureId(12));
    publish(&mut tree, TextureResolution::Ready(TextureId(27)), fallback);
    assert_texture(&commands(&tree), TextureId(27));
    publish(&mut tree, TextureResolution::Error, fallback);
    assert_texture(&commands(&tree), TextureId(12));
    for resolution in [TextureResolution::Error, TextureResolution::Loading] {
        publish(&mut tree, resolution, None);
        assert_color(&commands(&tree), Color::BLACK);
    }
    for id in children {
        store.replace_bindings(&tree, id, std::iter::empty::<(_, fret_data::PathId, _)>());
        tree.set_texture_resource(id, TextureResource::default())
            .unwrap();
        assert_eq!(tree.resource_status(id), None);
    }
    assert!(commands(&tree).is_empty());
    publish(&mut tree, TextureResolution::Error, None);
    assert!(commands(&tree).is_empty());
}

#[test]
fn image_reload_uses_only_the_current_declared_digest_and_keeps_identity() {
    const SOURCE: &str = r#"@fret(1)
export component Main() { image &thumbnail("assets/hero.png", w: 20px, h: 20px) }
"#;
    let prior =
        FretBundle::compile_package(&image_package(SOURCE), "", None, &CompileOptions::default())
            .unwrap();
    let next = FretBundle::compile_package(
        &image_package(&SOURCE.replace("hero.png", "next.png")),
        "",
        None,
        &CompileOptions::default(),
    )
    .unwrap();
    let hero = [(blake3_128(HERO_IMAGE), TextureId(9))];
    let replacement = [(blake3_128(NEXT_IMAGE), TextureId(14))];
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let options = BundleMountOptions::default().with_textures(&hero);
    let mut mounted = prior.mount("Main", &mut tree, &mut store, options).unwrap();
    let root = mounted.root();
    let id = mounted.named_node("thumbnail").unwrap();
    assert!(matches!(
        tree.kind(id),
        Some(NodeKind::Sprite {
            texture: TextureId(9),
            ..
        })
    ));
    assert_eq!(tree.resource_status(id), None);

    mounted
        .reload(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mounted.root(), root);
    assert_eq!(mounted.named_node("thumbnail"), Some(id));
    assert_eq!(tree.kind(id), Some(&NodeKind::Box));
    tree.layout(LayoutPass::new(ViewportMetrics::new([80.0, 80.0])));
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut list = DrawList::new();
    extract_draw_list(&tree, root, &mut text, &mut paint, 1.0, &mut list);
    assert!(list.commands().is_empty());

    let options = BundleMountOptions::default().with_textures(&replacement);
    mounted
        .reload(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mounted.named_node("thumbnail"), Some(id));
    tree.layout(LayoutPass::new(ViewportMetrics::new([80.0, 80.0])));
    extract_draw_list(&tree, root, &mut text, &mut paint, 1.0, &mut list);
    assert!(matches!(
        list.commands(),
        [DrawCmd::Sprite {
            texture: TextureId(14),
            ..
        }]
    ));
}

#[test]
fn render_target_resolution_accepts_only_render_target_schemes() {
    let mut store = DataStore::new();
    for uri in ["rt://preview", "scene://world"] {
        let uri = AssetUri::new(uri).unwrap();
        assert_eq!(
            store.set_render_target_resolution(&uri, TextureResolution::Loading),
            Some(false)
        );
        for resolution in [
            TextureResolution::Ready(TextureId(11)),
            TextureResolution::Error,
            TextureResolution::Loading,
        ] {
            assert_eq!(
                store.set_render_target_resolution(&uri, resolution),
                Some(true)
            );
            assert_eq!(
                store.set_render_target_resolution(&uri, resolution),
                Some(false)
            );
        }
    }
    let image = AssetUri::new("asset://sprites/hero.png").unwrap();
    assert_eq!(
        store.set_render_target_resolution(&image, TextureResolution::Ready(TextureId(11))),
        None
    );
    assert!(store.set_texture_resolution(&image, TextureResolution::Ready(TextureId(11))));
    assert!(!store.set_texture_resolution(&image, TextureResolution::Ready(TextureId(11))));
}

#[test]
fn runtime_exports_font_asset_ref_and_matches_extract_ttc_face_validation_parity() {
    let make_sfnt = |units: u16, ascender: i16| -> Vec<u8> {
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
        bytes[106..108].copy_from_slice(&(-200i16).to_be_bytes());
        bytes[108..110].copy_from_slice(&100i16.to_be_bytes());
        bytes[134..136].copy_from_slice(&1u16.to_be_bytes());
        bytes
    };
    let pack_ttc = |faces: &[&[u8]], version: u32| -> Vec<u8> {
        let header_len = 12 + faces.len() * 4 + if version == 0x0002_0000 { 12 } else { 0 };
        let mut dir_cursor = header_len;
        let mut dir_offsets = Vec::with_capacity(faces.len());
        for face in faces {
            let n = u16::from_be_bytes([face[4], face[5]]) as usize;
            dir_offsets.push(dir_cursor as u32);
            dir_cursor += 12 + n * 16;
        }
        let payload_base = (dir_cursor + 3) & !3;
        let mut dirs = Vec::new();
        let mut payloads = Vec::new();
        for face in faces {
            let n = u16::from_be_bytes([face[4], face[5]]) as usize;
            dirs.extend_from_slice(&face[..12]);
            for i in 0..n {
                let rec = &face[12 + i * 16..12 + (i + 1) * 16];
                let off = u32::from_be_bytes(rec[8..12].try_into().unwrap()) as usize;
                let len = u32::from_be_bytes(rec[12..16].try_into().unwrap()) as usize;
                let abs_off = (payload_base + payloads.len()) as u32;
                dirs.extend_from_slice(&rec[..8]);
                dirs.extend_from_slice(&abs_off.to_be_bytes());
                dirs.extend_from_slice(&(len as u32).to_be_bytes());
                payloads.extend_from_slice(&face[off..off + len]);
                let pad = (4 - (len & 3)) & 3;
                payloads.resize(payloads.len() + pad, 0);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"ttcf");
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&(faces.len() as u32).to_be_bytes());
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
    };

    // P2-7: External caller names `fret_data::runtime::FontAssetRef` directly.
    let f0 = make_sfnt(1_000, 800);
    let f1 = make_sfnt(2_048, 1_800);
    let valid_ttc = pack_ttc(&[&f0, &f1], 0x0002_0000);
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"
[package]
name = "ttc_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[fonts.families]
"SC" = { files = [{ path = "fonts/cjk.ttc", face_index = 0 }], fallback = ["TC"] }
"TC" = { files = [{ path = "fonts/cjk.ttc", face_index = 1 }], fallback = ["SC"] }
"#,
    );
    fs.insert_text(
        "src/main.fret",
        "@fret(1)\nexport component Main() { col { text(\"a\", font_family: \"SC\"); text(\"b\", font_family: \"TC\") } }\n",
    );
    fs.insert_bytes("fonts/cjk.ttc", valid_ttc.clone());
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    let sc_faces: Vec<FontAssetRef> = bundle.font_asset_faces(0).unwrap();
    let tc_faces: Vec<FontAssetRef> = bundle.font_asset_faces(1).unwrap();
    assert_eq!(sc_faces, vec![FontAssetRef::new(0, 0)]);
    assert_eq!(tc_faces, vec![FontAssetRef::new(0, 1)]);

    // P1-2: Cross-module parity — compiler and `fret_render::extract_ttc_face` agree on every
    // malformed and valid TTC/SFNT boundary case.
    let compile_single_face = |font_bytes: Vec<u8>, face_index: u32| -> bool {
        let mut pfs = MemoryPackageFs::new();
        pfs.insert_text(
            "fret.toml",
            format!(
                "[package]\nname = 'p'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[fonts.families]\n\"F\" = {{ files = [{{ path = 'fonts/f.ttc', face_index = {face_index} }}], fallback = ['F'] }}\n"
            ),
        );
        pfs.insert_text(
            "src/main.fret",
            "@fret(1)\nexport component Main() { text(\"x\", font_family: \"F\") }\n",
        );
        pfs.insert_bytes("fonts/f.ttc", font_bytes);
        FretBundle::compile_package(&pfs, "", None, &CompileOptions::default()).is_ok()
    };

    // Case 1: valid v2 TTC face 0 and face 1 -> both accept.
    for idx in [0u32, 1] {
        assert!(fret_render::extract_ttc_face(&valid_ttc, idx).is_ok());
        assert!(compile_single_face(valid_ttc.clone(), idx));
    }

    // Case 2: duplicate table tags (head + hhea + dup name) -> both reject.
    let mut dup_tags = f0.clone();
    dup_tags.resize(200, 0);
    // Rebuild 4-table standalone: head, hhea, name, name.
    let mut dup_sfnt = vec![0u8; 200];
    dup_sfnt[..12].copy_from_slice(b"\0\x01\0\0\0\x04\0\x40\0\x02\0\0");
    let head_off = 12 + 4 * 16;
    let hhea_off = head_off + 56;
    let name_off = hhea_off + 36;
    dup_sfnt[12..16].copy_from_slice(b"head");
    dup_sfnt[20..24].copy_from_slice(&(head_off as u32).to_be_bytes());
    dup_sfnt[24..28].copy_from_slice(&54u32.to_be_bytes());
    dup_sfnt[28..32].copy_from_slice(b"hhea");
    dup_sfnt[36..40].copy_from_slice(&(hhea_off as u32).to_be_bytes());
    dup_sfnt[40..44].copy_from_slice(&36u32.to_be_bytes());
    for i in 2..4 {
        let r = 12 + i * 16;
        dup_sfnt[r..r + 4].copy_from_slice(b"name");
        dup_sfnt[r + 8..r + 12].copy_from_slice(&(name_off as u32).to_be_bytes());
        dup_sfnt[r + 12..r + 16].copy_from_slice(&4u32.to_be_bytes());
    }
    dup_sfnt[head_off + 18..head_off + 20].copy_from_slice(&1000u16.to_be_bytes());

    // Case 3: OOB sibling table alongside valid head+hhea -> both reject.
    let mut oob_sibling = dup_sfnt.clone();
    oob_sibling[12 + 3 * 16..12 + 3 * 16 + 4].copy_from_slice(b"post");
    oob_sibling[12 + 3 * 16 + 8..12 + 3 * 16 + 12].copy_from_slice(&500u32.to_be_bytes());

    // Case 4: short head (< 54 B) -> both reject.
    let mut short_head = f0.clone();
    short_head[24..28].copy_from_slice(&53u32.to_be_bytes());

    // Case 5: invalid DSIG v2 (non-zero dsigLength with dsigTag == 0) -> both reject.
    let mut bad_dsig = valid_ttc.clone();
    bad_dsig[24..28].copy_from_slice(&16u32.to_be_bytes());

    // Case 6: overlapping face directory (table_directory_offset < ttc_header_end) -> both reject.
    let mut overlap_dir = valid_ttc.clone();
    overlap_dir[12..16].copy_from_slice(&16u32.to_be_bytes());

    // Case 7: `typ1` magic rejected everywhere -> both reject.
    let mut typ1 = f0.clone();
    typ1[..4].copy_from_slice(b"typ1");

    // Case 8: amplification bomb (200 aliasing tables including valid head + hhea) -> both reject.
    let num_tables = 200u16;
    let mut bomb = Vec::new();
    bomb.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10");
    bomb.extend_from_slice(b"\0\x01\0\0");
    bomb.extend_from_slice(&num_tables.to_be_bytes());
    bomb.extend_from_slice(&[0u8; 6]);
    let shared_off = (16 + 12 + usize::from(num_tables) * 16) as u32;
    for i in 0..num_tables {
        let tag = match i {
            0 => *b"head",
            1 => *b"hhea",
            _ => [b'A', b'B', b'A' + (i / 26) as u8, b'A' + (i % 26) as u8],
        };
        bomb.extend_from_slice(&tag);
        bomb.extend_from_slice(&0u32.to_be_bytes());
        bomb.extend_from_slice(&shared_off.to_be_bytes());
        bomb.extend_from_slice(&1000u32.to_be_bytes());
    }
    bomb.resize(shared_off as usize + 1000, 0);
    bomb[shared_off as usize + 18..shared_off as usize + 20]
        .copy_from_slice(&1000u16.to_be_bytes());

    for (label, bad_bytes) in [
        ("dup_tags", dup_sfnt),
        ("oob_sibling", oob_sibling),
        ("short_head", short_head),
        ("bad_dsig", bad_dsig),
        ("overlap_dir", overlap_dir),
        ("typ1", typ1),
        ("amplification_bomb", bomb),
    ] {
        assert!(
            fret_render::extract_ttc_face(&bad_bytes, 0).is_err(),
            "{label}: extractor must reject"
        );
        assert!(
            !compile_single_face(bad_bytes, 0),
            "{label}: compiler must reject in parity with extractor"
        );
    }
}
