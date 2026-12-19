use fret_host::session::DockChromeTheme;
use fret_render::Color;
use winit::window::Theme;

fn relative_luminance(color: Color) -> f32 {
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[test]
fn presets_expose_distinct_tab_inks_splitter_and_indicator_with_wcag_contrast() {
    assert_eq!(DockChromeTheme::default(), DockChromeTheme::dark());

    let presets = [
        ("dark", DockChromeTheme::dark(), 4.5_f32),
        ("light", DockChromeTheme::light(), 4.5_f32),
        (
            "high_contrast_dark",
            DockChromeTheme::from_environment(Some(Theme::Dark), true),
            7.0_f32,
        ),
        (
            "high_contrast_light",
            DockChromeTheme::from_environment(Some(Theme::Light), true),
            7.0_f32,
        ),
    ];

    for (name, theme, min_contrast) in presets {
        assert_eq!(theme.group_corner_radius, 0.);
        assert_eq!(theme.group_border, None);
        assert_eq!(theme.group_border_width, 1.);
        assert_eq!(theme.canvas_backdrop, None);
        assert_eq!(theme.dirty_indicator, None);
        assert_eq!(theme.tab_icon_size, 15.);
        let dot = theme.resolved_dirty_indicator();
        assert!(dot.r > dot.g && dot.g > dot.b, "{name}: amber dot");
        for bg in [theme.chrome, theme.selected, theme.hover, theme.pressed] {
            assert!(contrast_ratio(dot, bg) >= 3., "{name}: {dot:?} on {bg:?}");
        }
        assert_eq!(
            theme.active_tab_ink, None,
            "{name}: preset active_tab_ink must default to None so ink overrides inherit"
        );
        assert_eq!(
            theme.inactive_tab_ink, None,
            "{name}: preset inactive_tab_ink must default to None so overrides adapt"
        );
        assert_eq!(
            theme.splitter, None,
            "{name}: preset splitter must default to None so chrome overrides adapt"
        );
        assert_eq!(
            theme.active_tab_indicator, None,
            "{name}: preset active_tab_indicator must default to None so focus inherits"
        );

        let active_ink = theme.resolved_active_tab_ink();
        let inactive_ink = theme.resolved_inactive_tab_ink();
        let splitter = theme.resolved_splitter();
        let indicator = theme.resolved_active_tab_indicator();

        assert_eq!(
            active_ink, theme.ink,
            "{name}: unresolved active_tab_ink must inherit theme.ink"
        );
        assert_eq!(
            indicator, theme.focus,
            "{name}: unresolved active_tab_indicator must inherit theme.focus"
        );
        assert_ne!(
            active_ink, inactive_ink,
            "{name}: active and inactive tab inks must differ"
        );
        assert_ne!(
            splitter, theme.chrome,
            "{name}: splitter must be visually distinct from chrome"
        );
        assert_eq!(
            theme.active_tab_indicator_height, 2.0,
            "{name}: active tab indicator height must default to 2.0 logical px"
        );
        assert!(
            indicator.a > 0.0,
            "{name}: active tab indicator must be visible"
        );

        for (state, background) in [
            ("selected", theme.selected),
            ("hover", theme.hover),
            ("pressed", theme.pressed),
        ] {
            let ratio = contrast_ratio(active_ink, background);
            assert!(
                ratio >= min_contrast,
                "{name}: resolved_active_tab_ink contrast on {state} ({ratio:.2}) must be >= {min_contrast}"
            );
        }

        for (state, background) in [
            ("chrome", theme.chrome),
            ("hover", theme.hover),
            ("pressed", theme.pressed),
        ] {
            let ratio = contrast_ratio(inactive_ink, background);
            assert!(
                ratio >= min_contrast,
                "{name}: resolved_inactive_tab_ink contrast on {state} ({ratio:.2}) must be >= {min_contrast}"
            );
        }

        let splitter_contrast = contrast_ratio(splitter, theme.chrome);
        assert!(
            splitter_contrast >= 3.0,
            "{name}: resolved_splitter contrast on chrome ({splitter_contrast:.2}) must be >= 3.0"
        );
    }
}

#[test]
fn legacy_ink_and_chrome_overrides_adapt_derived_tab_inks_and_splitter() {
    let mut partial = DockChromeTheme::light();
    partial.chrome = Color::BLACK;
    partial.selected = Color::from_srgb8(24, 24, 30, 255);
    partial.ink = Color::WHITE;

    assert_eq!(partial.resolved_active_tab_ink(), Color::WHITE);
    let partial_inactive = partial.resolved_inactive_tab_ink();
    assert_ne!(partial_inactive, Color::WHITE);
    assert!(
        contrast_ratio(partial_inactive, partial.chrome) >= 4.5,
        "partial legacy override inactive ink must stay readable on black chrome"
    );
    assert!(
        contrast_ratio(partial.resolved_splitter(), partial.chrome) >= 3.0,
        "partial legacy override splitter must contrast with black chrome"
    );
    assert_eq!(partial.resolved_active_tab_indicator(), partial.focus);

    let mut dark_override = DockChromeTheme::light();
    dark_override.chrome = Color::BLACK;
    dark_override.selected = Color::from_srgb8(24, 24, 30, 255);
    dark_override.hover = Color::from_srgb8(42, 48, 58, 255);
    dark_override.pressed = Color::from_srgb8(28, 36, 48, 255);
    dark_override.ink = Color::WHITE;

    assert_eq!(dark_override.resolved_active_tab_ink(), Color::WHITE);
    let derived_inactive = dark_override.resolved_inactive_tab_ink();
    assert_ne!(derived_inactive, Color::WHITE);
    for (state, bg) in [
        ("chrome", dark_override.chrome),
        ("hover", dark_override.hover),
        ("pressed", dark_override.pressed),
    ] {
        let ratio = contrast_ratio(derived_inactive, bg);
        assert!(
            ratio >= 4.5,
            "legacy override inactive ink contrast on {state} ({ratio:.2}) must be >= 4.5"
        );
    }
    let splitter_ratio = contrast_ratio(dark_override.resolved_splitter(), dark_override.chrome);
    assert!(
        splitter_ratio >= 3.0,
        "legacy override splitter contrast on chrome ({splitter_ratio:.2}) must be >= 3.0"
    );

    let hdr = Color::from_linear(1.5, 0.75, 0.25, 1.0);
    let explicit_inactive = Color::from_srgb8(70, 210, 240, 255);
    let explicit_splitter = Color::from_srgb8(220, 40, 180, 255);
    let explicit_indicator = Color::from_srgb8(255, 96, 32, 255);
    let mut explicit = DockChromeTheme::dark();
    explicit.active_tab_ink = Some(hdr);
    explicit.inactive_tab_ink = Some(explicit_inactive);
    explicit.splitter = Some(explicit_splitter);
    explicit.active_tab_indicator = Some(explicit_indicator);

    assert_eq!(explicit.resolved_active_tab_ink(), hdr);
    assert_eq!(explicit.resolved_inactive_tab_ink(), explicit_inactive);
    assert_eq!(explicit.resolved_splitter(), explicit_splitter);
    assert_eq!(explicit.resolved_active_tab_indicator(), explicit_indicator);

    let mut non_finite = DockChromeTheme::dark();
    non_finite.active_tab_indicator = Some(Color::from_linear(f32::NAN, 0.5, 0.8, 1.0));
    non_finite.splitter = Some(Color::from_linear(
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.4,
        2.5,
    ));
    non_finite.active_tab_ink = Some(Color::from_linear(0.5, 0.5, 0.5, f32::NAN));
    assert_eq!(
        non_finite.resolved_active_tab_indicator(),
        Color::from_linear(0.0, 0.5, 0.8, 1.0)
    );
    assert_eq!(
        non_finite.resolved_splitter(),
        Color::from_linear(0.0, 0.0, 0.4, 1.0)
    );
    assert_eq!(
        non_finite.resolved_active_tab_ink(),
        Color::from_linear(0.5, 0.5, 0.5, 0.0)
    );
}

#[test]
fn dirty_cue_contrasts_with_each_mixed_theme_surface() {
    let mut theme = DockChromeTheme::dark();
    theme.chrome = Color::BLACK;
    theme.selected = Color::WHITE;
    theme.hover = Color::from_srgb8(96, 96, 96, 255);
    theme.pressed = Color::from_srgb8(192, 192, 192, 255);
    for fill in [theme.chrome, theme.selected, theme.hover, theme.pressed] {
        assert!(contrast_ratio(theme.dirty_indicator_for(fill), fill) >= 3.);
    }
}

#[test]
fn card_tokens_sanitize_non_finite_inputs() {
    let mut theme = DockChromeTheme::dark();
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -2.] {
        theme.group_corner_radius = invalid;
        theme.group_border_width = invalid;
        theme.tab_icon_size = invalid;
        assert_eq!(theme.resolved_group_corner_radius(), 0.);
        assert_eq!(theme.resolved_group_border_width(), 0.);
        assert_eq!(theme.resolved_tab_icon_size(), 0.);
    }
    theme.tab_icon_size = 80.;
    assert_eq!(theme.resolved_tab_icon_size(), 24.);
    let bad = Some(Color::from_linear(f32::NAN, 0.4, f32::INFINITY, 3.));
    theme.group_border = bad;
    theme.canvas_backdrop = bad;
    theme.dirty_indicator = bad;
    let clean = Color::from_linear(0., 0.4, 0., 1.);
    assert_eq!(theme.resolved_group_border(), Some(clean));
    assert_eq!(theme.resolved_canvas_backdrop(), Some(clean));
    assert_eq!(theme.resolved_dirty_indicator(), clean);
}

