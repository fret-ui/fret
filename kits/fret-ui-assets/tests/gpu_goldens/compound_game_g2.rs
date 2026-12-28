use std::{path::PathBuf, time::Duration};

use fret_core::{Direction, InputEvent, KeyCode, NodeId, SeatId, WakeDemand};
use fret_data::{DataStore, patch::MountOptions};
use fret_render::Rect;
use fret_test::{Finder, FretTester, golden::Capture};

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, compile_scene, contrast_ratio, keyed, pin_fonts, pixel_luminance,
        required_bounds, required_text, set_fixture_locale, surface_environment,
    },
};

const SIZE: [u32; 2] = [1920, 1080];
const SECOND: SeatId = SeatId(1);

fn settle(ui: &mut FretTester) {
    ui.pump_until_settled().unwrap();
    for _ in 0..3 {
        let idle = ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(idle.wake, WakeDemand::Parked);
        assert!(!idle.repainted);
    }
}

fn mount(theme: &str, direction: Direction) -> FretTester {
    let source = format!(
        r#"@fret(1)
import {{ Story }} from "@fret_ui/stories/game/compound_tactical_overlays.fret"
import {{ {theme} }} from "@fret_ui/game"
export component Scene() {{ stack(w: 100vw, h: 100vh) @theme(apply: {theme}) {{ Story() }} }}"#
    );
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, direction);
    let mut ui = FretTester::mount_compiled(
        compile_scene(&source, theme),
        "Scene",
        (1920., 1080.),
        store,
        MountOptions {
            input_roles: vec![("player_two".into(), SECOND)],
            ..Default::default()
        },
    )
    .unwrap();
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_screen_overlay(true);
    settle(&mut ui);
    let resume = keyed(&ui, "resume");
    for _ in 0..6 {
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        ui.dispatch(InputEvent::KeyUp {
            stroke: fret_core::KeyStroke::logical(KeyCode::Tab, Default::default()),
        });
        ui.pump(Duration::ZERO).unwrap();
        if ui.tree.focused() == Some(resume) {
            break;
        }
    }
    assert_eq!(ui.tree.focused(), Some(resume));
    assert!(ui.tree.focus_visible());
    settle(&mut ui);
    ui
}

fn capture(ui: &FretTester, size: [u32; 2], name: &str) -> Capture {
    let _warm = capture_gpu(ui, size).unwrap();
    let shot = capture_gpu(ui, size).unwrap();
    let adapter = &shot.adapter;
    eprintln!(
        "{name} on {} ({:?}, {:?})",
        adapter.name, adapter.backend, adapter.device_type
    );
    if let Some(dir) = std::env::var_os("FRET_P86_G2_CAPTURE_DIR") {
        assert!(
            adapter.name.contains("RTX 4090"),
            "G2 reference captures require RTX 4090"
        );
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        shot.image.save_png(&dir.join(name)).unwrap();
    }
    shot
}

fn pixel(shot: &Capture, x: f32, y: f32) -> [u8; 4] {
    shot.image.pixel(x as u32, y as u32).unwrap()
}
fn luma(shot: &Capture, x: f32, y: f32) -> f32 {
    pixel_luminance(pixel(shot, x, y))
}

// Restrict each probe to the ink of one run. Exclude panel edges and adjacent cells.
fn pixels(shot: &Capture, rect: Rect) -> impl Iterator<Item = (u32, u32, [u8; 4])> + '_ {
    (rect.y.ceil() as u32..(rect.y + rect.height) as u32).flat_map(move |y| {
        (rect.x.ceil() as u32..(rect.x + rect.width) as u32)
            .map(move |x| (x, y, shot.image.pixel(x, y).unwrap()))
    })
}
fn ink(shot: &Capture, rect: Rect) -> [u8; 4] {
    pixels(shot, rect)
        .map(|(_, _, rgba)| rgba)
        .max_by(|a, b| pixel_luminance(*a).total_cmp(&pixel_luminance(*b)))
        .unwrap()
}
fn run(ui: &FretTester, s: &str) -> Rect {
    required_bounds(ui, required_text(ui, s))
}
fn box_for(ui: &FretTester, s: &str) -> Rect {
    required_bounds(ui, keyed(ui, s))
}

