use fret_core::layout::{FlexDirection, LayoutPass, RootSizing, ViewportMetrics};
use fret_core::text::TextLayoutCache;
use fret_core::{NodeKind, UiScalePolicy, UiScaleSnap, UiTree};
use fret_data::frame::SurfaceFrameInput;
use fret_data::{
    Breakpoints, ColorScheme, DataStore, SurfaceEnvironment, UiValue, parse_blueprint,
    patch::{EnvironmentScope, MountOptions},
    runtime::{BundleMountOptions, FretBundle},
};
use fret_render::Color;

#[test]
fn reapplying_a_zoomed_mapping_preserves_text_size_and_published_scales() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let mapping = UiScalePolicy::NativeDpi.resolve(
        [1440.0, 900.0],
        1.5,
        2.0,
        UiScaleSnap::Continuous,
        Default::default(),
    );
    let env = SurfaceEnvironment::for_mapping(mapping).with_font_scale(1.25);
    let input = SurfaceFrameInput::new(root, env.viewport, 1.0, 0.0).with_mapping(mapping);
    for frame in [input, input.with_mapping(mapping)] {
        assert_eq!(frame.viewport.root_font_size(), 20.0);
        assert_eq!(frame.scale_factor(), mapping.scale());
        frame.publish_metrics(&tree, &mut store);
        for (name, value) in [("$env.dpi", 1.5), ("$env.scale", 3.0)] {
            let path = store
                .surface_environment_path(tree.id(), root, name)
                .unwrap();
            assert_eq!(store.get(path), Some(&UiValue::F64(value)));
        }
    }
}

#[test]
fn mapped_dpi_and_surface_metrics_are_independent_of_hud_density() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
    col {
        frame &sample(w: 16dp, h: 1rem)
        frame &token(w: 1px * $view.hud_scale, h: 1px)
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let root = mount.root();
    let sample = mount.named_node("sample").unwrap();
    let token = mount.named_node("token").unwrap();
    for dpi in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let mapping = UiScalePolicy::NativeDpi.resolve(
            [1220.0 * dpi, 860.0 * dpi],
            dpi,
            1.0,
            UiScaleSnap::Continuous,
            Default::default(),
        );
        let env = SurfaceEnvironment::for_mapping(mapping);
        assert_eq!(env.viewport.size(), [1220.0, 860.0]);
        assert_eq!([env.hud_scale, env.scale, env.dpi], [1.0, dpi, dpi]);
        for density in [1.0, 1.5] {
            store.set_surface_environment(&tree, root, env.with_hud_scale(density));
            mount.flush(&mut tree, &mut store).unwrap();
            tree.layout(LayoutPass::new(env.viewport));
            let bounds = tree.bounds(sample).unwrap();
            assert_eq!([bounds.width, bounds.height], [16.0 * density, 16.0]);
            assert_eq!(tree.bounds(token).unwrap().width, density);
            for key in ["$env.scale", "$env.dpi"] {
                let path = store
                    .surface_environment_path(tree.id(), root, key)
                    .unwrap();
                assert_eq!(store.public_value(path), Some(&UiValue::F64(dpi.into())));
            }
        }
        let resized = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 2.5, 2.5);
        store.set_surface_metrics(&tree, root, resized);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(resized.viewport));
        assert_eq!(tree.bounds(sample).unwrap().width, 24.0);
        assert_eq!(tree.bounds(token).unwrap().width, 1.5);
    }
}

#[test]
fn set_surface_metrics_preserves_font_scale_and_root_font_size() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
    frame &sample(w: 1rem, h: 1rem)
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let root = mount.root();
    let scaled = SurfaceEnvironment::new(ViewportMetrics::new([400.0, 300.0]), 1.0, 1.0)
        .with_font_scale(2.0);
    store.set_surface_environment(&tree, root, scaled);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        mount
            .surface_viewport(&tree, &store)
            .unwrap()
            .root_font_size(),
        32.0
    );

    let resized = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.0, 1.0);
    store.set_surface_metrics(&tree, root, resized);
    mount.flush(&mut tree, &mut store).unwrap();
    let view = mount.surface_viewport(&tree, &store).unwrap();
    assert_eq!(view.size(), [640.0, 480.0]);
    assert_eq!(view.root_font_size(), 32.0);
}

