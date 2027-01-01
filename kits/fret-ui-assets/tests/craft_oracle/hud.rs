fn save_hud_capture(image: &fret_test::golden::RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P44_HUD_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        craft_harness::save_capture(image, &std::path::Path::new(&dir).join(name));
    }
}

#[test]
fn hud_vital_damage_edge_contrasts_with_both_fills() {
    let source = r##"@fret(1)
import { VitalBar, hud_high_contrast } from "@fret_ui/game"

component Bars(title: String) {
    col(w: 300dp, gap: 10dp) {
        text(title, color: #FFFFFF, font_size: 18dp, font_weight: 700)
        VitalBar(label: "Health", current: 0.36, ghost: 0.64, readout: "36 / 100", w: .fill)
        VitalBar(label: "Segmented", current: 0.36, ghost: 0.64, segmented: true, readout: "36 / 100", w: .fill)
        VitalBar(label: "Critical", current: 0.18, ghost: 0.64, readout: "18 / 100", w: .fill)
        VitalBar(label: "Critical segmented", current: 0.18, ghost: 0.64, segmented: true, readout: "18 / 100", w: .fill)
    }
}
export component Scene() {
    row(w: 100%, h: 100%, bg: #1C2936, pad: 16dp, gap: 16dp) {
        Bars(title: "Default")
        Bars(title: "High contrast") @theme(apply: hud_high_contrast)
    }
}
"##;
    for dir in [Direction::Ltr, Direction::Rtl] {
        let ui = SceneBuilder::new(source, [648, 282]).direction(dir).mount();
        let image = CpuGoldenRenderer::default()
            .capture(&ui)
            .unwrap()
            .into_image();
        if dir == Direction::Ltr {
            save_hud_capture(&image, "vitalbar-high-contrast.png");
        }
        let bars = Finder::Role(SemanticsRole::ProgressIndicator).find(&ui.snapshot());
        assert_eq!(bars.len(), 8);
        for bar in bars {
            let track = ui.tree.children(bar)[1];
            let segments = ui.tree.children(track);
            let critical = ui
                .tree
                .semantic_node(bar)
                .unwrap()
                .label
                .unwrap()
                .ends_with(", Critical");
            let fraction = if critical { 0.18 } else { 0.36 };
            let position = fraction * segments.len() as f32;
            let segment = segments[position as usize];
            let fill = ui.tree.children(segment)[1];
            let rect = required_bounds(&ui, fill);
            let width = ui.tree.bounds(fill).unwrap().width;
            assert!(
                (rect.width - width * position.fract()).abs() < 0.5,
                "{rect:?}"
            );
            let (edge, sign) = match dir {
                Direction::Ltr => (rect.x + rect.width, 1.0),
                Direction::Rtl => (rect.x, -1.0),
            };
            let sample = |offset: f32| {
                pixel_luminance(
                    image
                        .pixel(
                            (edge + sign * offset) as u32,
                            (rect.y + rect.height / 2.0) as u32,
                        )
                        .unwrap(),
                )
            };
            let current = sample(-6.0);
            let separator = sample(-1.5);
            let ghost = sample(6.0);
            assert!(
                current > ghost && ghost > separator,
                "{dir:?} {rect:?}: {current} {separator} {ghost}"
            );
            for fill in [current, ghost] {
                let contrast = contrast_ratio(fill, separator);
                assert!(contrast >= 3.0, "{dir:?} {rect:?}: {contrast}:1");
            }
        }
    }
}

#[test]
fn hud_compass_marks_use_available_width_at_both_scales() {
    for width in [200, 300, 360] {
        let source = format!(
            r##"@fret(1)
import {{ CompassBar }} from "@fret_ui/hud_recipes"
export component Scene() {{
    col(w: 100%, h: 100%, bg: #1C2936, pad: 12dp) {{
        CompassBar(w: {width}dp, bearing: 0deg, marks: [
            {{ id: 1u64, glyph: "W", angle: -90deg }},
            {{ id: 2u64, glyph: "N", angle: 0deg }},
            {{ id: 3u64, glyph: "E", angle: 90deg }},
            {{ id: 4u64, glyph: "L", angle: -91deg }},
            {{ id: 5u64, glyph: "R", angle: 91deg }},
        ])
    }}
}}
"##
        );
        for (scale, font_scale) in [(1.0, 1.0), (1.0, 2.0), (2.0, 1.0)] {
            let size = [
                (width + 24) as f32 * scale,
                if font_scale == 2.0 {
                    140.0
                } else {
                    96.0 * scale
                },
            ];
            let mut ui = SceneBuilder::new(&source, size.map(|v| v as u32)).mount();
            ui.set_environment(
                fret_data::SurfaceEnvironment::new(ViewportMetrics::new(size), 96., 1.)
                    .with_hud_scale(scale)
                    .with_font_scale(font_scale),
            );
            ui.pump(Duration::ZERO).unwrap();
            let tape = required_bounds(&ui, keyed(&ui, "hud-compass"));
            assert_eq!(tape.width, width as f32 * scale);
            for index in 0..8 {
                let slot = keyed(&ui, &format!("hud-compass-{index}"));
                let active = index < 3;
                assert_eq!(ui.tree.style(slot).unwrap().opacity > 0.0, active);
                assert_eq!(ui.tree.eligibility(slot).is_a11y_projected(), active);
                if active {
                    let rect = required_bounds(&ui, slot);
                    assert_eq!(rect.width, 56.0 * scale);
                    let expected = tape.x + (tape.width - rect.width) * index as f32 / 2.0;
                    assert!(
                        (rect.x - expected).abs() < 0.01,
                        "{tape:?} {rect:?} expected {expected}"
                    );
                    assert!(rect.x >= tape.x && rect.x + rect.width <= tape.x + tape.width);
                }
            }
            if width == 200 && scale == 1.0 && font_scale == 1.0 {
                let image = CpuGoldenRenderer::default()
                    .capture(&ui)
                    .unwrap()
                    .into_image();
                save_hud_capture(&image, "compass-narrow-200dp.png");
            }
        }
    }
}

#[test]
fn game_hud_vitals_and_cast_bars_preserve_geometry_in_ltr_and_rtl() {
    let source = r#"@fret(1)

import { GameTokens } from "@fret_ui/game/tokens"
import { CastBar } from "@fret_ui/game"
import { VitalBar } from "@fret_ui/game"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16px, gap: 12px, bg: $GameTokens.curtain) {
        VitalBar(label: "Health", current: 0.36, ghost: 0.64, shield: 0.28, readout: "36 / 100", w: 100%)
        VitalBar(label: "Ward", current: 0.36, ghost: 0.64, shield: 0.28, segmented: true, w: 100%)
        row(w: 100%, gap: 8px) {
            CastBar(spell: "Recall", status: .Interrupted, progress: 0.47, w: 1fr)
            CastBar(spell: "Blink", status: .Failed, progress: 0.3, w: 1fr)
            CastBar(spell: "Beacon", status: .Completed, progress: 0.93, w: 1fr)
        }
    }
}
"#;
    let cases = CraftMatrix::product(&[[480, 280]], &[Direction::Ltr, Direction::Rtl], &[1.0]);
    CraftMatrix::new(&cases).layout(LayoutCheck::Clean).run(
        &[("combat vitals and cast bars", ())],
        |_, _| source,
        |_, MatrixCase { direction: dir, .. }, ui, _| {
            let [ward]: [_; 1] = Finder::Label("Ward")
                .and(Finder::Role(SemanticsRole::ProgressIndicator))
                .find(&ui.snapshot())
                .try_into()
                .unwrap();
            let segments = ui.tree.children(ui.tree.children(ward)[1]);
            assert_eq!(segments.len(), 4);
            let b0 = ui.tree.visual_bounds(segments[0]).unwrap();
            let b1 = ui.tree.visual_bounds(segments[1]).unwrap();
            assert!(b0.width > 10.0 && b0.height > 4.0);
            if dir == Direction::Rtl {
                assert!(b0.x > b1.x, "RTL segments must flow right-to-left");
            } else {
                assert!(b0.x < b1.x, "LTR segments must flow left-to-right");
            }

            let colors: Vec<_> = ["Recall, Interrupted", "Blink, Failed", "Beacon, Completed"]
                .into_iter()
                .map(|label| {
                    let [cast]: [_; 1] = Finder::Label(label)
                        .find(&ui.snapshot())
                        .try_into()
                        .unwrap();
                    let [_, track, _]: [_; 3] = ui.tree.children(cast).try_into().unwrap();
                    let [fill]: [_; 1] = ui.tree.children(track).try_into().unwrap();
                    assert!(ui.tree.visual_bounds(track).unwrap().width > 40.0);
                    ui.tree.style(fill).unwrap().background
                })
                .collect();
            assert_ne!(colors[0], colors[1]);
            assert_ne!(colors[1], colors[2]);
            assert_ne!(colors[0], colors[2]);
        },
    );
}