fn check_board(ui: &FretTester, shot: &Capture) {
    for column in [
        ["K / D / A", "8 / 2 / 4", "5 / 3 / 6", "6 / 4 / 2"],
        ["Ping (ms)", "28", "36", "31"],
    ] {
        let header = run(ui, column[0]);
        for value in column {
            let rect = run(ui, value);
            assert!(
                (header.x - rect.x).abs() < 1. && (header.width - rect.width).abs() < 1.,
                "{value}: {rect:?} vs {header:?}"
            );
            let right = pixels(shot, rect)
                .filter(|(_, _, p)| pixel_luminance(*p) > 0.25)
                .map(|(x, _, _)| x)
                .max()
                .unwrap();
            assert!(
                (rect.x + rect.width - right as f32).abs() < 5.,
                "unaligned {value}"
            );
        }
    }
    let [up, down, lower, neutral] =
        ["▲ +17.0", "▼ -6.0 m", "▼ -0.7 s", "0.0"].map(|value| ink(shot, run(ui, value)));
    for green in [up, lower] {
        assert!(green[1].saturating_sub(green[0]) > 40, "{green:?}");
    }
    assert!(down[0].saturating_sub(down[1]) > 40, "{down:?}");
    assert!(neutral[0].abs_diff(neutral[1]) < 12);
}

fn check_pause(ui: &FretTester, shot: &Capture, hc: bool) {
    let scrim = box_for(ui, "scrim");
    let other = box_for(ui, "seat-b");
    assert!(scrim.x + scrim.width <= other.x || other.x + other.width <= scrim.x);
    let button = box_for(ui, "resume");
    let mid = button.y + button.height * 0.5;
    let outer = luma(shot, button.x - 7., mid);
    let ring = luma(shot, button.x - 3., mid);
    assert!(
        contrast_ratio(ring, outer) >= 3.,
        "ring {ring}, panel {outer}"
    );
    if hc {
        let fill = luma(shot, button.x + 10., mid);
        let border = luma(shot, button.x + 1., mid);
        let label = pixel_luminance(ink(shot, run(ui, "Resume mission")));
        assert!(contrast_ratio(label, fill) >= 7.);
        assert!(contrast_ratio(border, fill) >= 3. && contrast_ratio(border, outer) >= 3.);
        let title = pixel_luminance(ink(shot, run(ui, "Mission paused")));
        assert!(contrast_ratio(title, outer) >= 7.);
        assert!(luma(shot, scrim.x + 40., 500.) < 0.001);
        // Probe the empty leading inset, away from glyphs and horizontal rules.
        let row_color = |record| {
            let row = required_bounds(ui, ui.tree.parent(required_text(ui, record)).unwrap());
            pixel(shot, row.x + 4., row.y + row.height * 0.5)
        };
        let local = row_color("8 / 2 / 4");
        let normal = row_color("5 / 3 / 6");
        assert!(
            local[0].abs_diff(0x25) <= 2 && normal[0] <= 2,
            "{local:?} vs {normal:?}"
        );
        assert!(
            contrast_ratio(
                pixel_luminance(ink(shot, run(ui, "You · Beacon"))),
                pixel_luminance(local)
            ) >= 7.
        );
        // Sample each family's text against its own backing.
        for label in [
            "Urgent",
            "Death recap",
            "▲ +17.0",
            "▼ -6.0 m",
            "▼ -0.7 s",
            "= Unchanged",
            "Now",
            "Next turn",
            "380 m",
        ] {
            let rect = run(ui, label);
            let foreground = pixel_luminance(ink(shot, rect));
            let background = pixels(shot, rect)
                .map(|(_, _, pixel)| pixel_luminance(pixel))
                .fold(1.0, f32::min);
            let ratio = contrast_ratio(foreground, background);
            assert!(ratio >= 7., "{label} contrast {ratio}");
        }
    }
}