#[test]
fn a_static_skin_switches_theme_tokens_with_live_surface_preferences() {
    let compiled = parse_blueprint(
        r##"@fret(1)
tokens Palette {
    resting: Color = #222222
    contrast: Color = #ffffff
}
theme light for Palette { contrast = #000000 }
skin Preferences {
    bg: $Palette.resting
    opacity: 0.75
    when .high_contrast { bg: $Palette.contrast }
    when .high_contrast && .reduced_motion { opacity: 1.0 }
}
export component Main() {
    col @theme(apply: light) { frame &sample(w: 24dp, h: 24dp, skin: Preferences) }
}
"##,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [mut one, mut two] = [(); 2].map(|()| {
        compiled
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap()
    });
    let [first, second] = [&one, &two].map(|mount| mount.named_node("sample").unwrap());
    let base = Color::from_srgb8(34, 34, 34, 255);
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([200.0, 150.0]), 1.0, 1.0);
    let paint = |tree: &UiTree, node| {
        let style = tree.style(node).unwrap();
        (style.background, style.opacity)
    };
    environment.reduced_motion = Some(true);
    store.set_surface_environment(&tree, two.root(), environment);
    two.flush(&mut tree, &mut store).unwrap();
    for (contrast, motion, expected) in [
        (false, false, (base, 0.75)),
        (true, false, (Color::BLACK, 0.75)),
        (true, true, (Color::BLACK, 1.0)),
        (false, true, (base, 0.75)),
    ] {
        environment.high_contrast = contrast;
        environment.reduced_motion = Some(motion);
        store.set_surface_environment(&tree, one.root(), environment);
        one.flush(&mut tree, &mut store).unwrap();
        two.flush(&mut tree, &mut store).unwrap();
        assert_eq!(paint(&tree, first), expected);
        assert_eq!(paint(&tree, second), (base, 0.75));
        assert_eq!(one.named_node("sample"), Some(first));
        assert_eq!(
            one.flush_with_stats(&mut tree, &mut store)
                .unwrap()
                .bindings_evaluated,
            0
        );
    }
}

#[test]
fn high_contrast_skin_responses_override_static_inline_paint() {
    let source = r##"@fret(1)
skin Contrast {
    bg: #444444
    when .high_contrast { bg: #ffffff }
}
export component Main() {
    col {
        frame &skinned(skin: Contrast, bg: #222222)
        frame &inline(skin: Contrast, bg: #222222) {
            when .high_contrast { bg: #000000 }
        }
    }
}
"##;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let nodes = ["skinned", "inline"].map(|name| mount.named_node(name).unwrap());
    let resting = Color::from_srgb8(34, 34, 34, 255);
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([200.0, 150.0]), 1.0, 1.0);
    for (contrast, expected) in [
        (false, [resting; 2]),
        (true, [Color::WHITE, Color::BLACK]),
        (false, [resting; 2]),
    ] {
        environment.high_contrast = contrast;
        store.set_surface_environment(&tree, mount.root(), environment);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            nodes.map(|node| tree.style(node).unwrap().background),
            expected
        );
    }
}

#[test]
fn contrast_and_viewport_updates_invalidate_only_their_readers() {
    let source = r#"@fret(1)
skin Contrast { when .high_contrast { bg: #fff } }
export component Main() {
    col {
        frame &contrast(skin: Contrast)
        frame &viewport(w: $view.w)
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([200.0, 150.0]), 1.0, 1.0);
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_environment(environment),
        )
        .unwrap();
    let contrast = mount.named_node("contrast").unwrap();
    let viewport = mount.named_node("viewport").unwrap();
    let root = mount.root();
    let width = |tree: &mut UiTree, environment: SurfaceEnvironment| {
        tree.layout(LayoutPass::new(environment.viewport).for_root(root, RootSizing::Surface));
        tree.bounds(viewport).unwrap().width
    };
    assert_eq!(width(&mut tree, environment), 200.0);
    environment.high_contrast = true;
    store.set_surface_environment(&tree, mount.root(), environment);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 1);
    assert_eq!(tree.style(contrast).unwrap().background, Color::WHITE);
    assert_eq!(width(&mut tree, environment), 200.0);

    environment.viewport = environment
        .viewport
        .with_size([300.0, environment.viewport.size()[1]]);
    store.set_surface_environment(&tree, mount.root(), environment);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 1);
    assert_eq!(width(&mut tree, environment), 300.0);
    assert_eq!(tree.style(contrast).unwrap().background, Color::WHITE);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 0);
}

#[test]
fn anchor_offsets_follow_core_viewport_publications_without_an_environment() {
    let source = r#"@fret(1)
export component Main() {
    stack &plane @portal_host(space: .surface, clip: .surface, modal: .none) {
        frame &reference(w: 40dp, h: 20dp)
        frame &panel(w: 20dp, h: 10dp) @portal(to: &plane)
            @anchor_to(&reference, placement: .bottom_start, gap: 10vw, cross_offset: 10vh)
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let reference = mount.named_node("reference").unwrap();
    let panel = mount.named_node("panel").unwrap();
    let root = mount.root();
    let opening = tree.opening_id(panel).unwrap();
    for (size, [cross, gap]) in [
        ([200.0, 150.0], [15.0, 20.0]),
        ([300.0, 250.0], [25.0, 30.0]),
    ] {
        let layout = |tree: &mut UiTree| {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new(size)).for_root(root, RootSizing::Surface),
            )
        };
        layout(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        let anchor = tree.visual_bounds(reference).unwrap();
        let bounds = tree.layer_placement(panel).unwrap().bounds;
        assert_eq!(tree.opening_id(panel), Some(opening));
        assert_eq!(
            bounds,
            fret_render::Rect::new(anchor.x + cross, anchor.y + anchor.height + gap, 20.0, 10.0)
        );
    }
}

#[test]
fn reduced_motion_is_scoped_per_surface_and_uses_tree_fallback() {
    let program = parse_blueprint(
        r#"@fret(1)
export component Main() {
    text &status($env.prefers_reduced_motion ? "motion=true" : "motion=false")
    text("constant")
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [mut first, mut second] = [(); 2].map(|()| {
        program
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap()
    });
    let [a, b] = [&first, &second].map(|mount| mount.named_node("status").unwrap());
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([400.0, 300.0]), 1.0, 1.0);
    environment.reduced_motion = Some(true);
    store.set_surface_environment(&tree, first.root(), environment);
    environment.reduced_motion = Some(false);
    store.set_surface_environment(&tree, second.root(), environment);
    first.flush(&mut tree, &mut store).unwrap();
    second.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(a).unwrap().as_str(), "motion=true");
    assert_eq!(tree.text_content(b).unwrap().as_str(), "motion=false");

    tree.set_reduced_motion(true);
    store.set_surface_metrics(
        &tree,
        second.root(),
        SurfaceEnvironment::new(ViewportMetrics::new([500.0, 300.0]), 1.0, 1.0),
    );
    second.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(b).unwrap().as_str(), "motion=false");
    environment.reduced_motion = None;
    store.set_surface_environment(&tree, second.root(), environment);
    second.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(b).unwrap().as_str(), "motion=true");
}