fn radial_wheel_chips_and_hub_fit(count: usize, explicit_size: Option<u32>) {
    let size = [368, 368];
    let hub_caption = if explicit_size == Some(180) {
        "Big Dig"
    } else {
        "Deploy shield"
    };
    let mut items = format!(r#"{{ id: "0", label: "{hub_caption}" }}"#);
    for index in 1..count {
        use std::fmt::Write as _;
        if count > 4 && index == count - 1 {
            write!(
                items,
                r#", {{ id: "{index}", label: "Map", disabled: true }}"#
            )
            .unwrap();
        } else {
            write!(items, ", {{ id: \"{index}\", label: \"Action {index}\" }}").unwrap();
        }
    }
    let short_labels = (0..count)
        .map(|index| {
            if index == 0 {
                "\"Go\"".to_string()
            } else if index == count - 1 {
                "\"Map\"".to_string()
            } else {
                format!("\"A{index}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    let size_arg = explicit_size.map_or_else(String::new, |dp| format!(", size: {dp}"));
    let source = format!(
        r#"@fret(1)
import {{ RadialWheel }} from "@fret_ui/hud_recipes"
extern readonly angle: Int

export component Scene() {{
    col(w: 100%, h: 100%, pad: 12dp) {{
        RadialWheel(items: [{items}], short_labels: [{short_labels}], start_angle: angle{size_arg})
    }}
}}
"#
    );
    let module = package_fixtures::compile(&source, package_fixtures::standard_tags());
    for angle in [0i64, 22, 45] {
        for case in [MatrixCase::new(size), MatrixCase::new(size).text_scale(2.0)] {
            let mut store = DataStore::new();
            let angle_path = store.path("angle");
            assert!(store.set(angle_path, angle.into()));
            let mut ui = case.scene(Arc::clone(&module)).store(store).mount();
            let scale = case.text_scale;
            let wheel = only(
                &ui,
                Finder::Label("Action wheel").and(Finder::Role(SemanticsRole::Menu)),
            );
            let bounds = required_bounds(&ui, wheel);
            let expected = explicit_size.unwrap_or(if count >= 6 { 336 } else { 264 });
            assert_eq!([bounds.width, bounds.height], [expected as f32; 2]);
            let center = [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height / 2.0,
            ];
            let fixture = format!("{count} sectors, {expected}dp, {angle} degrees, {scale}x text");
            let sectors: Vec<_> = (0..count)
                .map(|index| {
                    let label = if index == 0 {
                        hub_caption.to_owned()
                    } else if count > 4 && index == count - 1 {
                        "Map, Unavailable".to_owned()
                    } else {
                        format!("Action {index}")
                    };
                    only(
                        &ui,
                        Finder::Label(&label).and(Finder::Role(SemanticsRole::MenuItem)),
                    )
                })
                .collect();
            let mut rects = Vec::new();
            let mut text = std::mem::take(ui.text_cache());
            for (index, sector) in sectors.iter().copied().enumerate() {
                let rect = required_bounds(&ui, sector);
                let chip = ui.tree.find_by_key(sector, "radial-chip").unwrap();
                let chip_bounds = required_bounds(&ui, chip);
                assert!(
                    chip_bounds.y >= rect.y - 0.5
                        && chip_bounds.y + chip_bounds.height <= rect.y + rect.height + 0.5,
                    "{fixture}: chip text {chip_bounds:?} extends outside {rect:?}"
                );
                if count > 4 {
                    let disabled = index == count - 1;
                    assert_eq!(
                        ui.mounted()
                            .unwrap()
                            .is_authored_read_only(&ui.store, sector),
                        disabled
                    );
                    let caption = if disabled {
                        "Map".into()
                    } else if index == 0 {
                        "Go".into()
                    } else {
                        format!("A{index}")
                    };
                    assert_eq!(ui.tree.text_content(chip).unwrap().as_str(), caption);
                    let metrics = text.full_text_metrics(&ui.tree, chip).unwrap();
                    let available = ui.tree.content_bounds(sector).unwrap();
                    assert!(
                        metrics.size[0] <= available.width + 0.5
                            && metrics.size[1] <= available.height + 0.5,
                        "{fixture} {caption}: {metrics:?} in {available:?}"
                    );
                }
                for x in [rect.x, rect.x + rect.width] {
                    for y in [rect.y, rect.y + rect.height] {
                        assert!(
                            (x - center[0]).hypot(y - center[1]) < bounds.width / 2.0,
                            "{fixture}: {rect:?} crosses the rim"
                        );
                    }
                }
                for &other in &rects {
                    assert!(
                        !rects_overlap(rect, other, 0.0),
                        "{fixture}: {rect:?} overlaps {other:?}"
                    );
                }
                rects.push(rect);
            }
            *ui.text_cache() = text;

            let root = ui.root();
            let control = ui.base.control(wheel).unwrap();
            let radians = (angle as f32).to_radians();
            assert!(ui.tree.set_focus_in(root, wheel));
            if count > 4 {
                let disabled_angle = radians - std::f32::consts::TAU / count as f32;
                assert_eq!(
                    ui.base.aim_radial_menu(
                        &mut ui.tree,
                        root,
                        SeatId::PRIMARY,
                        control,
                        [disabled_angle.cos(), disabled_angle.sin()],
                        0.0,
                    ),
                    Some(sectors[count - 1]),
                    "{fixture}: unavailable sector must remain aimable"
                );
                ui.pump(Duration::ZERO).unwrap();
                let reason = ui.tree.find_by_key(wheel, "radial-hub-label").unwrap();
                assert!(ui.tree.is_painted(reason));
                assert_eq!(
                    ui.tree.text_content(reason).unwrap().as_str(),
                    "Unavailable"
                );
            }
            assert_eq!(
                ui.base.aim_radial_menu(
                    &mut ui.tree,
                    root,
                    SeatId::PRIMARY,
                    control,
                    [radians.cos(), radians.sin()],
                    0.0
                ),
                Some(sectors[0])
            );
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(
                required_bounds(&ui, sectors[0]),
                rects[0],
                "{fixture}: selecting a wedge must preserve its geometry"
            );
            let hub = ui.tree.find_by_key(wheel, "radial-hub").unwrap();
            let [caption]: [_; 1] = ui.tree.children(hub).try_into().unwrap();
            assert_eq!(ui.tree.text_content(caption).unwrap().as_str(), hub_caption);
            let caption_bounds = required_bounds(&ui, caption);
            let hub_bounds = required_bounds(&ui, hub);
            if explicit_size == Some(180) && scale == 2.0 {
                let mut text = std::mem::take(ui.text_cache());
                let metrics = text.full_text_metrics(&ui.tree, caption).unwrap();
                *ui.text_cache() = text;
                assert_eq!(metrics.lines, 2);
                assert!(
                    metrics.size[0] <= hub_bounds.width + 0.5
                        && metrics.size[1] <= hub_bounds.height + 0.5,
                    "{fixture}: {metrics:?} in {hub_bounds:?}"
                );
                assert!(
                    caption_bounds.y >= hub_bounds.y - 0.5
                        && caption_bounds.y + caption_bounds.height
                            <= hub_bounds.y + hub_bounds.height + 0.5,
                    "{fixture}: {caption_bounds:?} clipped by {hub_bounds:?}"
                );
                if angle == 22 {
                    capture_fixture(&mut ui, "radial-180-wrapped-2x.png");
                }
            }
            assert!((hub_bounds.x + hub_bounds.width / 2.0 - center[0]).abs() < 1.0);
            assert!((hub_bounds.y + hub_bounds.height / 2.0 - center[1]).abs() < 1.0);
            assert!(
                rects
                    .into_iter()
                    .all(|rect| !rects_overlap(rect, hub_bounds, 0.0))
            );
            if count == 8 && explicit_size == Some(264) && angle == 22 && scale == 2.0 {
                capture_fixture(&mut ui, "radial-8-rotated-2x.png");
            }
            assert_layout_clean(&mut ui, size, scale, &fixture);
        }
    }
}

#[test]
fn radial_wheel_four_at_180dp_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(4, Some(180));
}

#[test]
fn radial_wheel_two_at_default_size_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(2, None);
}

#[test]
fn radial_wheel_four_at_default_size_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(4, None);
}

#[test]
fn radial_wheel_six_at_default_size_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(6, None);
}

#[test]
fn radial_wheel_eight_at_default_size_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(8, None);
}

#[test]
fn radial_wheel_six_at_264dp_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(6, Some(264));
}

#[test]
fn radial_wheel_eight_at_264dp_chips_and_hub_fit() {
    radial_wheel_chips_and_hub_fit(8, Some(264));
}

