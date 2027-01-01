#![cfg(feature = "source")]

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{NodeId, UiTree, runtime::ModRuntimeState};
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, FretBundle, ModArchive, MountedBundle},
};
use fret_loader::MountProfile;

const APP: &str = r#"@fret(1)
export component Main() {
    col {
        frame &first(opacity: 0.9) as export part first: Skin<Paint, Composite>
        frame &second(opacity: 0.8) as export part second: Skin<Paint, Composite>
    }
}
"#;

fn packages(overrides: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'overlay']\n");
    fs.insert_text(
        "host/fret.toml",
        "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n",
    );
    fs.insert_text("host/src/main.fret", APP);
    fs.insert_text(
        "overlay/fret.toml",
        "[package]\nname = 'overlay'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n",
    );
    fs.insert_text(
        "overlay/src/main.fret",
        format!("@fret(1)\n@mod override Main {{ {overrides} }}"),
    );
    fs
}

fn compiled_mod(overrides: &str) -> Vec<u8> {
    let compiled = compile_package(
        &packages(overrides),
        "overlay",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    compiled
        .fretpak
        .unwrap_or_else(|| panic!("{:#?}", compiled.diagnostics))
}

fn mount_app(tree: &mut UiTree, store: &mut DataStore, profile: MountProfile) -> MountedBundle {
    FretBundle::compile_package(&packages(""), "host", None, &CompileOptions::default())
        .unwrap()
        .mount(
            "Main",
            tree,
            store,
            BundleMountOptions::default().with(|options| {
                options.package = Some("host");
                options.profile = profile;
            }),
        )
        .unwrap()
}

fn visuals(tree: &UiTree, node: NodeId) -> (f32, f32) {
    let style = tree.style(node).unwrap();
    (style.opacity, style.backdrop_blur)
}

#[test]
fn mod_blur_and_layer_admission_accept_exact_limits() {
    let bytes =
        compiled_mod("part first { backdrop_blur: 7dp }; part second { backdrop_blur: 5dp }");
    let profile = MountProfile::default().with(|profile| {
        profile.max_mod_offscreen_layers = 2;
        profile.max_mod_blur_radius_dp = 7.0;
    });
    for (tight, diagnostic) in [
        (
            profile.with(|profile| profile.max_mod_offscreen_layers = 1),
            "W603",
        ),
        (
            profile.with(|profile| profile.max_mod_blur_radius_dp = 6.0),
            "E613",
        ),
    ] {
        let error = ModArchive::from_fretpak(&bytes, &tight).unwrap_err();
        assert_eq!(error.diagnostic_code(), diagnostic, "{error}");
    }
    let archive = ModArchive::from_fretpak(&bytes, &profile).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = mount_app(&mut tree, &mut store, profile);
    assert!(
        mount
            .mount_mod(&archive, &mut tree, &mut store)
            .unwrap()
            .id()
            .is_some()
    );
    mount.flush(&mut tree, &mut store).unwrap();
    for (handle, opacity, blur) in [("first", 0.9, 7.0), ("second", 0.8, 5.0)] {
        assert_eq!(
            visuals(&tree, mount.named_node(handle).unwrap()),
            (opacity, blur)
        );
    }
}

#[test]
fn a_failed_mod_reservation_preserves_prior_layers_and_can_be_retried() {
    let profile = MountProfile::default().with(|profile| profile.max_mod_offscreen_layers = 1);
    let archive = |source| ModArchive::from_fretpak(&compiled_mod(source), &profile).unwrap();
    let prior = archive("part first { backdrop_blur: 7dp; opacity: 0.7 }");
    let incoming = archive("part second { backdrop_blur: 5dp; opacity: 0.6 }");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = mount_app(&mut tree, &mut store, profile);
    let [first, second] = ["first", "second"].map(|handle| mount.named_node(handle).unwrap());
    let id = mount
        .mount_mod(&prior, &mut tree, &mut store)
        .unwrap()
        .id()
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    let watermark = mount.pool_watermark();
    let revision = store.value_revision();
    let error = mount
        .mount_mod(&incoming, &mut tree, &mut store)
        .unwrap_err();
    assert_eq!(error.diagnostic_code(), "W603", "{error}");
    assert_eq!(mount.pool_watermark(), watermark);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(tree.mod_runtime_state(id), Some(ModRuntimeState::Active));
    assert_eq!(visuals(&tree, first), (0.7, 7.0));
    assert_eq!(visuals(&tree, second), (0.8, 0.0));

    assert!(mount.unmount_mod(id, &mut tree).unwrap());
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(
        mount
            .mount_mod(&incoming, &mut tree, &mut store)
            .unwrap()
            .id()
            .is_some()
    );
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(visuals(&tree, first), (0.9, 0.0));
    assert_eq!(visuals(&tree, second), (0.6, 5.0));
}

#[test]
fn mod_mount_reserves_foreground_blur_and_contour_shadow() {
    let bytes = compiled_mod(
        "part first { filter_blur: 7dp; drop_shadow: { x: -8dp, blur: 5dp } }; part second { mask: .invert }",
    );
    let profile = MountProfile::default().with(|profile| {
        profile.max_mod_offscreen_layers = 3;
        profile.max_mod_blur_radius_dp = 7.0;
    });
    for tighter in [
        profile.with(|profile| profile.max_mod_offscreen_layers = 2),
        profile.with(|profile| profile.max_mod_blur_radius_dp = 6.0),
    ] {
        assert!(ModArchive::from_fretpak(&bytes, &tighter).is_err());
    }
    let archive = ModArchive::from_fretpak(&bytes, &profile).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = mount_app(&mut tree, &mut store, profile);
    mount.mount_mod(&archive, &mut tree, &mut store).unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    let effect = tree
        .layer_effect(mount.named_node("first").unwrap())
        .unwrap();
    assert_eq!(effect.blur, 7.0);
    let shadow = effect.drop_shadow.unwrap();
    assert_eq!((shadow.offset, shadow.blur), ([-8.0, 0.0], 5.0));
    assert_eq!(
        tree.style(mount.named_node("second").unwrap())
            .unwrap()
            .mask,
        Some(fret_render::BlendMode::DstOut)
    );
}