#[cfg(feature = "backend-cpu")]
mod support {
    use std::path::Path;

    use dockspace::{
        Axis, ClosePolicy, DockLayout, DockNode, DockPolicy, Dockspace, ItemId, LayoutDirection,
        LogicalRect, LogicalSize, PaneOverflowPolicy, SurfaceId as DockSurfaceId, TabKey,
    };
    use fret_core::{
        NodeKind, NodeStyle, UiTree,
        behaviors::KeepLifecycle,
        layout::{Direction, Length},
        text::{TextLayoutCache, TextStyle},
    };
    use fret_dockspace::{DockChromeState, StaticMetrics, TabLabelMeasurer, TabTextNodes};
    use fret_host::{
        DockComposite, HostApp, HostConfig, HostSession, SurfaceId,
        session::{DockChromeTheme, HostedSurface, SurfaceCoordinates},
    };
    use fret_render::Color;

    pub const WIDTH: u32 = 480;
    pub const HEIGHT: u32 = 180;
    pub const SCENE: SurfaceId = SurfaceId::ROOT;
    pub const ASSETS: SurfaceId = SurfaceId(2);
    pub const INSPECTOR: SurfaceId = SurfaceId(3);

    pub const CHROME_RGB: [u8; 3] = [20, 24, 30];
    pub const SELECTED_RGB: [u8; 3] = [36, 42, 52];
    pub const SPLITTER_RGB: [u8; 3] = [220, 40, 180];
    pub const ACTIVE_INK_RGB: [u8; 3] = [250, 240, 60];
    pub const INACTIVE_INK_RGB: [u8; 3] = [70, 210, 240];
    pub const INDICATOR_RGB: [u8; 3] = [255, 96, 32];

    pub fn item(surface: SurfaceId) -> ItemId {
        ItemId::try_new(surface.0).expect("surface ID must be non-zero")
    }

    pub fn rgba([r, g, b]: [u8; 3]) -> [u8; 4] {
        [r, g, b, 255]
    }

    pub fn color([r, g, b]: [u8; 3]) -> Color {
        Color::from_srgb8(r, g, b, 255)
    }

    pub fn custom_theme() -> DockChromeTheme {
        let mut theme = DockChromeTheme::dark();
        theme.chrome = color(CHROME_RGB);
        theme.selected = color(SELECTED_RGB);
        theme.splitter = Some(color(SPLITTER_RGB));
        theme.active_tab_ink = Some(color(ACTIVE_INK_RGB));
        theme.inactive_tab_ink = Some(color(INACTIVE_INK_RGB));
        theme.active_tab_indicator = Some(color(INDICATOR_RGB));
        theme.active_tab_indicator_height = 2.0;
        theme
    }