#[test]
fn keybind_recapture_retires_the_cancel_notice_and_its_description() {
    let source = r#"@fret(1)
import { KeybindCapture } from "@fret_ui/hud_recipes"
extern readonly capturing: Bool
extern readonly conflict: String
action cancelled()

export component Scene() {
    KeybindCapture &capture(capturing: capturing, conflict: conflict) {
        on cancel => emit cancelled()
    }
}
"#;
    for reduced_motion in [false, true] {
        let mut store = DataStore::new();
        let capturing = store.path("capturing");
        let conflict = store.path("conflict");
        assert!(store.set(capturing, false.into()));
        assert!(store.set(conflict, "".into()));
        let mut ui = SceneBuilder::new(source, [440, 144])
            .store(store)
            .reduced_motion(reduced_motion)
            .mount();
        let trigger = only(&ui, Finder::Label("Interact: Key(E)"));
        let capture = ui.mounted().unwrap().named_node("capture").unwrap();
        let control = ui.base.control(capture).unwrap();
        let arm = |ui: &mut FretTester| {
            ui.click(&Finder::Label("Interact: Key(E)"), true).unwrap();
            assert!(ui.base.input_capture_is_armed(control));
            assert!(ui.store.set(capturing, true.into()));
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(
                only(ui, Finder::Label("Interact: Press a key or button")),
                trigger
            );
            assert!(
                ui.tree
                    .semantic_node(trigger)
                    .unwrap()
                    .described_by
                    .is_none()
            );
        };
        arm(&mut ui);
        key_down(&mut ui, KeyCode::Escape);
        assert_action(&mut ui, "cancelled", None);
        assert!(ui.store.set(capturing, false.into()));
        ui.pump(Duration::from_millis(16)).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let notice = required_text(&ui, "Capture cancelled");
        assert_eq!(
            ui.tree.semantic_node(trigger).unwrap().described_by,
            Some(notice)
        );

        arm(&mut ui);
        assert!(
            find_plain_text(&ui.tree, "Capture cancelled").is_none(),
            "reduced motion: {reduced_motion}"
        );
        assert!(ui.store.set(capturing, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            find_plain_text(&ui.tree, "Capture cancelled").is_none(),
            "reduced motion: {reduced_motion}"
        );
        assert!(
            ui.tree
                .semantic_node(trigger)
                .unwrap()
                .described_by
                .is_none()
        );

        key_down(&mut ui, KeyCode::Escape);
        assert_action(&mut ui, "cancelled", None);
        assert!(ui.store.set(conflict, "Already bound to Jump".into()));
        ui.pump(Duration::ZERO).unwrap();
        let status = required_text(&ui, "Already bound to Jump");
        assert_eq!(
            ui.tree.semantic_node(trigger).unwrap().described_by,
            Some(status)
        );
        assert!(find_plain_text(&ui.tree, "Capture cancelled").is_none());
        arm(&mut ui);
        assert!(find_plain_text(&ui.tree, "Already bound to Jump").is_none());
    }
}

#[test]
fn default_keybind_capture_rearms_and_cancels_before_time_advances() {
    let source = r#"@fret(1)
import { KeybindCapture } from "@fret_ui/hud_recipes"
action cancelled()

export component Scene() {
    KeybindCapture &capture {
        on cancel => emit cancelled()
    }
}
"#;
    for reduced_motion in [false, true] {
        let mut ui = SceneBuilder::new(source, [440, 144])
            .reduced_motion(reduced_motion)
            .mount();
        let finder = Finder::Label("Interact: Key(E)");
        let trigger = only(&ui, Finder::Label("Interact: Key(E)"));
        let capture = ui.mounted().unwrap().named_node("capture").unwrap();
        let control = ui.base.control(capture).unwrap();
        for _ in 0..2 {
            ui.click(&finder, true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.base.input_capture_is_armed(control));
            assert!(find_plain_text(&ui.tree, "Capture cancelled").is_none());
            assert_eq!(ui.tree.semantic_node(trigger).unwrap().described_by, None);
            key_down(&mut ui, KeyCode::Escape);
            assert_action(&mut ui, "cancelled", None);
            ui.pump(Duration::from_millis(16)).unwrap();
            let notice = required_text(&ui, "Capture cancelled");
            assert_eq!(
                ui.tree.semantic_node(trigger).unwrap().described_by,
                Some(notice)
            );
        }
    }
}

#[test]
fn hud_safe_frame_insets_preserve_physical_edges_with_asymmetric_safe_areas() {
    let viewport = ViewportMetrics {
        safe_area: Edges {
            left: 43.0,
            right: 9.0,
            top: 21.0,
            bottom: 37.0,
        },
        ..ViewportMetrics::new([480.0, 300.0])
    };
    let cases = CraftMatrix::product(&[[480, 300]], &[Direction::Ltr, Direction::Rtl], &[1.0]);
    CraftMatrix::new(&cases).run_with_setup(
        &[
            ("Desktop", ("Action", 0.0, true)),
            ("Handheld", ("Action", 0.0, false)),
            ("Tv", ("Title", 0.05, false)),
        ],
        |profile, &(band, _, _)| {
            format!(
                r##"@fret(1)
import {{ HudSafeFrame }} from "@fret_ui/game"
extern readonly use_safe_area: Bool

export component Scene() {{
    stack(w: 480dp, h: 300dp) {{
        HudSafeFrame(viewport: .{profile}, band: .{band}, respect_safe_area: use_safe_area,
            pad_x: 8dp) {{
            fill content {{ frame(w: 100%, h: 100%, bg: #afe) }}
        }}
    }}
}}
"##
            )
        },
        |_, _, scene| {
            let mut store = DataStore::new();
            let use_safe_area = store.path("use_safe_area");
            assert!(store.set(use_safe_area, true.into()));
            scene.viewport(viewport).store(store)
        },
        |&(_, inset, capture), case, mut ui, label| {
            let use_safe_area = ui.store.path("use_safe_area");
            let direction = case.direction;
            for physical in [true, false] {
                if !physical {
                    assert!(ui.store.set(use_safe_area, false.into()));
                    ui.pump(Duration::ZERO).unwrap();
                }
                let safe = only(&ui, Finder::Key("game-safe-inner"));
                let actual = required_bounds(&ui, safe);
                let [w, h] = viewport.size;
                let area = if physical {
                    viewport.safe_area
                } else {
                    Edges::default()
                };
                let w = w - area.left - area.right - 16.0;
                let h = h - area.top - area.bottom;
                let expected = [
                    8.0 + area.left + w * inset,
                    area.top + h * inset,
                    w * (1.0 - 2.0 * inset),
                    h * (1.0 - 2.0 * inset),
                ];
                for (actual, expected) in [actual.x, actual.y, actual.width, actual.height]
                    .into_iter()
                    .zip(expected)
                {
                    assert!(
                        (actual - expected).abs() <= 0.5,
                        "{label}, physical {physical}: {actual} != {expected}"
                    );
                }
                assert_layout_clean(&mut ui, case.viewport, case.text_scale, label);
                if capture && physical {
                    let name = if direction == Direction::Rtl {
                        "hud-safe-frame-rtl.png"
                    } else {
                        "hud-safe-frame-ltr.png"
                    };
                    capture_fixture(&mut ui, name);
                }
            }
        },
    );
}

#[test]
fn inventory_grid_forwards_selected_details_and_activation_status() {
    let source = r#"@fret(1)
import { InventoryGrid, InventorySlot } from "@fret_ui/game"
extern readonly equipped: RowKey?
extern readonly legacy: List<InventorySlot>
action equip(RowKey)

export component Scene() {
    col(gap: 8dp) {
        InventoryGrid(slots: legacy)
        InventoryGrid(selected: equipped, slot_views: [
            { item: { id: 1u64, label: "Relay", rarity: .Rare }, show_rarity: true, details: "Equipped relay" },
            { item: { id: 2u64, label: "Ward" }, cooldown: 0.5, insufficient_resource: true, allow_cooldown_queue: true },
            { item: { id: 3u64, label: "Beacon" }, details: "Signals allies", cooldown: 0.4, allow_cooldown_queue: true },
            { item: { id: 4u64, label: "Dash" }, cooldown: 0.8 },
        ]) {
            on activate(id) => emit equip(id)
        }
    }
}
"#;
    let mut store = DataStore::new();
    let equipped = store.path("equipped");
    let legacy = store.path("legacy");
    let old_card = UiValue::Object(Arc::new(
        [
            ("id".into(), 5u64.into()),
            ("label".into(), "Wrench".into()),
            ("quantity".into(), 2i64.into()),
            ("rarity".into(), 0u64.into()),
            ("disabled".into(), false.into()),
        ]
        .into_iter()
        .collect(),
    ));
    assert!(store.set(legacy, vec![old_card].into()));
    assert!(store.set(equipped, 1u64.into()));
    let mut ui = SceneBuilder::new(source, [500, 320]).store(store).mount();
    let button = |label| Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
    required_bounds(&ui, only(&ui, button("Wrench")));
    required_text(&ui, "×2");
    let relay = only(&ui, button("Relay, ▲ Rare"));
    let beacon = only(&ui, button("Beacon, Queue ready"));
    let before = required_bounds(&ui, relay);
    assert_eq!(before.height, required_bounds(&ui, beacon).height);
    let grid = ui
        .tree
        .parent(ui.tree.parent(ui.tree.parent(relay).unwrap()).unwrap())
        .unwrap();
    let grid_before = required_bounds(&ui, grid);
    for label in ["Ward, Insufficient resource", "Dash, Cooldown"] {
        assert!(
            ui.tree
                .semantic_flags(only(&ui, button(label)))
                .contains(SemanticsFlags::DISABLED)
        );
        assert!(ui.by_role(Role::Button, label).invoke().is_err());
    }
    required_text(&ui, "▲ Rare");
    required_text(&ui, "OOM");
    required_text(&ui, "Equipped relay");
    assert!(ui.tree.pseudo_state(relay).contains(PseudoState::SELECTED));
    ui.by_role(Role::Button, "Beacon, Queue ready")
        .invoke()
        .unwrap();
    assert_action(&mut ui, "equip", Some(3u64.into()));
    assert!(ui.tree.pseudo_state(relay).contains(PseudoState::SELECTED));
    assert!(!ui.tree.pseudo_state(beacon).contains(PseudoState::SELECTED));
    assert!(ui.store.set(equipped, 3u64.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(!ui.tree.pseudo_state(relay).contains(PseudoState::SELECTED));
    assert!(ui.tree.pseudo_state(beacon).contains(PseudoState::SELECTED));
    assert!(find_plain_text(&ui.tree, "Equipped relay").is_none());
    required_text(&ui, "Signals allies");
    assert_eq!(required_bounds(&ui, grid), grid_before);
    assert_eq!(required_bounds(&ui, relay), before);
    assert!(ui.store.set(equipped, 2u64.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(required_bounds(&ui, grid), grid_before);
    assert_layout_clean(&mut ui, [500, 320], 1.0, "inventory grid");
}

#[test]
fn standalone_vitals_and_resource_labels_have_contrast_over_white() {
    let size = [408, 300];
    for (theme, name) in [("null", "default"), ("hud_high_contrast", "high-contrast")] {
        let source = format!(
            r##"@fret(1)
import {{ VitalBar, hud_high_contrast }} from "@fret_ui/game"
import {{ ResourceBar }} from "@fret_ui/hud_recipes"

export component Scene() {{
    col(w: 100%, h: 100%, bg: #fff, pad: 12dp, gap: 12dp) @theme(apply: {theme}) {{
        VitalBar(label: "Hull", readout: "86 / 100", current: 0.86, w: 228dp)
        VitalBar(label: "Critical armor", readout: "18 / 100", current: 0.18, w: 228dp)
        ResourceBar(label: "Reserve", readout: "32 / 100", current: 0.32, w: 228dp)
        col(w: 244dp, bg: #111, pad: 8dp, gap: 8dp) {{
            VitalBar(label: "Panel vitals", current: 0.4, backing: false)
            ResourceBar(label: "Panel reserve", current: 0.4, backing: false)
        }}
    }}
}}
"##
        );
        let mut ui = SceneBuilder::new(&source, size).mount();
        let image = CpuGoldenRenderer::default()
            .capture(&ui)
            .unwrap()
            .into_image();
        assert_layout_clean(&mut ui, size, 1.0, name);
        assert_eq!(image.pixel(3, 3), Some([255; 4]));
        for caption in [
            "Hull",
            "86 / 100",
            "Critical armor",
            "18 / 100",
            "Reserve",
            "32 / 100",
        ] {
            let label = required_text(&ui, caption);
            let bar = ui.tree.parent(ui.tree.parent(label).unwrap()).unwrap();
            let rect = required_bounds(&ui, label);
            let backing = required_bounds(&ui, bar);
            let alpha = ui.tree.style(bar).unwrap().background.a;
            assert!(alpha > 0.0 && (alpha == 1.0) == (name == "high-contrast"));
            let bg = pixel_luminance(
                image
                    .pixel(
                        (backing.x + 5.0) as u32,
                        (rect.y + rect.height / 2.0) as u32,
                    )
                    .unwrap(),
            );
            let mut brightest: f32 = 0.0;
            for y in rect.y.ceil() as u32..(rect.y + rect.height).floor() as u32 {
                for x in rect.x.ceil() as u32..(rect.x + rect.width).floor() as u32 {
                    brightest = brightest.max(pixel_luminance(image.pixel(x, y).unwrap()));
                }
            }
            let ratio = contrast_ratio(brightest, bg);
            assert!(
                brightest > bg && ratio >= 4.5,
                "{name} {caption}: {ratio:.2}:1"
            );
        }
        for caption in ["Panel vitals", "Panel reserve"] {
            let label = required_text(&ui, caption);
            let bar = ui.tree.parent(ui.tree.parent(label).unwrap()).unwrap();
            assert_eq!(ui.tree.style(bar).unwrap().background.a, 0.0);
        }
        save_fixture_capture(&image, &format!("bright-hud-{name}.png"));
    }
}
#[test]
fn resource_bar_track_overlay_paints_above_the_fill_inside_the_track() {
    let source = r##"@fret(1)
import { ResourceBar } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #101010) {
        ResourceBar(label: "Shield", current: 0.8, w: 180dp) {
            fill track_overlay {
                frame(w: 25%, h: 40dp, anchor: .center, bg: #FF00FF, hit: .none, a11y: .decorative)
            }
        }
    }
}
"##;
    let ui = SceneBuilder::new(source, [220, 130]).mount();
    let track = required_bounds(&ui, keyed(&ui, "hud-resource"));
    let image = CpuGoldenRenderer::default()
        .capture(&ui)
        .unwrap()
        .into_image();
    let x = (track.x + track.width / 2.0) as u32;
    let y = (track.y + track.height / 2.0) as u32;
    let magenta = Some([255, 0, 255, 255]);
    assert_eq!(image.pixel(x, y), magenta);
    assert_ne!(
        image.pixel(x, (track.y + track.height).ceil() as u32 + 2),
        magenta
    );
}

#[test]
fn hud_keybind_capture_uses_controller_activity_in_a_pure_fret_scene() {
    let source = r#"@fret(1)
import { KeybindCapture } from "@fret_ui/hud_recipes"
action armed()
action proposed(String)
export component Scene() {
    KeybindCapture(action_label: "Activate", binding: "Key(E)") {
        on arm => emit armed()
        on change(value) => emit proposed(value)
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [420, 180]).mount();
    let trigger = only(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Activate: Key(E)")),
    );
    ui.click(&Finder::Id(trigger), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "armed", None);
    assert_eq!(ui.tree.state_attr(trigger, "data-active"), Some("true"));
    assert_eq!(
        ui.tree.semantic_node(trigger).unwrap().label.as_deref(),
        Some("Activate: Press a key or button")
    );
    required_text(&ui, "Press a key or button");
    capture_fixture(&mut ui, "d2-keybind-armed.png");
    key_down(&mut ui, KeyCode::Space);
    assert_action(&mut ui, "proposed", Some("Space".into()));
    assert_eq!(ui.tree.state_attr(trigger, "data-active"), None);
    required_text(&ui, "Key(E)");
    let release = ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
    });
    assert!(release.consumed);
    assert_eq!(release.target, None);
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn curtain_blocks_underlying_press_enter_and_south_then_returns_focus() {
    use fret_core::{PointerButton, input::PointerPhase};
    let source = r#"@fret(1)
import { HudButton, TransitionCurtain } from "@fret_ui/game"
extern readonly covered: Bool
action activated()
export component Scene() {
    stack(size: .fill) {
        HudButton(label: "Resume", w: 160dp, h: 48dp) { on press => emit activated() }
        TransitionCurtain(covered: covered)
    }
}"#;
    for reduced in [false, true] {
        let mut store = DataStore::new();
        let covered = store.path("covered");
        assert!(store.set(covered, false.into()));
        let mut ui = SceneBuilder::new(source, [480, 320])
            .store(store)
            .reduced_motion(reduced)
            .mount();
        let button = only(
            &ui,
            Finder::Label("Resume").and(Finder::Role(SemanticsRole::Button)),
        );
        let rect = required_bounds(&ui, button);
        let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        assert!(ui.tree.set_focus_in(ui.root(), button));
        for (active, blocked, elapsed) in [
            (Some(true), true, 180),
            (Some(false), !reduced, if reduced { 0 } else { 90 }),
            (None, false, 90),
        ] {
            if let Some(active) = active {
                assert!(ui.store.set(covered, active.into()));
            }
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::from_millis(elapsed)).unwrap();
            assert_eq!(ui.tree.focused() == Some(button), !blocked);
            for event in [
                PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center),
                PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, center),
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
                    repeat: false,
                },
                InputEvent::GamepadButton {
                    seat: SeatId::PRIMARY,
                    button: KeyCode::GamepadSouth,
                    pressed: true,
                    repeat: false,
                },
            ] {
                ui.dispatch(event);
                ui.pump(Duration::ZERO).unwrap();
            }
            let output = ui.take_output();
            assert_eq!(
                output.actions().len(),
                if blocked { 0 } else { 3 },
                "{:?}",
                output.actions()
            );
            if reduced && active == Some(false) {
                break;
            }
        }
    }
}

#[test]
fn typewriter_south_skips_then_advances_with_the_live_button_label() {
    let source = r#"@fret(1)
import { TypewriterDialog } from "@fret_ui/hud_recipes"
action skipped()
action advanced()
export component Scene() {
    TypewriterDialog(line: "Return to the observatory.", speed: 1.0) {
        on complete => emit skipped()
        on advance => emit advanced()
    }
}"#;
    let mut ui = SceneBuilder::new(source, [480, 320])
        .reduced_motion(false)
        .mount();
    let button = only(&ui, Finder::Role(SemanticsRole::Button));
    assert!(ui.tree.set_focus_in(ui.root(), button));
    for (caption, action) in [("Skip", "skipped"), ("Continue", "advanced")] {
        assert_eq!(
            ui.tree.semantic_node(button).unwrap().label.as_deref(),
            Some(caption)
        );
        ui.dispatch(InputEvent::GamepadButton {
            seat: SeatId::PRIMARY,
            button: KeyCode::GamepadSouth,
            pressed: true,
            repeat: false,
        });
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, action, None);
    }
}

#[test]
fn game_modal_resume_uses_the_layer_dismiss_policy_for_keys_and_buttons() {
    for (package, shell) in [("game", "PauseMenuShell"), ("hud_recipes", "SeatModalHost")] {
        for allow in [true, false] {
            let source = format!(
                r#"@fret(1)
import {{ {shell} }} from "@fret_ui/{package}"
action resume()
export component Scene() {{
    {shell}(open: true, dismiss_on_escape: {allow}) {{ on dismiss => emit resume() }}
}}"#
            );
            for button in [KeyCode::Escape, KeyCode::GamepadStart, KeyCode::GamepadEast] {
                let mut ui = SceneBuilder::new(&source, [480, 320]).mount();
                if button == KeyCode::Escape {
                    key_down(&mut ui, button);
                } else {
                    ui.dispatch(fret_game::stack::modal_input(InputEvent::GamepadButton {
                        seat: SeatId::PRIMARY,
                        button,
                        pressed: true,
                        repeat: false,
                    }));
                    ui.pump(Duration::ZERO).unwrap();
                }
                let attempts = ui.tree.drain_dismiss_attempts().collect::<Vec<_>>();
                assert_eq!(attempts.len(), usize::from(allow), "{shell}");
                if allow {
                    assert_eq!(
                        attempts[0].reason,
                        fret_core::behaviors::DismissReason::Escape
                    );
                    assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
                    ui.pump(Duration::ZERO).unwrap();
                    assert_action(&mut ui, "resume", None);
                } else {
                    assert!(ui.take_output().actions().is_empty());
                }
            }
        }
    }
}

