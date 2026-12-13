use super::*;
use crate::{
    asset::{AssetUri, binding_path},
    patch::MountDelta,
};
use fret_core::{ResourceStatus, TextureResolution};
use fret_render::TextureId;

#[test]
fn root_loss_releases_bundle_subscriptions_and_handles_before_the_handle_is_dropped() {
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[package]\nname = 'retirement'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[assets]\ninclude = ['badge.png']\n");
    fs.insert_bytes(
        "badge.png",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x10\0\0\0\x10".to_vec(),
    );
    fs.insert_text(
        "main.fret",
        r#"@fret(1)
extern readonly faded: Bool
export component Main() {
    out observed: Bool = faded
    image &badge(asset("badge.png"), opacity: faded ? 0.5 : 1.0)
}
"#,
    );
    let bundle = FretBundle::compile_package(&fs, "", None, &Default::default()).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let faded = store.path("faded");
    let uri = AssetUri::new("badge.png").unwrap();
    assert!(store.set(faded, false.into()));
    let _ = store.set_texture_resolution(&uri, TextureResolution::Loading);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[faded],
                ..Default::default()
            },
        )
        .unwrap();
    let badge = mount.named_node("badge").unwrap();
    let port = mount.entry_ports()[0].port_id;
    let binding = *mount.bus.externs.keys().next().unwrap();
    let texture = store.find_path(&binding_path(&uri)).unwrap();
    assert_eq!(mount.extern_path(binding), Some(faded));
    assert_eq!(mount.output(port), Some(&false.into()));
    assert_eq!(mount.resource_status(badge), Some(ResourceStatus::Loading));
    for path in [faded, texture] {
        assert!(store.bundle_changes.has_readers(path));
    }
    assert_eq!(mount.take_delta().spawned, [badge]);

    assert!(tree.remove_subtree(mount.root()));
    assert!(mount.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert!(store.set(faded, true.into()));
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(7))));
    for path in [faded, texture] {
        assert!(!store.bundle_changes.has_readers(path));
    }
    assert_eq!(mount.named_node("badge"), None);
    assert_eq!(mount.extern_path(binding), None);
    assert_eq!(mount.output(port), None);
    assert!(mount.entry_ports().is_empty());
    assert_eq!(mount.asset_uri(&store, badge, "texture"), None);
    assert_eq!(mount.resource_status(badge), None);
    assert_eq!(mount.take_delta().removed, [badge]);
    assert!(!mount.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert_eq!(mount.take_delta(), MountDelta::default());
}