    pub struct ThemeApp {
        pub theme: DockChromeTheme,
    }

    impl HostApp for ThemeApp {
        fn dock_chrome_theme(&self) -> Option<DockChromeTheme> {
            Some(self.theme)
        }

        fn pane_title(&self, surface: SurfaceId) -> Option<&str> {
            match surface {
                SCENE => Some("Scene"),
                ASSETS => Some("Assets"),
                INSPECTOR => Some("Inspector"),
                _ => None,
            }
        }
    }

    pub fn make_surface(bg: [u8; 3]) -> HostedSurface {
        let mut tree = UiTree::new();
        tree.set_reduced_motion(true);
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Percent(100.0);
                style.background = color(bg);
            }),
        );
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    }

    pub fn layout() -> DockLayout {
        DockLayout::single(
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::tabs([item(SCENE), item(ASSETS)]), 2.0),
                    (DockNode::pane(item(INSPECTOR)), 1.0),
                ],
            )
            .expect("valid horizontal split"),
        )
    }

    pub fn build_session() -> HostSession {
        let mut host = HostSession::new(HostConfig::default(), make_surface([28, 34, 44]));
        assert!(
            host.text_cache_mut()
                .register_font_bytes(ttf_noto_sans::REGULAR)
                > 0
        );
        assert!(host.add_tab(ASSETS, make_surface([24, 40, 44]), KeepLifecycle::Keep));
        assert!(host.add_tab(INSPECTOR, make_surface([32, 32, 46]), KeepLifecycle::Keep));
        host.set_dockspace(layout()).expect("install dockspace");
        host
    }

    pub fn coordinates() -> SurfaceCoordinates {
        SurfaceCoordinates::new([WIDTH, HEIGHT], 1.0, 1.0)
    }

    #[derive(Clone, Copy, Debug)]
    pub struct TabRegion {
        pub visible: LogicalRect,
        pub text: LogicalRect,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct DockGeometry {
        pub scene: TabRegion,
        pub assets: TabRegion,
        pub splitter: LogicalRect,
    }

    pub fn solve_geometry(text: &mut TextLayoutCache) -> DockGeometry {
        let policy = DockPolicy {
            allow_contained_floating: true,
            allow_multiview: true,
            auto_hide_single_floating_tab_bar: false,
            close: ClosePolicy::Confirm,
            ..DockPolicy::default()
        };

        let mut dock = Dockspace::from_layout(layout(), policy).expect("build dockspace");
        dock.config_mut().overflow_policy = PaneOverflowPolicy::Compress;

        let mut titles = TabTextNodes::new();
        titles.set_title(item(SCENE), "Scene");
        titles.set_title(item(ASSETS), "Assets");
        titles.set_title(item(INSPECTOR), "Inspector");

        let text_style = TextStyle::default();
        let mut style = text_style.resolve(Direction::Ltr, None, 16.0);
        style.font_size = 13.0;

        let metrics =
            StaticMetrics::with_min_pane_size(LogicalSize::new(96.0, 68.0).expect("valid min"));
        let mut chrome = DockChromeState::new();
        let solved = {
            let mut measurer = TabLabelMeasurer::new(text, &mut titles, style, 1.0);
            chrome
                .solve(
                    &dock,
                    DockSurfaceId::const_new::<1>(),
                    LogicalRect::new(0.0, 0.0, f64::from(WIDTH), f64::from(HEIGHT))
                        .expect("valid bounds"),
                    LayoutDirection::Ltr,
                    &metrics,
                    &mut measurer,
                )
                .expect("solve dock layout")
        };

        let tabs = solved
            .layout()
            .all_tabs()
            .next()
            .expect("tab strip present");
        let strip = solved.strip(tabs.node).expect("solved tab strip");
        let find_tab = |surface: SurfaceId| {
            let entry = strip
                .tabs
                .iter()
                .find(|entry| entry.key == TabKey::Item(item(surface)))
                .expect("tab entry present");
            TabRegion {
                visible: entry.visible_bounds,
                text: entry.text_bounds(),
            }
        };
        let splitter = solved
            .layout()
            .all_splitters()
            .next()
            .expect("vertical splitter present")
            .draw_bounds;

        let geometry = DockGeometry {
            scene: find_tab(SCENE),
            assets: find_tab(ASSETS),
            splitter,
        };
        titles.clear(text);
        geometry
    }

    pub fn pixel(image: &DockComposite, x: usize, y: usize) -> [u8; 4] {
        let [width, _] = image.size();
        let offset = (y * width as usize + x) * 4;
        image.rgba()[offset..offset + 4]
            .try_into()
            .expect("pixel in bounds")
    }

    pub fn is_yellow_ink([r, g, b, a]: [u8; 4]) -> bool {
        a == 255 && r > 180 && g > 170 && b < 90
    }

    pub fn is_cyan_ink([r, g, b, a]: [u8; 4]) -> bool {
        a == 255 && b > 170 && g > 150 && r < 100
    }

    pub fn count_in_rect(
        image: &DockComposite,
        rect: LogicalRect,
        y_min_override: Option<usize>,
        y_max_override: Option<usize>,
        predicate: impl Fn([u8; 4]) -> bool,
    ) -> usize {
        let [width, height] = image.size();
        let x0 = (rect.x().ceil().max(0.0) as usize).min(width as usize);
        let x1 = (rect.max().x().floor().max(0.0) as usize).min(width as usize);
        let y0 = y_min_override
            .unwrap_or_else(|| rect.y().ceil().max(0.0) as usize)
            .min(height as usize);
        let y1 = y_max_override
            .unwrap_or_else(|| rect.max().y().floor().max(0.0) as usize)
            .min(height as usize);
        let mut count = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if predicate(pixel(image, x, y)) {
                    count += 1;
                }
            }
        }
        count
    }

    pub fn assert_active_and_inactive_tabs(
        image: &DockComposite,
        active: TabRegion,
        inactive: TabRegion,
        label: &str,
    ) {
        let top_y = active.visible.y().round() as usize;
        let active_indicator_pixels =
            count_in_rect(image, active.visible, Some(top_y), Some(top_y + 2), |p| {
                p == rgba(INDICATOR_RGB)
            });
        assert!(
            active_indicator_pixels > 0,
            "{label}: active tab top 2 rows must render indicator pixels"
        );
        let below_indicator_pixels = count_in_rect(
            image,
            active.visible,
            Some(top_y + 2),
            Some(top_y + 3),
            |p| p == rgba(INDICATOR_RGB),
        );
        assert_eq!(
            below_indicator_pixels, 0,
            "{label}: active tab indicator must stay within its 2 px height"
        );
        let inactive_indicator_pixels =
            count_in_rect(image, inactive.visible, Some(top_y), Some(top_y + 2), |p| {
                p == rgba(INDICATOR_RGB)
            });
        assert_eq!(
            inactive_indicator_pixels, 0,
            "{label}: inactive tab top 2 rows must contain zero indicator pixels"
        );

        let text_top = Some(top_y + 2);
        let active_yellow = count_in_rect(image, active.text, text_top, None, is_yellow_ink);
        let active_cyan = count_in_rect(image, active.text, text_top, None, is_cyan_ink);
        assert!(
            active_yellow > 0,
            "{label}: active tab label must render yellow active_tab_ink pixels"
        );
        assert_eq!(
            active_cyan, 0,
            "{label}: active tab label must not render cyan inactive_tab_ink pixels"
        );

        let inactive_cyan = count_in_rect(image, inactive.text, text_top, None, is_cyan_ink);
        let inactive_yellow = count_in_rect(image, inactive.text, text_top, None, is_yellow_ink);
        assert!(
            inactive_cyan > 0,
            "{label}: inactive tab label must render cyan inactive_tab_ink pixels"
        );
        assert_eq!(
            inactive_yellow, 0,
            "{label}: inactive tab label must not render yellow active_tab_ink pixels"
        );
    }

    pub fn maybe_save_png(image: &DockComposite, name: &str) {
        save_png(image, name, "FRET_P38_W3_PNG_DIR");
    }

    pub fn save_png(image: &DockComposite, name: &str, variable: &str) {
        let Some(dir) = std::env::var_os(variable) else {
            return;
        };
        let dir = Path::new(&dir);
        std::fs::create_dir_all(dir).expect("create PNG output directory");
        let path = dir.join(name);
        let [width, height] = image.size();
        let file = std::fs::File::create(path).expect("create PNG file");
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .expect("write PNG header")
            .write_image_data(image.rgba())
            .expect("write PNG pixels");
    }
}

