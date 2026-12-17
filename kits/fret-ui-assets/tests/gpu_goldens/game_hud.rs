use std::time::Duration;

use fret_core::{
    KeyCode,
    layout::{Direction, Edges, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::{Color, Rect};
use fret_test::{
    Finder, FretTester,
    golden::{Capture, GoldenTolerance, RgbaImage, contrast_ratio},
};

use crate::{
    capture_gpu,
    craft_harness::{SceneBuilder, key_down, only, rects_overlap, required_bounds, required_text},
    registry_goldens::path,
};

struct HudCase {
    name: &'static str,
    theme: &'static str,
    size: [u32; 2],
    safe_area: Edges<f32>,
    title_inset: f32,
    scale: f32,
    direction: Direction,
    high_contrast: bool,
}

const DESKTOP: HudCase = HudCase {
    name: "desktop",
    theme: "Desktop",
    size: [1280, 720],
    safe_area: Edges {
        left: 18.0,
        right: 32.0,
        top: 16.0,
        bottom: 24.0,
    },
    title_inset: 0.0,
    scale: 1.0,
    direction: Direction::Ltr,
    high_contrast: false,
};

fn mount(case: &HudCase) -> FretTester {
    let source = format!(
        r#"@fret(1)
import {{ FullscreenHud }} from "@fret_ui/stories/game/tactical_hud.fret"
extern readonly show_hud: Bool

export component Scene() {{
    FullscreenHud(viewport: .{}, show_hud: show_hud)
}}
"#,
        case.theme,
    );
    let mut viewport = ViewportMetrics::new(case.size.map(|side| side as f32));
    viewport.safe_area = case.safe_area;
    let mut store = DataStore::new();
    let show_hud = store.path("show_hud");
    assert!(store.set(show_hud, true.into()));
    SceneBuilder::new(&source, case.size)
        .direction(case.direction)
        .high_contrast(case.high_contrast)
        .viewport(viewport)
        .store(store)
        .mount()
}

fn assert_safe_layout(ui: &FretTester, case: &HudCase) -> (Rect, [Rect; 8]) {
    let safe = required_bounds(ui, only(ui, Finder::Key("game-safe-inner")));
    let [width, height] = case.size.map(|side| side as f32);
    let inset = case.safe_area;
    let inner_width = width - inset.left - inset.right;
    let inner_height = height - inset.top - inset.bottom;
    let expected = Rect::new(
        inset.left + inner_width * case.title_inset,
        inset.top + inner_height * case.title_inset,
        inner_width * (1.0 - 2.0 * case.title_inset),
        inner_height * (1.0 - 2.0 * case.title_inset),
    );
    for (actual, expected) in [
        (safe.x, expected.x),
        (safe.y, expected.y),
        (safe.width, expected.width),
        (safe.height, expected.height),
    ] {
        assert!(
            (actual - expected).abs() <= 1.0,
            "{} safe frame {safe:?}",
            case.name
        );
    }

    let widgets = [
        "game-objective",
        "telemetry",
        "party",
        "toasts",
        "relay-pin",
        "vitals",
        "abilities",
        "prompts",
    ];
    let bounds = widgets.map(|key| required_bounds(ui, only(ui, Finder::Key(key))));
    for (i, &rect) in bounds.iter().enumerate() {
        assert!(safe.contains(rect.x, rect.y));
        assert!(safe.contains(rect.x + rect.width, rect.y + rect.height));
        for (j, &other) in bounds.iter().enumerate().skip(i + 1) {
            assert!(
                !rects_overlap(rect, other, 0.5),
                "{}: {} {rect:?} overlaps {} {other:?}",
                case.name,
                widgets[i],
                widgets[j],
            );
        }
    }
    let party = bounds[2];
    let toasts = bounds[3];
    let pulse = required_bounds(
        ui,
        only(
            ui,
            Finder::Label("Pulse").and(Finder::Role(SemanticsRole::Button)),
        ),
    );
    let blink = required_bounds(
        ui,
        only(
            ui,
            Finder::Label("Blink").and(Finder::Role(SemanticsRole::Button)),
        ),
    );
    let ltr = case.direction == Direction::Ltr;
    assert_eq!(party.x < toasts.x, ltr, "logical HUD sides");
    assert_eq!(pulse.x < blink.x, ltr, "logical action order");
    assert_eq!(
        ui.tree
            .resolved_layout_direction(required_text(ui, "740 / 1000")),
        Direction::Ltr,
        "physical numeric readout"
    );
    let title = required_bounds(ui, required_text(ui, "Restore the relay"));
    assert!(
        (pulse.width - 68.0 * case.scale).abs() <= 1.0,
        "{} scaled Hotbar: {pulse:?}",
        case.name
    );
    assert!(
        (title.height - 28.0 * case.scale).abs() <= 1.0,
        "{} scaled objective title: {title:?}",
        case.name
    );
    (safe, bounds)
}

fn assert_text_contrast(ui: &mut FretTester, capture: &Capture, case: &HudCase) {
    let probes = ["Restore the relay", "Pulse", "Ward", "×3"].map(|caption| {
        let node = required_text(ui, caption);
        ui.tree
            .node_mut(node)
            .unwrap()
            .set_text_color(Color::TRANSPARENT)
            .unwrap();
        (caption, required_bounds(ui, node))
    });
    ui.pump(Duration::ZERO).unwrap();
    let blank = capture_gpu(ui, case.size).unwrap();
    for (caption, bounds) in probes {
        let contrast = (bounds.y as u32..(bounds.y + bounds.height).ceil() as u32)
            .flat_map(|y| {
                (bounds.x as u32..(bounds.x + bounds.width).ceil() as u32).map(move |x| (x, y))
            })
            .map(|(x, y)| {
                contrast_ratio(
                    capture.image.pixel(x, y).unwrap(),
                    blank.image.pixel(x, y).unwrap(),
                )
            })
            .fold(0.0_f32, f32::max);
        let minimum = if case.high_contrast { 7.0 } else { 4.5 };
        assert!(
            contrast >= minimum,
            "{} {caption}: {contrast:.2}:1, expected at least {minimum}:1",
            case.name
        );
    }
}

fn check_fullscreen_hud(case: &HudCase) -> Capture {
    let mut ui = mount(case);
    let (safe, widgets) = assert_safe_layout(&ui, case);
    if case.high_contrast {
        key_down(&mut ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        let pulse = only(
            &ui,
            Finder::Label("Pulse").and(Finder::Role(SemanticsRole::Button)),
        );
        assert_eq!(ui.tree.focused(), Some(pulse));
    }
    let glyphs = ui.draw_list().glyphs();
    assert!(!glyphs.is_empty() && glyphs.iter().all(|glyph| glyph.key.glyph_id != 0));
    let capture = capture_gpu(&ui, case.size).unwrap();
    assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
    eprintln!(
        "{}: {:?} / {}",
        case.name, capture.adapter.backend, capture.adapter.name
    );

    let vitals = widgets[5];
    let panel = capture
        .image
        .pixel((vitals.x + vitals.width / 2.0) as u32, vitals.y as u32 + 6)
        .unwrap();
    assert_eq!(
        panel == [0, 0, 0, 255],
        case.high_contrast,
        "{} vitals panel",
        case.name
    );
    assert_text_contrast(&mut ui, &capture, case);

    let show_hud = ui.store.path("show_hud");
    assert!(ui.store.set(show_hud, false.into()));
    ui.pump_until_settled().unwrap();
    assert!(ui.draw_list().glyphs().is_empty());
    let backdrop = capture_gpu(&ui, case.size).unwrap();
    let mut painted = [false; 8];
    let (hud_pixels, []) = capture.image.bytes().as_chunks::<4>() else {
        panic!("HUD frame must be RGBA8");
    };
    let (backdrop_pixels, []) = backdrop.image.bytes().as_chunks::<4>() else {
        panic!("backdrop frame must be RGBA8");
    };
    assert_eq!(hud_pixels.len(), backdrop_pixels.len());
    for (i, (pixel, background)) in hud_pixels.iter().zip(backdrop_pixels).enumerate() {
        if pixel == background {
            continue;
        }
        let x = (i % case.size[0] as usize) as f32 + 0.5;
        let y = (i / case.size[0] as usize) as f32 + 0.5;
        assert!(
            safe.contains(x, y),
            "{}: HUD ink at ({x}, {y}) outside {safe:?}",
            case.name
        );
        for (rect, painted) in widgets.iter().zip(&mut painted) {
            *painted |= rect.contains(x, y);
        }
    }
    assert_eq!(painted, [true; 8], "{}: a HUD region lacks ink", case.name);
    crate::craft_harness::save_fixture_capture(
        &capture.image,
        &format!("game-hud-{}.png", case.name),
    );
    capture
}

#[test]
fn game_hud_fullscreen_gpu_goldens_respect_safe_frame_direction_and_contrast() {
    let cases = [
        DESKTOP,
        HudCase {
            name: "tv",
            theme: "Tv",
            size: [1920, 1080],
            title_inset: 0.05,
            scale: 1.5,
            ..DESKTOP
        },
        HudCase {
            name: "handheld",
            theme: "Handheld",
            size: [960, 540],
            scale: 1.25,
            safe_area: Edges {
                left: 46.0,
                right: 22.0,
                top: 14.0,
                bottom: 20.0,
            },
            ..DESKTOP
        },
        HudCase {
            name: "hc",
            high_contrast: true,
            ..DESKTOP
        },
        HudCase {
            name: "rtl",
            direction: Direction::Rtl,
            ..DESKTOP
        },
    ];
    for case in &cases {
        let capture = check_fullscreen_hud(case);
        let name = format!("game-hud-{}.png", case.name);
        let expected = hud_reference(&name, &capture.image);
        capture
            .assert_pixels(
                &name,
                &expected,
                GoldenTolerance {
                    max_channel_delta: 3,
                    max_differing_pixels: 64,
                },
            )
            .unwrap();
    }
}

// Store only the changed HUD ink (party vitals and disabled actions) against the
// shared full-screen fixtures. Reconstruct every reference pixel before comparison.
fn hud_reference(name: &str, actual: &RgbaImage) -> RgbaImage {
    let base = RgbaImage::read_png(&path(&format!("../fret-test/tests/goldens/{name}"))).unwrap();
    let overlay = path(&format!("tests/goldens/hud/{name}"));
    assert_eq!(actual.size(), base.size());
    if std::env::var_os("FRET_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let mut ink = actual.bytes().to_vec();
        for (pixel, original) in ink
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(base.bytes().as_chunks::<4>().0)
        {
            assert_eq!(pixel[3], 255);
            if pixel == original {
                pixel.fill(0);
            }
        }
        RgbaImage::from_rgba8(actual.size(), ink)
            .unwrap()
            .save_png(&overlay)
            .unwrap();
    }
    let ink = RgbaImage::read_png(&overlay).unwrap();
    assert_eq!(ink.size(), base.size());
    let mut bytes = base.bytes().to_vec();
    for (pixel, replacement) in bytes
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(ink.bytes().as_chunks::<4>().0)
    {
        if replacement[3] != 0 {
            assert_eq!(replacement[3], 255);
            pixel.copy_from_slice(replacement);
        }
    }
    RgbaImage::from_rgba8(base.size(), bytes).unwrap()
}
