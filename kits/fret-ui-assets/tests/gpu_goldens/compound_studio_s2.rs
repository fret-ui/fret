use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, compile_scene, contrast_ratio, keyed, pin_fonts, pixel_luminance, record,
        required_bounds, required_text, set_fixture_locale,
    },
    package_fixtures::parts,
};
use fret_core::{
    WakeDemand,
    layout::{Direction, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, ValueKey,
    patch::{EnvironmentScope, KeyedVecAdapter, MountOptions, VirtualAdapters, VirtualRowSize},
};
use fret_inspector::color::{ColorPicker, ColorPickerController};
use fret_render::{Color, Rect};
use fret_test::{FretTester, golden::Capture};
use std::{path::PathBuf, time::Duration};

fn logs(rtl: bool) -> VirtualAdapters {
    let mut adapter = KeyedVecAdapter::new(
        1,
        (1..=512u64).collect(),
        VirtualRowSize::Fixed(if rtl { 44.8 } else { 24. }),
        |&key| ValueKey::U64(key),
        |&key| {
            let (level, message) = match key {
                1 => (3u64, "Compiled 18 material variants"),
                2 => (1, "Coat roughness uses the fallback texture"),
                3 => (0, "Preview ready at 2048 × 2048"),
                _ => (0, "Uploaded preview texture"),
            };
            Some(record([
                ("id", key.into()),
                ("time", format!("10:42:{:02}", key % 60).into()),
                ("level", level.into()),
                ("level_label", UiValue::Null),
                ("message", message.into()),
                ("repeats", 1i64.into()),
                ("detail", "".into()),
            ]))
        },
    );
    adapter.set_visible(0..8).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert(
            "studio.material_workbench.logs",
            adapter.snapshot().unwrap(),
        )
        .unwrap();
    adapters
}

fn mount(theme: &str, rtl: bool, focus: bool, size: [u32; 2]) -> FretTester {
    let app_theme = if theme == "slate_dark" {
        "studio_app_slate_dark".to_owned()
    } else {
        theme.replace("studio_", "studio_app_")
    };
    let body = if focus {
        r#"s::ColorPickerPopoverRoot(open <=> opened,hdr:true,label:"Ember / HDR",sample_scope:"Viewport") {
        fill tools { text("OKLCH    /    sRGB + Display P3",selectable:false) }
    }"#
    } else {
        "Story()"
    };
    let [width, height] = size;
    let source = format!(
        r#"@fret(1)
import "@fret_ui/studio" as s
import {{ Story }} from "@fret_ui/stories/studio/compound_material_workbench.fret"
export component Scene() {{
    state opened:Bool=true
    col(w:{width}px,h:{height}px,bg:$s::StudioTokens.surface.frame,color:$s::StudioTokens.text.primary,text_style:$s::StudioTokens.font.body) @theme(apply:[s::{theme},s::{app_theme}]) {{ {body} }}
}}"#
    );
    let module = compile_scene(&source, "compound_studio_s2");
    let viewport = ViewportMetrics::new(size.map(|n| n as f32));
    let env = SurfaceEnvironment::new(viewport, 96., 1.)
        .with_font_scale(if rtl { 2. } else { 1. })
        .with(|env| {
            env.reduced_motion = Some(true);
            env.high_contrast = theme == "studio_high_contrast";
        });
    let mut store = DataStore::new();
    set_fixture_locale(
        &mut store,
        if rtl { Direction::Rtl } else { Direction::Ltr },
    );
    let adapters = logs(rtl);
    let logs = adapters.get("studio.material_workbench.logs").unwrap();
    let window = logs
        .visible()
        .map(|i| logs.row_at(i).unwrap().clone())
        .collect::<Vec<_>>();
    let path = store.path("studio.material_workbench.log_window");
    assert!(store.set(path, window.into()));
    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        viewport.size().into(),
        store,
        MountOptions::default().with(|options| {
            options.track_changes = true;
            options.environment = EnvironmentScope::Initial(env);
            options.virtual_adapters = Some(adapters);
        }),
    )
    .unwrap();
    ui.set_environment(env);
    ui.tree.set_reduced_motion(true);
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();
    let root = keyed(&ui, "color-picker-controls");
    let raw = Color::from_linear(2., 0.24, 0.08, 0.8);
    let mut picker = ColorPicker::new(raw).unwrap();
    picker.set_reference_background(Some(Color::from_linear(0.01, 0.01, 0.01, 1.)));
    picker.set_oklch(true);
    let report = picker.wide_view().contrast().unwrap();
    let controller = ui
        .with_mount(|tree, store, _, mount| {
            ColorPickerController::attach(tree, store, mount, root, picker)
        })
        .unwrap()
        .unwrap();
    assert_eq!(controller.picker().linear(), raw);
    assert_eq!(ui.pump_until_settled().unwrap().wake(), WakeDemand::Parked);
    assert_eq!(ui.store.evaluation_faults(), Default::default());
    required_text(&ui, &format!("WCAG {:.2}:1", report.wcag_ratio));
    required_text(&ui, &format!("APCA {:+.1} Lc", report.apca_lc));
    if !focus {
        for caption in [
            "60.0 FPS",
            "16.67 ms",
            "textures/ceramics/ember_coat.png",
            match ui.tree.shortcut_platform() {
                fret_core::ShortcutPlatform::MacOs => "⌃B",
                fret_core::ShortcutPlatform::Control => "Ctrl+B",
            },
        ] {
            let node = required_text(&ui, caption);
            assert_eq!(
                ui.tree.resolved_layout_direction(node),
                Direction::Ltr,
                "{caption}"
            );
            let rect = required_bounds(&ui, node);
            assert!(
                rect.x >= 0.
                    && rect.x + rect.width <= width as f32
                    && rect.y + rect.height <= height as f32,
                "{caption}: {rect:?}"
            );
        }
        required_text(&ui, "10:42:01");
        assert!(ui.tree.layers().contains(keyed(&ui, "asset-picker-panel")));
        required_bounds(&ui, keyed(&ui, "studio_command_palette_panel"));
        required_text(&ui, "Bake material");
    }
    ui
}

