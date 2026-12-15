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
                        "Map".to_owned()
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
                        ui.tree
                            .semantic_flags(sector)
                            .contains(SemanticsFlags::DISABLED),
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
                    None,
                    "{fixture}: disabled sector accepted aim"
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
            let hub = ui.tree.find_by_key(sectors[0], "radial-hub").unwrap();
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
    let beacon = only(&ui, button("Beacon, Cooldown, queue available"));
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
    ui.by_role(Role::Button, "Beacon, Cooldown, queue available")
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
        let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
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
    assert!(ui.take_output().actions.is_empty());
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
    let mut store = DataStore::new();
    let covered = store.path("covered");
    assert!(store.set(covered, false.into()));
    let mut ui = SceneBuilder::new(source, [480, 320]).store(store).mount();
    let button = only(
        &ui,
        Finder::Label("Resume").and(Finder::Role(SemanticsRole::Button)),
    );
    let rect = required_bounds(&ui, button);
    let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    assert!(ui.tree.set_focus_in(ui.root(), button));
    for active in [true, false] {
        assert!(ui.store.set(covered, active.into()));
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.tree.focused() == Some(button), !active);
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
            output.actions.len(),
            if active { 0 } else { 3 },
            "{:?}",
            output.actions
        );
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
                    assert!(ui.take_output().actions.is_empty());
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
action close_chat()
export component Scene() {
    state draft: String = ""
    col(size: .fill) {
        ChatOverlay(key: "chat", open: true, draft <=> draft) { on close => emit close_chat() }
        QuestTracker(show_track: true, quests: [
            {id: 1u64, label: "Relay", tracked: true},
            {id: 2u64, label: "Beacon"},
        ])
    }
}"#;
    let mut ui = SceneBuilder::new(source, [640, 480]).mount();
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
        ChatTiming {
            hold_seconds: 1.,
            fade_in_seconds: 0.,
            fade_out_seconds: 0.,
        },
    )
    .unwrap();
    assert!(chat.set_open(&mut ui.tree, &mut stack, true).unwrap());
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
}