#[test]
fn surface_preference_retimes_constant_transitions_without_invalidating_viewport_readers() {
    let source = r#"@fret(1)
extern readonly alpha: Number
skin Fade { @transition(prop: .opacity, duration: 200ms, curve: .linear) }
component Exported(value: Number) { row(opacity: value) as export part surface: Skin<Paint, Motion> }
export component Main() {
    col {
        row &direct(opacity: alpha) @transition(prop: .opacity, duration: 200ms, curve: .linear)
        row &skinned(opacity: alpha, skin: Fade)
        Exported &caller(value: alpha) {
            override part surface { @transition(prop: .opacity, duration: 200ms, curve: .linear) }
        }
        frame(w: $view.w)
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let alpha = store.path("alpha");
    assert!(store.set(alpha, 1.0.into()));
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([400.0, 300.0]), 1.0, 1.0);
    environment.reduced_motion = Some(false);
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[alpha])
                .with_environment(environment),
        )
        .unwrap();
    let nodes = ["direct", "skinned", "caller"].map(|name| mount.named_node(name).unwrap());
    let alpha_of = |tree: &UiTree| nodes.map(|node| tree.style(node).unwrap().opacity);
    let generation = mount.structure_generation();
    assert_eq!(alpha_of(&tree), [1.0; 3]);
    assert!(store.set(alpha, 0.0.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.tick_animations(0.1));
    assert_eq!(alpha_of(&tree), [0.5; 3]);

    environment.reduced_motion = Some(true);
    store.set_surface_environment(&tree, mount.root(), environment);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 3);
    assert_eq!(alpha_of(&tree), [0.0; 3]);
    assert!(!tree.has_active_animations());
    assert!(!tree.reduced_motion());
    assert_eq!(mount.structure_generation(), generation);

    environment.reduced_motion = Some(false);
    store.set_surface_environment(&tree, mount.root(), environment);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 3);
    assert!(store.set(alpha, 1.0.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.tick_animations(0.1));
    assert_eq!(alpha_of(&tree), [0.5; 3]);
}

#[test]
fn presenting_surface_without_environment_restores_the_hosts_geometry_and_motion_default() {
    use fret_core::PseudoState;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let viewport = ViewportMetrics::new([160.0, 80.0]);
    let mut host = SurfaceEnvironment::new(viewport, 1.5, 1.5).with_hud_scale(1.5);
    host.reduced_motion = Some(false);
    let mut peer_environment = SurfaceEnvironment::new(viewport, 2.0, 2.0).with_hud_scale(2.0);
    peer_environment.reduced_motion = Some(true);
    let peer = tree.spawn(NodeKind::Box, Default::default());
    let bare = tree.spawn(NodeKind::Box, Default::default());
    store.set_surface_environment(&tree, peer, peer_environment);
    let mut mount = parse_blueprint(
        r#"@fret(1)
export component Main() {
    out reduced: Bool = $env.prefers_reduced_motion
    col {
        frame &card(w: 20dp, h: 10dp) @transition(prop: .opacity, duration: 200ms, curve: .linear) {
            when .hover { opacity: 0.3 }
        }
    }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount(
        &mut tree,
        &mut store,
        "Main",
        MountOptions::default()
            .with(|options| options.environment = EnvironmentScope::Initial(host)),
    )
    .unwrap();
    let card = mount.named_node("card").unwrap();
    let root = mount.root();
    for (surface, width, reduced, hovered) in [
        (bare, 30.0, false, true),
        (peer, 40.0, true, false),
        (bare, 30.0, false, true),
        (peer, 40.0, true, false),
    ] {
        mount
            .set_presentation_surface(&mut tree, &mut store, surface)
            .unwrap();
        assert_eq!(mount.presenting_surface(), surface);
        assert_eq!(mount.named_output("reduced"), Some(&reduced.into()));
        tree.layout(LayoutPass::new(viewport).for_root(root, RootSizing::Surface));
        assert_eq!(tree.bounds(card).unwrap().width, width);
        tree.set_pseudo_state(card, PseudoState::HOVERED, hovered);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.has_active_animations(), !reduced);
        let _ = tree.tick_animations(1.0);
    }
}

fn breakpoint(store: &DataStore, tree: &UiTree, root: fret_core::NodeId) -> fret_data::PathId {
    store
        .surface_environment_path(tree.id(), root, "$env.bp")
        .unwrap()
}

#[test]
fn default_breakpoint_boundaries_update_the_host_environment() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    for (width, expected) in [
        (639.0, "sm"),
        (640.0, "md"),
        (1023.0, "md"),
        (1024.0, "lg"),
        (1279.0, "lg"),
        (1280.0, "xl"),
    ] {
        let viewport = ViewportMetrics::new([width, 200.0]);
        SurfaceFrameInput::new(root, viewport, 1.0, 0.0).publish_metrics(&tree, &mut store);
        assert_eq!(
            store.get(breakpoint(&store, &tree, root)),
            Some(&expected.into()),
            "{width}"
        );
    }
}

