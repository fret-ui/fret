use super::*;
use fret_core::UiTree;
use fret_core::layout::{Direction, ViewportMetrics};
use fret_core::text::TextLayoutCache;
use fret_data::{DataStore, UiValue, parse_blueprint, runtime::MountedBundle};
use fret_render::Color;

struct App {
    mount: MountedBundle,
    breakpoints: Breakpoints,
}

impl HostApp for App {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.mount)
    }

    fn environment(&mut self, _: SurfaceId, preferences: &mut HostEnvironment) {
        preferences.breakpoints = self.breakpoints;
    }
}

#[test]
fn accessibility_opt_out_preserves_window_preferences() {
    let mut environment = HostEnvironment {
        theme: Some(Theme::Dark),
        locale: Some("ar".into()),
        safe_area: Edges {
            top: 24.0,
            ..Default::default()
        },
        breakpoints: Breakpoints::default().with(|bp| bp.md = 720.0),
        ..Default::default()
    };
    let expected = environment.clone();
    environment.high_contrast = true;
    environment.reduced_motion = true;
    environment.reduced_transparency = true;
    environment.text_scale_factor = 2.0;
    assert_eq!(environment.ignore_system_accessibility(), &expected);
    assert_eq!(environment, expected);
}

#[test]
fn fixed_appearance_changes_only_theme_and_chains_with_accessibility() {
    let mut environment = HostEnvironment {
        high_contrast: true,
        ..Default::default()
    };
    let mut expected = environment.clone();
    expected.theme = Some(Theme::Light);
    assert_eq!(environment.set_fixed_appearance(Theme::Light), &expected);
    environment
        .ignore_system_accessibility()
        .set_fixed_appearance(Theme::Dark);
    expected.theme = Some(Theme::Dark);
    expected.high_contrast = false;
    assert_eq!(environment, expected);
}

#[test]
fn a_native_theme_observation_updates_the_cached_theme_without_an_event() {
    let mut environment = HostEnvironment {
        theme: Some(Theme::Dark),
        ..Default::default()
    };
    let observed = HostEnvironment {
        theme: Some(Theme::Light),
        ..Default::default()
    };
    assert!(environment.refresh(observed.clone(), None));
    assert_eq!(environment.theme, Some(Theme::Light));
    assert!(!environment.refresh(observed.clone(), None));
    assert!(environment.refresh(observed, Some(Theme::Dark)));
    assert!(!environment.refresh(HostEnvironment::default(), None));
    assert_eq!(environment.theme, Some(Theme::Dark));
}

