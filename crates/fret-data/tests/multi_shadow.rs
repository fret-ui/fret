#![cfg(feature = "source")]

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{UiTree, behaviors::MotionProperty, runtime::ModRuntimeState};
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, FretBundle, ModArchive},
};
use fret_loader::MountProfile;

#[test]
fn ordered_layers_defaults_typed_records_and_clearing() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Layer { offset_y: Length, color: Color, blur: Length }
extern readonly clear: Bool = "clear"
export component Main(layers: List<Layer> = [{ offset_y: 7px, color: #fff, blur: 5px }]) {
    col {
        frame &stacked(box_shadow: [
            { offset_y: 1px, color: #f00, blur: 2px },
            { inset: true, color: #0f0, offset_x: -3px },
            { spread: 4px, color: #00f },
            { color: #fff, blur: 8px },
        ]) { when (clear) { box_shadow: [] } }
        frame &typed(box_shadow: clear ? [] : layers)
        frame &single(box_shadow: clear ? null : { color: #fff })
        frame &mixed(box_shadow: clear ? {color: #fff} : [{color:#000}, {color:#fff}])
    }
}"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let clear = store.path("clear");
    assert!(store.set(clear, false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[clear]),
        )
        .unwrap();
    let [stacked, typed, single, mixed] =
        ["stacked", "typed", "single", "mixed"].map(|name| mount.named_node(name).unwrap());
    let shadows = |tree: &UiTree, id| {
        tree.style(id)
            .unwrap()
            .decoration
            .unwrap_or_default()
            .shadows
    };
    let layers = shadows(&tree, stacked);
    assert_eq!(layers.len(), 4);
    assert_eq!(
        (layers[0].offset, layers[0].blur, layers[0].color.r),
        ([0.0, 1.0], 2.0, 1.0)
    );
    assert!(layers[1].inset);
    assert_eq!((layers[1].offset, layers[1].color.g), ([-3.0, 0.0], 1.0));
    assert_eq!((layers[2].spread, layers[2].color.b), (4.0, 1.0));
    assert_eq!(layers[3].blur, 8.0);
    let named = shadows(&tree, typed);
    assert_eq!(named.len(), 1);
    assert_eq!((named[0].offset, named[0].blur), ([0.0, 7.0], 5.0));
    assert_eq!(shadows(&tree, single).len(), 1);
    assert_eq!(shadows(&tree, mixed).len(), 2);
    assert!(store.set(clear, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    for id in [stacked, typed, single] {
        assert!(shadows(&tree, id).is_empty());
    }
    assert_eq!(shadows(&tree, mixed).len(), 1);
}

#[test]
fn dynamic_list_is_bounded_and_idle_frames_do_not_allocate() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Layer { color: Color, spread: Length }
export component Main(layers: List<Layer>? = [
    {color: #000, spread: 1px}, {color: #000, spread: 2px}, {color: #000, spread: 3px},
    {color: #000, spread: 4px}, {color: #000, spread: 5px},
]) {
    frame &panel(box_shadow: layers)
}"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let style = tree.style(mount.named_node("panel").unwrap()).unwrap();
    let layers = style.decoration.unwrap().shadows;
    assert_eq!(
        layers.iter().map(|layer| layer.spread).collect::<Vec<_>>(),
        [1.0, 2.0, 3.0, 4.0]
    );
    mount.flush(&mut tree, &mut store).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0);
}

#[test]
fn motion_samples_first_matching_layer_and_defaults_missing_polarity() {
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
keyframes lift {
    from { box_shadow: [{ inset: true, color: #fff, offset_y: 8px }, { color: #000, offset_y: 2px }, { color: #000, offset_y: 22px }] }
    to { box_shadow: [{ color: #000, offset_y: 6px }] }
}
export component Main() {
    frame &panel(size: 20px) @animation(frames: lift, track: "lift", duration: 1s, fill: .forwards, curve: .linear)
}"#).unwrap();
    let mut tree = UiTree::new();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    assert!(tree.tick_animations(0.25));
    for (lane, expected) in [
        (MotionProperty::ShadowOffsetY, 3.0),
        (MotionProperty::InsetShadowOffsetY, 6.0),
    ] {
        assert_eq!(tree.motion_sample(panel, lane).unwrap()[0], expected);
    }
}

#[test]
fn mod_reserves_each_positive_blur_and_the_peak_radius() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'overlay']\n");
    fs.insert_text("host/fret.toml", "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n");
    fs.insert_text(
        "host/src/main.fret",
        r#"@fret(1)
export component Main() { frame &panel(size: 20px) as export part panel: Skin<Paint, Composite> }
export component Repeated() { col { Main(); Main() } }"#,
    );
    fs.insert_text("overlay/fret.toml", "[package]\nname = 'overlay'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n");
    fs.insert_text("overlay/src/main.fret", r#"@fret(1)
@mod override Main { part panel { box_shadow: [
    { color: #000, blur: 2dp }, { inset: true, color: #fff }, { color: #000, blur: 7dp, inset: true }
] } }"#);
    let output = compile_package(
        &fs,
        "overlay",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let bytes = output
        .fretpak
        .unwrap_or_else(|| panic!("{:#?}", output.diagnostics));
    let profile = MountProfile::default().with(|profile| {
        profile.max_mod_offscreen_layers = 2;
        profile.max_mod_blur_radius_dp = 7.0;
    });
    for tighter in [
        profile.with(|p| p.max_mod_offscreen_layers = 1),
        profile.with(|p| p.max_mod_blur_radius_dp = 6.0),
    ] {
        assert!(ModArchive::from_fretpak(&bytes, &tighter).is_err());
    }
    let archive = ModArchive::from_fretpak(&bytes, &profile).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let host = FretBundle::compile_package(&fs, "host", None, &CompileOptions::default()).unwrap();
    let options = || {
        BundleMountOptions::default().with(|o| {
            o.package = Some("host");
            o.profile = profile;
        })
    };
    let mut mount = host
        .mount("Main", &mut tree, &mut store, options())
        .unwrap();
    mount.mount_mod(&archive, &mut tree, &mut store).unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    let style = tree.style(mount.named_node("panel").unwrap()).unwrap();
    let layers = style.decoration.unwrap().shadows;
    assert_eq!(
        layers.iter().map(|s| s.blur).collect::<Vec<_>>(),
        [2.0, 0.0, 7.0]
    );

    // One override bound twice exceeds the declared two-layer reservation.
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = host
        .mount("Repeated", &mut tree, &mut store, options())
        .unwrap();
    let id = mount
        .mount_mod(&archive, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.mod_runtime_state(id),
        Some(ModRuntimeState::Quarantined)
    );
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.last_mod_frame_diagnostics()[0]
            .diagnostic
            .usage
            .offscreen_layers,
        4
    );
}