#[test]
fn frame_metrics_preserve_custom_breakpoints_on_each_surface() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [standard, custom] = [(); 2].map(|()| tree.spawn(NodeKind::Box, Default::default()));
    let viewport = ViewportMetrics::new([600.0, 240.0]);
    let environment = SurfaceEnvironment::new(viewport, 1.0, 1.0);
    let breakpoints = Breakpoints::default().with(|options| {
        options.sm = 160.0;
        options.md = 320.0;
        options.lg = 480.0;
        options.xl = 600.0;
    });
    store.set_surface_environment(&tree, standard, environment);
    store.set_surface_environment(&tree, custom, environment.with_breakpoints(breakpoints));
    let custom_bp = breakpoint(&store, &tree, custom);
    let standard_bp = breakpoint(&store, &tree, standard);
    assert_ne!(custom_bp, standard_bp);
    assert_eq!(store.get(custom_bp), Some(&"xl".into()));

    for (width, expected) in [
        (159.0, "sm"),
        (319.0, "sm"),
        (320.0, "md"),
        (479.0, "md"),
        (480.0, "lg"),
        (600.0, "xl"),
    ] {
        let viewport = ViewportMetrics::new([width, 240.0]);
        for root in [custom, standard] {
            SurfaceFrameInput::new(root, viewport, 1.0, 0.0).publish_metrics(&tree, &mut store);
        }
        assert_eq!(store.get(custom_bp), Some(&expected.into()));
        assert_eq!(store.get(standard_bp), Some(&"sm".into()));
    }

    assert!(store.set(custom_bp, "sm".into()));
    SurfaceFrameInput::new(custom, viewport, 1.0, 0.0).publish_metrics(&tree, &mut store);
    assert_eq!(store.get(custom_bp), Some(&"xl".into()));
    store.set_surface_environment(&tree, custom, environment);
    assert_eq!(store.get(custom_bp), Some(&"sm".into()));
}