#[cfg(feature = "backend-cpu")]
#[test]
fn dock_composite_renders_active_indicator_tab_inks_and_splitter_across_themes() {
    use support::*;

    let mut host = build_session();
    let geometry = solve_geometry(host.text_cache_mut());
    let sx = geometry.splitter.center().x() as usize;

    let mut dark_app = ThemeApp {
        theme: DockChromeTheme::dark(),
    };
    let dark_img = host
        .capture_dock_composite(&mut dark_app, coordinates())
        .expect("capture dark dock composite");
    assert_eq!(dark_img.size(), [WIDTH, HEIGHT]);
    assert!(
        count_in_rect(&dark_img, geometry.scene.visible, Some(0), Some(2), |p| {
            p == [96, 165, 250, 255]
        }) > 0,
        "dark preset must paint active tab indicator"
    );
    assert_eq!(
        pixel(&dark_img, sx, 90),
        [135, 137, 139, 255],
        "dark preset splitter must paint resolved_splitter"
    );
    maybe_save_png(&dark_img, "dock-theme-dark.png");

    let mut light_app = ThemeApp {
        theme: DockChromeTheme::light(),
    };
    let light_img = host
        .capture_dock_composite(&mut light_app, coordinates())
        .expect("capture light dock composite");
    assert_eq!(light_img.size(), [WIDTH, HEIGHT]);
    assert!(
        count_in_rect(&light_img, geometry.scene.visible, Some(0), Some(2), |p| {
            p == [25, 74, 167, 255]
        }) > 0,
        "light preset must paint active tab indicator inheriting focus"
    );
    assert_eq!(
        pixel(&light_img, sx, 90),
        [121, 121, 124, 255],
        "light preset splitter must paint resolved_splitter"
    );
    maybe_save_png(&light_img, "dock-theme-light.png");

    let mut custom_app = ThemeApp {
        theme: custom_theme(),
    };
    let custom_img = host
        .capture_dock_composite(&mut custom_app, coordinates())
        .expect("capture custom dock composite");
    assert_eq!(custom_img.size(), [WIDTH, HEIGHT]);
    assert_active_and_inactive_tabs(&custom_img, geometry.scene, geometry.assets, "custom");
    for sy in [20_usize, 90, 150] {
        assert_eq!(
            pixel(&custom_img, sx, sy),
            rgba(SPLITTER_RGB),
            "splitter column at ({sx}, {sy}) must paint explicit splitter override"
        );
    }
    maybe_save_png(&custom_img, "dock-theme-custom.png");

    let mut legacy = DockChromeTheme::light();
    legacy.chrome = Color::BLACK;
    legacy.selected = Color::from_srgb8(24, 24, 30, 255);
    legacy.hover = Color::from_srgb8(42, 48, 58, 255);
    legacy.pressed = Color::from_srgb8(28, 36, 48, 255);
    legacy.ink = Color::WHITE;
    let mut legacy_app = ThemeApp { theme: legacy };
    let legacy_img = host
        .capture_dock_composite(&mut legacy_app, coordinates())
        .expect("capture legacy override dock composite");
    let is_light_text = |[r, g, b, a]: [u8; 4]| a == 255 && r > 150 && g > 150 && b > 150;
    assert!(
        count_in_rect(
            &legacy_img,
            geometry.scene.text,
            Some(2),
            None,
            is_light_text
        ) > 0,
        "legacy ink override must paint light active tab text on black chrome"
    );
    assert!(
        count_in_rect(
            &legacy_img,
            geometry.assets.text,
            Some(2),
            None,
            is_light_text
        ) > 0,
        "legacy ink override must paint light derived inactive tab text on black chrome"
    );
    assert_eq!(
        pixel(&legacy_img, sx, 90),
        [116, 116, 116, 255],
        "legacy override splitter must adapt to black chrome"
    );

    let mut nan_theme = custom_theme();
    nan_theme.active_tab_indicator = Some(Color::from_linear(f32::NAN, 0.5, 0.8, 1.0));
    let mut nan_app = ThemeApp { theme: nan_theme };
    let nan_first = host
        .capture_dock_composite(&mut nan_app, coordinates())
        .expect("capture first frame with sanitized NaN indicator");
    let nan_second = host
        .capture_dock_composite(&mut nan_app, coordinates())
        .expect("capture second frame with sanitized NaN indicator");
    assert_eq!(
        nan_first, nan_second,
        "sanitized non-finite theme must produce deterministic identical frames"
    );

    for disabled_height in [0.0_f32, -2.0, f32::NAN, f32::INFINITY] {
        let mut theme = custom_theme();
        theme.active_tab_indicator_height = disabled_height;
        let mut app = ThemeApp { theme };
        let image = host
            .capture_dock_composite(&mut app, coordinates())
            .expect("capture dock composite with disabled indicator");
        let indicator_pixels =
            count_in_rect(&image, geometry.scene.visible, Some(0), Some(2), |p| {
                p == rgba(INDICATOR_RGB)
            });
        assert_eq!(
            indicator_pixels, 0,
            "indicator height {disabled_height:?} must render zero indicator pixels"
        );
    }
}

