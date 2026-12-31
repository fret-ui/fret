use std::time::Duration;

use crate::{
    capture_gpu,
    craft_harness::{
        SceneBuilder, key_down, only, rects_overlap, required_bounds, required_text,
        save_fixture_capture,
    },
    registry_goldens::path,
};
use fret_core::{
    KeyCode,
    layout::{Direction, Edges, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_game::combat::{Aura, AuraKind, AuraStrip};
use fret_render::{Color, Rect};
use fret_test::{
    Finder, FretTester,
    golden::{Capture, CpuGoldenRenderer, GoldenTolerance, RgbaImage, contrast_ratio},
};

const OBJECTIVE: &str = "Restore the relay before the storm reaches the northern pass";
const CAPTION: &str = "Hold the ridge.\nI have the signal.";

#[derive(Clone, Copy)]
struct HudCase {
    theme: &'static str,
    size: [u32; 2],
    safe_area: Edges<f32>,
    scale: f32,
    direction: Direction,
    high_contrast: bool,
}
const DESKTOP: HudCase = HudCase {
    theme: "Desktop",
    size: [1280, 720],
    safe_area: Edges {
        left: 18.,
        right: 32.,
        top: 16.,
        bottom: 24.,
    },
    scale: 1.,
    direction: Direction::Ltr,
    high_contrast: false,
};
const HANDHELD: HudCase = HudCase {
    theme: "Handheld",
    size: [960, 540],
    safe_area: Edges {
        left: 46.,
        right: 22.,
        top: 14.,
        bottom: 20.,
    },
    scale: 1.25,
    ..DESKTOP
};
const TV: HudCase = HudCase {
    theme: "Tv",
    scale: 1.5,
    ..DESKTOP
};

impl HudCase {
    fn reticle(self) -> Rect {
        let [w, h] = self.size.map(|n| n as f32);
        Rect::new(w / 2. - 64., h / 2. - 32., 128., 64.)
    }
}

fn mount(case: HudCase, scale: f32, mixed: bool) -> FretTester {
    let background = if mixed {
        r##" {
        fill backdrop {
            stack(w: .fill, h: .fill, bg: linear_gradient(112deg, [(#FFFFFF,0.0), (#FFFFFF,0.25), (#000000,0.26), (#000000,0.49), (#FFFFFF,0.5), (#FFFFFF,0.72), (#000000,0.73), (#000000,1.0)]))
        }
    }"##
    } else {
        ""
    };
    mount_over(
        case,
        scale,
        background,
        "GameTokens",
        crate::craft_harness::APP_FONTS,
    )
}

fn mount_over(
    case: HudCase,
    scale: f32,
    background: &str,
    palette: &str,
    fonts: &'static [&'static [u8]],
) -> FretTester {
    let source = format!(
        r#"@fret(1)
import {{ FullscreenHud }} from "@fret_ui/stories/game/tactical_hud.fret"
import {{ AuraEffect, GameTokens, hud_parchment_rpg }} from "@fret_ui/game"
extern readonly show_hud: Bool
extern readonly active_effects: List<AuraEffect>
extern readonly hidden_count: Int
extern readonly dialogue: String
export component Scene() {{
    stack(size: .fill) @theme(apply: {palette}) {{
        FullscreenHud(viewport: .{}, show_hud: show_hud, objective: "{OBJECTIVE}", caption: dialogue,
            effects: active_effects, overflow_count: hidden_count){background}
    }}
}}"#,
        case.theme
    );
    let mut viewport = ViewportMetrics::new(case.size.map(|n| n as f32));
    viewport.safe_area = case.safe_area;
    let mut store = DataStore::new();
    let mut strip = AuraStrip::new(2, 2.);
    for key in 1..=20u64 {
        let kind = if key >= 19 {
            AuraKind::DispellableDebuff
        } else {
            AuraKind::Buff
        };
        strip.upsert_effect(
            Aura {
                key,
                priority: -(key as i32),
                remaining: None,
            },
            kind,
        );
    }
    for (name, value) in [
        ("show_hud", true.into()),
        ("dialogue", CAPTION.into()),
        (
            "active_effects",
            strip.effects_value(|key| {
                (
                    match key {
                        19 => "Chilled",
                        20 => "Hex",
                        _ => "Rally",
                    },
                    1,
                )
            }),
        ),
        ("hidden_count", (strip.overflow_count() as i64).into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    SceneBuilder::new(&source, case.size)
        .fonts(fonts)
        .direction(case.direction)
        .high_contrast(case.high_contrast)
        .viewport(viewport)
        .font_scale(scale)
        .store(store)
        .mount()
}

const WIDGETS: [&str; 9] = [
    "game-objective",
    "subtitles",
    "party",
    "toasts",
    "relay-pin",
    "vitals",
    "abilities",
    "prompts",
    "auras",
];

fn button(ui: &FretTester, label: &str) -> fret_core::NodeId {
    only(
        ui,
        Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
    )
}

fn inside(parent: Rect, rect: Rect) -> bool {
    rect.x >= parent.x - 0.01
        && rect.y >= parent.y - 0.01
        && rect.x + rect.width <= parent.x + parent.width + 0.01
        && rect.y + rect.height <= parent.y + parent.height + 0.01
}

fn assert_safe_layout(ui: &FretTester, case: HudCase, scale: f32) -> (Rect, [Rect; 9]) {
    assert_eq!(ui.store.evaluation_faults(), Default::default());
    let safe = required_bounds(ui, only(ui, Finder::Key("game-safe-inner")));
    let [width, height] = case.size.map(|n| n as f32);
    let inset = case.safe_area;
    let w = width - inset.left - inset.right;
    let h = height - inset.top - inset.bottom;
    let margin = if case.theme == "Desktop" { 0. } else { 0.05 };
    for delta in [
        safe.x - inset.left - w * margin,
        safe.y - inset.top - h * margin,
        safe.width - w * (1. - 2. * margin),
        safe.height - h * (1. - 2. * margin),
    ] {
        assert!(delta.abs() <= 1., "{} {safe:?}", case.theme);
    }
    assert!(ui.tree.find_by_key(ui.root(), "telemetry").is_none());
    let bounds = WIDGETS.map(|key| required_bounds(ui, only(ui, Finder::Key(key))));
    for (i, &rect) in bounds.iter().enumerate() {
        assert!(
            inside(safe, rect),
            "{} {rect:?} outside {safe:?}",
            WIDGETS[i]
        );
        assert!(
            !rects_overlap(rect, case.reticle(), 0.),
            "{} {rect:?} in reticle",
            WIDGETS[i]
        );
        for (j, &other) in bounds.iter().enumerate().skip(i + 1) {
            assert!(
                !rects_overlap(rect, other, 0.),
                "{} {rect:?} overlaps {} {other:?}",
                WIDGETS[i],
                WIDGETS[j]
            );
        }
    }
    let [
        objective,
        subtitles,
        party,
        toasts,
        _,
        _,
        abilities,
        _,
        auras,
    ] = bounds;
    assert!(party.width <= safe.width * 0.24 + 1. && party.height <= safe.height * 0.6);
    assert!(auras.width <= safe.width * 0.24 + 1. && auras.height <= safe.height * 0.35);
    assert!(abilities.width <= safe.width * 0.5 + 1. && abilities.height <= safe.height * 0.44);
    assert!(objective.height <= safe.height * 0.20 && subtitles.height <= safe.height * 0.18);
    let caption = required_bounds(ui, required_text(ui, CAPTION));
    assert!(
        (caption.height - 38.4 * scale).abs() < 1.,
        "two-line caption {caption:?}"
    );
    for name in ["Iris", "Ash", "Kestrel", "Bo"] {
        assert!(inside(party, required_bounds(ui, required_text(ui, name))));
    }
    for label in ["Chilled", "Hex", "+18"] {
        assert!(inside(auras, required_bounds(ui, required_text(ui, label))));
    }
    only(ui, Finder::Label("Debuff: Chilled, 1 stack"));
    let pulse = required_bounds(ui, button(ui, "Pulse"));
    let blink = required_bounds(ui, button(ui, "Blink"));
    assert_eq!(party.x < toasts.x, case.direction == Direction::Ltr);
    assert_eq!(pulse.x < blink.x, case.direction == Direction::Ltr);
    assert_eq!(
        ui.tree
            .resolved_layout_direction(required_text(ui, "740 / 1000")),
        Direction::Ltr
    );
    assert!(
        (pulse.width - 68. * case.scale).abs() <= 1.
            || (scale > 1. && pulse.width >= 68. * case.scale)
    );
    let bar = required_bounds(ui, only(ui, Finder::Label("Hotbar")));
    let cast = required_bounds(ui, only(ui, Finder::Key("cast")));
    assert!(inside(abilities, bar) && inside(abilities, cast) && !rects_overlap(bar, cast, 0.));
    for label in ["Pulse", "Ward", "Blink", "Heal"] {
        let node = required_text(ui, label);
        let slot = button(
            ui,
            if label == "Ward" {
                "Ward, Cooldown"
            } else {
                label
            },
        );
        let rect = required_bounds(ui, slot);
        assert!(
            inside(bar, rect) && inside(rect, required_bounds(ui, node)) && rect.y == pulse.y,
            "{label} {rect:?}"
        );
    }
    (safe, bounds)
}

fn assert_focus(ui: &mut FretTester, case: HudCase, safe: Rect, rest: &Capture) {
    for label in ["Pulse", "Blink", "Heal"] {
        key_down(ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        let node = button(ui, label);
        assert_eq!(ui.tree.focused(), Some(node));
        let rect = required_bounds(ui, node);
        let style = ui.tree.style(node).unwrap();
        let ring = style.decoration.as_ref().unwrap();
        assert!(ring.ring_width >= 2. && ring.ring_offset >= 0.);
        let d = ring.ring_width + ring.ring_offset;
        let outer = Rect::new(
            rect.x - d,
            rect.y - d,
            rect.width + 2. * d,
            rect.height + 2. * d,
        );
        assert!(inside(safe, outer) && !rects_overlap(case.reticle(), outer, 0.));
        let focus = capture_gpu(ui, case.size).unwrap();
        let mid_x = rect.x + rect.width / 2.;
        let mid_y = rect.y + rect.height / 2.;
        let r = ring.ring_offset + ring.ring_width / 2.;
        for (x, y) in [
            (rect.x - r, mid_y),
            (rect.x + rect.width + r, mid_y),
            (mid_x, rect.y - r),
            (mid_x, rect.y + rect.height + r),
        ] {
            let sample = |frame: &Capture| frame.image.pixel(x as u32, y as u32).unwrap();
            assert_ne!(
                sample(rest),
                sample(&focus),
                "{label} clipped ring at {x} {y}"
            );
        }
    }
}

fn assert_text_contrast(
    ui: &mut FretTester,
    capture: &Capture,
    case: HudCase,
    mixed: bool,
) -> RgbaImage {
    let probes = [
        OBJECTIVE,
        CAPTION,
        "Pulse",
        "Ward",
        "×3",
        "Chilled",
        "+18",
        "Iris",
        "Arc relay",
        "HP",
        "MP",
        "740 / 1000",
    ]
    .map(|caption| {
        let node = required_text(ui, caption);
        (caption, node, required_bounds(ui, node))
    });
    let mut recolor = |color| {
        for (_, node, _) in probes {
            ui.tree
                .node_mut(node)
                .unwrap()
                .set_text_color(color)
                .unwrap();
        }
        ui.pump(Duration::ZERO).unwrap();
        capture_gpu(ui, case.size).unwrap().image
    };
    let blank = recolor(Color::TRANSPARENT);
    let black = recolor(Color::BLACK);
    let white = recolor(Color::WHITE);
    let show = ui.store.path("show_hud");
    assert!(ui.store.set(show, false.into()));
    ui.pump_until_settled().unwrap();
    assert!(ui.draw_list().glyphs().is_empty());
    let scene = capture_gpu(ui, case.size).unwrap().image;
    let mut snow = 0;
    let mut shadow = 0;
    let minimum = if case.high_contrast { 7. } else { 4.5 };
    let mut worst = f32::INFINITY;
    for (label, _, bounds) in probes {
        let mut cores = 0;
        let mut low = f32::INFINITY;
        for y in bounds.y as u32..(bounds.y + bounds.height).ceil() as u32 {
            for x in bounds.x as u32..(bounds.x + bounds.width).ceil() as u32 {
                let pixel = |frame: &RgbaImage| frame.pixel(x, y).unwrap();
                // The difference between white and black in linear light measures
                // glyph coverage independently of foreground or scene brightness.
                let linear = |[r, g, b, a]: [u8; 4]| Color::from_srgb8(r, g, b, a).g;
                if linear(pixel(&white)) - linear(pixel(&black)) < 0.85 {
                    continue;
                }
                cores += 1;
                snow += usize::from(linear(pixel(&scene)) > 0.95);
                shadow += usize::from(linear(pixel(&scene)) < 0.01);
                low = low.min(contrast_ratio(pixel(&capture.image), pixel(&blank)));
            }
        }
        assert!(
            cores >= 4 && low >= minimum,
            "{} {label}: {cores} body pixels, {low:.2}:1",
            case.theme
        );
        worst = worst.min(low);
    }
    if mixed {
        assert!(snow > 0 && shadow > 0);
    }
    eprintln!(
        "{} min body contrast {worst:.2}:1 snow={snow} shadow={shadow}",
        case.theme
    );
    scene
}

fn assert_reference(ui: &FretTester, capture: &Capture, name: &str) -> Option<String> {
    let fixture_path = path(&format!("../fret-test/tests/goldens/{name}"));
    let cpu = CpuGoldenRenderer::default().capture(ui).unwrap();
    let tolerance = GoldenTolerance {
        max_channel_delta: 3,
        max_differing_pixels: 64,
    };
    capture.assert_pixels(name, &cpu.image, tolerance).unwrap();
    if std::env::var_os("FRET_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        capture.image.save_png(&fixture_path).unwrap();
        return None;
    }
    let reference = RgbaImage::read_png(&fixture_path).unwrap();
    capture
        .assert_pixels(name, &reference, tolerance)
        .err()
        .map(|error| format!("{name}: {error}"))
}

const DEFAULT_PRIMITIVES: &str = r#"@fret(1)
import { AuraStrip, InventorySlotCard, hud_high_contrast } from "@fret_ui/game"
import { Hotbar, RadialWheel, WorldMarkerPool } from "@fret_ui/hud_recipes"

export component Scene() {
    stack(w: 100vw, h: 100vh, bg: #263A4C) THEME {
        col(w: 100%, h: 100%, pad: 20dp, gap: 16dp) {
            row(gap: 12dp, align_y: .center) {
                Hotbar(current: 1u64, slots: [
                    { id: 1u64, label: "Dash", binding: "1" },
                    { id: 2u64, label: "Guard", binding: "2" },
                ])
                InventorySlotCard(w: 128dp, label: "Shield", rarity: .Rare, show_rarity: true)
                InventorySlotCard(w: 128dp, label: "Relic", rarity: .Legendary, show_rarity: true, selected: true)
            }
            row(gap: 28dp) {
                RadialWheel(default_value: "ping", items: [
                    { id: "ping", label: "Ping" }, { id: "hold", label: "Hold" },
                    { id: "move", label: "Move" }, { id: "back", label: "Back" },
                ])
                AuraStrip(compact: true, effects: [
                    { id: 1u64, label: "Haste", stacks: 2 },
                    { id: 2u64, label: "Burn", polarity: .Debuff, remaining_seconds: 2.0, expiring: true },
                    { id: 3u64, label: "Ward", remaining_seconds: 0.0 },
                ])
            }
        }
        WorldMarkerPool(markers: [
            { id: 1u64, label: "Relay", x: 580.0, y: 286.0, offscreen: true },
            { id: 2u64, label: "Ally", x: 580.0, y: 370.0, faction: .Friendly },
        ])
    }
}
"#;

#[test]
fn game_hud_default_primitives_gpu_goldens() {
    use fret_render::DrawCmd;

    const SIZE: [u32; 2] = [656, 430];
    let mut captures = Vec::new();
    for (name, theme, high_contrast, reduced_transparency) in [
        (Some("game-hud-primitives.png"), "", false, false),
        (
            Some("game-hud-primitives-hc.png"),
            "@theme(apply: hud_high_contrast)",
            true,
            false,
        ),
        (None, "", false, true),
    ] {
        let mut ui = crate::craft_harness::SceneBuilder::new(
            &DEFAULT_PRIMITIVES.replace("THEME", theme),
            SIZE,
        )
        .high_contrast(high_contrast)
        .mount();
        if reduced_transparency {
            ui.set_environment(
                fret_data::SurfaceEnvironment::new(
                    ViewportMetrics::new(SIZE.map(|value| value as f32)),
                    96.0,
                    1.0,
                )
                .with(|env| {
                    env.reduced_motion = Some(true);
                    env.reduced_transparency = true;
                }),
            );
            ui.pump(Duration::ZERO).unwrap();
        }
        let wheel = only(&ui, Finder::Role(SemanticsRole::Menu));
        assert!(ui.tree.set_focus_in(ui.root(), wheel));
        key_down(
            &mut ui,
            KeyCode::Arrow(fret_core::input::NavDirection::Right),
        );
        ui.pump(Duration::ZERO).unwrap();
        let list = ui.draw_list();
        assert!(list.is_balanced());
        let gradients: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| list.resolve_cmd(command)?.decoration?.border_gradient)
            .collect();
        // Only the selected ability owns a border gradient; resting aura badges stay calm.
        // Inventory uses an independent strip so hover always wins the edge.
        assert_eq!(gradients.len(), if high_contrast { 0 } else { 1 });
        for gradient in gradients {
            let stops = gradient.stops();
            assert_ne!(stops[0].color, stops[1].color);
        }
        let shadows: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| {
                if let DrawCmd::PushLayer {
                    bounds,
                    effect: Some(effect),
                    ..
                } = command
                {
                    list.layer_effect(*effect)?.drop_shadow.map(|_| *bounds)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            shadows.len(),
            if high_contrast || reduced_transparency {
                0
            } else {
                2
            }
        );
        assert!(
            shadows
                .iter()
                .all(|rect| rect.width <= 28.0 && rect.height <= 28.0),
            "{shadows:?}"
        );

        let capture = capture_gpu(&ui, SIZE).unwrap();
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        if let Some(name) = name {
            save_fixture_capture(&capture.image, name);
            captures.push((name, capture));
        } else {
            assert_ne!(capture.image.bytes(), captures[0].1.image.bytes());
        }
    }
    for (name, capture) in captures {
        capture
            .assert_golden(
                &path(&format!("../fret-test/tests/goldens/{name}")),
                GoldenTolerance {
                    max_channel_delta: 3,
                    max_differing_pixels: 64,
                },
            )
            .unwrap();
    }
}

fn check_fullscreen_hud(
    case: HudCase,
    scale: f32,
    mixed: bool,
    proof: Option<&str>,
) -> Option<String> {
    let mut ui = mount(case, scale, mixed);
    let capture = capture_gpu(&ui, case.size).unwrap();
    if let Some(name) = proof {
        save_fixture_capture(&capture.image, name);
    }
    assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0)
    );
    let (safe, widgets) = assert_safe_layout(&ui, case, scale);
    let reference_error = proof
        .filter(|name| name.starts_with("game-hud-"))
        .and_then(|name| assert_reference(&ui, &capture, name));
    let vitals = widgets[5];
    let panel = capture
        .image
        .pixel((vitals.x + vitals.width / 2.) as u32, vitals.y as u32 + 3)
        .unwrap();
    assert_eq!(panel == [0, 0, 0, 255], case.high_contrast);
    assert_focus(&mut ui, case, safe, &capture);
    // Restore resting paint before isolating text from the composited scene.
    ui.tree.clear_focus_for_seat(fret_core::SeatId::PRIMARY);
    ui.pump_until_settled().unwrap();
    let backdrop = assert_text_contrast(&mut ui, &capture, case, mixed);
    let mut painted = [false; WIDGETS.len()];
    let reticle = case.reticle();
    for (i, (pixel, background)) in capture
        .image
        .bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(backdrop.bytes().as_chunks::<4>().0)
        .enumerate()
    {
        if pixel == background {
            continue;
        }
        let x = (i % case.size[0] as usize) as f32 + 0.5;
        let y = (i / case.size[0] as usize) as f32 + 0.5;
        assert!(
            safe.contains(x, y) && !reticle.contains(x, y),
            "{} HUD ink at ({x},{y})",
            case.theme
        );
        for (rect, seen) in widgets.iter().zip(&mut painted) {
            *seen |= rect.contains(x, y);
        }
    }
    assert!(painted.iter().all(|seen| *seen));
    reference_error
}

#[test]
fn game_hud_fullscreen_gpu_goldens_respect_safe_frame_direction_and_contrast() {
    let mut errors = Vec::new();
    for (case, name) in [
        (DESKTOP, "desktop"),
        (HANDHELD, "handheld"),
        (
            HudCase {
                size: [1920, 1080],
                ..TV
            },
            "tv",
        ),
        (
            HudCase {
                high_contrast: true,
                ..DESKTOP
            },
            "hc",
        ),
        (
            HudCase {
                direction: Direction::Rtl,
                ..DESKTOP
            },
            "rtl",
        ),
    ] {
        if let Some(error) =
            check_fullscreen_hud(case, 1., false, Some(&format!("game-hud-{name}.png")))
        {
            errors.push(error);
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn game_hud_fullscreen_sightlines_at_four_text_scales() {
    for case in [HANDHELD, DESKTOP, TV] {
        for (scale, suffix) in [(1., "1"), (1.25, "1_25"), (1.5, "1_5"), (2., "2")] {
            let name = match case.theme {
                "Handheld" => format!("tactical_hud_960x540_{suffix}x.png"),
                "Desktop" if scale == 1. => "tactical_hud_desktop_1280x720.png".to_string(),
                _ => format!(
                    "tactical_hud_{}_1280x720_{suffix}x.png",
                    case.theme.to_lowercase()
                ),
            };
            assert!(check_fullscreen_hud(case, scale, false, Some(&name)).is_none());
            assert!(check_fullscreen_hud(case, scale, true, None).is_none());
        }
    }
}

// Run with --features registry-goldens --test gpu_goldens game_hud_contact -- --ignored.
#[test]
#[ignore = "requires RTX 4090 and FRET_GAME_CONTACT_OUT_DIR"]
fn game_hud_contact_sheets() {
    let Some(directory) = std::env::var_os("FRET_GAME_CONTACT_OUT_DIR") else {
        return;
    };
    // SceneBuilder pins sans and mono. Register the system serif only for this
    // opt-in proof so the deterministic golden font set stays unchanged.
    static SERIF: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    static FONTS: std::sync::OnceLock<[&[u8]; 3]> = std::sync::OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let serif = SERIF.get_or_init(|| {
            let file = std::env::var_os("FRET_GAME_SERIF_FONT")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var_os("WINDIR")
                        .map(|root| std::path::PathBuf::from(root).join("Fonts/georgia.ttf"))
                })
                .expect("set FRET_GAME_SERIF_FONT to Georgia or Noto Serif");
            std::fs::read(file).expect("read RPG serif typeface")
        });
        [
            crate::craft_harness::INTER,
            crate::craft_harness::MONO,
            serif.as_slice(),
        ]
    });
    let directory = std::path::PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    let save = |ui: &FretTester, size, name: &str| {
        let capture = capture_gpu(ui, size).unwrap();
        assert!(
            capture.adapter.name.contains("4090"),
            "expected RTX 4090, got {}",
            capture.adapter.name
        );
        assert!(capture.stats.glyph_instances > 0);
        assert!(
            ui.draw_list()
                .glyphs()
                .iter()
                .all(|glyph| glyph.key.glyph_id != 0),
            "missing glyph in {name}"
        );
        crate::craft_harness::save_capture(&capture.image, &directory.join(format!("{name}.png")));
    };
    let desktop = HudCase {
        size: [1920, 1080],
        ..DESKTOP
    };
    for (name, case, scale, theme, sky) in [
        ("obsidian-snow", desktop, 1., "GameTokens", "#FFFFFF"),
        ("obsidian-interior", desktop, 1., "GameTokens", "#050609"),
        (
            "high-contrast",
            HudCase {
                high_contrast: true,
                ..desktop
            },
            1.,
            "GameTokens",
            "#F4F4F5",
        ),
        (
            "rtl",
            HudCase {
                direction: Direction::Rtl,
                ..DESKTOP
            },
            1.,
            "GameTokens",
            "#474950",
        ),
        (
            "handheld-720p",
            HudCase {
                size: [1280, 720],
                ..HANDHELD
            },
            1.,
            "GameTokens",
            "#868A90",
        ),
        ("double-text", desktop, 2., "GameTokens", "#111217"),
        ("parchment-rpg", desktop, 1., "hud_parchment_rpg", "#413226"),
    ] {
        let backdrop = format!("{{ fill backdrop {{ stack(size: .fill, bg: {sky}) }} }}");
        let mut ui = mount_over(case, scale, &backdrop, theme, fonts);
        save(&ui, case.size, name);
        assert_safe_layout(&ui, case, scale);
        key_down(&mut ui, KeyCode::Tab);
        ui.pump_until_settled().unwrap();
        save(&ui, case.size, &format!("{name}-focus"));
    }
    const EQUIPMENT: &str = r##"@fret(1)
import "@fret_ui/game" as game
import "@fret_ui/hud_recipes" as hud
component Loadout() {
    col(w: 440dp, gap: 16dp) {
        row(gap: 12dp) {
            game::InventorySlotCard(label: "Relay blade", rarity: .Epic, show_rarity: true)
            game::InventorySlotCard(label: "Ward", w: 128dp, rarity: .Rare, selected: true, show_rarity: true)
            game::InventorySlotCard(label: "Medkit", w: 136dp, disabled: true, quantity: 3)
        }
        game::StatDiffCard(label: "Frost-Guard Rig", w: .fill, stats: [
            {id: 1u64, label: "Armor", equipped: 40, candidate: 52},
            {id: 2u64, label: "Speed", equipped: 32, candidate: 28},
        ])
        game::VitalBar(current: 0.61, ghost: 0.84, shield: 0.37, readout: "610 / 1000", w: .fill)
        hud::Hotbar(current: 1u64, slots: [
            {id: 1u64, label: "Dash", binding: "Q"},
            {id: 2u64, label: "Guard", binding: "E", cooldown: 0.4, cooldown_text: "2s"},
        ])
        game::CastBar(spell: "Restoration", remaining_seconds: 1.4, progress: 0.6, w: .fill)
        game::PromptLegend(device: .PlayStation, prompts: [{id: 1u64, action_label: "Equip", keyboard: "E", gamepad: "A"}])
    }
}
export component Scene() {
    row(w: 100vw, h: 100vh, pad: 32dp, gap: 28dp, bg: $game::GameTokens.outline) {
        Loadout()
        Loadout() @theme(apply: game::hud_high_contrast)
        Loadout() @theme(apply: game::hud_parchment_rpg)
    }
}"##;
    let size = [1440, 800];
    let mut ui = SceneBuilder::new(EQUIPMENT, size).fonts(fonts).mount();
    save(&ui, size, "equipment");
    let blades = Finder::Label("Relay blade, ◆ Epic")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&ui.snapshot());
    assert_eq!(blades.len(), 3);
    for blade in blades {
        ui.tree
            .set_pseudo_state(blade, fret_core::PseudoState::HOVERED, true);
    }
    ui.pump_until_settled().unwrap();
    save(&ui, size, "equipment-hover");
}