#[test]
fn game_tv_wheel_and_cast_ticks_fit_at_double_text_scale_in_both_directions() {
    let source = r#"@fret(1)
import { CastBar } from "@fret_ui/game"
import { tv } from "@fret_ui/game/themes"
import { RadialWheel } from "@fret_ui/hud_recipes"
export component Scene() {
    col(size: .fill, gap: 16dp) @theme(apply: [tv]) {
        CastBar(spell: "Ward", channel_ticks: [{id: 1u64, fraction: 0.25}, {id: 2u64, fraction: 0.75}])
        RadialWheel(short_labels: ["Go", "Run", "Map", "Dig", "Eat", "Bag"], items: [
            {id: "a", label: "Go home"}, {id: "b", label: "Run"},
            {id: "c", label: "Map", disabled: true}, {id: "d", label: "Dig"},
            {id: "e", label: "Eat"}, {id: "f", label: "Bag"},
        ])
    }
}"#;
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut ui = SceneBuilder::new(source, [640, 820])
            .font_scale(2.0)
            .direction(direction)
            .mount();
        let cast = only(&ui, Finder::Role(SemanticsRole::ProgressIndicator));
        let track = ui.tree.children(cast)[1];
        let bounds = required_bounds(&ui, track);
        let ticks = &ui.tree.children(track)[1..];
        assert_eq!(ticks.len(), 2);
        for (&tick, fraction) in ticks.iter().zip([0.25, 0.75]) {
            let rect = required_bounds(&ui, tick);
            let fraction = if direction == Direction::Rtl {
                1.0 - fraction
            } else {
                fraction
            };
            assert!(
                (rect.x - bounds.x - fraction * (bounds.width - rect.width)).abs() < 1.0,
                "{direction:?} {bounds:?} {rect:?}"
            );
        }
        let wheel = only(&ui, Finder::Role(SemanticsRole::Menu));
        assert_eq!(required_bounds(&ui, wheel).width, 504.0);
        let sectors = Finder::Role(SemanticsRole::MenuItem).find(&ui.snapshot());
        assert_eq!(sectors.len(), 6);
        for sector in sectors {
            let chip = ui.tree.find_by_key(sector, "radial-chip").unwrap();
            let rect = required_bounds(&ui, sector);
            let text = required_bounds(&ui, chip);
            assert!(text.y >= rect.y && text.y + text.height <= rect.y + rect.height);
        }
        capture_fixture(&mut ui, &format!("game-tv-wheel-{direction:?}.png"));
    }
}

#[test]
fn hud_chat_focus_escape_and_quest_tracking_are_accessible() {
    let source = r#"@fret(1)
import { ChatOverlay, QuestTracker } from "@fret_ui/hud_recipes"
extern readonly chatting: Bool
action close_chat()
export component Scene() {
    state draft: String = ""
    col(size: .fill) {
        ChatOverlay(key: "chat", open: chatting, messages: [{id: 1u64, author: "Kai", body: "Hello"}], draft <=> draft) { on close => emit close_chat() }
        QuestTracker(show_track: true, quests: [
            {id: 1u64, label: "Relay", tracked: true},
            {id: 2u64, label: "Beacon"},
        ])
    }
}"#;
    let mut store = DataStore::new();
    let chatting = store.path("chatting");
    assert!(store.set(chatting, false.into()));
    let mut ui = SceneBuilder::new(source, [640, 480]).store(store).mount();
    use fret_game::{
        chat::{ChatOverlay, ChatTiming},
        stack::{ActivatableStack, InputRoutePolicy},
    };
    let root = ui.root();
    let chat_root = keyed(&ui, "chat");
    let mut stack =
        ActivatableStack::new(&mut ui.tree, root, InputRoutePolicy::GAME_AND_UI).unwrap();
    let mut chat = ChatOverlay::new(
        &mut ui.tree,
        &stack,
        chat_root,
        ChatTiming::new(1., 0., 0.),
    )
    .unwrap();
    assert!(chat.set_open(&mut ui.tree, &mut stack, true).unwrap());
    assert!(ui.tree.find_by_key(root, "hud-chat-input").is_none());
    assert!(ui.store.set(chatting, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    stack.refresh(&mut ui.tree).unwrap();
    assert_eq!(ui.tree.focused(), Some(keyed(&ui, "hud-chat-input")));
    for (name, tracked) in [("Untrack: Relay", true), ("Track: Beacon", false)] {
        let button = only(&ui, Finder::Label(name));
        assert_eq!(
            ui.tree.semantic_node(button).unwrap().pressed,
            Some(tracked)
        );
    }
    key_down(&mut ui, KeyCode::Escape);
    assert_action(&mut ui, "close_chat", None);
    let log = only(
        &ui,
        Finder::Role(SemanticsRole::List).and(Finder::Label("Chat")),
    );
    assert!(ui.tree.set_focus_in(root, log));
    stack.refresh(&mut ui.tree).unwrap();
    assert_eq!(ui.tree.focused(), Some(log));
    key_down(&mut ui, KeyCode::Escape);
    assert_action(&mut ui, "close_chat", None);
}

fn capture_local_hud(ui: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P46_HUD_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        let image = CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .into_image();
        craft_harness::save_capture(&image, &std::path::Path::new(&dir).join(name));
    }
}

#[track_caller]
fn assert_hud_contains(host: fret_render::Rect, rect: fret_render::Rect) {
    assert!(
        rect.width > 0.
            && rect.height > 0.
            && rect.x >= host.x - 0.01
            && rect.y >= host.y - 0.01
            && rect.x + rect.width <= host.x + host.width + 0.01
            && rect.y + rect.height <= host.y + host.height + 0.01,
        "{rect:?} outside {host:?}"
    );
}

#[test]
fn hud_local_markers_use_the_offset_pool_center_across_raster_and_hud_scales() {
    let source = r#"@fret(1)
import { WorldMarkerPool } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: $view.w, h: $view.h, align_x: .center, align_y: .center, bg: #101925) {
        stack(w: 200dp, h: 180dp, bg: #294358) {
            WorldMarkerPool(markers: [
                {id: 1u64, x: 180, y: 90, label: "East", offscreen: true},
                {id: 2u64, x: 20, y: 90, label: "West", offscreen: true},
                {id: 3u64, x: 100, y: 20, label: "North", offscreen: true},
                {id: 4u64, x: 100, y: 160, label: "South", offscreen: true},
            ])
        }
    }
}"#;
    for (raster_scale, hud_scale) in [(1.0, 1.0), (1.5, 1.0), (1.0, 1.5), (2.0, 1.5), (1.25, 2.0)] {
        let size = [640. * hud_scale, 400. * hud_scale];
        let mut ui = SceneBuilder::new(source, size.map(|v| v as u32)).mount();
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ViewportMetrics::new(size), 1.0, raster_scale)
                .with_hud_scale(hud_scale),
        );
        ui.pump(Duration::ZERO).unwrap();
        for dir in [Direction::Ltr, Direction::Rtl] {
            craft_harness::set_fixture_locale(&mut ui.store, dir);
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.store.evaluation_faults(), Default::default());
            let pool = required_bounds(&ui, keyed(&ui, "hud-world-markers"));
            assert_eq!(
                [pool.x, pool.y, pool.width, pool.height],
                [220., 110., 200., 180.].map(|v| v * hud_scale)
            );
            let mut labels = Vec::new();
            for (index, (x, y, dx, dy)) in [
                (180., 90., 1., 0.),
                (20., 90., -1., 0.),
                (100., 20., 0., -1.),
                (100., 160., 0., 1.),
            ]
            .into_iter()
            .enumerate()
            {
                let pin = keyed(&ui, &format!("hud-marker-{index}"));
                let bounds = ui.tree.paint_bounds(pin).unwrap();
                assert!((bounds.x + bounds.width / 2. - pool.x - x * hud_scale).abs() < 0.01);
                assert!((bounds.y + bounds.height / 2. - pool.y - y * hud_scale).abs() < 0.01);
                let [glyph, label]: [_; 2] = ui.tree.children(pin).try_into().unwrap();
                let angle = ui.tree.transform(glyph).unwrap_or_default().rotation;
                assert!(
                    (angle.cos() - dx).abs() < 1e-5 && (angle.sin() - dy).abs() < 1e-5,
                    "{dir:?} {hud_scale}x marker {index}: {angle}"
                );
                assert_eq!(ui.tree.resolved_layout_direction(label), dir);
                let label = ui.tree.paint_bounds(label).unwrap();
                assert_hud_contains(pool, label);
                assert_eq!(label.y < bounds.y, y > 90.);
                assert!(
                    labels
                        .iter()
                        .all(|&other| !rects_overlap(other, label, 0.01)),
                    "{label:?} overlaps {labels:?}"
                );
                labels.push(label);
            }
            if raster_scale == 1. && hud_scale == 1. && dir == Direction::Ltr {
                capture_local_hud(&ui, "world-markers-local-200x180.png");
            }
        }
    }
}

#[test]
fn hud_local_cross_hotbar_keeps_both_banks_and_physical_hit_targets_inside() {
    let source = r#"@fret(1)
import { CrossHotbar, CrossTrigger } from "@fret_ui/hud_recipes"
import { PROFILE } from "@fret_ui/game/themes"
action left_action(RowKey)
action right_action(RowKey)
export component Scene() {
    col(size: .fill, bg: #101925, pad: 16dp) @theme(apply: PROFILE) {
        col(key: "host", w: WIDTHdp, bg: #294358) {
            CrossHotbar(active: .Left,
                left: {north: {id: 1u64, label: "Heal"}, west: {id: 2u64, label: "Ward"}, east: {id: 3u64, label: "Roll"}, south: {id: 4u64, label: "Aim"}},
                right: {north: {id: 5u64, label: "Arc"}, west: {id: 6u64, label: "Bolt"}, east: {id: 7u64, label: "Zap"}, south: {id: 8u64, label: "Run"}},
            ) {
                on activate(trigger, ability) => {
                    if trigger == CrossTrigger::Left { emit left_action(ability) }
                    else { emit right_action(ability) }
                }
            }
        }
    }
}"#;
    for (profile, scale) in [("desktop", 1.), ("handheld", 1.25), ("tv", 1.5)] {
        for width in [180, 220, 640] {
            let scene = source
                .replace("PROFILE", profile)
                .replace("WIDTH", &width.to_string());
            for dir in [Direction::Ltr, Direction::Rtl] {
                let mut ui = SceneBuilder::new(
                    &scene,
                    if profile == "desktop" && width == 180 {
                        [212, 470]
                    } else {
                        [672, 700]
                    },
                )
                .direction(dir)
                .mount();
                let host = required_bounds(&ui, keyed(&ui, "host"));
                assert_eq!(host.width, width as f32);
                if profile == "desktop" && width == 180 && dir == Direction::Ltr {
                    capture_local_hud(&ui, "cross-hotbar-narrow-180dp.png");
                }
                let [left, right] = [
                    ("LT", "left_action", 1u64, ["Heal", "Ward", "Roll", "Aim"]),
                    ("RT", "right_action", 5u64, ["Arc", "Bolt", "Zap", "Run"]),
                ]
                .map(|(trigger, action, first, names)| {
                    let bank = required_bounds(
                        &ui,
                        only(
                            &ui,
                            Finder::Label(trigger).and(Finder::Role(SemanticsRole::Group)),
                        ),
                    );
                    assert_hud_contains(host, bank);
                    assert!(
                        (bank.width - host.width.min(190. * scale)).abs() < 0.01,
                        "{profile} {width} {bank:?}"
                    );
                    let [north, west, east, south] = std::array::from_fn(|i| {
                        let label = format!("{}, {trigger}, {}", ["Y", "X", "B", "A"][i], names[i]);
                        let id = only(
                            &ui,
                            Finder::Label(&label).and(Finder::Role(SemanticsRole::Button)),
                        );
                        let rect = ui.tree.paint_bounds(id).unwrap();
                        assert_hud_contains(bank, rect);
                        assert_eq!(
                            ui.tree.hit_test(
                                ui.root(),
                                [rect.x + rect.width / 2., rect.y + rect.height / 2.]
                            ),
                            Some(id),
                            "{label}"
                        );
                        ui.click(&Finder::Id(id), true).unwrap();
                        assert_action(&mut ui, action, Some((first + i as u64).into()));
                        rect
                    });
                    assert!(west.x < north.x && north.x < east.x && north.x == south.x);
                    assert!(north.y < west.y && west.y < south.y && west.y == east.y);
                    bank
                });
                if width == 640 {
                    assert!(left.x + left.width <= right.x);
                } else {
                    assert!(left.y + left.height <= right.y);
                }
            }
        }
    }
}