fn luma(c: &Capture, x: f32, y: f32) -> f32 {
    pixel_luminance(c.pixel_at_logical([x, y]).unwrap())
}
fn check_high_contrast(ui: &FretTester, c: &Capture) {
    let handle = parts(ui, "handle")
        .find(|&id| {
            ui.tree
                .parent(id)
                .is_some_and(|p| ui.mounted().unwrap().tag(p) == Some("split_pane"))
        })
        .expect("log split handle");
    let handle = required_bounds(ui, handle);
    assert!(handle.width >= 1438., "log span {handle:?}");
    let x = handle.x + handle.width * 0.75;
    let y = handle.y + handle.height * 0.5;
    assert!(
        contrast_ratio(luma(c, x, y), luma(c, x, y - 3.)) >= 3.,
        "handle {handle:?}"
    );
    let bounds = required_bounds(ui, required_text(ui, "60.0 FPS"));
    let bg = luma(c, bounds.x - 3., bounds.y + bounds.height / 2.);
    let mut ink = 0f32;
    for y in bounds.y as u32..(bounds.y + bounds.height) as u32 {
        for x in bounds.x as u32..(bounds.x + bounds.width) as u32 {
            ink = ink.max(luma(c, x as f32, y as f32));
        }
    }
    assert!(
        contrast_ratio(ink, bg) >= 7.,
        "metric ink {ink} background {bg}"
    );
    let panel = required_bounds(ui, keyed(ui, "color-picker-panel"));
    let y = panel.y + panel.height / 2.;
    assert!(
        contrast_ratio(luma(c, panel.x + 0.5, y), luma(c, panel.x + 3., y)) >= 3.,
        "panel edge {panel:?}"
    );
}

fn check_plane(c: &Capture, plane: Rect) {
    assert!(plane.width > 240. && plane.height >= 150.);
    let y = plane.y + plane.height * 0.5;
    let sample = |u: f32| c.pixel_at_logical([plane.x + u * plane.width, y]).unwrap();
    let neutral = sample(0.03);
    let warm = sample(0.93);
    assert!(warm[0] > neutral[0] && warm[0] > warm[2]);
    let line = (0..plane.width as u32)
        .map(|x| luma(c, plane.x + x as f32, y))
        .collect::<Vec<_>>();
    let white = line.iter().position(|&v| v > 0.85).expect("sRGB limit");
    assert!(line[white + 2..].iter().any(|&v| v < 0.025), "P3 limit");
}