#[cfg(feature = "backend-cpu")]
#[test]
fn switching_active_tab_moves_indicator_and_swaps_tab_inks() {
    use support::*;

    let mut host = build_session();
    let geometry = solve_geometry(host.text_cache_mut());
    let mut app = ThemeApp {
        theme: custom_theme(),
    };

    let initial = host
        .capture_dock_composite(&mut app, coordinates())
        .expect("capture initial active tab");
    assert_active_and_inactive_tabs(&initial, geometry.scene, geometry.assets, "before switch");

    assert_eq!(
        host.prepare_show(&mut app, ASSETS)
            .expect("activate Assets tab"),
        None
    );
    let switched = host
        .capture_dock_composite(&mut app, coordinates())
        .expect("capture switched active tab");
    assert_active_and_inactive_tabs(&switched, geometry.assets, geometry.scene, "after switch");
}

#[cfg(feature = "backend-cpu")]
#[test]
fn dock_config_and_drawer_mode_reach_the_offscreen_composite() {
    use dockspace::{
        DockLayout, DockNode, DockRoot, DockSide, DockSurface, EdgeDockMode, EdgeDockSpec,
        LayoutConfig, RootId,
    };
    use support::*;
    let mut host = build_session();
    let mut app = ThemeApp {
        theme: custom_theme(),
    };
    assert_eq!(host.dock_layout_config().unwrap().pane_gap, 0.);
    let before = host.dock_layout_config().unwrap().clone();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.] {
        let mut invalid = before.clone();
        invalid.pane_gap = bad;
        assert!(matches!(
            host.set_dock_layout_config(invalid),
            Err(fret_host::HostError::Dock)
        ));
        assert_eq!(host.dock_layout_config(), Some(&before));
    }
    assert!(!host.set_dock_layout_config(before).unwrap());
    let config = LayoutConfig::island();
    assert!(host.set_dock_layout_config(config.clone()).unwrap());
    let spaced = host
        .capture_dock_composite(&mut app, coordinates())
        .unwrap();
    assert_eq!(pixel(&spaced, 20, 90), rgba([28, 34, 44]));
    assert_ne!(pixel(&spaced, 4, 90), pixel(&spaced, 20, 90));
    maybe_save_png(&spaced, "dock-spacing.png");

    let side = DockSide::Right;
    let surface = DockSurface::new(
        dockspace::SurfaceId::const_new::<1>(),
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([item(SCENE), item(ASSETS)]),
        ),
    )
    .with_edge_dock(EdgeDockSpec::new(
        side,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(INSPECTOR)])),
        160.,
    ));
    host.set_dockspace(DockLayout::new([surface]).unwrap())
        .unwrap();
    host.set_dock_layout_config(config).unwrap();
    assert_eq!(host.edge_dock_mode(side), Some(EdgeDockMode::Docked));
    let docked = host
        .capture_dock_composite(&mut app, coordinates())
        .unwrap();
    assert!(host.set_edge_dock_mode(side, EdgeDockMode::Island).unwrap());
    assert!(!host.set_edge_dock_mode(side, EdgeDockMode::Island).unwrap());
    let island = host
        .capture_dock_composite(&mut app, coordinates())
        .unwrap();
    assert_eq!(pixel(&docked, 466, 90), rgba([32, 32, 46]));
    assert_eq!(pixel(&island, 466, 90), rgba([28, 34, 44]));
    assert_eq!(pixel(&island, 400, 90), rgba([32, 32, 46]));
    maybe_save_png(&island, "dock-island.png");
}

