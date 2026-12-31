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
        (layers[0].offset(), layers[0].blur(), layers[0].color().r),
        ([0.0, 1.0], 2.0, 1.0)
    );
    assert!(layers[1].inset());
    assert_eq!(
        (layers[1].offset(), layers[1].color().g),
        ([-3.0, 0.0], 1.0)
    );
    assert_eq!((layers[2].spread(), layers[2].color().b), (4.0, 1.0));
    assert_eq!(layers[3].blur(), 8.0);
    let named = shadows(&tree, typed);
    assert_eq!(named.len(), 1);
    assert_eq!((named[0].offset(), named[0].blur()), ([0.0, 7.0], 5.0));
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
        layers
            .iter()
            .map(|layer| layer.spread())
            .collect::<Vec<_>>(),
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
export component Zoomed() { col(hud_scale: 1000.0) { Main() } }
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
        layers.iter().map(|s| s.blur()).collect::<Vec<_>>(),
        [2.0, 0.0, 7.0]
    );

    // The Mod reservation is in surface dp even under an amplified host subtree.
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = host
        .mount("Zoomed", &mut tree, &mut store, options())
        .unwrap();
    let id = mount
        .mount_mod(&archive, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.mod_runtime_state(id), Some(ModRuntimeState::Active));
    let layers = mount
        .live_nodes()
        .find_map(|node| tree.style(node)?.decoration.map(|d| d.shadows))
        .unwrap();
    assert_eq!(
        layers.iter().map(|s| s.blur()).collect::<Vec<_>>(),
        [7.0, 0.0, 7.0]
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

#[test]
fn coalesced_shadow_list_reads_only_present_elements_in_declaration_order() {
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
struct Layer { offset_y: Length, color: Color, inset: Bool, spread: Length, blur: Length, offset_x: Length }
export component Main(primary: List<Layer>? = null, secondary: List<Layer>? = null, fallback: List<Layer> = [
    { offset_y: 1px, color: #f00, inset: true, spread: 2px, blur: 3px, offset_x: 4px },
    { offset_y: 5px, color: #00f, inset: false, spread: 6px, blur: 7px, offset_x: 8px },
]) {
    frame &panel(box_shadow: primary ?? (secondary ?? fallback))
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
    let layers = tree.style(panel).unwrap().decoration.unwrap().shadows;
    assert_eq!(layers.len(), 2);
    assert_eq!(
        (
            layers[0].offset(),
            layers[0].spread(),
            layers[0].blur(),
            layers[0].color().r,
            layers[0].inset()
        ),
        ([4., 1.], 2., 3., 1., true)
    );
    assert_eq!(
        (
            layers[1].offset(),
            layers[1].spread(),
            layers[1].blur(),
            layers[1].color().b,
            layers[1].inset()
        ),
        ([8., 5.], 6., 7., 1., false)
    );
}

#[test]
fn viewport_and_mixed_lengths_preserve_the_first_static_and_animated_layer() {
    use fret_core::layout::ViewportMetrics;
    use fret_data::SurfaceEnvironment;
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
keyframes lift {
    from { box_shadow: [{ color: #f00, offset_x: 1vh, offset_y: 1rem + 2dp }, { color: #000, offset_y: 80px }] }
    to { box_shadow: [{ color: #f00, offset_x: 3vh, offset_y: 1rem + 6dp }, { color: #000, offset_y: 90px }] }
}
export component Main() {
    col {
        frame &fixed(box_shadow: [{ color: #f00, offset_x: 1vh, offset_y: 1rem + 2dp }, { color: #000, offset_y: 80px }])
        frame &moving(size: 20px) @animation(frames: lift, track: "lift", duration: 1s, fill: .forwards, curve: .linear)
    }
}"#).unwrap();
    let mut tree = UiTree::new();
    let mut view = ViewportMetrics::new([800., 600.]);
    view.root_font_size = 20.;
    let env = SurfaceEnvironment::new(view, 1., 1.).with_hud_scale(2.);
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default().with_environment(env),
        )
        .unwrap();
    let [fixed, moving] = ["fixed", "moving"].map(|name| mount.named_node(name).unwrap());
    let shadows = tree.style(fixed).unwrap().decoration.unwrap().shadows;
    assert_eq!(shadows.len(), 2);
    assert_eq!(shadows[0].offset(), [6., 24.]);
    assert_eq!(shadows[1].offset(), [0., 80.]);
    assert!(tree.tick_animations(0.5));
    assert_eq!(
        tree.motion_sample(moving, MotionProperty::ShadowOffsetX)
            .unwrap()[0],
        12.
    );
    assert_eq!(
        tree.motion_sample(moving, MotionProperty::ShadowOffsetY)
            .unwrap()[0],
        28.
    );
}

#[test]
fn warmed_shadow_reprojection_and_idle_flushes_allocate_nothing() {
    use fret_core::PseudoState;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly clear: Bool = "clear"
extern readonly bright: Bool = "bright"
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
skin Card {
    box_shadow: [{color:$Palette.ink}, {color:#222}, {color:#333}]
    when .hover { box_shadow: [{color:$Palette.ink}, {color:#222}, {color:#333}, {color:#444}] }
}
export component Main() {
    frame &panel(skin: Card) @theme(apply: bright ? light : Palette) {
        when (clear) { box_shadow: [] }
    }
}"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [clear, bright] = ["clear", "bright"].map(|name| store.path(name));
    let _ = store.set(clear, false.into());
    let _ = store.set(bright, false.into());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[clear, bright]),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let mut cycle = || {
        for (hover, empty, light) in [
            (true, false, false),
            (true, false, true),
            (false, false, true),
            (false, true, true),
            (false, false, true),
            (false, false, false),
        ] {
            tree.set_pseudo_state(panel, PseudoState::HOVERED, hover);
            let _ = store.set(clear, empty.into());
            let _ = store.set(bright, light.into());
            mount.flush(&mut tree, &mut store).unwrap();
            let shadows = tree
                .style(panel)
                .unwrap()
                .decoration
                .unwrap_or_default()
                .shadows;
            assert_eq!(
                shadows.len(),
                if empty {
                    0
                } else if hover {
                    4
                } else {
                    3
                }
            );
            if !empty {
                assert_eq!(shadows[0].color().r, if light { 1. } else { 0. });
            }
        }
    };
    cycle();
    let active = allocation_counter::measure(|| {
        for _ in 0..16 {
            cycle();
        }
    });
    assert_eq!(active.bytes_total, 0, "{active:?}");
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}