#[test]
fn hud_markers_project_four_edges_at_device_scale_and_follow_live_locale() {
    let source = r#"@fret(1)
import { WorldMarkerPool, NameplatePool } from "@fret_ui/hud_recipes"
export component Scene() {
    stack(w: $view.w, h: $view.h, bg: #132534) {
        WorldMarkerPool(markers: [
            {id: 1u64, x: 320, y: 20, label: "North", offscreen: true},
            {id: 2u64, x: 320, y: 380, label: "South", offscreen: true},
            {id: 3u64, x: 620, y: 200, label: "East", offscreen: true},
            {id: 4u64, x: 20, y: 200, label: "West", offscreen: true},
            {id: 5u64, x: 208, y: 128, label: "Ridge", distance: "120 m"},
            {id: 6u64, x: 415, y: 300, label: "Camp", distance: "40 m"},
        ])
        NameplatePool(plates: [{id: 1u64, x: 422, y: 88, name: "Scout"}])
    }
}"#;
    for scale in [1.0, 1.5] {
        let mut ui =
            SceneBuilder::new(source, [(640. * scale) as u32, (400. * scale) as u32]).mount();
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(
                ViewportMetrics::new([640. * scale, 400. * scale]),
                96.,
                1.,
            )
            .with_hud_scale(scale),
        );
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.store.evaluation_faults(), Default::default());
        let pool = required_bounds(&ui, keyed(&ui, "hud-world-markers"));
        assert_eq!([pool.width, pool.height], [640. * scale, 400. * scale]);
        for (index, (x, y, dx, dy)) in [
            (320., 20., 0., -1.),
            (320., 380., 0., 1.),
            (620., 200., 1., 0.),
            (20., 200., -1., 0.),
            (208., 128., 1., 0.),
            (415., 300., 1., 0.),
        ]
        .into_iter()
        .enumerate()
        {
            let pin = keyed(&ui, &format!("hud-marker-{index}"));
            let rect = ui.tree.paint_bounds(pin).unwrap();
            assert!(
                (rect.x + rect.width * 0.5 - x * scale).abs() < 0.001
                    && (rect.y + rect.height * 0.5 - y * scale).abs() < 0.001,
                "pin {index} scale {scale} {rect:?}"
            );
            let [glyph, label] = ui.tree.children(pin) else {
                panic!("missing marker parts")
            };
            let angle = ui.tree.transform(*glyph).unwrap_or_default().rotation;
            assert!(
                (angle.cos() - dx).abs() < 0.001 && (angle.sin() - dy).abs() < 0.001,
                "pin {index} {angle}"
            );
            let label = ui.tree.paint_bounds(*label).unwrap();
            assert!(
                label.width > 0.
                    && label.height > 0.
                    && label.x >= 0.
                    && label.y >= 0.
                    && label.x + label.width <= 640. * scale
                    && label.y + label.height <= 400. * scale,
                "{index}: {label:?}"
            );
            assert_eq!(label.y < rect.y, y > 200.);
        }
        capture_fixture(&mut ui, &format!("world-markers-four-edges-{scale}x.png"));
        let label = ui.tree.parent(required_text(&ui, "Ridge")).unwrap();
        let plate = ui.tree.parent(required_text(&ui, "Scout")).unwrap();
        for dir in [Direction::Ltr, Direction::Rtl] {
            craft_harness::set_fixture_locale(&mut ui.store, dir);
            ui.pump(Duration::ZERO).unwrap();
            for node in [plate, label] {
                assert_eq!(ui.tree.resolved_layout_direction(node), dir);
            }
        }
    }
}

#[test]
fn hud_controller_projects_one_center_and_restores_scoped_marker_parts() {
    use fret_game::{
        mount::GameHudMount,
        spatial::{OffscreenIndicator, WorldMarkerPlacement, WorldMarkerProjection},
    };
    let source = r#"@fret(1)
import { HudSafeFrame } from "@fret_ui/game"
import { WorldMarkerPool } from "@fret_ui/hud_recipes"
export component Scene() {
    HudSafeFrame(w: 640dp, h: 400dp, high_contrast: true) {
        fill content {
            WorldMarkerPool(markers: [{id: 1u64, x: 280, y: 140, label: "Outpost", distance: "80 m"}])
        }
    }
}"#;
    let mut ui = craft_harness::mount_tracked(
        package_fixtures::fixture(source),
        "Scene",
        (640., 400.),
        package_fixtures::standard_tags(),
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let pool = keyed(&ui, "hud-world-markers");
    let pin = keyed(&ui, "hud-marker-0");
    let [glyph, label]: [_; 2] = ui.tree.children(pin).try_into().unwrap();
    let original = ui.tree.paint_bounds(pin).unwrap();
    let original_style = ui.tree.style(pin).unwrap();
    let mut mount = ui
        .with_mount(|tree, store, _, mounted| GameHudMount::attach(tree, store, mounted, pool))
        .unwrap()
        .unwrap();
    let sample = WorldMarkerProjection::new(
        1,
        WorldMarkerPlacement::Offscreen(OffscreenIndicator::new(
            [18., 128.],
            std::f32::consts::PI,
            false,
        )),
        true,
    );
    assert!(mount.project_world_markers(&mut ui.tree, &[Some(sample)]));
    ui.pump(Duration::ZERO).unwrap();
    let rect = ui.tree.paint_bounds(pin).unwrap();
    let viewport = ui.tree.paint_bounds(pool).unwrap();
    assert!(
        (rect.x + rect.width * 0.5 - viewport.x - 18.).abs() < 0.001
            && (rect.y + rect.height * 0.5 - viewport.y - 128.).abs() < 0.001,
        "{rect:?} {viewport:?}"
    );
    assert_eq!(ui.tree.style(pin).unwrap().opacity, 1.);
    assert_eq!(ui.tree.text_content(glyph).unwrap().as_str(), "→");
    let style = ui.tree.style(pin).unwrap();
    assert_eq!(
        style.decoration.unwrap().border_style,
        fret_render::BorderStyle::Dashed
    );
    assert_eq!(
        style.border_color,
        fret_render::Color::from_hex("#FFFF90").unwrap()
    );
    assert!(ui.tree.style(glyph).unwrap().drop_shadow.is_none());
    let caption = ui.tree.paint_bounds(label).unwrap();
    assert!(
        caption.x >= viewport.x && caption.x + caption.width <= viewport.x + viewport.width,
        "{caption:?} {viewport:?} {:?}",
        ui.tree.local_bounds(label)
    );
    assert!(
        ui.tree
            .paint_bounds(required_text(&ui, "Outpost"))
            .unwrap()
            .x
            < ui.tree.paint_bounds(required_text(&ui, "80 m")).unwrap().x
    );
    assert!(mount.project_world_markers(&mut ui.tree, &[]));
    ui.with_mount(|tree, store, _, mounted| {
        mount.sync(
            tree,
            store,
            mounted,
            &fret_data::patch::MountDelta::default().with(|options| options.props_changed = vec![pin]),
        )
    })
    .unwrap()
    .unwrap();
    mount.detach(&mut ui.tree);
    assert_eq!(ui.tree.paint_bounds(pin).unwrap(), original);
    let released = ui.tree.style(pin).unwrap();
    assert_eq!(released.border_color, original_style.border_color);
    assert_eq!(
        released.decoration.unwrap_or_default().border_style,
        original_style.decoration.unwrap_or_default().border_style
    );
    assert!(ui.tree.style(glyph).unwrap().drop_shadow.is_none());
    assert_eq!(ui.tree.text_content(glyph).unwrap().as_str(), "◆");
    assert!(ui.tree.eligibility(pin).is_a11y_projected());
}

#[test]
fn hud_dense_tv_wheels_keep_every_chip_separate_at_double_scale() {
    for count in [16, 24] {
        let items = (0..count)
            .map(|i| format!(r#"{{ id: "{i}", label: "A{i}" }}"#))
            .collect::<Vec<_>>()
            .join(",");
        let source = format!(
            r#"@fret(1)
import {{ tv }} from "@fret_ui/game/themes"
import {{ RadialWheel }} from "@fret_ui/hud_recipes"
export component Scene() {{
    stack(w: $view.w, h: $view.h, bg: #132534) @theme(apply: [tv]) {{
        RadialWheel(items: [{items}], start_angle: 17, anchor: .center)
    }}
}}"#
        );
        let mut ui = SceneBuilder::new(&source, [800, 800])
            .font_scale(2.)
            .mount();
        let wheel = required_bounds(&ui, only(&ui, Finder::Role(SemanticsRole::Menu)));
        let mut rects = Vec::new();
        for node in Finder::Role(SemanticsRole::MenuItem).find(&ui.snapshot()) {
            let rect = required_bounds(&ui, node);
            assert!(
                rects.iter().all(|&other| !rects_overlap(rect, other, 0.0)),
                "{rect:?} {rects:?}"
            );
            assert!(
                rect.x >= wheel.x
                    && rect.y >= wheel.y
                    && rect.x + rect.width <= wheel.x + wheel.width
                    && rect.y + rect.height <= wheel.y + wheel.height
            );
            let chip = required_bounds(&ui, ui.tree.find_by_key(node, "radial-chip").unwrap());
            assert!(chip.y >= rect.y && chip.y + chip.height <= rect.y + rect.height);
            rects.push(rect);
        }
        assert_eq!(rects.len(), count);
        capture_fixture(&mut ui, &format!("radial-wheel-tv-{count}-2x.png"));
    }
}

#[test]
fn hud_touch_prompts_and_subprecision_deltas_match_accessible_readouts() {
    let source = r#"@fret(1)
import { PromptLegend, StatDiffCard } from "@fret_ui/game"
import { CrossHotbar } from "@fret_ui/hud_recipes"
export component Scene() {
    col(size: .fill) {
        PromptLegend(device: .Touch, prompts: [{id: 1u64, action_label: "Map", keyboard: "M", gamepad: "Y"}])
        CrossHotbar(device: .Touch, left: {north: {id: 1u64, label: "Jump"}})
        StatDiffCard(stats: [
            {id: 1u64, label: "Speed", equipped: 1.0, candidate: 1.04},
            {id: 2u64, label: "Cost", equipped: 1.0, candidate: 0.96, lower_is_better: true}
        ])
    }
}"#;
    let ui = SceneBuilder::new(source, [720, 700]).mount();
    required_text(&ui, "Tap");
    only(&ui, Finder::Label("↑, Left, Jump"));
    let cells = Finder::Label("Unchanged, 0.0").find(&ui.snapshot());
    assert_eq!(cells.len(), 2);
    for cell in cells {
        assert_eq!(ui.tree.text_content(cell).unwrap().as_str(), "0.0");
    }
}

#[test]
fn hud_high_contrast_hold_confirmation_is_visible_for_half_a_second_then_parks() {
    let source = r#"@fret(1)
import { HoldAction } from "@fret_ui/hud_recipes"
import { hud_high_contrast } from "@fret_ui/game"
action confirmed()
export component Scene() {
    HoldAction(label: "Extract", hold_ms: 200) @theme(apply: hud_high_contrast) {
        on press => emit confirmed()
    }
}"#;
    for reduced in [false, true] {
        let mut ui = SceneBuilder::new(source, [360, 180])
            .high_contrast(true)
            .reduced_motion(reduced)
            .mount();
        let trigger = only(&ui, Finder::Role(SemanticsRole::Button));
        let caption = find_plain_text(&ui.tree, "Confirmed").unwrap();
        let row = ui.tree.parent(caption).unwrap();
        assert_eq!(ui.tree.style(row).unwrap().opacity, 0.);
        assert!(ui.tree.set_focus_in(ui.root(), trigger));
        let confirm = InputEvent::Confirm {
            device: fret_core::ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        };
        ui.dispatch(confirm.clone());
        for _ in 0..8 {
            ui.pump(Duration::from_millis(32)).unwrap();
        }
        assert_eq!(ui.tree.state_attr(trigger, "data-state"), Some("ready"));
        ui.dispatch(confirm);
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, "confirmed", None);
        for step in 0..=20 {
            if step > 0 {
                ui.pump(Duration::from_millis(25)).unwrap();
            }
            let visible = step < 20;
            assert_eq!(
                ui.tree.style(row).unwrap().opacity,
                if visible { 1. } else { 0. },
                "step {step}, reduced={reduced}"
            );
            if visible {
                assert!(ui.tree.is_painted(caption));
            }
        }
        assert_eq!(
            ui.pump(Duration::ZERO).unwrap().wake(),
            fret_core::WakeDemand::Parked
        );
    }
}

#[test]
fn hud_uncontrolled_confirmation_keeps_the_original_action_name() {
    let source = r#"@fret(1)
import { HoldAction } from "@fret_ui/hud_recipes"
extern readonly title: String
action confirmed()
export component Scene() {
    HoldAction(label: title, hold_ms: 200) { on press => emit confirmed() }
}"#;
    let mut store = DataStore::new();
    let title = store.path("title");
    assert!(store.set(title, "Extract".into()));
    let mut ui = SceneBuilder::new(source, [360, 180]).store(store).mount();
    let trigger = only(&ui, Finder::Role(SemanticsRole::Button));
    assert!(ui.tree.set_focus_in(ui.root(), trigger));
    let confirm = InputEvent::Confirm {
        device: fret_core::ActiveInputDevice::Gamepad,
        seat: SeatId::PRIMARY,
    };
    ui.dispatch(confirm.clone());
    for _ in 0..8 {
        ui.pump(Duration::from_millis(32)).unwrap();
    }
    assert_eq!(ui.tree.state_attr(trigger, "data-state"), Some("ready"));
    let prompt = required_text(&ui, "Confirm again");
    assert_eq!(ui.tree.style(prompt).unwrap().opacity, 1.0);
    assert!(ui.take_output().actions().is_empty());
    ui.dispatch(confirm);
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "confirmed", None);
    assert!(ui.store.set(title, "Delete".into()));
    ui.pump(Duration::ZERO).unwrap();
    only(&ui, Finder::Label("Extract. Confirmed"));
    assert!(
        Finder::Label("Delete. Confirmed")
            .find(&ui.snapshot())
            .is_empty()
    );
}