#[cfg(feature = "backend-cpu")]
#[test]
fn split_island_gap_occludes_main_pixels_and_pane_hits() {
    use dockspace::{
        Axis, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface, Dockspace,
        EdgeDockMode, EdgeDockSpec, LayoutDirection, LogicalRect, RootId,
    };
    use fret_core::{
        layout::Direction,
        text::{TextLayoutCache, TextStyle},
    };
    use fret_dockspace::{DockChromeState, StaticMetrics, TabLabelMeasurer, TabTextNodes};
    use support::*;
    let surface = dockspace::SurfaceId::const_new::<1>();
    let drawer = DockNode::equal_split(
        Axis::Vertical,
        [
            DockNode::pane(item(ASSETS)),
            DockNode::pane(item(INSPECTOR)),
        ],
    )
    .unwrap();
    let layout = DockLayout::new([DockSurface::new(
        surface,
        DockRoot::new(RootId::const_new::<1>(), DockNode::pane(item(SCENE))),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Right,
            DockRoot::new(RootId::const_new::<2>(), drawer),
            180.,
        )
        .with_mode(EdgeDockMode::Island),
    )])
    .unwrap();
    let mut host = build_session();
    host.set_dockspace(layout.clone()).unwrap();
    let mut config = host.dock_layout_config().unwrap().clone();
    config.pane_gap = 8.;
    host.set_dock_layout_config(config.clone()).unwrap();
    let mut theme = DockChromeTheme::dark();
    theme.canvas_backdrop = Some(color([255, 240, 80]));
    theme.group_corner_radius = 8.;
    let image = host
        .capture_dock_composite(&mut ThemeApp { theme }, coordinates())
        .unwrap();
    save_png(&image, "island-gap.png", "FRET_CAPTURE_P42_DOCK_PNG_DIR");
    let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    *dock.config_mut() = config;
    let mut text = TextLayoutCache::new();
    let mut nodes = TabTextNodes::new();
    let style = TextStyle::default();
    let frame = DockChromeState::new()
        .solve(
            &dock,
            surface,
            LogicalRect::new(0., 0., WIDTH.into(), HEIGHT.into()).unwrap(),
            LayoutDirection::Ltr,
            &StaticMetrics::default(),
            &mut TabLabelMeasurer::new(
                &mut text,
                &mut nodes,
                style.resolve(Direction::Ltr, None, 16.),
                1.,
            ),
        )
        .unwrap();
    let gap = frame
        .layout()
        .all_splitters()
        .next()
        .unwrap()
        .draw_bounds
        .center();
    assert!(frame.pane_hit(gap).is_none());
    assert_eq!(
        pixel(&image, gap.x() as usize, gap.y() as usize),
        rgba([255, 240, 80])
    );
    assert_eq!(pixel(&image, 100, gap.y() as usize), rgba([28, 34, 44]));
    assert_eq!(pixel(&image, gap.x() as usize, 40), rgba([24, 40, 44]));
}

#[cfg(feature = "backend-cpu")]
#[test]
fn card_workspace_mirrors_decorations_actions_and_clips_opaque_panes() {
    use dockspace::{Axis, DockLayout, DockNode, EdgeInsets, LayoutDirection};
    use fret_core::behaviors::KeepLifecycle;
    use fret_host::{
        DockHeaderActionVisual, DockTabDecoration, SurfaceId,
        session::{
            DockMetrics, HeaderActionId as Id, HeaderActionSlot as Slot, SurfaceCoordinates,
        },
    };
    use fret_render::{Icon, IconPath, IconStyle};
    use support::*;

    let icon =
        |path: &'static str| Icon::new([IconPath::new(path, IconStyle::Stroke { width: 2. })]);
    const BACKDROP: [u8; 3] = [13, 16, 21];
    const BORDER: [u8; 3] = [77, 86, 103];
    const TIMELINE: SurfaceId = SurfaceId(4);
    const W: usize = 900;
    let coords = SurfaceCoordinates::new([W as u32, 360], 1., 1.);
    let mut host = build_session();
    assert!(host.add_tab(TIMELINE, make_surface([31, 37, 46]), KeepLifecycle::Keep));
    let column = DockNode::split(
        Axis::Vertical,
        [
            (DockNode::tabs([item(SCENE), item(ASSETS)]), 2.),
            (DockNode::pane(item(TIMELINE)), 1.),
        ],
    )
    .unwrap();
    host.set_dockspace(DockLayout::single(
        DockNode::split(
            Axis::Horizontal,
            [(column, 2.), (DockNode::tabs([item(INSPECTOR)]), 1.)],
        )
        .unwrap(),
    ))
    .unwrap();
    let mut config = host.dock_layout_config().unwrap().clone();
    config.surface_padding = EdgeInsets::uniform(6.);
    config.pane_gap = 6.;
    host.set_dock_layout_config(config).unwrap();
    let mut theme = DockChromeTheme::dark();
    theme.chrome = color([37, 43, 53]);
    theme.selected = color([51, 62, 78]);
    theme.group_border = Some(color(BORDER));
    theme.group_corner_radius = 6.;
    theme.canvas_backdrop = Some(color(BACKDROP));
    theme.active_tab_ink = Some(color([166, 213, 255]));
    theme.inactive_tab_ink = Some(color([184, 191, 204]));
    let mut app = ThemeApp { theme };
    for (pane, path, dirty) in [
        (
            SCENE,
            "M12 2L22 7V17L12 22L2 17V7Z M2 7L12 12L22 7 M12 12V22",
            true,
        ),
        (ASSETS, "M2 5H10L13 8H22V20H2Z M2 10H22", true),
        (
            INSPECTOR,
            "M3 6H21 M3 12H21 M3 18H21 M8 3V9 M16 9V15 M10 15V21",
            false,
        ),
    ] {
        let decoration = DockTabDecoration::default()
            .with_icon(Some(icon(path)))
            .with_dirty(dirty);
        host.set_dock_tab_decoration(pane, decoration.clone())
            .unwrap();
        assert_eq!(host.dock_tab_decoration(pane), Some(&decoration));
    }
    assert!(
        host.set_dock_tab_decoration(SurfaceId(99), DockTabDecoration::default())
            .is_err()
    );
    let actions = [Id::Pin, Id::Float, Id::PaneMenu].map(|id| Slot::new(id, 28., 1));
    host.set_dock_header_actions(host.dock_tabs_node(SCENE).unwrap(), &[], &actions)
        .unwrap();
    host.set_dock_header_actions(
        host.dock_tabs_node(INSPECTOR).unwrap(),
        &[Slot::new(Id::Zoom, 28., 1)],
        &[],
    )
    .unwrap();
    let custom = DockHeaderActionVisual::default()
        .with_label("Float")
        .with_icon(Some(icon("M3 7H16V20H3Z M8 7V3H21V16H16")));
    host.set_dock_header_action_visual(Id::Float, custom.clone());
    for (direction, name) in [
        (LayoutDirection::Ltr, "card-ltr.png"),
        (LayoutDirection::Rtl, "card-rtl.png"),
    ] {
        let mut metrics = DockMetrics::default();
        metrics.direction = direction;
        host.set_dock_chrome(Some(theme), metrics).unwrap();
        let image = host.capture_dock_composite(&mut app, coords).unwrap();
        save_png(&image, name, "FRET_CAPTURE_P42_DOCK_PNG_DIR");
        let at = |x: usize, y| {
            pixel(
                &image,
                if direction == LayoutDirection::Ltr {
                    x
                } else {
                    W - 1 - x
                },
                y,
            )
        };
        for (x, y) in [
            (0, 60),
            (5, 60),
            (6, 6),
            (6, 353),
            (596, 80),
            (300, 239),
            (893, 353),
        ] {
            assert_eq!(at(x, y), rgba(BACKDROP), "{name} gap or corner {x},{y}");
        }
        for (x, y) in [(6, 90), (6, 300), (40, 6), (40, 353), (893, 90)] {
            assert_eq!(at(x, y), rgba(BORDER), "{name} border {x},{y}");
        }
        assert_eq!(at(7, 90), rgba([28, 34, 44]));
        assert_eq!(at(7, 300), rgba([31, 37, 46]));
        let count = |start, end, filter: fn([u8; 4]) -> bool| {
            (start..end)
                .flat_map(|x| (10..32).map(move |y| at(x, y)))
                .filter(|&p| filter(p))
                .count()
        };
        let amber = |[r, g, b, _]: [u8; 4]| r > 240 && g > 175 && g < 215 && b < 100;
        assert!(
            count(16, 31, |[r, g, b, _]| b > 190 && g > 150 && b > r + 45) > 10,
            "{name} scene icon"
        );
        assert!(
            count(117, 145, |[r, g, b, _]| r > 135 && g > 135 && b > 145) > 10,
            "{name} assets icon"
        );
        assert!(
            count(50, 112, amber) > 12 && count(150, 228, amber) > 12,
            "{name} dirty dots"
        );
        for center in [524, 552, 580, 614] {
            assert!(
                count(center - 9, center + 9, |[r, g, b, _]| r > 130
                    && g > 130
                    && b > 130)
                    > 5,
                "{name} action {center}"
            );
        }
        let scene_group = host.dock_tabs_node(SCENE).unwrap();
        let inspector_group = host.dock_tabs_node(INSPECTOR).unwrap();
        host.set_dock_group_header_action_visual(inspector_group, Id::Float, Default::default());
        assert_eq!(
            host.capture_dock_composite(&mut app, coords)
                .unwrap()
                .rgba(),
            image.rgba()
        );
        host.set_dock_group_header_action_visual(scene_group, Id::Float, Default::default());
        assert_ne!(
            host.capture_dock_composite(&mut app, coords)
                .unwrap()
                .rgba(),
            image.rgba()
        );
        host.clear_dock_group_header_action_visual(scene_group, Id::Float);
        host.clear_dock_group_header_action_visual(inspector_group, Id::Float);
        assert_eq!(
            host.capture_dock_composite(&mut app, coords)
                .unwrap()
                .rgba(),
            image.rgba()
        );
        host.clear_dock_header_action_visual(Id::Float);
        let fallback = host.capture_dock_composite(&mut app, coords).unwrap();
        assert_ne!(image.rgba(), fallback.rgba());
        host.set_dock_header_action_visual(Id::Float, custom.clone());
    }
    host.set_dock_tab_decoration(SCENE, Default::default())
        .unwrap();
    assert!(host.dock_tab_decoration(SCENE).is_none());
}