// A range edge through a digit used to paint a solid column all the way up
// the editor. Sample the interior edge above the final two accent pixels.
fn check_channel_clearance(ui: &FretTester, capture: &Capture) {
    let mut checked = 0;
    for fill in parts(ui, "fill") {
        let Some(rect) = ui.tree.visual_bounds(fill) else {
            continue;
        };
        if rect.width < 3. || rect.height < 14. {
            continue;
        }
        let x = (rect.x + rect.width - 1.5).floor();
        let y = (rect.y + rect.height - 1.5).floor();
        let Some(accent) = capture.pixel_at_logical([x, y]) else {
            continue;
        };
        let clear = (4..rect.height as i32 - 3)
            .filter(|&dy| {
                capture
                    .pixel_at_logical([x, y - dy as f32])
                    .is_some_and(|pixel| (0..3).any(|i| pixel[i].abs_diff(accent[i]) > 10))
            })
            .count();
        assert!(clear >= 3, "solid vertical fill edge at {rect:?}");
        checked += 1;
    }
    assert!(checked >= 5, "only {checked} visible channel accents");
}

fn check_neutral_ramps(ui: &mut FretTester) {
    let root = keyed(ui, "color-picker-controls");
    let mut previous = None;
    for (wide, blue) in [(true, 0.36), (false, 0.361)] {
        let mut picker = ColorPicker::new(Color::from_linear(0.36, 0.36, blue, 0.55)).unwrap();
        picker.set_oklch(wide);
        let _controller = ui
            .with_mount(|tree, store, _, mount| {
                ColorPickerController::attach(tree, store, mount, root, picker)
            })
            .unwrap()
            .unwrap();
        ui.pump_until_settled().unwrap();
        let capture = capture_gpu(ui, [360, 624]).unwrap();
        let sample = |name, x: f32| {
            let rect = required_bounds(ui, parts(ui, name).next().unwrap());
            capture
                .pixel_at_logical([rect.x + x * rect.width, rect.y + rect.height * 0.5])
                .unwrap()
        };
        let gray = sample("alpha_track", 0.94);
        assert!(
            gray[0].abs_diff(gray[1]) <= 4 && gray[1].abs_diff(gray[2]) <= 4,
            "{gray:?}"
        );
        let hue = sample("hue_track", 0.18);
        if let Some(before) = previous {
            assert_ne!(hue, before);
        }
        previous = Some(hue);
    }
}

#[test]
fn compound_studio_s2() {
    let dir = std::env::var_os("FRET_P86_S2_CAPTURE_DIR").map(PathBuf::from);
    for (theme, rtl, focus, file) in [
        ("studio_dark", false, false, "s2-studio-dark.png"),
        ("studio_light", false, false, "s2-studio-light.png"),
        ("studio_high_contrast", false, false, "s2-high-contrast.png"),
        ("studio_dark", false, true, "s2-oklch-color-popover.png"),
        ("studio_dark", true, false, "s2-rtl-2x.png"),
        ("slate_dark", false, false, ""),
    ] {
        let size = if focus { [360, 624] } else { [1440, 960] };
        let mut ui = mount(theme, rtl, focus, size);
        let c = capture_gpu(&ui, size).unwrap();
        eprintln!("{file} {:?}", c.adapter);
        if let Some(dir) = &dir
            && !file.is_empty()
        {
            assert!(c.adapter.name.contains("RTX 4090"), "{:?}", c.adapter);
            std::fs::create_dir_all(dir).unwrap();
            c.image.save_png(&dir.join(file)).unwrap();
        }
        if rtl {
            let panel = keyed(&ui, "color-picker-panel");
            assert!(
                ui.tree
                    .set_scroll_offset(panel, ui.tree.scroll_limit(panel))
            );
            ui.pump(Duration::ZERO).unwrap();
            check_channel_clearance(&ui, &capture_gpu(&ui, size).unwrap());
        } else if focus || theme == "studio_high_contrast" {
            check_channel_clearance(&ui, &c);
        }
        if focus {
            check_plane(&c, required_bounds(&ui, keyed(&ui, "color-picker-sv")));
            check_neutral_ramps(&mut ui);
        }
        if theme == "studio_high_contrast" {
            check_high_contrast(&ui, &c);
        }
    }
}