#[test]
fn hud_scoreboard_stacks_metrics_at_320dp_and_double_text_scale() {
    let source = r#"@fret(1)
import { Scoreboard } from "@fret_ui/game"
export component Scene() {
    Scoreboard(teams: [{id: 1u64, label: "Azure", faction: .Friendly, affiliation: "01", players: [
        {id: 1u64, rank: 1, callsign: "Kestrel", kills: 12, deaths: 2, assists: 5, ping_ms: 42},
        {id: 2u64, rank: 2, callsign: "Lumen", kills: 9, deaths: 3, assists: 4, ping_ms: 38}
    ]}])
}"#;
    let mut ui = SceneBuilder::new(source, [320, 550]).font_scale(2.).mount();
    for labels in [
        ["Rank", "Callsign", "K / D / A", "Ping (ms)"],
        ["1", "Kestrel", "12 / 2 / 5", "42"],
    ] {
        let [rank, name, kda, ping] =
            labels.map(|text| required_bounds(&ui, required_text(&ui, text)));
        assert!(
            name.width >= 150. && name.x >= rank.x + rank.width && name.x + name.width <= 320.,
            "{rank:?} {name:?}"
        );
        assert!(
            kda.y >= name.y + name.height
                && kda.y == ping.y
                && ping.x >= kda.x + kda.width
                && ping.x + ping.width <= 320.,
            "{name:?} {kda:?} {ping:?}"
        );
    }
    capture_fixture(&mut ui, "scoreboard-320dp-2x.png");
}

#[test]
fn hotbar_slots_keep_zero_height_variance_across_activation_states_and_scales() {
    let source = r#"@fret(1)
import { Hotbar } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp) {
        Hotbar(
            allow_cooldown_queue: true,
            resource_shortage_badge: "Mana",
            resource_shortage_label: "Mana",
            slots: [
                {id: 1u64, label: "Idle"},
                {id: 2u64, label: "Cooling", cooldown: 0.4},
                {id: 3u64, label: "Queued", cooldown: 0.4},
                {id: 4u64, label: "Shortage", insufficient_resource: true},
                {id: 5u64, label: "Disabled", disabled: true},
                {id: 6u64, label: "Charged"}
            ],
            slot_states: [ {id: 1u64}, {id: 2u64}, {id: 3u64, queued: true}, {id: 4u64}, {id: 5u64}, {id: 6u64, charges: 1, max_charges: 2, recharge: 0.4}
            ]
        )
    }
}"#;

    for text_scale in [1.0, 2.0] {
        let ui = SceneBuilder::new(source, [900, 260])
            .font_scale(text_scale)
            .mount();
        let labels = [
            "Idle",
            "Cooling, Queue ready",
            "Queued, Queued",
            "Shortage, Mana",
            "Disabled, Disabled",
            "Charged",
        ];
        let heights = labels.map(|label| {
            required_bounds(
                &ui,
                only(
                    &ui,
                    Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
                ),
            )
            .height
        });
        assert!(
            heights.iter().all(|height| *height == heights[0]),
            "{text_scale}x {heights:?}"
        );
        assert_eq!(
            heights.iter().copied().fold(f32::INFINITY, f32::min),
            heights[0]
        );
        assert_eq!(
            heights.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            heights[0]
        );
        required_text(&ui, "1/2");
        required_text(&ui, "Mana");
    }
}

#[test]
fn hud_cast_and_telemetry_updates_preserve_hotbar_and_party_tracks() {
    let source = r#"@fret(1)
import { FullscreenHud } from "@fret_ui/stories/game/tactical_hud.fret"
import { CastStatus } from "@fret_ui/game"
extern readonly debug_on: Bool
extern readonly phase_id: Int
export component Scene() {
    FullscreenHud(viewport: .Handheld, show_perf: debug_on,
        cast: match phase_id {
            0 => null,
            1 => CastStatus::Casting,
            2 => CastStatus::Completed,
            3 => CastStatus::Interrupted,
            _ => CastStatus::Failed,
        })
}"#;
    let module = craft_harness::compile_scene(source, "tactical HUD");
    for scale in [1., 1.25, 1.5, 2.] {
        let mut store = DataStore::new();
        let debug = store.path("debug_on");
        let phase = store.path("phase_id");
        assert!(store.set(debug, false.into()));
        assert!(store.set(phase, UiValue::I64(0)));
        let mut ui = SceneBuilder::from_compiled(module.clone(), [960, 540])
            .font_scale(scale)
            .store(store)
            .mount();
        let hotbar = only(&ui, Finder::Label("Hotbar"));
        let idle = required_bounds(&ui, hotbar);
        let party = keyed(&ui, "party");
        let mut tracks = Vec::new();
        for &member in ui.tree.children(party) {
            let &[bar] = ui.tree.children(member) else {
                panic!("compact party row")
            };
            let &[_, track] = ui.tree.children(bar) else {
                panic!("vital readout and track")
            };
            let rect = required_bounds(&ui, track);
            assert_hud_contains(required_bounds(&ui, party), rect);
            tracks.push((rect.x, rect.x + rect.width));
        }
        assert_eq!(tracks.len(), 4);
        assert!(tracks.iter().all(|t| *t == tracks[0]), "{tracks:?}");
        let mut casting = None;
        for (index, text) in ["", "1.4 s", "Completed", "Interrupted", "Failed"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(ui.store.set(phase, UiValue::I64(index as i64)), index > 0);
            ui.pump_until_settled().unwrap();
            if index == 0 {
                assert!(ui.tree.find_by_key(ui.root(), "cast").is_none());
            } else {
                required_text(&ui, text);
                let rect = required_bounds(&ui, keyed(&ui, "cast"));
                assert_eq!(rect, *casting.get_or_insert(rect));
                assert!(!rects_overlap(rect, idle, 0.));
            }
            let combat = |ui: &FretTester| {
                [
                    "party",
                    "toasts",
                    "auras",
                    "game-objective",
                    "relay-pin",
                    "vitals",
                    "abilities",
                    "prompts",
                ]
                .map(|key| required_bounds(ui, keyed(ui, key)))
            };
            let before = combat(&ui);
            for enabled in [true, false] {
                assert!(ui.store.set(debug, enabled.into()));
                ui.pump_until_settled().unwrap();
                assert_eq!(required_bounds(&ui, hotbar), idle);
                assert_eq!(before, combat(&ui));
                let telemetry = ui.tree.find_by_key(ui.root(), "telemetry");
                assert_eq!(telemetry.is_some(), enabled);
                if let Some(id) = telemetry {
                    let rect = required_bounds(&ui, id);
                    assert!(
                        before
                            .iter()
                            .all(|&region| !rects_overlap(region, rect, 0.)),
                        "{rect:?} {before:?}"
                    );
                }
            }
            assert_eq!(ui.store.evaluation_faults(), Default::default());
        }
    }
}

#[test]
fn hud_localized_names_and_four_stat_columns_follow_live_locale() {
    let source = r#"@fret(1)
import "@fret_ui/game" as game
import "@fret_ui/hud_recipes" as hud
export component Scene() {
    col(size: .fill) {
        game::PromptLegend(device: .Touch, prompts: [{id: 1u64, action_label: "Map", keyboard: "M"}])
        game::PromptLegend(device: .Generic, prompts: [{id: 2u64, action_label: "Aim", keyboard: "Q", gamepad: "LT"}])
        game::InventorySlotCard(label: "Orb", cooldown: 0.3, cooldown_label: "", w: 170dp)
        game::WorldMarkerPin(label: "Ridge", offscreen: true, occluded: true)
        game::CastBar(compact: true, remaining_seconds: 1.4, seconds_unit: "Sek.")
        game::StatDiffCard(stats: [{id: 1u64, label: "Speed", equipped: 1.0, candidate: 2.0}])
        hud::ResourceBar(current: 0.2)
        hud::ResourceBar(kind: .Mana, current: 0.3)
        hud::ResourceBar(kind: .Shield, current: 0.4)
        hud::ResourceBar(kind: .Stamina, current: 0.5)
        hud::ResourceBar(kind: .Mana, label: "Aether", current: 0.6)
        hud::CrossHotbar(device: .Generic, left: {north: {id: 1u64, label: "Jump"}})
        hud::TypewriterDialog(line: "Hi")
    }
}"#;
    let mut ui = SceneBuilder::new(source, [800, 1500]).mount();
    for (locale, words, labels) in [
        (
            "de",
            [
                "Tippen",
                "Links",
                "Norden",
                "Attribut",
                "Gesundheit",
                "Mana",
                "Schild",
                "Ausdauer",
                "Aether",
                "Abklingzeit",
            ],
            [
                "Tippen Map",
                "Links Aim",
                "Norden, Links, Jump",
                "Dialog",
                "Außerhalb des Bildschirms, Ridge",
            ],
        ),
        (
            "en",
            [
                "Tap", "Left", "North", "Stat", "Health", "Mana", "Shield", "Stamina", "Aether",
                "Cooldown",
            ],
            [
                "Tap Map",
                "Left Aim",
                "North, Left, Jump",
                "Dialogue",
                "Offscreen, Ridge",
            ],
        ),
    ] {
        ui.store.set_system_locale(Some(locale), Direction::Ltr);
        ui.pump(Duration::from_millis(200)).unwrap();
        let snapshot = ui.snapshot();
        for word in words {
            assert!(find_plain_text(&ui.tree, word).is_some(), "missing {word}");
        }
        for label in labels {
            only(&ui, Finder::Label(label));
        }
        for name in &words[4..] {
            only(
                &ui,
                Finder::Label(name).and(Finder::Role(SemanticsRole::ProgressIndicator)),
            );
        }
        assert_eq!(
            Finder::Role(SemanticsRole::ColumnHeader)
                .find(&snapshot)
                .len(),
            4
        );
        assert_eq!(Finder::Role(SemanticsRole::Cell).find(&snapshot).len(), 4);
        only(
            &ui,
            Finder::Label(words[3]).and(Finder::Role(SemanticsRole::ColumnHeader)),
        );
    }
    ui.store.set_system_locale(Some("ar"), Direction::Rtl);
    ui.pump(Duration::ZERO).unwrap();
    let time = required_text(&ui, "1.4 Sek.");
    assert_eq!(ui.tree.resolved_layout_direction(time), Direction::Ltr);
}

#[test]
fn hud_nameplate_clamps_to_local_pool_at_both_edges() {
    let source = r#"@fret(1)
import { NameplatePool } from "@fret_ui/hud_recipes"
import { tv } from "@fret_ui/game/themes"
extern readonly width: Number
export component Scene() {
    col(size: .fill, pad: 12dp) {
        NameplatePool(key: "pool", w: width * 1dp, h: 400dp, plates: [
            {id: 1u64, x: width / 2.0, y: 10, name: "Scout"},
            {id: 2u64, x: width, y: 200, name: "Guard"},
        ]) THEME
    }
}"#;
    for (theme, ideal) in [("", 176.), ("@theme(apply: tv)", 264.)] {
        let mut store = DataStore::new();
        let width = store.path("width");
        let _ = store.set(width, 320.0.into());
        let mut ui = SceneBuilder::new(&source.replace("THEME", theme), [560, 450])
            .direction(Direction::Rtl)
            .store(store)
            .mount();
        for w in [96., 128., 160., 176., 320.] {
            let _ = ui.store.set(width, w.into());
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            let pool = ui.tree.paint_bounds(keyed(&ui, "pool")).unwrap();
            for (name, center) in [
                ("Scout", pool.width / 2.),
                ("Guard", pool.width - pool.width.min(ideal) / 2.),
            ] {
                let id = only(
                    &ui,
                    Finder::Label(name).and(Finder::Role(SemanticsRole::ListItem)),
                );
                let rect = ui.tree.paint_bounds(id).unwrap();
                assert_hud_contains(pool, rect);
                assert!(
                    (rect.width - pool.width.min(ideal)).abs() < 0.5
                        && (rect.x + rect.width / 2. - pool.x - center).abs() < 0.5,
                    "{pool:?} {rect:?}"
                );
            }
        }
    }
}