#[test]
fn platform_preference_snapshots_update_mounted_styles_and_motion() {
    use Theme::{Dark, Light};

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = parse_blueprint(
        r##"
        @fret(1)

        export component Main() {
            frame(
                w: $env.prefers_high_contrast ? 96px : 64px,
                h: 24dp,
                bg: $env.prefers_high_contrast ? #141418 : #ffffff,
                opacity: $env.prefers_reduced_motion ? 1.0 : 0.5,
            )
        }
    "##,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount(&mut tree, &mut store, "Main", Default::default())
    .unwrap();
    let root = mount.root();
    let content = tree.children(root)[0];
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut app = App {
        mount,
        breakpoints: Breakpoints::default(),
    };
    let mut text = TextLayoutCache::new();
    let coordinates = SurfaceCoordinates::new([300, 150], 1.25, 1.0);
    let now = std::time::Instant::now();
    let mut environment = HostEnvironment::default();
    let mut input = SurfaceFrameInput::new(root, ViewportMetrics::new([240.0, 120.0]), 1.25, 0.0);

    let snapshots = [
        (Some(Light), None, (Some(Dark), true, false), Dark),
        (None, None, (None, false, true), Dark),
        (None, Some(Light), (Some(Dark), false, true), Light),
        (Some(Light), None, (None, false, false), Light),
        (Some(Light), None, (None, false, false), Light),
    ];
    for (index, (window_theme, event, (theme, contrast, motion), expected_theme)) in
        snapshots.into_iter().enumerate()
    {
        let observed = HostEnvironment {
            theme: window_theme,
            ..Default::default()
        }
        .with_native_preferences(event, |preferences| {
            preferences.theme = theme.or(preferences.theme);
            preferences.high_contrast = contrast;
            preferences.reduced_motion = motion;
        });
        let changed = index < snapshots.len() - 1;
        assert_eq!(
            environment.refresh(observed, None),
            changed,
            "snapshot {index}"
        );
        assert_eq!(environment.theme, Some(expected_theme), "snapshot {index}");
        environment.sync(SurfaceId::ROOT, &mut ui, &mut app, &mut input, coordinates);
        let frame = ui
            .step_with_app_at(SurfaceId::ROOT, input, now, &mut text, &mut app)
            .unwrap();
        assert_eq!(
            frame.repainted(),
            matches!(index, 0 | 1 | 3),
            "snapshot {index}"
        );
        let style = ui.tree.style(content).unwrap();
        let background = if contrast {
            Color::from_srgb8(20, 20, 24, 255)
        } else {
            Color::WHITE
        };
        assert_eq!(style.background, background, "snapshot {index}");
        let scheme = ui
            .store
            .surface_environment_path(ui.tree.id(), root, "$env.color-scheme")
            .unwrap();
        let expected_scheme = if expected_theme == Dark {
            "dark"
        } else {
            "light"
        };
        assert_eq!(
            ui.store.get(scheme),
            Some(&expected_scheme.into()),
            "snapshot {index}"
        );
        assert_eq!(
            style.opacity,
            if motion { 1.0 } else { 0.5 },
            "snapshot {index}"
        );
        assert_eq!(ui.tree.reduced_motion(), motion, "snapshot {index}");
        assert_eq!(
            ui.tree.bounds(content).unwrap().width,
            if contrast { 96.0 } else { 64.0 },
            "snapshot {index}"
        );
    }
}

#[test]
fn environment_changes_restyle_a_mounted_surface_and_preserve_a_wayland_theme_event() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let module = parse_blueprint(
        r##"
        @fret(1)

        export component Main() {
            frame(w: 2rem, bg: $view.is_rtl ? #141418 : #ffffff)
        }
    "##,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let content = tree.children(root)[0];
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut text = TextLayoutCache::new();
    let mut app = App {
        mount,
        breakpoints: Breakpoints::default(),
    };
    let mut input = SurfaceFrameInput::new(root, ViewportMetrics::new([840.0, 400.0]), 2.0, 0.0);
    let coordinates = SurfaceCoordinates::new([1680, 800], 2.0 / 1.5, 1.5);
    let mut environment = HostEnvironment::default();
    let observed = HostEnvironment {
        high_contrast: true,
        reduced_motion: true,
        reduced_transparency: true,
        text_scale_factor: 1.5,
        locale: Some("AR-eg".into()),
        safe_area: Edges {
            top: 12.0,
            ..Default::default()
        },
        ..Default::default()
    };

    assert!(environment.refresh(observed.clone(), Some(Theme::Dark)));
    environment.sync(SurfaceId::ROOT, &mut ui, &mut app, &mut input, coordinates);
    ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(
        ui.tree.style(content).unwrap().background,
        Color::from_srgb8(20, 20, 24, 255)
    );
    assert_eq!(ui.tree.root_direction(), Direction::Rtl);
    assert!(ui.tree.reduced_motion());
    assert_eq!(input.viewport.safe_area().top, 8.0);
    assert_eq!(input.viewport.root_font_size(), 24.0);
    assert_eq!(ui.tree.bounds(content).unwrap().width, 48.0);
    let token = |ui: &HostedSurface, name| {
        ui.store
            .get(
                ui.store
                    .surface_environment_path(ui.tree.id(), ui.root, name)
                    .unwrap(),
            )
            .cloned()
    };
    assert_eq!(token(&ui, "$env.bp"), Some("md".into()));
    assert_eq!(token(&ui, "$env.vw"), Some(UiValue::F64(840.0)));
    assert_eq!(token(&ui, "$env.scale"), Some(UiValue::F64(2.0)));
    assert_eq!(token(&ui, "$env.high-contrast"), Some(UiValue::Bool(true)));
    assert_eq!(
        token(&ui, "$env.reduced-transparency"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(token(&ui, "$env.font-scale"), Some(UiValue::F64(1.5)));

    assert!(!environment.refresh(observed.clone(), None));
    environment.sync(SurfaceId::ROOT, &mut ui, &mut app, &mut input, coordinates);
    assert!(
        !ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap()
            .repainted()
    );
    assert_eq!(token(&ui, "$env.color-scheme"), Some("dark".into()));
    assert_eq!(input.viewport.root_font_size(), 24.0);

    assert!(environment.refresh(
        HostEnvironment {
            locale: Some("ar-latn".into()),
            reduced_transparency: false,
            text_scale_factor: 1.0,
            ..observed
        },
        Some(Theme::Light)
    ));
    let mut coordinates = coordinates;
    coordinates.pixels = [1220, 800];
    environment.sync(SurfaceId::ROOT, &mut ui, &mut app, &mut input, coordinates);
    assert!(
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap()
            .repainted()
    );
    assert_eq!(ui.tree.style(content).unwrap().background, Color::WHITE);
    assert_eq!(ui.tree.root_direction(), Direction::Ltr);
    assert_eq!(token(&ui, "$env.bp"), Some("sm".into()));
    assert_eq!(token(&ui, "$env.color-scheme"), Some("light".into()));
    assert_eq!(
        token(&ui, "$env.reduced-transparency"),
        Some(UiValue::Bool(false))
    );
    assert_eq!(token(&ui, "$env.font-scale"), Some(UiValue::F64(1.0)));
    assert_eq!(ui.tree.bounds(content).unwrap().width, 32.0);

    app.breakpoints = Breakpoints::default().with(|options| {
        options.sm = 0.0;
        options.md = 320.0;
        options.lg = 480.0;
        options.xl = 600.0;
    });
    environment.sync(SurfaceId::ROOT, &mut ui, &mut app, &mut input, coordinates);
    ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(token(&ui, "$env.bp"), Some("xl".into()));
}

#[test]
fn app_hud_scale_survives_resize_dpi_and_theme_changes() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = parse_blueprint("@fret(1)\nexport component Main() { frame(w: 24dp) }")
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let child = tree.children(root)[0];
    let viewport = ViewportMetrics::new([240.0, 120.0]);
    store.set_surface_environment(
        &tree,
        root,
        SurfaceEnvironment::new(viewport, 1.0, 1.0).with_hud_scale(1.5),
    );
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut app = App {
        mount,
        breakpoints: Breakpoints::default(),
    };
    let mut text = TextLayoutCache::new();
    let mut input = SurfaceFrameInput::new(root, viewport, 1.0, 0.0);
    let mut env = HostEnvironment::default();
    for (pixels, dpi, theme) in [
        ([320, 180], 1.0, None),
        ([640, 360], 2.0, None),
        ([640, 360], 2.0, Some(Theme::Dark)),
    ] {
        env.refresh(HostEnvironment::default(), theme);
        env.sync(
            SurfaceId::ROOT,
            &mut ui,
            &mut app,
            &mut input,
            SurfaceCoordinates::new(pixels, dpi, 1.0),
        );
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert_eq!(ui.store.surface_hud_scale(ui.tree.id(), root), 1.5);
        assert_eq!(ui.tree.bounds(child).unwrap().width, 36.0);
    }
}