#[test]
fn reverse_flush_of_surfaces_sharing_a_tree_and_store_keeps_each_environment() {
    let source = parse_blueprint(
        r##"@fret(1)
tokens Palette { marker: Color = #ffffff }
theme contrast_palette for Palette { marker = #101010 }
export component Surface() {
    col @theme(apply: $env.prefers_high_contrast ? contrast_palette : Palette) {
        frame &relative(w: 100vw, h: 24px, bg: $Palette.marker)
        frame &safe_inset(w: $view.w, h: $view.safe_top)
        if $view.w < 640px { frame &compact(w: 2px, h: 2px) }
        if $env.prefers_high_contrast { frame &contrast(w: 3px, h: 3px) }
    }
}
"##,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [mut one, mut two] = [(); 2].map(|()| {
        source
            .mount(&mut tree, &mut store, "Surface", Default::default())
            .unwrap()
    });
    let configs = [
        (
            &one,
            [400.0, 210.0],
            1.0,
            4.0,
            ColorScheme::Light,
            false,
            "sm",
            Color::WHITE,
        ),
        (
            &two,
            [1600.0, 900.0],
            2.0,
            16.0,
            ColorScheme::Dark,
            true,
            "md",
            Color::from_srgb8(16, 16, 16, 255),
        ),
    ];
    let mut text = TextLayoutCache::new();
    for &(mount, extent, dpi, inset, scheme, contrast, _, _) in &configs {
        let safe = fret_core::layout::Edges {
            top: inset,
            ..Default::default()
        };
        let mapping =
            UiScalePolicy::NativeDpi.resolve(extent, dpi, 1.0, UiScaleSnap::Continuous, safe);
        let mut environment = SurfaceEnvironment::for_mapping(mapping);
        environment.color_scheme = Some(scheme);
        environment.high_contrast = contrast;
        let root = mount.root();
        store.set_surface_environment(&tree, root, environment);
        let revision = store.value_revision();
        store.set_surface_environment(&tree, root, environment);
        assert_eq!(store.value_revision(), revision);
        SurfaceFrameInput::new(root, mapping.into(), dpi, 0.0)
            .with_mapping(mapping)
            .layout(&mut tree, &mut text);
    }
    two.flush(&mut tree, &mut store).unwrap();
    one.flush(&mut tree, &mut store).unwrap();
    let configs = [
        (
            &one,
            [400.0, 210.0],
            1.0,
            4.0,
            ColorScheme::Light,
            false,
            "sm",
            Color::WHITE,
        ),
        (
            &two,
            [1600.0, 900.0],
            2.0,
            16.0,
            ColorScheme::Dark,
            true,
            "md",
            Color::from_srgb8(16, 16, 16, 255),
        ),
    ];
    for (mount, extent, dpi, inset, scheme, contrast, breakpoint, color) in configs {
        let root = mount.root();
        let mapping = tree.surface_mapping(root).unwrap();
        let width = extent[0] / dpi;
        let top = inset / dpi;
        assert_eq!(mapping.logical_size()[0], width);
        SurfaceFrameInput::new(root, mapping.into(), dpi, 0.0)
            .with_mapping(mapping)
            .layout(&mut tree, &mut text);
        let relative = mount.named_node("relative").unwrap();
        let safe_inset = mount.named_node("safe_inset").unwrap();
        let (visible, absent) = if contrast {
            ("contrast", "compact")
        } else {
            ("compact", "contrast")
        };
        assert!(tree.is_available(mount.named_node(visible).unwrap()));
        assert!(mount.named_node(absent).is_none());
        assert_eq!(tree.bounds(relative).unwrap().width, width);
        assert_eq!(tree.bounds(safe_inset).unwrap().width, width);
        assert_eq!(tree.bounds(safe_inset).unwrap().height, top);
        assert_eq!(tree.style(relative).unwrap().background, color);
        for (key, value) in [
            ("$env.vw", UiValue::F64(width.into())),
            ("$env.bp", breakpoint.into()),
            ("$env.safe-area", UiValue::Vec4([top, 0.0, 0.0, 0.0])),
            (
                "$env.color-scheme",
                if scheme == ColorScheme::Light {
                    "light"
                } else {
                    "dark"
                }
                .into(),
            ),
            ("$env.high-contrast", UiValue::Bool(contrast)),
            ("$env.dpi", UiValue::F64(dpi.into())),
            ("$env.scale", UiValue::F64(dpi.into())),
        ] {
            let path = store
                .surface_environment_path(tree.id(), root, key)
                .unwrap();
            assert_eq!(store.get(path), Some(&value), "{key}");
        }
    }
    assert_ne!(
        store.surface_environment_path(tree.id(), one.root(), "$env.vw"),
        store.surface_environment_path(tree.id(), two.root(), "$env.vw")
    );
}

#[test]
fn environment_is_available_to_initial_state_and_retires_with_the_surface() {
    let program = parse_blueprint(
        r#"@fret(1)
export component Content() {
    state initial: Length = $view.w
    if $view.w > 0px { frame &present(w: initial, h: 10px) }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let environment = SurfaceEnvironment::new(ViewportMetrics::new([400.0, 250.0]), 1.0, 1.0);
    let mut owner = program
        .mount(
            &mut tree,
            &mut store,
            "Content",
            MountOptions::default()
                .with(|options| options.environment = EnvironmentScope::Initial(environment)),
        )
        .unwrap();
    let root = owner.root();
    let path = store
        .surface_environment_path(tree.id(), root, "$env.vw")
        .unwrap();
    let mut sibling = program
        .mount(
            &mut tree,
            &mut store,
            "Content",
            MountOptions::default()
                .with(|options| options.environment = EnvironmentScope::Shared(root)),
        )
        .unwrap();
    assert_eq!(sibling.presenting_surface(), root);
    let node = sibling.named_node("present").unwrap();
    tree.layout(
        LayoutPass::new(environment.viewport).for_root(sibling.root(), RootSizing::Surface),
    );
    assert!(tree.is_available(node));
    assert_eq!(tree.bounds(node).unwrap().width, 400.0);
    owner.unmount(&mut tree, &mut store);
    assert!(sibling.flush(&mut tree, &mut store).is_err());
    assert_eq!(store.get(path), None);

    let independent = program
        .mount(
            &mut tree,
            &mut store,
            "Content",
            MountOptions::default()
                .with(|options| options.environment = EnvironmentScope::Initial(environment)),
        )
        .unwrap();
    let other = independent.root();
    let path = store
        .surface_environment_path(tree.id(), other, "$env.vw")
        .unwrap();
    assert!(tree.remove_subtree(other));
    drop(independent);
    store.flush(&mut tree);
    assert_eq!(store.get(path), None);
    assert_eq!(
        store.surface_environment_path(tree.id(), other, "$env.vw"),
        None
    );
}

#[test]
fn world_glyph_density_leaves_the_environment_unchanged() {
    use fret_core::{NodeKind, NodeStyle};
    use fret_render::UiSurface;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut store = DataStore::new();
    let viewport = ViewportMetrics::new([480.0, 240.0]);
    let input = |raster_scale| {
        SurfaceFrameInput::new(root, viewport, raster_scale, 0.0).for_surface(
            UiSurface::WorldSpace3D {
                width: 480.0,
                height: 240.0,
                pixels_per_unit: 100.0,
                raster_scale,
                model_matrix: [[0.0; 4]; 4],
            },
        )
    };
    input(1.0).publish_metrics(&tree, &mut store);
    let revision = store.value_revision();
    input(2.0).publish_metrics(&tree, &mut store);
    assert_eq!(store.value_revision(), revision);
    for name in ["$env.dpi", "$env.scale"] {
        let path = store
            .surface_environment_path(tree.id(), root, name)
            .unwrap();
        assert_eq!(store.get(path), Some(&UiValue::F64(1.0)));
    }
}

#[test]
fn finish_reuses_custom_leaf_measurement_during_container_correction() {
    use fret_core::{
        NodeId,
        layout::{AvailableSpace, Size},
        paint::{PaintCache, PaintOverlay, PaintOverlayContext},
        text::ResolvedTextStyle,
    };
    use fret_data::frame::SurfaceFrame;
    use fret_render::{DrawList, Rect};

    struct Overlay {
        leaf: NodeId,
        painted: Option<Rect>,
    }

    impl PaintOverlay for Overlay {
        fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
            (node == self.leaf).then_some(bounds)
        }

        fn paint(&mut self, _: &UiTree, context: PaintOverlayContext, _: &mut DrawList) {
            assert!(self.painted.replace(context.bounds).is_none());
        }
    }

    let fixture = |query| {
        let program = parse_blueprint(&format!(
            r#"@fret(1)
export component Main() {{
    row(w: 180px) @container(axis: .inline) {{
        render_slot &leaf(w: 180px) {{ {query} }}
    }}
}}"#,
        ))
        .unwrap()
        .compile(&[])
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mounted = program
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        let root = mounted.root();
        let leaf = mounted.named_node("leaf").unwrap();
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([200.0, 120.0]), 1.0, 0.0);
        (tree, store, mounted, input, leaf)
    };
    let measure = |_,
                   kind: &NodeKind,
                   _: ResolvedTextStyle<'_>,
                   known: Size<Option<f32>>,
                   available: Size<AvailableSpace>| {
        if !matches!(kind, NodeKind::RenderSlot { .. }) {
            return Size::ZERO;
        }
        let width = known.width.unwrap_or(match available.width {
            AvailableSpace::Definite(width) => width,
            _ => 180.0,
        });
        Size {
            width,
            height: if width < 100.0 { 48.0 } else { 24.0 },
        }
    };
    let layout_once = |tracks| {
        let (mut tree, _store, _mounted, input, leaf) = fixture(tracks);
        input.layout_with_measure(&mut tree, &mut TextLayoutCache::new(), measure);
        tree.bounds(leaf).unwrap()
    };
    let adaptive_width = "when container.w > 100px { w: 90px }";
    let first = layout_once("");
    let cold = layout_once(adaptive_width);
    assert_eq!([first.width, first.height], [180.0, 24.0]);
    assert_eq!([cold.width, cold.height], [90.0, 48.0]);

    let (mut tree, mut store, _mounted, input, leaf) = fixture(adaptive_width);
    let mut overlay = Overlay {
        leaf,
        painted: None,
    };
    let paint_overlay = &mut overlay;
    let mut overlay_layout = None;
    let result = SurfaceFrame::new(
        &mut tree,
        &mut store,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        &mut DrawList::new(),
    )
    .finish(input, |input, tree, text| {
        input.layout_with_measure(tree, text, measure);
        overlay_layout = tree.bounds(leaf);
        Some(paint_overlay)
    });
    assert!(result.repainted());
    assert_eq!(tree.bounds(leaf), Some(cold), "first layout was {first:?}");
    assert_eq!(overlay_layout, Some(cold));
    assert_eq!(overlay.painted, Some(cold));
}

#[test]
fn steady_surface_frames_and_environment_publication_do_not_allocate() {
    use fret_core::{NodeKind, NodeStyle, paint::PaintCache};
    use fret_data::frame::SurfaceFrame;
    use fret_render::DrawList;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::new();
    let mut draw_list = DrawList::new();
    let viewport = ViewportMetrics::new([480.0, 240.0]);
    let input = SurfaceFrameInput::new(root, viewport, 1.5, 0.0);
    let mut environment = SurfaceEnvironment::new(viewport, 1.5, 1.5);
    environment.color_scheme = Some(ColorScheme::Dark);
    environment.high_contrast = true;
    let mut step = |store: &mut DataStore| {
        SurfaceFrame::new(
            &mut tree,
            store,
            &mut text,
            &mut paint_cache,
            &mut draw_list,
        )
        .step(input, [], |_| {})
        .unwrap()
        .repainted()
    };
    assert!(step(&mut store));
    assert!(!step(&mut store));
    assert_eq!(
        allocation_counter::measure(|| {
            for _ in 0..32 {
                assert!(!step(&mut store));
            }
        })
        .count_total,
        0
    );

    // Metrics-only publication must leave the initial full preferences available to publish.
    store.set_surface_environment(&tree, root, environment);
    let revision = store.value_revision();
    assert_eq!(
        allocation_counter::measure(|| {
            for _ in 0..32 {
                store.set_surface_environment(&tree, root, environment);
                input.publish_metrics(&tree, &mut store);
            }
        })
        .count_total,
        0
    );
    assert_eq!(store.value_revision(), revision);

    let scheme = store
        .surface_environment_path(tree.id(), root, "$env.color-scheme")
        .unwrap();
    assert!(store.set(scheme, "light".into()));
    input.publish_metrics(&tree, &mut store);
    assert_eq!(store.get(scheme), Some(&"light".into()));
    store.set_surface_environment(&tree, root, environment);
    assert_eq!(store.get(scheme), Some(&"dark".into()));
}

#[test]
fn presenting_two_roots_advances_motion_once_per_tree_and_epoch() {
    use fret_core::{
        NodeStyle,
        behaviors::{Curve, MotionProperty, TransitionSpec},
        layout::Length,
        paint::PaintCache,
    };
    use fret_data::frame::SurfaceFrame;
    use fret_render::DrawList;

    let animated_root = |tree: &mut UiTree| {
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.background = Color::WHITE;
                style.width = Length::Percent(100.0);
                style.height = Length::Percent(100.0);
            }),
        );
        tree.set_transitions(
            root,
            &[(
                MotionProperty::Opacity,
                TransitionSpec::new(1.0, Curve::Linear),
            )],
        );
        assert!(
            tree.node_mut(root)
                .unwrap()
                .apply_property("opacity", &0.0.into())
        );
        root
    };
    let mut shared = UiTree::new();
    let mut independent = UiTree::new();
    let roots = [
        animated_root(&mut shared),
        animated_root(&mut shared),
        animated_root(&mut independent),
    ];
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut surfaces = roots.map(|_| (PaintCache::new(), DrawList::new()));
    for (epoch, opacity) in [(0, 0.75), (1, 0.5)] {
        let mut present = |tree: &mut UiTree, index: usize| {
            let root = roots[index];
            let viewport = ViewportMetrics::new([40.0 + 20.0 * index as f32, 20.0]);
            let input = SurfaceFrameInput::new(root, viewport, 1.0, 0.25).with_frame_epoch(epoch);
            let (paint_cache, draw_list) = &mut surfaces[index];
            let result = SurfaceFrame::new(tree, &mut store, &mut text, paint_cache, draw_list)
                .step(input, [], |_| {})
                .unwrap();
            assert!(result.repainted());
            assert_eq!(
                tree.style(root).unwrap().opacity,
                opacity,
                "root {index}, epoch {epoch}"
            );
            assert_eq!(tree.bounds(root).unwrap().width, viewport.size()[0]);
            assert!(!draw_list.commands().is_empty());
        };
        present(&mut shared, 0);
        present(&mut independent, 2);
        present(&mut shared, 1);
        assert_eq!(shared.style(roots[0]).unwrap().opacity, opacity);
    }
}