#[test]
fn hud_narrow_cross_hotbar_reserves_status_charges_and_cooldown() {
    for width in [180, 220] {
        let source = r#"@fret(1)
import { CrossHotbar } from "@fret_ui/hud_recipes"
export component Scene() {
    col(size: .fill, bg: #132534) {
        CrossHotbar(w: WIDTHdp, left: {north: {id: 1u64, label: "Heal", cooldown: 0.25}},
            left_states: {north: {charges: 1, max_charges: 3, recharge: 0.4, queued: true}})
    }
}"#
        .replace("WIDTH", &width.to_string());
        let ui = SceneBuilder::new(&source, [width, 1500])
            .font_scale(2.)
            .mount();
        let button = only(&ui, Finder::Label("Y, LT, Heal, Queued"));
        let rect = required_bounds(&ui, button);
        assert!(rect.height > 100., "{rect:?}");
        let mut bottom = rect.y;
        for key in ["slot-glyph", "slot-label", "slot-status"] {
            let line = required_bounds(&ui, ui.tree.find_by_key(button, key).unwrap());
            assert_hud_contains(rect, line);
            assert!(line.y >= bottom - 0.5);
            bottom = line.y + line.height;
        }
        let charges = required_bounds(&ui, required_text(&ui, "1/3"));
        assert_hud_contains(rect, charges);
        assert!(charges.y >= bottom - 0.5);
        save_hud_capture(
            CpuGoldenRenderer::default().capture(&ui).unwrap().image(),
            &format!("cross-{width}-2x.png"),
        );
    }
}

#[test]
fn hud_transfer_announces_once_per_keyboard_transition() {
    use fret_game::slot_transfer::SlotTransferCopy;
    let source = r#"@fret(1)
import { InventoryTransfer } from "@fret_ui/hud_recipes"
extern readonly reject: Bool
export component Scene() {
    col(size: .fill) {
        InventoryTransfer(key: "bag", drop_rejected: reject, slots: [{id: 1u64, label: "A"}, {id: 2u64, label: "B"}])
    }
}"#;
    let mut store = DataStore::new();
    let reject = store.path("reject");
    let _ = store.set(reject, false.into());
    let mut ui = SceneBuilder::new(source, [460, 300]).store(store).mount();
    let root = keyed(&ui, "bag");
    let mut cursor = ui.tree.subscribe_a11y_announcements(ui.root());
    let from = only(
        &ui,
        Finder::Label("A").and(Finder::Role(SemanticsRole::GridCell)),
    );
    for (locale, held, picked, rejected, cancelled, dropped) in [
        (
            "de",
            "Aufgenommen",
            "Gegenstand aufgenommen",
            "Ablegen abgelehnt",
            "Transfer abgebrochen",
            "Gegenstand abgelegt",
        ),
        (
            "fr",
            "Pris",
            "Objet pris",
            "Dépôt refusé",
            "Transfert annulé",
            "Objet déposé",
        ),
    ] {
        ui.store.set_system_locale(Some(locale), Direction::Ltr);
        for end in [cancelled, rejected, dropped] {
            let _ = ui.store.set(reject, false.into());
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.tree.set_focus_in(ui.root(), from));
            key_down(&mut ui, KeyCode::Space);
            let desc = ui.tree.semantic_node(from).unwrap().description.unwrap();
            assert_eq!(
                SlotTransferCopy::from_recipe(&ui.tree, root)
                    .unwrap()
                    .description(&desc),
                held
            );
            if end == cancelled {
                key_down(&mut ui, KeyCode::Escape);
            } else {
                key_down(&mut ui, KeyCode::Arrow(NavDirection::Right));
                let _ = ui.store.set(reject, (end == rejected).into());
                ui.pump(Duration::ZERO).unwrap();
                key_down(&mut ui, KeyCode::Enter);
            }
            let mut messages = cursor.pull(&ui.tree);
            SlotTransferCopy::from_recipe(&ui.tree, root)
                .unwrap()
                .localize(&mut messages);
            assert_eq!(
                messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
                [picked, end]
            );
            assert!(!cursor.has_pending(&ui.tree));
        }
    }
}

#[test]
fn hud_fill_projection_tracks_authored_edges_through_zero_and_tiny_fractions() {
    use fret_game::resource_bar::VitalBarFills;
    let source = r#"@fret(1)
import { VitalBar } from "@fret_ui/game"
extern readonly amount: Number
extern readonly trail: Number
export component Scene() {
    col(size: .fill) {
        VitalBar(kind: .Mana, current: amount, ghost: trail, w: 260dp)
        VitalBar(kind: .Mana, current: 1.0, ghost: 1.0, w: 260dp)
    }
}"#;
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut store = DataStore::new();
        let amount = store.path("amount");
        let trail = store.path("trail");
        let _ = store.set(amount, 1.0.into());
        let _ = store.set(trail, 1.0.into());
        let mut ui = SceneBuilder::new(source, [300, 200])
            .direction(direction)
            .store(store)
            .mount();
        let bars = Finder::Role(SemanticsRole::ProgressIndicator).find(&ui.snapshot());
        let layers = |id| {
            ui.tree
                .children(ui.tree.children(ui.tree.children(id)[1])[0])
        };
        let current = layers(bars[0])[1];
        let projected = layers(bars[1])[1];
        let mount = VitalBarFills::bind(&ui.tree, bars[1], projected, layers(bars[1])[0]).unwrap();
        for (value, ghost) in [
            (0., 0.5),
            (0.005, 0.5),
            (0.01, 0.5),
            (0.02, 0.5),
            (0.25, 0.5),
            (0.45, 0.5),
            (0.45, 0.45),
            (1., 1.),
        ] {
            let _ = ui.store.set(amount, value.into());
            let _ = ui.store.set(trail, ghost.into());
            ui.pump(Duration::ZERO).unwrap();
            assert!(mount.project(&mut ui.tree, value as f32, ghost as f32));
            ui.pump(Duration::ZERO).unwrap();
            let mut widths = vec![];
            for node in [current, projected] {
                let edge = ui.tree.children(node)[0];
                let w = ui.tree.paint_bounds(node).unwrap().width;
                let tick = ui.tree.paint_bounds(edge).unwrap().width;
                assert!(tick <= w * 0.5 + 0.01);
                if value > 0. && value < 0.03 {
                    assert!(w > 1. && tick < 0.01);
                }
                if value >= 0.25 && ghost > value {
                    assert!((tick - 3.).abs() < 0.01, "{tick}");
                }
                if ghost == value {
                    assert!(tick < 0.01);
                }
                widths.push([w, tick]);
            }
            for i in 0..2 {
                assert!((widths[0][i] - widths[1][i]).abs() < 0.01, "{widths:?}");
            }
        }
    }
}

#[test]
fn hud_slot_helpers_keep_legacy_reasons_language_neutral() {
    let source = r#"@fret(1)
import { slot_activation, slot_activation_with_labels } from "@fret_ui/game"
export component Scene() {
    let disabled = slot_activation(true, false, 0.0, false, "")
    let low = slot_activation(false, true, 0.0, false, "")
    let queue = slot_activation(false, false, 0.8, true, "")
    let cooling = slot_activation_with_labels(false, false, 0.8, false, false, "", "", "", "", "", "", "")
    let custom = slot_activation(false, false, 0.8, false, "Warten")
    col(size: .fill) {
        text(disabled.label)
        text(low.badge)
        text(queue.label)
        text(cooling.label)
        text(custom.badge)
    }
}"#;
    let ui = SceneBuilder::new(source, [200, 200]).mount();
    for text in ["⊘", "!", "↪", "…", "Warten"] {
        required_text(&ui, text);
    }
}