fn active(ui: &FretTester) -> NodeId {
    ui.tree.parent(required_text(ui, "Now")).unwrap()
}
fn arrow(shot: &Capture, rect: Rect, vertical: bool) {
    let mut x_range = (u32::MAX, 0);
    let mut y_range = (u32::MAX, 0);
    for (x, y, _) in pixels(shot, rect).filter(|(_, _, p)| pixel_luminance(*p) > 0.32) {
        x_range = (x_range.0.min(x), x_range.1.max(x));
        y_range = (y_range.0.min(y), y_range.1.max(y));
    }
    assert!(x_range.0 < x_range.1 && y_range.0 < y_range.1);
    let w = x_range.1 - x_range.0;
    let h = y_range.1 - y_range.0;
    assert!(if vertical { h > w } else { w > h }, "bearing ink {w}x{h}");
}
fn advance(ui: &mut FretTester) {
    let button = keyed(ui, "advance");
    assert!(ui.tree.navigate_focus_for_seat(ui.root(), SECOND, button));
    assert_eq!(ui.tree.focused_for_seat(SECOND), Some(button));
    for pressed in [true, false] {
        ui.dispatch(InputEvent::GamepadButton {
            seat: SECOND,
            button: KeyCode::GamepadSouth,
            pressed,
            repeat: false,
        });
    }
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(keyed(ui, "resume")));
}
fn check_motion(ui: &mut FretTester, initial: &Capture) {
    let unit = active(ui);
    let start = required_bounds(ui, unit);
    let angle = ui.tree.transform(keyed(ui, "bearing")).unwrap().rotation;
    assert!((angle - std::f32::consts::FRAC_PI_2).abs() < 0.001);
    arrow(initial, box_for(ui, "bearing"), true);
    let indicator = |capture: &Capture, rect: Rect| {
        let p = pixel(capture, rect.x + rect.width / 2., rect.y + 1.);
        assert!(
            p[0] > 230 && p[1] > 200 && p[2] < 200,
            "active border {rect:?} {p:?}"
        );
    };
    indicator(initial, start);
    advance(ui);
    let target = ui.tree.bounds(unit).unwrap();
    let mut x = start.x;
    for ms in [32, 32, 64, 80] {
        ui.pump(Duration::from_millis(ms)).unwrap();
        let rect = required_bounds(ui, unit);
        assert!(
            rect.x > x && rect.x < target.x,
            "{rect:?} moving toward {target:?}"
        );
        x = rect.x;
        let frame = capture_gpu(ui, SIZE).unwrap();
        indicator(&frame, rect);
    }
    settle(ui);
    let end = capture_gpu(ui, SIZE).unwrap();
    assert_eq!(active(ui), unit);
    assert_eq!(required_bounds(ui, unit), target);
    indicator(&end, target);
    arrow(&end, box_for(ui, "bearing"), false);
    let cap = required_text(ui, "Q");
    let keycap = required_bounds(ui, cap);
    ui.click(&Finder::Key("device"), true).unwrap();
    settle(ui);
    let changed = capture_gpu(ui, SIZE).unwrap();
    let different = pixels(&end, keycap)
        .filter(|(x, y, p)| changed.image.pixel(*x, *y).unwrap() != *p)
        .count();
    assert!(different > 30);
    assert!(
        matches!(ui.tree.text_content(cap), Some(fret_core::text::TextContent::Plain(s)) if s == "X")
    );
    let scrim = box_for(ui, "scrim");
    ui.click(&Finder::Key("resume"), true).unwrap();
    settle(ui);
    let open = capture_gpu(ui, SIZE).unwrap();
    let x = scrim.x + 60.;
    assert!(luma(&open, x, 500.) > luma(initial, x, 500.) * 1.8);
}

#[test]
fn compound_game_g2_tactical_display() {
    for (theme, direction, name) in [
        ("GameTokens", Direction::Ltr, "g2-obsidian-1080p.png"),
        ("hud_high_contrast", Direction::Ltr, "g2-high-contrast.png"),
        ("hud_parchment_rpg", Direction::Ltr, "g2-parchment-rpg.png"),
        ("GameTokens", Direction::Rtl, "g2-splitscreen-rtl.png"),
    ] {
        let mut ui = mount(theme, direction);
        let shot = capture(&ui, SIZE, name);
        assert_eq!(ui.tree.root_direction(), direction);
        assert_eq!(
            ui.tree.resolved_layout_direction(keyed(&ui, "distance")),
            Direction::Ltr
        );
        if theme == "hud_parchment_rpg" {
            let row = run(&ui, "You · Beacon");
            let record = run(&ui, "8 / 2 / 4");
            assert!(row.x + row.width <= record.x && (row.y - record.y).abs() < 1.);
            let paper = pixel(&shot, row.x + row.width - 3., row.y + 3.);
            assert!(
                paper[0] > 200 && paper[0] > paper[1] && paper[1] > paper[2],
                "{paper:?}"
            );
            let dark = pixels(&shot, row)
                .map(|(_, _, p)| pixel_luminance(p))
                .fold(1., f32::min);
            assert!(contrast_ratio(dark, pixel_luminance(paper)) >= 7.);
        } else {
            check_pause(&ui, &shot, theme == "hud_high_contrast");
        }
        if theme == "GameTokens" && direction == Direction::Ltr {
            check_board(&ui, &shot);
            check_motion(&mut ui, &shot);
        }
    }
}