#[test]
fn one_component_sizes_as_surface_pane_intrinsic_row_and_popup() {
    let program = parse_blueprint(
        r#"@fret(1)
export component Content() { frame &content(w: 44px, h: 28px) }
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let view = ViewportMetrics::new([200.0, 100.0]);
    for (sizing, expected) in [
        (RootSizing::Surface, [200.0, 100.0]),
        (RootSizing::Pane, [1.0, 100.0]),
        (
            RootSizing::IntrinsicCrossFill {
                axis: FlexDirection::Column,
            },
            [200.0, 28.0],
        ),
        (
            RootSizing::IntrinsicCrossFill {
                axis: FlexDirection::Row,
            },
            [44.0, 100.0],
        ),
        (RootSizing::Intrinsic { max: None }, [44.0, 28.0]),
        (
            RootSizing::Intrinsic {
                max: Some([36.0, 24.0]),
            },
            [36.0, 24.0],
        ),
    ] {
        let root = program
            .mount(&mut tree, &mut store, "Content", Default::default())
            .unwrap()
            .root();
        if matches!(sizing, RootSizing::Surface | RootSizing::Pane) {
            use fret_core::layout::Length;
            tree.node_mut(root)
                .unwrap()
                .edit_style(|style| {
                    style.width = Length::Percent(100.0);
                    style.height = Length::Percent(100.0);
                    style.flex_shrink = 0.0;
                })
                .unwrap();
            if sizing == RootSizing::Pane {
                use fret_core::{NodeKind, NodeStyle};
                let pane = tree.spawn(
                    NodeKind::Box,
                    NodeStyle::default().with(|style| {
                        style.width = Length::Px(3.0);
                        style.height = Length::Px(100.0);
                        style.padding.start = Length::Px(1.0);
                        style.padding.end = Length::Px(1.0);
                    }),
                );
                tree.append_child(pane, root).unwrap();
            }
        }
        tree.layout(LayoutPass::new(view).for_root(root, sizing));
        let bounds = tree.bounds(root).unwrap();
        assert_eq!([bounds.width, bounds.height], expected, "{sizing:?}");
    }
}

#[test]
fn embedded_root_switches_between_pane_surface_and_intrinsic_constraints() {
    use fret_core::{
        NodeKind, NodeStyle,
        layout::{EdgeInsets, Length},
    };
    use fret_render::Rect;

    let program = parse_blueprint(
        r#"@fret(1)
export component Content() { frame(w: 44px, h: 28px) }"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let parent = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(172.0);
            s.height = Length::Px(92.0);
            s.padding = EdgeInsets::all(Length::Px(6.0));
        }),
    );
    let child = program
        .mount(&mut tree, &mut store, "Content", Default::default())
        .unwrap()
        .root();
    tree.append_child(parent, child).unwrap();
    tree.node_mut(child)
        .unwrap()
        .edit_style(|s| {
            s.width = Length::Percent(100.0);
            s.height = Length::Percent(100.0);
        })
        .unwrap();
    let view = ViewportMetrics::new([200.0, 100.0]);
    for (sizing, size) in [
        (RootSizing::Pane, [160.0, 80.0]),
        (RootSizing::Surface, [200.0, 100.0]),
        (RootSizing::Intrinsic { max: None }, [44.0, 28.0]),
        (
            RootSizing::Intrinsic {
                max: Some([38.0, 26.0]),
            },
            [38.0, 26.0],
        ),
        (RootSizing::Pane, [160.0, 80.0]),
    ] {
        tree.layout(LayoutPass::new(view).for_root(child, sizing));
        assert_eq!(
            tree.bounds(child),
            Some(Rect::new(6.0, 6.0, size[0], size[1])),
            "{sizing:?}"
        );
    }

    tree.node_mut(child)
        .unwrap()
        .edit_style(|s| s.width = Length::Px(1.0))
        .unwrap();
    tree.node_mut(parent)
        .unwrap()
        .edit_style(|s| s.height = Length::Px(62.0))
        .unwrap();
    tree.layout(LayoutPass::new(view).for_root(child, RootSizing::Pane));
    assert_eq!(tree.bounds(child), Some(Rect::new(6.0, 6.0, 1.0, 50.0)));
}