#[test]
fn hud_resource_bar_bind_with_damage_projects_damage_span_struct_end_to_end() {
    use fret_game::{
        mount::ResourceBarPaths,
        resource_bar::{ResourceBar, TrailDecay},
    };

    let source = r#"@fret(1)
import { DamageSpan, ResourceBar } from "@fret_ui/hud_recipes"
extern readonly current: Number = "health.current"
extern readonly ghost: Number = "health.ghost_trail"
extern readonly preview: Number = "health.preview"
extern readonly shield: Number = "health.shield"
extern readonly hit_flash: Number = "health.hit_flash"
extern readonly last_damage_span: DamageSpan? = "health.last_damage_span"

export component Scene() {
    col(w: 100%, h: 100%, bg: #1C2936, pad: 12dp) {
        ResourceBar(
            label: "Health",
            readout: "60 / 100",
            current: current,
            ghost: ghost,
            preview: preview,
            shield: shield,
            hit_flash: hit_flash,
            last_damage_span: last_damage_span,
            w: 240dp,
        ) {
            fill track_overlay(hit_flash: flash, last_damage_span: span) {
                if let damage = span {
                    text(
                        f"flash={flash:.2} after={damage.after:.2} before={damage.before:.2}",
                        key: "damage-probe",
                    )
                } else {
                    text(f"flash={flash:.2} settled", key: "damage-probe")
                }
            }
        }
    }
}"#;
    let mut store = DataStore::new();
    let paths = ResourceBarPaths::bind_with_damage(&mut store, "health").unwrap();
    let mut bar = ResourceBar::new(
        1.0,
        0.25,
        TrailDecay::Linear {
            units_per_second: 2.0,
        },
    );
    bar.set_hit_flash_duration(0.2);
    paths.publish(&mut store, bar.project());

    let mut ui = SceneBuilder::new(source, [280, 120]).store(store).mount();
    assert_eq!(
        ui.tree
            .text_content(keyed(&ui, "damage-probe"))
            .unwrap()
            .as_str(),
        "flash=0.00 settled"
    );

    bar.set_current(0.6);
    assert!(paths.publish(&mut ui.store, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree
            .text_content(keyed(&ui, "damage-probe"))
            .unwrap()
            .as_str(),
        "flash=1.00 after=0.60 before=1.00"
    );

    bar.tick(0.1);
    bar.set_current(0.3);
    assert!(paths.publish(&mut ui.store, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree
            .text_content(keyed(&ui, "damage-probe"))
            .unwrap()
            .as_str(),
        "flash=1.00 after=0.30 before=1.00"
    );

    bar.tick(1.0);
    assert_eq!(bar.wake_demand(), fret_core::WakeDemand::Parked);
    assert!(paths.publish(&mut ui.store, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree
            .text_content(keyed(&ui, "damage-probe"))
            .unwrap()
            .as_str(),
        "flash=0.00 settled"
    );
}

#[test]
fn hud_progress_keeps_subpixel_ink_at_the_logical_start() {
    const SOURCE: &str = r##"@fret(1)
import { HudProgress } from "@fret_ui/game"
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 4dp, gap: 4dp) {
        HudProgress(label: "Empty", progress: 0.0, ink: #FF00FF)
        HudProgress(label: "Started", progress: 0.0001, ink: #FF00FF)
    }
}"##;
    let module = craft_harness::compile_scene(SOURCE, "subpixel progress");
    for direction in [Direction::Ltr, Direction::Rtl] {
        let ui = SceneBuilder::from_compiled(Arc::clone(&module), [108, 20])
            .direction(direction)
            .mount();
        let image = CpuGoldenRenderer::default()
            .capture(&ui)
            .unwrap()
            .into_image();
        let ink = Some([255, 0, 255, 255]);
        let start = if direction == Direction::Ltr { 4 } else { 103 };
        for x in 4..104 {
            assert_ne!(image.pixel(x, 6), ink);
            assert_eq!(image.pixel(x, 14) == ink, x == start, "{direction:?} {x}");
        }
    }
}

#[test]
fn hud_chrome_and_readouts_contrast_over_snow_and_interiors() {
    use craft_harness::color_contrast;
    use fret_render::Color;
    let assert_color = |actual: Color, hex: &str| {
        let expected = Color::from_hex(hex).unwrap();
        for (a, b) in actual.to_array().into_iter().zip(expected.to_array()) {
            assert!((a - b).abs() < 1e-6, "{actual:?} expected {hex}");
        }
    };
    const SOURCE: &str = r##"@fret(1)
import { GameTokens, VitalBar, hud_high_contrast, hud_parchment_rpg } from "@fret_ui/game"
export component Scene() {
    col(w: 100vw, h: 100vh, bg: BACKDROP, pad: 8dp) @theme(apply: PALETTE) {
        VitalBar(key: "bar", label: "Health", current: 0.52, ghost: 0.72, shield: 0.24,
            readout: "52 / 100", w: .fill)
        row {
            frame(key: "panel", size: 8dp, bg: $GameTokens.panel)
            frame(key: "band", size: 8dp, bg: $GameTokens.band)
            frame(key: "ink", size: 8dp, bg: $GameTokens.ink)
            frame(key: "edge", size: 8dp, bg: $GameTokens.outline)
            frame(key: "hover", size: 8dp, bg: $GameTokens.hover_outline)
            frame(key: "divider", size: 8dp, bg: $GameTokens.curtain)
        }
    }
}"##;
    for (theme, minimum) in [
        ("GameTokens", 10.),
        ("hud_high_contrast", 7.),
        ("hud_parchment_rpg", 10.),
    ] {
        for backdrop in ["#FFFFFF", "#000000"] {
            let source = SOURCE
                .replace("BACKDROP", backdrop)
                .replace("PALETTE", theme);
            let ui = SceneBuilder::new(&source, [296, 100]).mount();
            let bg = |node| ui.tree.style(node).unwrap().background;
            let token = |key| bg(keyed(&ui, key));
            match theme {
                "GameTokens" => {
                    for (name, hex) in [
                        ("panel", "#0C0D10E0"),
                        ("band", "#14161BE8"),
                        ("ink", "#F4F4F5"),
                        ("edge", "#3F434D"),
                    ] {
                        assert_color(token(name), hex);
                    }
                }
                "hud_high_contrast" => {
                    assert_eq!(token("bar").a, 1.);
                    assert!(color_contrast(token("edge"), token("hover")) >= 3.);
                }
                _ => {
                    assert_color(token("ink"), "#241710");
                    assert!(token("bar").r > token("bar").b);
                }
            }
            let bar = keyed(&ui, "bar");
            let track = ui.tree.children(ui.tree.children(bar)[1])[0];
            let layers = ui.tree.children(track);
            for &layer in layers {
                for surface in [bg(track), token("divider")] {
                    assert!(
                        color_contrast(bg(layer), surface) >= 3.,
                        "{theme} {layer:?} {surface:?}"
                    );
                }
            }
            let image = CpuGoldenRenderer::default()
                .capture(&ui)
                .unwrap()
                .into_image();
            let rect = required_bounds(&ui, required_text(&ui, "Health"));
            let surface =
                pixel_luminance(image.pixel(12, (rect.y + rect.height / 2.) as u32).unwrap());
            let mut best = 0.0_f32;
            for y in rect.y.ceil() as u32..(rect.y + rect.height).floor() as u32 {
                for x in rect.x.ceil() as u32..(rect.x + rect.width).floor() as u32 {
                    best = best.max(contrast_ratio(
                        surface,
                        pixel_luminance(image.pixel(x, y).unwrap()),
                    ));
                }
            }
            assert!(best >= minimum, "{theme} {backdrop} {best}:1");
        }
    }
}

#[test]
fn hud_equipment_preserves_rarity_clearance_hover_and_stat_columns() {
    const SOURCE: &str = r#"@fret(1)
import { InventorySlotCard, StatDiffCard, GameTokens, hud_parchment_rpg, hud_high_contrast } from "@fret_ui/game"
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 8dp, gap: 12dp, bg: $GameTokens.curtain) @theme(apply: PALETTE) {
        InventorySlotCard(key: "blade", label: "Relay blade", rarity: .Epic, show_rarity: true, quantity: 2)
        StatDiffCard(key: "rig", label: "Frost-Guard Rig", stats: [
            { id: 1u64, label: "Power", equipped: 42, candidate: 51 },
            { id: 2u64, label: "Armor", equipped: 20, candidate: 17 },
        ])
    }
}"#;
    for theme in ["GameTokens", "hud_parchment_rpg", "hud_high_contrast"] {
        let module = craft_harness::compile_scene(&SOURCE.replace("PALETTE", theme), theme);
        for (width, scale) in [(448, 1.), (320, 1.), (480, 2.)] {
            for dir in [Direction::Ltr, Direction::Rtl] {
                let mut ui = SceneBuilder::from_compiled(Arc::clone(&module), [width, 960])
                    .direction(dir)
                    .font_scale(scale)
                    .mount();
                let card = keyed(&ui, "blade");
                let bounds = required_bounds(&ui, card);
                assert!(
                    (bounds.width - (144. * scale).max(152.)).abs() <= 1.,
                    "{bounds:?}"
                );
                assert!(
                    (bounds.height - (80. * scale + 44.)).abs() <= 1.,
                    "{bounds:?}"
                );
                let label = required_bounds(&ui, keyed(&ui, "slot-label"));
                let badge = required_bounds(&ui, keyed(&ui, "slot-rarity"));
                let stripe = required_bounds(&ui, keyed(&ui, "rarity-strip"));
                assert!(
                    label.y + label.height + 3. <= badge.y && badge.y + badge.height < stripe.y
                );
                let count = required_bounds(&ui, required_text(&ui, "×2"));
                assert!(badge.y + badge.height <= count.y && count.y + count.height <= stripe.y);
                for rect in [label, badge, count, stripe] {
                    assert_hud_contains(bounds, rect);
                }
                let rig = required_bounds(&ui, keyed(&ui, "rig"));
                assert!(
                    (rig.width - (width - 16) as f32).abs() <= 1.,
                    "{theme} {rig:?}"
                );
                let title = required_bounds(&ui, required_text(&ui, "Frost-Guard Rig"));
                assert_hud_contains(rig, title);
                assert!(title.height <= 30. * scale, "{theme} {title:?}");
                let headers = Finder::Role(SemanticsRole::ColumnHeader).find(&ui.snapshot());
                let cells = Finder::Role(SemanticsRole::Cell).find(&ui.snapshot());
                assert_eq!((headers.len(), cells.len()), (4, 8));
                for (&cell, &header) in cells.iter().zip(headers.iter().cycle()) {
                    let a = required_bounds(&ui, cell);
                    let b = required_bounds(&ui, header);
                    assert_hud_contains(rig, a);
                    assert!(b.y >= title.y + title.height + 4.);
                    if scale == 2. {
                        assert!(b.height <= 44., "{theme} {b:?}");
                    }
                    if width == 448 {
                        assert!(a.height <= 22. && b.height <= 22., "{theme} {a:?} {b:?}");
                    }
                    assert!(
                        (a.x - b.x).abs() <= 1. && (a.width - b.width).abs() <= 1.,
                        "{theme} {a:?} {b:?}"
                    );
                }
                let rest = ui.tree.style(card).unwrap().border_color;
                ui.hover(&Finder::Id(card), true).unwrap();
                ui.pump(Duration::from_millis(120)).unwrap();
                let style = ui.tree.style(card).unwrap();
                assert_ne!(style.border_color, rest);
                assert!(
                    style
                        .decoration
                        .as_ref()
                        .is_none_or(|d| d.border_gradient.is_none())
                );
                if dir == Direction::Ltr && width == 448 {
                    save_hud_capture(
                        CpuGoldenRenderer::default().capture(&ui).unwrap().image(),
                        &format!("equipment-{theme}.png"),
                    );
                }
            }
        }
    }
}

#[test]
fn hud_compact_inventory_uses_the_available_title_lines() {
    const SOURCE: &str = r#"@fret(1)
import { InventoryGrid } from "@fret_ui/game"
export component Scene() {
    InventoryGrid(w: 152dp, slots: [
        { id: 8u64, label: "Frost-Guard Rig", rarity: .Epic },
        { id: 9u64, label: "Medkit", quantity: 3, rarity: .Rare },
    ])
}"#;
    let module = craft_harness::compile_scene(SOURCE, "compact inventory");
    for dir in [Direction::Ltr, Direction::Rtl] {
        let ui = SceneBuilder::from_compiled(Arc::clone(&module), [152, 140])
            .direction(dir)
            .mount();
        let card = |name| {
            required_bounds(
                &ui,
                only(
                    &ui,
                    Finder::Label(name).and(Finder::Role(SemanticsRole::Button)),
                ),
            )
        };
        let rig = card("Frost-Guard Rig");
        let kit = card("Medkit");
        assert_eq!(rig.y, kit.y);
        assert!((rig.x - kit.x).abs() >= rig.width + 8.);
        let title = required_bounds(&ui, required_text(&ui, "Frost-Guard Rig"));
        assert_hud_contains(rig, title);
        assert!(title.height >= 48., "{title:?}");
        assert_hud_contains(kit, required_bounds(&ui, required_text(&ui, "×3")));
        if dir == Direction::Ltr {
            save_hud_capture(
                CpuGoldenRenderer::default().capture(&ui).unwrap().image(),
                "compact-inventory.png",
            );
        }
    }
}

#[test]
fn hud_safe_frame_protects_local_seats_on_desktop_and_handheld() {
    const SOURCE: &str = r#"@fret(1)
import { HudSafeFrame, HudButton, VitalBar } from "@fret_ui/game"
export component Scene() {
    stack(w: 100vw, h: 100vh) {
        HudSafeFrame(key: "seat", viewport: .PROFILE, band: .Title, anchor: .top_end, w: WIDTH, h: 100%) {
            fill content {
                VitalBar(key: "hp", current: 0.74, readout: "740 / 1000", w: 50%, anchor: .top_start)
                HudButton(key: "back", label: "Resume", anchor: .bottom_end, margin: 8dp)
            }
        }
    }
}"#;
    for (size, profile, width, share, margin) in [
        ([1920, 1080], "Desktop", "100%", 1., 0.),
        ([1280, 720], "Handheld", "100%", 1., 0.05),
        ([1920, 1080], "Tv", "50%", 0.5, 0.05),
        ([1280, 720], "Handheld", "50%", 0.5, 0.05),
    ] {
        let source = SOURCE.replace("PROFILE", profile).replace("WIDTH", width);
        let module = craft_harness::compile_scene(&source, profile);
        for direction in [Direction::Ltr, Direction::Rtl] {
            for scale in [1., 2.] {
                let ui = SceneBuilder::from_compiled(Arc::clone(&module), size)
                    .direction(direction)
                    .font_scale(scale)
                    .mount();
                let seat = required_bounds(&ui, keyed(&ui, "seat"));
                let safe = required_bounds(&ui, keyed(&ui, "game-safe-inner"));
                assert!(
                    (seat.width - size[0] as f32 * share).abs() <= 1.,
                    "{profile} {direction:?} {seat:?}"
                );
                for delta in [
                    safe.x - seat.x - seat.width * margin,
                    safe.y - seat.y - seat.height * margin,
                    safe.width - seat.width * (1. - 2. * margin),
                    safe.height - seat.height * (1. - 2. * margin),
                ] {
                    assert!(delta.abs() <= 1., "{profile} {seat:?} {safe:?}");
                }
                for (key, caption) in [("hp", "740 / 1000"), ("back", "Resume")] {
                    let widget = required_bounds(&ui, keyed(&ui, key));
                    assert_hud_contains(safe, widget);
                    assert_hud_contains(widget, required_bounds(&ui, required_text(&ui, caption)));
                }
            }
        }
    }
}

#[test]
fn game_seat_modal_keeps_the_scrim_full_bleed_during_card_arrival() {
    let source = r##"@fret(1)
import { SeatModalHost } from "@fret_ui/hud_recipes"
extern readonly open: Bool
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 12dp, bg: #FFFFFF) {
        SeatModalHost(w: 536dp, h: 336dp, open: open, title: "Paused", reduced_transparency: true) {
            fill content { frame(size: 100%) }
            fill modal { text("Resume") }
        }
    }
}"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = SceneBuilder::new(source, [560, 360])
        .store(store)
        .reduced_motion(false)
        .mount();
    assert!(ui.store.set(open, true.into()));
    let mut widths = Vec::new();
    for ms in [0, 50, 300] {
        ui.pump(Duration::from_millis(ms)).unwrap();
        let modal = package_fixtures::part(&ui, "modal");
        let card = package_fixtures::part(&ui, "dialog");
        let image = CpuGoldenRenderer::default()
            .capture(&ui)
            .unwrap()
            .into_image();
        save_fixture_capture(&image, &format!("seat-modal-{ms}.png"));
        assert_eq!(
            required_bounds(&ui, modal),
            fret_render::Rect::new(12., 12., 536., 336.)
        );
        widths.push(required_bounds(&ui, card).width);
        let expected = image.pixel(24, 24).unwrap();
        assert_ne!(expected, image.pixel(10, 10).unwrap());
        for x in [12, 547] {
            for y in [12, 347] {
                assert_eq!(image.pixel(x, y).unwrap(), expected, "{ms}ms");
            }
        }
    }
    assert!(widths[0] < widths[1] && widths[1] < widths[2], "{widths:?}");
}