#[test]
fn compound_game_g2_keycaps_and_local_rtl() {
    let source = r#"@fret(1)
import "@fret_ui/game" as g

import { hud_high_contrast } from "@fret_ui/game"

const mark: g::PromptBinding = { id: 1u64, action_label: "Mark", keyboard: "Q" }

const interact: g::PromptBinding = { id: 2u64, action_label: "Use", keyboard: "E" }

const jump: g::PromptBinding = { id: 3u64, action_label: "Jump", keyboard: "Space", gamepad: "A" }

component Strip() {
    row(w: .fill, h: 120dp, align_y: .center) {
        g::PromptLegendRoot(w: 1fr) {
            g::PromptLegendBinding(prompt: mark) {
                g::PromptLegendKeycap()
                g::PromptLegendLabel()
            }
            g::PromptLegendBinding(prompt: interact) {
                g::PromptLegendKeycap()
                g::PromptLegendLabel()
            }
        }
        g::PromptLegendRoot(w: 1fr, device: .Gamepad, prompts: [jump])
    }
}

export component Scene() {
    col(w: 100vw, h: 100vh, bg: #000000) @theme(apply: hud_high_contrast) {
        col(w: .fill, bg: #FFFFFF) {
            Strip()
        }
        Strip()
        col(w: .fill, direction: .rtl) {
            g::ScoreboardRoot(
                w: .fill,
                teams: [
                    {
                        id: 1u64,
                        label: "Blue",
                        affiliation: "Allies",
                        faction: .Friendly,
                        players: [
                            {
                                id: 2u64,
                                rank: 1,
                                callsign: "Pilot",
                                kills: 128,
                                deaths: 48,
                                assists: 57,
                                ping_ms: 123,
                            },
                        ],
                    },
                ],
            )
        }
    }
}"#;
    let mut ui = FretTester::mount_compiled(
        compile_scene(source, "local RTL and keycap probes"),
        "Scene",
        (960., 720.),
        DataStore::new(),
        MountOptions::default(),
    )
    .unwrap();
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_screen_overlay(true);
    for scale in [1., 2.] {
        ui.set_environment(surface_environment([960., 720.]).with_font_scale(scale));
        settle(&mut ui);
        let shot = capture(
            &ui,
            [960, 720],
            &format!("g2-keycaps-local-rtl-{scale}x.png"),
        );
        assert!(luma(&shot, 4., 60.) > 0.99 && luma(&shot, 4., 180.) < 0.01);
        for glyph in ["Q", "E", "A"] {
            let nodes: Vec<_> = ui.tree.node_ids().filter(|&id| {
                matches!(ui.tree.text_content(id), Some(fret_core::text::TextContent::Plain(s)) if s == glyph)
            }).collect();
            assert_eq!(nodes.len(), 2);
            let mut backgrounds = [false; 2];
            for id in nodes {
                let cap = ui.tree.parent(id).unwrap();
                let binding = ui.tree.parent(cap).unwrap();
                let label = ui.tree.children(binding)[1];
                let rect = required_bounds(&ui, cap);
                let panel = required_bounds(&ui, binding);
                let strip = usize::from(panel.y >= 120.);
                let y = strip as f32 * 120.;
                assert!(
                    panel.y >= y && panel.y + panel.height <= y + 120.,
                    "{panel:?}"
                );
                backgrounds[strip] = true;
                let backing = luma(&shot, panel.x + panel.width * 0.5, panel.y + 3.);
                let foreground = pixel_luminance(ink(&shot, required_bounds(&ui, label)));
                assert!(
                    contrast_ratio(foreground, backing) >= 7.,
                    "{glyph} label on {backing}"
                );
                let inner = required_bounds(&ui, id);
                let mut ys = pixels(&shot, inner)
                    .filter(|(_, _, p)| pixel_luminance(*p) > 0.5)
                    .map(|(_, y, _)| y);
                let top = ys.next().unwrap();
                let bottom = ys.last().unwrap();
                assert!(
                    (bottom - top + 1) as f32 >= 8. * scale,
                    "{glyph} failed to scale"
                );
                let offset = (top + bottom + 1) as f32 * 0.5 - (rect.y + rect.height * 0.5);
                assert!(
                    offset.abs() <= 1.5 * scale,
                    "{glyph} at {scale}x: offset {offset} in {rect:?}"
                );
                assert!(
                    contrast_ratio(
                        pixel_luminance(ink(&shot, inner)),
                        luma(&shot, rect.x + rect.width * 0.5, rect.y + 3.)
                    ) >= 7.
                );
            }
            assert!(backgrounds.into_iter().all(|seen| seen));
        }
        let pilot = required_text(&ui, "Pilot");
        let record = required_text(&ui, "128 / 48 / 57");
        assert_eq!(ui.tree.root_direction(), Direction::Ltr);
        assert_eq!(ui.tree.resolved_layout_direction(pilot), Direction::Rtl);
        assert_eq!(ui.tree.resolved_layout_direction(record), Direction::Ltr);
        let callsign = required_bounds(&ui, pilot);
        let telemetry = required_bounds(&ui, record);
        assert!(telemetry.x > run(&ui, "123").x);
        for rect in [callsign, telemetry] {
            let right = pixels(&shot, rect)
                .filter(|(_, _, p)| pixel_luminance(*p) > 0.5)
                .map(|(x, _, _)| x)
                .max()
                .unwrap();
            assert!(
                rect.x + rect.width - (right as f32) < 6.,
                "{rect:?} rightmost ink at {right}"
            );
            assert!(
                contrast_ratio(
                    pixel_luminance(ink(&shot, rect)),
                    luma(&shot, rect.x + 2., rect.y + 2.)
                ) >= 7.
            );
        }
    }
}