#[cfg(feature = "backend-cpu")]
#[test]
fn dock_08_cpu_cards_and_edge_modes() {
    use dockspace::{
        DockLayout, DockNode, DockRoot, DockSide, DockSurface, EdgeDockMode, EdgeDockSpec,
        LayoutDirection, RootId,
    };
    use fret_host::{
        DockComposite, DockTabDecoration,
        session::{DockMetrics, SurfaceCoordinates},
    };
    use fret_render::{Icon, IconPath, IconStyle};
    use support::*;

    // Preserve the exact CPU pixels. Rows are LTR then RTL, separated by a dark gutter.
    fn sheet(name: &str, rows: &[Vec<DockComposite>]) {
        let Some(dir) = std::env::var_os("FRET_CAPTURE_P46_DOCK08_PNG_DIR") else {
            return;
        };
        let gap = 12;
        let width = rows[0]
            .iter()
            .map(|image| image.size()[0] + gap)
            .sum::<u32>()
            + gap;
        let height = rows.iter().map(|row| row[0].size()[1] + gap).sum::<u32>() + gap;
        let mut pixels = [13, 16, 21, 255].repeat((width * height) as usize);
        let mut y = gap;
        for row in rows {
            let mut x = gap;
            for image in row {
                let [w, h] = image.size();
                assert_eq!(h, row[0].size()[1]);
                for (i, line) in image.rgba().chunks_exact(w as usize * 4).enumerate() {
                    let start = ((y as usize + i) * width as usize + x as usize) * 4;
                    pixels[start..start + line.len()].copy_from_slice(line);
                }
                x += w + gap;
            }
            assert_eq!(x, width);
            y += row[0].size()[1] + gap;
        }
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::File::create(std::path::Path::new(&dir).join(name)).unwrap();
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    let mut theme = DockChromeTheme::dark();
    theme.group_corner_radius = 6.;
    theme.group_border = Some(color([77, 86, 103]));
    theme.chrome = color([37, 43, 53]);
    theme.selected = color([51, 66, 88]);
    theme.active_tab_ink = Some(color([192, 224, 255]));
    theme.canvas_backdrop = Some(color([13, 16, 21]));
    let mut app = ThemeApp { theme };
    let mut cards = Vec::new();
    let mut edges = Vec::new();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut metrics = DockMetrics::default();
        metrics.direction = direction;
        let mut host = build_session();
        let mut row = Vec::new();
        for width in [344, 32, 48, 64] {
            let tabs = if width == 344 {
                DockNode::tabs([item(SCENE), item(ASSETS), item(INSPECTOR)])
            } else {
                DockNode::tabs([item(SCENE)])
            };
            host.set_dockspace(DockLayout::single(tabs)).unwrap();
            host.set_dock_chrome(Some(theme), metrics).unwrap();
            for (pane, path) in [
                (
                    SCENE,
                    "M12 2L22 7V17L12 22L2 17V7Z M2 7L12 12L22 7 M12 12V22",
                ),
                (ASSETS, "M2 5H10L13 8H22V20H2Z M2 10H22"),
            ] {
                if width != 344 && pane != SCENE {
                    continue;
                }
                let icon = Icon::new([IconPath::new(path, IconStyle::Stroke { width: 2. })]);
                host.set_dock_tab_decoration(
                    pane,
                    DockTabDecoration::default()
                        .with_icon(Some(icon))
                        .with_dirty(true),
                )
                .unwrap();
            }
            row.push(
                host.capture_dock_composite(
                    &mut app,
                    SurfaceCoordinates::new([width * 2, 144], 2., 1.),
                )
                .unwrap(),
            );
        }
        cards.push(row);
        let mut surface = DockSurface::new(
            dockspace::MAIN_SURFACE,
            DockRoot::new(RootId::const_new::<1>(), DockNode::tabs([item(SCENE)])),
        );
        for (side, pane) in [(DockSide::Bottom, ASSETS), (DockSide::Left, INSPECTOR)] {
            let root = DockRoot::new(
                RootId::try_new(pane.0).unwrap(),
                DockNode::tabs([item(pane)]),
            );
            surface = surface.with_edge_dock(
                EdgeDockSpec::new(side, root, 160.)
                    .with_open(false)
                    .with_collapsed_strip(28.),
            );
        }
        host.set_dockspace(DockLayout::new([surface]).unwrap())
            .unwrap();
        host.set_dock_chrome(Some(theme), metrics).unwrap();
        // The island overlays the main pane. Keep its stage below the document header.
        let mut config = host.dock_layout_config().unwrap().clone();
        config.island_inset.top = config.tabs_chrome.header_height + 4.;
        host.set_dock_layout_config(config).unwrap();
        let mut row = Vec::new();
        for mode in [EdgeDockMode::Docked, EdgeDockMode::Island] {
            for side in [DockSide::Bottom, DockSide::Left] {
                host.set_edge_dock_mode(side, mode).unwrap();
            }
            row.push(
                host.capture_dock_composite(&mut app, SurfaceCoordinates::new([480, 284], 2., 1.))
                    .unwrap(),
            );
        }
        assert_ne!(row[0].rgba(), row[1].rgba());
        edges.push(row);
    }
    sheet("dock-08-cards-and-slots.png", &cards);
    sheet("dock-08-edge-strip-mode.png", &edges);
}

