use super::*;
use fret_core::{CursorIcon, ResourceStatus, TextureResolution, input::HapticKind};
use fret_data::{UiBlueprint, asset::AssetUri};
use fret_render::TextureId;

#[test]
fn verified_assets_follow_cascade_and_host_texture_publication() {
    const PHOTO: &str = "assets/photo.png";
    const FALLBACK: &str = "assets/fallback.png";
    let file = |width: u32| {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&16u32.to_be_bytes());
        png
    };
    let cue = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    let cursor = [
        0, 0, 2, 0, 1, 0, 16, 16, 0, 0, 4, 0, 4, 0, 8, 0, 0, 0, 22, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let compiled = UiBlueprint::from_package_files("", [
        ("fret.toml", b"[package]\nname = 'assets'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[assets]\ninclude = ['assets/*']\n".to_vec()),
        (PHOTO, file(32)),
        (FALLBACK, file(8)),
        ("assets/accept.wav", cue.to_vec()),
        ("assets/aim.cur", cursor.to_vec()),
        ("main.fret", br#"@fret(1)
const photo: AssetRef<Image> = "assets/photo.png"
const fallback: AssetRef<Image> = "assets/fallback.png"
const accept: AssetRef<Cue> = "assets/accept.wav"
const aim: AssetRef<Cursor> = "assets/aim.cur"
state shown: Bool = true
state custom: Bool = true
state use_fallback: Bool = true
export component Main() { col {
    sprite &photo(texture: photo, visible: shown) {
        when use_fallback { fallback_texture: fallback }
    }
    button &accept(cue_asset: accept, cue_haptic: .success)
    frame &canvas(cursor: .pointer) { when custom { cursor: aim } }
} }
"#.to_vec()),
    ].map(|(path, bytes)| (path.to_owned(), bytes))).unwrap().compile(&[]).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let fallback = AssetUri::new(FALLBACK).unwrap();
    let primary = AssetUri::new(PHOTO).unwrap();
    let fallback_handle = TextureId(13);
    let primary_handle = TextureId(27);
    assert!(store.set_texture_resolution(&fallback, TextureResolution::Ready(fallback_handle)));
    let mut view = compiled
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default().with(|options| options.track_changes = true),
        )
        .unwrap();
    let [photo, accept, canvas] =
        ["photo", "accept", "canvas"].map(|name| view.named_node(name).unwrap());
    let cue = view.authored_cue(&store, accept).unwrap();
    let primary_path = store.find_path(&format!("$asset::{primary}")).unwrap();
    let fallback_path = store.find_path(&format!("$asset::{fallback}")).unwrap();
    assert!(view.reads_path(primary_path));
    assert!(view.reads_path(fallback_path));
    assert_eq!(cue.cue().0, "accept");
    assert_eq!(cue.haptic(), HapticKind::Success);
    assert_eq!(
        view.node_cursor_asset(canvas),
        Some(fret_loader::blake3_128(&cursor))
    );
    assert_eq!(view.asset_uri(&store, photo, "texture"), Some(PHOTO));
    assert!(tree.is_available(photo));
    assert_eq!(
        view.asset_uri(&store, photo, "fallback_texture"),
        Some(FALLBACK)
    );
    assert_eq!(
        view.resource_status(&store, photo),
        Some(ResourceStatus::Loading)
    );
    assert_eq!(
        tree.texture_resource(photo)
            .unwrap()
            .effective_texture(None),
        Some(fallback_handle)
    );

    assert!(store.set_texture_resolution(&primary, TextureResolution::Ready(primary_handle)));
    assert_eq!(
        view.resource_status(&store, photo),
        Some(ResourceStatus::Loading)
    );
    assert!(store.set(view.state_path(None, "custom").unwrap(), false.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        view.resource_status(&store, photo),
        Some(ResourceStatus::Ready)
    );
    assert_eq!(
        tree.texture_resource(photo)
            .unwrap()
            .effective_texture(None),
        Some(primary_handle)
    );
    assert_eq!(view.node_cursor_asset(canvas), None);
    assert_eq!(
        tree.style(canvas).unwrap().cursor,
        Some(CursorIcon::Pointer)
    );

    assert!(store.set_texture_resolution(&primary, TextureResolution::Error));
    assert!(store.set(view.state_path(None, "shown").unwrap(), false.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert!(!tree.is_available(photo));
    assert_eq!(
        view.resource_status(&store, photo),
        Some(ResourceStatus::Error)
    );
    assert_eq!(
        tree.texture_resource(photo)
            .unwrap()
            .effective_texture(None),
        Some(fallback_handle)
    );
    let use_fallback = view.state_path(None, "use_fallback").unwrap();
    assert!(store.set(use_fallback, false.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert!(view.reads_path(primary_path));
    assert!(!view.reads_path(fallback_path));
    assert_eq!(
        tree.texture_resource(photo)
            .unwrap()
            .effective_texture(None),
        None
    );
    assert!(store.set(use_fallback, true.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert!(view.reads_path(fallback_path));
    assert_eq!(
        tree.texture_resource(photo)
            .unwrap()
            .effective_texture(None),
        Some(fallback_handle)
    );
}

#[test]
fn motion_declarations_track_the_applied_bundle_cascade() {
    use fret_data::PropExpr;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
state enabled: Bool = true
export component Main() { frame &target(opacity: 0.75) {
    when enabled { @transition(prop: .opacity, duration: 100ms, curve: .linear) }
} }
"#,
        &[],
    );
    let target = view.named_node("target").unwrap();
    let declarations: Vec<_> = view.style_declarations(target, "@transition").collect();
    let [entries] = declarations.as_slice() else {
        panic!("expected one active transition")
    };
    let prop = entries
        .iter()
        .find(|entry| entry.name().map(|name| name.as_str()) == Some("prop"))
        .unwrap();
    assert_eq!(prop.value(), &PropExpr::Literal("opacity".into()));
    assert!(
        entries
            .iter()
            .any(|entry| entry.name().map(|name| name.as_str()) == Some("duration"))
    );
    assert!(store.set(view.state_path(None, "enabled").unwrap(), false.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert!(
        view.style_declarations(target, "@transition")
            .next()
            .is_none()
    );
}
