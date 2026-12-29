//! Resource publication and presentation reload through verified v1 bundles.

#![cfg(feature = "source")]

use fret_core::{
    AtlasRegion, NodeId, NodeKind, ResourceStatus, TextureResolution, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiBlueprint,
    asset::AssetUri,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_render::{DrawCmd, DrawList, TextureId, UvRect};

const FIRST: &str = "assets/first.png";
const SECOND: &str = "assets/second.png";
const PACKED: &str = "assets/packed.png";
const FIRST_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x10\0\0\0\x10";
const SECOND_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x08\0\0\0\x10";
const PACKED_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x20\0\0\0\x10";

fn blueprint(source: &str) -> UiBlueprint {
    const MANIFEST: &str = "[package]\nname = 'resource_projection'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[assets]\ninclude = ['assets/*']\n";
    UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml", MANIFEST.as_bytes()),
            ("main.fret", source.as_bytes()),
            (FIRST, FIRST_PNG),
            (SECOND, SECOND_PNG),
            (PACKED, PACKED_PNG),
        ]
        .map(|(path, bytes)| (path.to_owned(), bytes.to_vec())),
    )
    .unwrap()
}

fn background_textures(tree: &mut UiTree, root: NodeId) -> Vec<TextureId> {
    tree.layout(LayoutPass::new(ViewportMetrics::new([160.0, 180.0])));
    let mut list = DrawList::new();
    extract_draw_list(
        tree,
        root,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    list.commands()
        .iter()
        .filter_map(|command| match command {
            DrawCmd::Sprite {
                texture,
                paint: Some(paint),
                ..
            } if list.texture_bg_image(*paint).is_some() => Some(*texture),
            _ => None,
        })
        .collect()
}

#[test]
fn tree_flush_updates_compiled_textures_and_defers_hidden_ancestors() {
    use fret_data::patch::mount_blueprint;

    let source = blueprint(
        r#"@fret(1)
extern readonly show_background: Bool
export component Main() {
    col &shown { image &photo("assets/first.png", size: 24px) }
    col &hidden { image &later("assets/first.png", size: 24px) }
    image &unrelated("assets/second.png", size: 24px)
    frame(size: 24px) {
        when show_background { bg_image: { src: asset("assets/packed.png") } }
    }
}
"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [first, second, packed] = [FIRST, SECOND, PACKED].map(|path| AssetUri::new(path).unwrap());
    let show_background = store.key::<bool>("show_background");
    assert!(store.set_typed(show_background, true));
    let _ = store.set_texture_resolution(&first, TextureResolution::Loading);
    let _ = store.set_texture_resolution(&second, TextureResolution::Loading);
    let mut mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let [photo, later, unrelated, hidden] =
        ["photo", "later", "unrelated", "hidden"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(tree.resource_status(photo), Some(ResourceStatus::Loading));
    assert_eq!(tree.resource_status(later), Some(ResourceStatus::Loading));
    tree.set_control_hidden(hidden, true);
    let ready = TextureResolution::Ready(TextureId(21));
    assert!(store.set_texture_resolution(&first, ready));
    assert_eq!(store.flush(&mut tree).bindings_patched, 1);
    assert_eq!(
        tree.texture_resource(photo).unwrap().resolution,
        Some(ready)
    );
    assert_eq!(
        mount.resource_status(&store, photo),
        Some(ResourceStatus::Ready)
    );
    assert_eq!(tree.resource_status(later), Some(ResourceStatus::Loading));
    assert_eq!(
        tree.resource_status(unrelated),
        Some(ResourceStatus::Loading)
    );
    assert_eq!(store.flush(&mut tree).bindings_patched, 0);

    tree.set_control_hidden(hidden, false);
    assert_eq!(store.flush(&mut tree).bindings_patched, 1);
    assert_eq!(
        tree.texture_resource(later).unwrap().resolution,
        Some(ready)
    );
    assert_eq!(
        mount.resource_status(&store, later),
        Some(ResourceStatus::Ready)
    );
    assert_eq!(store.flush(&mut tree).bindings_patched, 0);

    assert!(background_textures(&mut tree, mount.root()).is_empty());
    let background = TextureId(22);
    assert!(store.set_texture_resolution(&packed, TextureResolution::Ready(background)));
    assert_eq!(store.flush(&mut tree).bindings_patched, 1);
    assert_eq!(background_textures(&mut tree, mount.root()), [background]);
    assert!(store.set_typed(show_background, false));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(background_textures(&mut tree, mount.root()).is_empty());
}

#[test]
fn tree_flush_defers_texture_updates_under_suspended_ancestors() {
    use fret_data::patch::{SubtreeBindings, mount_blueprint};

    let source = blueprint(
        r#"@fret(1)
export component Main() {
    col &panel { frame { image &photo("assets/first.png", size: 24px) } }
    image &peer("assets/first.png", size: 24px)
}
"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let uri = AssetUri::new(FIRST).unwrap();
    let _ = store.set_texture_resolution(&uri, TextureResolution::Loading);
    let mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let [panel, photo, peer] =
        ["panel", "photo", "peer"].map(|name| mount.named_node(name).unwrap());
    assert!(tree.is_painted(photo));
    assert_eq!(tree.resource_status(photo), Some(ResourceStatus::Loading));
    assert!(mount.set_subtree_bindings(&mut store, panel, SubtreeBindings::Suspend));
    let ready = TextureResolution::Ready(TextureId(57));
    assert!(store.set_texture_resolution(&uri, ready));
    assert_eq!(store.flush(&mut tree).bindings_patched, 1);
    assert_eq!(tree.resource_status(photo), Some(ResourceStatus::Loading));
    assert_eq!(tree.texture_resource(peer).unwrap().resolution, Some(ready));
    assert_eq!(store.flush(&mut tree).bindings_patched, 0);

    assert!(mount.set_subtree_bindings(&mut store, panel, SubtreeBindings::FollowVisibility));
    assert_eq!(store.flush(&mut tree).bindings_patched, 1);
    assert_eq!(
        tree.texture_resource(photo).unwrap().resolution,
        Some(ready)
    );
    assert_eq!(store.flush(&mut tree).bindings_patched, 0);
}

#[test]
fn store_texture_publication_visits_only_current_uri_readers() {
    let program = blueprint(r#"@fret(1)
extern readonly alternate: Bool
skin First { bg_image: { src: asset("assets/first.png") } }
skin Second { bg_image: { src: asset("assets/second.png") } }
export component Main() {
    col {
        image &photo("assets/first.png", size: 24px) {
            when alternate { src: asset("assets/second.png") }
        }
        frame &first_skin(size: 24px, skin: First) {
            when alternate { bg_image: { src: asset("assets/second.png") } }
        }
        frame &second_skin(size: 24px, skin: Second)
        image &other("assets/second.png", size: 24px)
        sprite &fallback(texture: asset("assets/second.png"), fallback_texture: asset("assets/first.png"), size: 24px)
        sprite &packed(texture: asset("assets/packed.png"), size: 24px)
    }
}
"#).compile(&[]).unwrap();
    let bundle =
        FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let alternate = store.path("alternate");
    assert!(store.set(alternate, false.into()));
    let [first, second, packed] = [FIRST, SECOND, PACKED].map(|path| AssetUri::new(path).unwrap());
    let [initial, changed, direct] = [TextureId(11), TextureId(12), TextureId(13)];
    let textures = [
        (fret_loader::blake3_128(FIRST_PNG), TextureId(0)),
        (fret_loader::blake3_128(PACKED_PNG), direct),
    ];
    assert!(store.set_texture_resolution(&first, TextureResolution::Ready(initial)));
    let _ = store.set_texture_resolution(&second, TextureResolution::Loading);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[alternate])
                .with_textures(&textures),
        )
        .unwrap();
    let [photo, other, fallback, sprite] =
        ["photo", "other", "fallback", "packed"].map(|name| mount.named_node(name).unwrap());
    let flush = |mount: &mut fret_data::runtime::MountedBundle,
                 tree: &mut UiTree,
                 store: &mut DataStore,
                 nodes| {
        mount.flush(tree, store).unwrap();
        assert_eq!(mount.last_flush_node_count(), nodes);
    };
    let effective = |tree: &UiTree, node| {
        tree.texture_resource(node)
            .and_then(|resource| resource.effective_texture(None))
    };
    assert_eq!(effective(&tree, photo), Some(initial));

    assert!(store.set_texture_resolution(&first, TextureResolution::Ready(changed)));
    flush(&mut mount, &mut tree, &mut store, 3);
    assert_eq!(effective(&tree, photo), Some(changed));
    assert_eq!(effective(&tree, fallback), Some(changed));
    assert_eq!(effective(&tree, other), None);
    assert_eq!(background_textures(&mut tree, mount.root()), [changed]);

    assert!(store.set_texture_resolution(&packed, TextureResolution::Ready(changed)));
    flush(&mut mount, &mut tree, &mut store, 0);
    assert!(
        matches!(tree.kind(sprite), Some(NodeKind::Sprite { texture, .. }) if *texture == direct)
    );

    assert!(store.set(alternate, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(effective(&tree, photo), None);
    assert!(store.set_texture_resolution(&first, TextureResolution::Error));
    flush(&mut mount, &mut tree, &mut store, 1);
    assert_eq!(tree.resource_status(photo), Some(ResourceStatus::Loading));
    assert_eq!(effective(&tree, fallback), None);

    assert!(store.set_texture_resolution(&second, TextureResolution::Ready(initial)));
    flush(&mut mount, &mut tree, &mut store, 5);
    for node in [photo, other, fallback] {
        assert_eq!(effective(&tree, node), Some(initial));
    }
    assert_eq!(
        background_textures(&mut tree, mount.root()),
        [initial, initial]
    );
}

#[test]
fn store_sprite_atlas_binding_follows_asset_uri_and_yields_to_digest() {
    let program = blueprint(
        r#"@fret(1)
extern alternate: Bool
export component Main() {
    sprite &badge(texture: asset("assets/first.png"), size: 24dp) {
        when alternate { texture: asset("assets/second.png") }
    }
}
"#,
    )
    .compile(&[])
    .unwrap();
    let bundle =
        FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();
    let uris = [FIRST, SECOND].map(|path| AssetUri::new(path).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let alternate = store.path("alternate");
    assert!(store.set(alternate, false.into()));
    let _ = store.set_texture_resolution(&uris[0], TextureResolution::Loading);
    let extern_paths = &[alternate];
    let options = BundleMountOptions::default().with_extern_paths(extern_paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let badge = mount.named_node("badge").unwrap();
    let occupant = tree.occupant_id(badge).unwrap();
    assert_eq!(tree.resource_status(badge), Some(ResourceStatus::Loading));

    let region = |u0, u1, width| AtlasRegion {
        uv: UvRect {
            u0,
            v0: 0.0,
            u1,
            v1: 1.0,
        },
        source_size: [width, 16],
        trim_offset: [0, 0],
        visible_size: [width, 16],
        rotated: false,
        nine_slice: None,
    };
    let regions = [region(0.0, 0.5, 16), region(0.5, 0.75, 8)];
    let page = TextureId(27);
    let ready = TextureResolution::Ready(page);
    #[cfg(feature = "atlas")]
    let atlas = fret_data::atlas::ResourceMap::from_tex_packer(
        &AssetUri::new("assets/packed.json").unwrap(),
        br#"{
            "pages": [{"id":0,"width":32,"height":16,"image":"page.png","frames":[
                {"key":"first","frame":{"x":0,"y":0,"w":16,"h":16}},
                {"key":"second","frame":{"x":16,"y":0,"w":8,"h":16}}
            ]}]
        }"#,
    )
    .unwrap();
    #[cfg(feature = "atlas")]
    let descriptors = [
        atlas.sprite_texture(&uris[0], "first").unwrap(),
        atlas.sprite_texture(&uris[1], "second").unwrap(),
    ];
    #[cfg(feature = "atlas")]
    let bind_region = |tree: &mut UiTree, index: usize| {
        descriptors[index]
            .bind_region(tree, occupant, ready)
            .unwrap()
    };
    #[cfg(not(feature = "atlas"))]
    let bind_region = |tree: &mut UiTree, index: usize| {
        tree.publish_sprite_atlas(
            occupant,
            Some(uris[index].as_str()),
            fret_core::TextureResource {
                resolution: Some(ready),
                ..Default::default()
            },
            regions[index],
        )
        .unwrap()
    };

    assert!(store.set_texture_resolution(&uris[0], ready));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.texture_resource(badge).unwrap().resolution,
        Some(ready)
    );
    assert!(bind_region(&mut tree, 0));
    assert_eq!(tree.atlas_region(badge), Some(&regions[0]));

    assert!(store.set_texture_resolution(&uris[1], ready));
    assert!(store.set(alternate, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.occupant_id(badge), Some(occupant));
    assert_eq!(
        tree.texture_resource(badge).unwrap().resolution,
        Some(ready)
    );
    assert_eq!(tree.atlas_region(badge), None);
    assert!(!bind_region(&mut tree, 0));
    assert!(bind_region(&mut tree, 1));
    assert_eq!(tree.atlas_region(badge), Some(&regions[1]));

    let textures = [(fret_loader::blake3_128(SECOND_PNG), page)];
    mount
        .reload(
            &bundle,
            "Main",
            &mut tree,
            &mut store,
            options.with_textures(&textures),
        )
        .unwrap();
    assert_eq!(mount.named_node("badge"), Some(badge));
    assert_eq!(tree.occupant_id(badge), Some(occupant));
    assert_eq!(tree.texture_resource(badge), None);
    assert_eq!(tree.atlas_region(badge), None);
    assert!(!bind_region(&mut tree, 1));

    assert!(store.set_texture_resolution(&uris[1], TextureResolution::Ready(TextureId(39))));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.resource_status(badge), None);
    assert!(matches!(tree.kind(badge), Some(NodeKind::Sprite { texture, .. }) if *texture == page));
}

#[cfg(feature = "hot-reload")]
#[test]
fn presentation_reload_preserves_unresolved_image_readback() {
    use fret_data::patch::{mount_blueprint, patch_blueprint};

    const SOURCE: &str = r#"@fret(1)
export component Main() {
    col {
        frame(size: 24dp)
        image &preview("assets/first.png", size: 24dp, opacity: 0.5)
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount =
        mount_blueprint(&mut tree, &mut store, blueprint(SOURCE), "Main", None).unwrap();
    let preview = mount.named_node("preview").unwrap();
    let occupant = tree.occupant_id(preview).unwrap();
    assert_eq!(tree.kind(preview), Some(&NodeKind::Box));
    assert_eq!(mount.asset_uri(&store, preview, "src"), Some(FIRST));
    assert_eq!(
        mount.resource_status(&store, preview),
        Some(ResourceStatus::Loading)
    );

    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        blueprint(&SOURCE.replace("opacity: 0.5", "opacity: 0.75")),
    )
    .unwrap();
    assert_eq!(mount.named_node("preview"), Some(preview));
    assert_eq!(tree.occupant_id(preview), Some(occupant));
    assert_eq!(tree.style(preview).unwrap().opacity, 0.75);
    assert_eq!(tree.kind(preview), Some(&NodeKind::Box));
    assert_eq!(mount.asset_uri(&store, preview, "src"), Some(FIRST));
    assert_eq!(
        mount.resource_status(&store, preview),
        Some(ResourceStatus::Loading)
    );

    let uri = AssetUri::new(FIRST).unwrap();
    let ready = TextureResolution::Ready(TextureId(15));
    assert!(store.set_texture_resolution(&uri, ready));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.occupant_id(preview), Some(occupant));
    assert_eq!(mount.asset_uri(&store, preview, "src"), Some(FIRST));
    assert_eq!(
        mount.resource_status(&store, preview),
        Some(ResourceStatus::Ready)
    );
    assert_eq!(
        tree.texture_resource(preview).unwrap().resolution,
        Some(ready)
    );
}

#[test]
fn hidden_textures_publish_through_structure_changes_and_draw_on_show() {
    use fret_core::{
        layout::{LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        text::TextLayoutCache,
    };
    use fret_data::patch::mount_blueprint;
    use fret_render::{DrawCmd, DrawList};

    let source = blueprint(
        r#"@fret(1)
extern readonly shown: Bool
extern readonly add_badge: Bool
export component Main() {
    col {
        col &gallery(visible: shown) {
            col { image &photo("assets/first.png", size: 24px) }
            if add_badge {
                sprite &badge(texture: asset("assets/second.png"), size: 24px)
            }
        }
    }
}
"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.key::<bool>("shown");
    let add_badge = store.key::<bool>("add_badge");
    assert!(store.set_typed(shown, false));
    assert!(store.set_typed(add_badge, false));
    let mut mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let photo = mount.named_node("photo").unwrap();
    let occupant = tree.occupant_id(photo).unwrap();
    assert!(mount.named_node("badge").is_none());
    assert!(!tree.is_available(photo));
    assert_eq!(mount.asset_uri(&store, photo, "src"), Some(FIRST));
    assert_eq!(
        mount.resource_status(&store, photo),
        Some(ResourceStatus::Loading)
    );

    let [first, second] = [FIRST, SECOND].map(|path| AssetUri::new(path).unwrap());
    assert!(store.set_texture_resolution(&first, TextureResolution::Error));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!tree.is_available(photo));
    assert_eq!(tree.resource_status(photo), Some(ResourceStatus::Error));
    assert_eq!(
        mount.resource_status(&store, photo),
        Some(ResourceStatus::Error)
    );

    let [first_page, second_page] = [TextureId(51), TextureId(52)];
    assert!(store.set_texture_resolution(&first, TextureResolution::Ready(first_page)));
    assert!(store.set_texture_resolution(&second, TextureResolution::Ready(second_page)));
    assert!(store.set_typed(add_badge, true));
    mount.flush(&mut tree, &mut store).unwrap();
    let badge = mount.named_node("badge").unwrap();
    assert_eq!(mount.named_node("photo"), Some(photo));
    assert_eq!(tree.occupant_id(photo), Some(occupant));
    for (id, property, uri, page) in [
        (photo, "src", FIRST, first_page),
        (badge, "texture", SECOND, second_page),
    ] {
        assert!(!tree.is_available(id));
        assert_eq!(mount.asset_uri(&store, id, property), Some(uri));
        assert_eq!(
            mount.resource_status(&store, id),
            Some(ResourceStatus::Ready)
        );
        assert_eq!(
            tree.texture_resource(id).unwrap().resolution,
            Some(TextureResolution::Ready(page))
        );
    }

    assert!(store.set_typed(shown, true));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!([photo, badge].into_iter().all(|id| tree.is_available(id)));
    tree.layout(LayoutPass::new(ViewportMetrics::new([80.0, 80.0])));
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        mount.root(),
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert!(matches!(
        draw.commands(),
        [DrawCmd::Sprite { texture: first, .. }, DrawCmd::Sprite { texture: second, .. }]
            if [*first, *second] == [first_page, second_page]
    ));
}

#[test]
fn keyed_media_rows_refresh_survivors_and_new_readers_after_shrink() {
    use fret_data::UiValue;
    for body in [
        r#"frame(size: 16px, bg_image: { src: asset("assets/first.png") })"#,
        "frame(size: 16px, skin: Thumbnail)",
        r#"sprite(texture: asset("assets/first.png"), size: 16px)"#,
    ] {
        let source = r#"@fret(1)
extern readonly items: List<Int>
skin Thumbnail { bg_image: { src: asset("assets/first.png") } }
export component Main() { col &table { for item in items key item { BODY } } }
"#
        .replace("BODY", body);
        let program = blueprint(&source).compile(&[]).unwrap();
        let bundle =
            FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let uri = AssetUri::new(FIRST).unwrap();
        let items = store.path("items");
        let list = |count| UiValue::from((0..count).map(UiValue::I64).collect::<Vec<_>>());
        assert!(store.set(items, list(3)));
        assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(20))));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[items]),
            )
            .unwrap();
        let parent = mount.named_node("table").unwrap();
        for (count, texture) in [(1, TextureId(21)), (0, TextureId(22)), (2, TextureId(23))] {
            assert!(store.set(items, list(count)));
            mount.flush(&mut tree, &mut store).unwrap();
            let ready = TextureResolution::Ready(texture);
            assert!(store.set_texture_resolution(&uri, ready));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.children(parent).len(), count as usize);
            if body.starts_with("sprite") {
                for &child in tree.children(parent) {
                    assert_eq!(
                        tree.texture_resource(child).unwrap().resolution,
                        Some(ready)
                    );
                }
            } else {
                assert_eq!(
                    background_textures(&mut tree, mount.root()),
                    vec![texture; count as usize]
                );
            }
        }
    }
}