#[test]
fn studio_chrome_maps_the_same_palette_to_every_dock_state() {
    use fret_host::session::{DockTabIndicatorPlacement, StudioChromeTokens};
    for (tokens, theme) in [
        (StudioChromeTokens::dark(), DockChromeTheme::studio_dark()),
        (
            StudioChromeTokens::slate_dark(),
            DockChromeTheme::studio_slate_dark(),
        ),
        (StudioChromeTokens::light(), DockChromeTheme::studio_light()),
        (
            StudioChromeTokens::high_contrast(),
            DockChromeTheme::studio_high_contrast(),
        ),
    ] {
        assert_eq!(theme, DockChromeTheme::from_studio_tokens(tokens));
        assert_eq!(theme.chrome, tokens.surface_frame);
        assert_eq!(theme.selected, tokens.surface_panel);
        assert_eq!(theme.group_shadow, Some(tokens.shadow_overlay));
        assert_eq!(theme.tooltip_fill, Some(tokens.surface_overlay));
        assert_eq!(
            theme.active_tab_indicator_placement,
            DockTabIndicatorPlacement::Bottom
        );
        assert_eq!(theme.resolved_active_tab_indicator(), tokens.accent_text);
        assert!(contrast_ratio(theme.ink, tokens.surface_overlay) >= 4.5);
        for fill in [theme.selected, theme.chrome, theme.pressed, theme.hover] {
            assert!(contrast_ratio(theme.resolved_active_tab_ink(), fill) >= 4.5);
            assert!(contrast_ratio(theme.resolved_inactive_tab_ink(), fill) >= 4.5);
            assert!(contrast_ratio(theme.resolved_active_tab_indicator(), fill) >= 3.);
            assert!(contrast_ratio(theme.resolved_dirty_indicator(), fill) >= 3.);
        }
        assert!(contrast_ratio(theme.resolved_splitter(), theme.chrome) >= 3.);
    }
    let high = DockChromeTheme::studio_high_contrast();
    assert_eq!(high.group_shadow, Some(Color::TRANSPARENT));
    assert!(contrast_ratio(high.focus, high.chrome) >= 7.);
}

mod studio_parity {
    use super::Color;
    use fret_host::session::StudioChromeTokens;

    fn read(name: &str) -> String {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../registries/fret-ui-studio/src/themes");
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    fn token(source: &str, path: &str) -> Option<Color> {
        let (group, name) = path.split_once('.')?;
        let section = source
            .split_once(&format!("    {group} {{"))?
            .1
            .split_once("    }")?
            .0;
        section.lines().find_map(|line| {
            let (key, value) = line.trim().split_once(" = ")?;
            if key.trim_end_matches(": Color") == name {
                Color::from_hex(value)
            } else {
                None
            }
        })
    }

    #[test]
    fn studio_presets_follow_the_registry_including_slate_inheritance() {
        let dark = read("dark.fret");
        for (palette, source) in [
            (StudioChromeTokens::dark(), dark.clone()),
            (StudioChromeTokens::slate_dark(), read("slate_dark.fret")),
            (StudioChromeTokens::light(), read("light.fret")),
            (
                StudioChromeTokens::high_contrast(),
                read("high_contrast.fret"),
            ),
        ] {
            for (path, actual) in [
                ("surface.frame", palette.surface_frame),
                ("surface.panel", palette.surface_panel),
                ("surface.hover", palette.surface_hover),
                ("surface.pressed", palette.surface_pressed),
                ("surface.overlay", palette.surface_overlay),
                ("text.primary", palette.text_primary),
                ("text.secondary", palette.text_secondary),
                ("text.on_accent", palette.text_on_accent),
                ("accent.primary", palette.accent_primary),
                ("accent.text", palette.accent_text),
                ("border.strong", palette.border_strong),
                ("border.focus", palette.border_focus),
                ("border.default", palette.border_default),
                ("shadow.overlay", palette.shadow_overlay),
                ("dirty.indicator", palette.dirty_indicator),
            ] {
                let expected = token(&source, path).or_else(|| token(&dark, path));
                assert_eq!(Some(actual), expected, "{path}");
            }
        }
    }
}