#[test]
fn setting_geometry_reextracts_the_current_surface() {
    use fret_core::{NodeKind, NodeStyle, layout::Length, paint::PaintCache};
    use fret_data::frame::SurfaceFrame;
    use fret_render::{DrawCmd, DrawList, Rect};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(10.0);
            style.height = Length::Px(10.0);
            style.background = Color::WHITE;
        }),
    );
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut draw = DrawList::new();
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([80.0; 2]), 1.0, 0.0);
    let mut frame = |tree: &mut UiTree| {
        SurfaceFrame::new(tree, &mut store, &mut text, &mut cache, &mut draw)
            .step(input, [], |_| {})
            .unwrap()
            .repainted()
    };
    assert!(frame(&mut tree));
    assert!(!frame(&mut tree));
    let moved = Rect::new(20.0, 16.0, 10.0, 10.0);
    tree.node_mut(root).unwrap().set_bounds(moved).unwrap();
    assert!(frame(&mut tree));
    assert!(matches!(draw.commands(), [DrawCmd::SdfQuad { bounds, .. }] if *bounds == moved));
}

#[test]
fn laid_out_surfaces_snap_their_clip_edges_independently() {
    use fret_core::behaviors::{Layer, LayerKind};
    use fret_core::{ActionId, EventKind, NodeKind, NodeStyle, PointerFilter, layout::Length};

    let mut tree = UiTree::new();
    let mut text = TextLayoutCache::new();
    let add_surface = |tree: &mut UiTree, text: &mut TextLayoutCache, scale| {
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(10.3);
                style.height = Length::Px(4.0);
                style.clip_children = true;
                style.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        );
        let child = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(14.0);
                    style.height = Length::Px(4.0);
                    style.flex_shrink = 0.0;
                }),
            )
            .unwrap();
        tree.set_event_actions(child, &[(EventKind::Click, ActionId(1))]);
        let mapping = UiScalePolicy::NativeDpi.resolve(
            [40.0; 2],
            scale,
            1.0,
            UiScaleSnap::Continuous,
            Default::default(),
        );
        SurfaceFrameInput::new(root, mapping.into(), scale, 0.0)
            .with_mapping(mapping)
            .layout(tree, text);
        (root, child)
    };
    let (one, _) = add_surface(&mut tree, &mut text, 1.0);
    let (two, child) = add_surface(&mut tree, &mut text, 2.0);
    assert_eq!(tree.hit_test(one, [10.25, 2.0]), None);
    assert_eq!(tree.hit_test(two, [10.25, 2.0]), Some(child));
    let two_mapping = tree.surface_mapping(two);
    tree.append_child(two, one).unwrap();
    assert_eq!(tree.surface_mapping(one), two_mapping);

    let (overlay, item) = add_surface(&mut tree, &mut text, 1.0);
    assert_ne!(tree.surface_mapping(overlay), two_mapping);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        two,
        Layer::new(overlay, LayerKind::Popover),
    ))
    .unwrap();
    assert_eq!(tree.surface_mapping(overlay), two_mapping);
    assert_eq!(tree.surface_mapping(item), two_mapping);
}
