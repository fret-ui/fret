use std::time::Duration;

use fret_core::{
    EditMode, EditPhase, InputEvent, KeyCode, NodeId, NodeKind, PointerButton, PointerId,
    PseudoState, UiAction, UiValue,
    behaviors::LayerKind,
    input::PointerPhase,
    layout::Length,
    semantics::{Orientation, SemanticsFlags, SemanticsRole},
    text::TextVerticalAlign,
};
use fret_data::{DataStore, PathPrivacy};
use fret_render::{DrawCmd, GlyphRunSource};
use fret_test::{Finder, FretTester};

use super::{capture_projection, center, key, mount, ring_width};
use crate::{
    craft_harness::{contrast_over, keyed, only, record},
    package_fixtures::{part, parts},
    palette::registry_palette,
    visual_qa::quad,
};

#[test]
fn interactive_surfaces_inherit_fast_hover_and_instant_press() {
    for theme in crate::palette::APP_THEMES {
        let mut ui = mount(
            "app",
            theme,
            r#"import "@fret_ui/app/core""#,
            r#"Toggle(key: "toggle", label: "Pinned")"#,
            DataStore::new(),
        );
        ui.tree.set_reduced_motion(false);
        ui.pump_until_settled().unwrap();
        let trigger = keyed(&ui, "toggle");
        let point = center(&ui, trigger);
        let palette = registry_palette("app", theme);
        let background = |ui: &FretTester| ui.tree.style(trigger).unwrap().background;
        let resting = background(&ui);
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(40)).unwrap();
        let middle = background(&ui);
        assert_ne!(middle, resting, "{theme}");
        assert_eq!(
            middle == palette("$surface.hover"),
            theme == "high-contrast",
            "{theme}"
        );
        ui.pump(Duration::from_millis(40)).unwrap();
        assert_eq!(background(&ui), palette("$surface.hover"), "{theme}");
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(background(&ui), palette("$surface.pressed"), "{theme}");
    }
}

#[test]
fn modal_scrim_tracks_surface_preferences_for_all_app_overlays() {
    for name in [
        "Dialog",
        "ConfirmDialog",
        "CommandPalette",
        "Sheet",
        "Drawer",
    ] {
        let mut ui = mount(
            "app",
            "light",
            r#"import "@fret_ui/app/core"
            state opened: Bool = true"#,
            &format!("{name}(open <=> opened)"),
            DataStore::new(),
        );
        for (high, reduced, blur) in [
            (false, false, 4.0),
            (true, false, 0.0),
            (false, true, 0.0),
            (false, false, 4.0),
        ] {
            let mut environment = crate::craft_harness::surface_environment([360.0, 420.0]);
            environment.high_contrast = high;
            environment.reduced_transparency = reduced;
            environment.reduced_motion = Some(true);
            ui.set_environment(environment);
            ui.pump(Duration::ZERO).unwrap();
            let layer = ui.tree.surface_layers(ui.root()).next().expect(name);
            assert_eq!(layer.kind, LayerKind::Modal, "{name}");
            assert_eq!(
                layer.scrim_color,
                registry_palette(
                    "app",
                    if high || reduced {
                        "high-contrast"
                    } else {
                        "light"
                    }
                )("$scrim.modal"),
                "{name}"
            );
            assert_eq!(
                layer.backdrop_blur, blur,
                "{name}, high={high}, reduced={reduced}"
            );
        }
    }
}

#[test]
fn number_field_stepper_uses_the_uncommitted_display_value() {
    let mut store = DataStore::new();
    let amount = store.path("amount");
    assert!(store.set(amount, 5.0.into()));
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
        extern amount: Number?"#,
        "NumberField(value <=> amount, min: 0, max: 5)",
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let input = only(&ui, Finder::Role(SemanticsRole::SpinButton));
    let increase = part(&ui, "increase");
    assert!(
        ui.tree
            .pseudo_state(increase)
            .contains(PseudoState::DISABLED)
    );
    assert!(ui.tree.set_focus_in(ui.root(), input));
    assert!(ui.tree.set_text_selection_utf16(input, [0, 1]));
    assert!(ui.dispatch(InputEvent::TextCommit("3".into())).consumed);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), "3");
    assert_eq!(ui.store.get(amount).and_then(UiValue::as_f64), Some(5.0));
    assert!(
        !ui.tree
            .pseudo_state(increase)
            .contains(PseudoState::DISABLED)
    );
    ui.click(&Finder::Id(increase), true).unwrap();
    assert!(ui.take_output().actions().iter().any(|action| matches!(
        action,
        UiAction::SetPath { path, mode: EditMode::Absolute(value), phase: fret_core::EditPhase::Commit, .. }
            if *path == amount && value.as_f64() == Some(4.0)
    )));
}

#[test]
fn app_hover_overlays_delay_dismissal_for_the_authored_duration() {
    for (body, custom_key) in [
        (
            r#"Tooltip(message: "Delayed tooltip", delay: 0ms, close_delay: 150ms)"#,
            None,
        ),
        (
            r#"HoverCard(title: "Delayed hover card", delay: 0ms, close_delay: 150ms) {
            fill trigger { Button(key: "preview_trigger", label: "Preview") }
        }"#,
            Some("preview_trigger"),
        ),
    ] {
        let mut ui = mount(
            "app",
            "light",
            r#"import "@fret_ui/app/core""#,
            body,
            DataStore::new(),
        );
        ui.tree.set_reduced_motion(true);
        ui.pump(Duration::ZERO).unwrap();
        let target = match custom_key {
            Some(key) => Finder::Key(key),
            None => Finder::Id(part(&ui, "trigger")),
        };
        ui.hover(&target, true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let layer = ui.tree.layers().paint_order().next().unwrap().root;
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [350.0, 415.0]));
        ui.pump(Duration::from_millis(149)).unwrap();
        assert!(ui.tree.layers().contains(layer));
        ui.pump(Duration::from_millis(1)).unwrap();
        assert!(!ui.tree.layers().contains(layer));
    }
}

#[test]
fn app_dialog_nonmodal_and_popover_autofocus_opt_out_reach_base() {
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
        import "@fret_ui/app/core"
        state opened: Bool = false
        action outside_pressed()"#,
        r#"
button(key: "outside", a11y_label: "Outside", w: 80px, h: 24px) {
    on click => emit outside_pressed()
}
Dialog(trigger_label: "Open nonmodal dialog", modal: false)
Popover(open <=> opened, auto_focus: false) {
    fill body {
        text_input(key: "pop_input", w: 180px, h: 28px, autofocus: true)
    }
}
"#,
        DataStore::new(),
    );
    ui.tree.set_reduced_motion(true);
    ui.pump(Duration::ZERO).unwrap();
    ui.click(&Finder::Key("dialog_trigger"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let layer = ui.tree.layers().paint_order().next().unwrap();
    assert_eq!(layer.kind, LayerKind::Popover);
    assert_eq!(layer.scrim_color, fret_render::Color::TRANSPARENT);
    ui.click(&Finder::Key("outside"), true).unwrap();
    assert!(ui.take_output().actions().iter().any(|action| matches!(action,
        UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("outside_pressed")
    )));
    let popover_trigger = Finder::Label("Show details").and(Finder::Role(SemanticsRole::Button));
    ui.click(&popover_trigger, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let trigger = only(&ui, &popover_trigger);
    let popover = keyed(&ui, "popover");
    let panel = parts(&ui, "content")
        .find(|&node| ui.tree.parent(node) == Some(popover))
        .expect("the Popover content part");
    let popup = ui.tree.semantic_node(panel).unwrap();
    assert_eq!(popup.role, SemanticsRole::Dialog);
    assert_eq!(
        popup
            .labelled_by
            .and_then(|title| ui.tree.text_content(title))
            .map(|text| text.as_str()),
        Some("Details")
    );
    assert!(ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.focused(), Some(trigger));
    ui.click(&Finder::Key("pop_input"), true).unwrap();
    assert_eq!(ui.tree.focused(), Some(keyed(&ui, "pop_input")));
}

#[test]
fn app_accordion_and_field_project_controller_and_authored_state() {
    let mut store = DataStore::new();
    let sections = [(1u64, "North"), (2, "South")].map(|(id, label)| {
        record([
            ("id", id.into()),
            ("label", label.into()),
            ("disabled", false.into()),
            ("content", "".into()),
        ])
    });
    for (path, value) in [
        ("sections", UiValue::List(sections.into())),
        (
            "expanded",
            vec![UiValue::from(1u64), UiValue::from(2u64)].into(),
        ),
        ("error", "Try again".into()),
        ("disabled", false.into()),
    ] {
        let key = store.path(path);
        assert!(store.set(key, value));
    }
    let mut ui = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"
extern readonly sections: List<AccordionItem>
extern expanded: List<RowKey>?
extern readonly error: String
extern readonly disabled: Bool
"#,
        r#"
Accordion::<List<RowKey>>(items: sections, multiple: true, expanded <=> expanded)
Field(label: "Name", description: "Use a short name", error: error, disabled: disabled) {
    fill(invalid: invalid) {
        text_input &input(key: "input", w: 140px, h: 24px,
            aria_invalid: invalid)
    }
}
"#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(200)).unwrap();
    let marks = parts(&ui, "indicator").collect::<Vec<_>>();
    assert_eq!(marks.len(), 2);
    let assert_mark = |ui: &FretTester, mark, open: bool| {
        let trigger = ui.tree.parent(mark).unwrap();
        assert_eq!(
            ui.tree.pseudo_state(trigger).contains(PseudoState::OPEN),
            open
        );
        let direction = ui.tree.world_affine(mark).unwrap().to_cols_array()[0];
        let expected = if open { -1.0 } else { 1.0 };
        assert!(
            (direction - expected).abs() < 0.01,
            "{trigger:?}: {direction}"
        );
    };
    for &mark in &marks {
        assert_mark(&ui, mark, true);
        assert!(
            !ui.tree
                .semantic_flags(mark)
                .intersects(SemanticsFlags::EXPANDED | SemanticsFlags::FOCUSABLE)
        );
    }
    let palette = registry_palette("app", "light");
    let field_label = keyed(&ui, "field_label");
    let field_hint = keyed(&ui, "field_hint");
    let field_error = keyed(&ui, "field_error");
    assert_eq!(
        ui.tree.style(field_label).unwrap().text_color,
        palette("$status.danger")
    );
    assert_eq!(
        ui.tree.style(field_error).unwrap().text_color,
        palette("$status.danger")
    );
    assert_eq!(
        ui.tree.style(field_hint).unwrap().text_color,
        palette("$text.muted")
    );
    let feedback = [field_label, field_hint];
    for part in feedback {
        assert!(
            !ui.tree
                .semantic_flags(part)
                .intersects(SemanticsFlags::INVALID | SemanticsFlags::FOCUSABLE)
        );
    }
    capture_projection(&ui, "app-accordion-and-field.png");
    let expanded = ui.store.find_path("expanded").unwrap();
    for remaining in [vec![UiValue::from(2u64)], vec![]] {
        let has_south = !remaining.is_empty();
        assert!(ui.store.set(expanded, remaining.into()));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        for &mark in &marks {
            let trigger = ui.tree.parent(mark).unwrap();
            let title = ui.tree.find_by_key(trigger, "accordion_title").unwrap();
            let open =
                has_south && ui.tree.text_content(title).map(|text| text.as_str()) == Some("South");
            assert_mark(&ui, mark, open);
        }
    }
    assert!(
        ui.store
            .set(ui.store.find_path("error").unwrap(), "".into())
    );
    assert!(
        ui.store
            .set(ui.store.find_path("disabled").unwrap(), true.into())
    );
    ui.pump(Duration::ZERO).unwrap();
    for part in feedback {
        let ink = ui.tree.style(part).unwrap().text_color;
        assert_ne!(ink, palette("$status.danger"));
        assert_eq!(ink, palette("$text.disabled"));
    }
}

#[test]
fn app_flipped_popover_keeps_the_bottom_pivot_and_title_on_close() {
    use fret_core::behaviors::PlacementSide;

    let mut store = DataStore::new();
    let open = store.path("open");
    let title = store.path("title");
    assert!(store.set(open, false.into()));
    assert!(store.set(title, "Last title".into()));
    let mut ui = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"
extern open: Bool
extern readonly title: String
"#,
        r#"
stack(w: 100%, h: 400px) {
    frame(anchor: .bottom_start, h: 30px) {
        Popover(open <=> open, title: title) {
            fill body {
                text("Content")
            }
        }
    }
}
"#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.store.set(open, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(150)).unwrap();
    let popup = part(&ui, "content");
    let [label] = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .filter(|&node| ui.tree.text_content(node).map(|text| text.as_str()) == Some("Last title"))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let placement = ui.tree.layer_placement(popup).unwrap();
    assert_eq!(placement.side, PlacementSide::Above);
    assert!(ui.store.set(title, "".into()));
    assert!(ui.store.set(open, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.pseudo_state(popup).contains(PseudoState::EXITING));
    assert_eq!(
        ui.tree.text_content(label).map(|text| text.as_str()),
        Some("Last title")
    );
    ui.pump(Duration::from_millis(60)).unwrap();
    let visible = ui.tree.visual_bounds(popup).unwrap();
    assert!(visible.height < placement.bounds.height);
    assert!(
        (visible.y + visible.height - placement.bounds.y - placement.bounds.height).abs() < 0.01
    );
    capture_projection(&ui, "app-flipped-popover-exit.png");
}

#[test]
fn embedded_toast_paints_its_dismiss_icon_on_the_first_frame() {
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"
"#,
        r#"Toast(open: true, show_dismiss: true) as part close = close"#,
        DataStore::new(),
    );
    tester.pump(Duration::ZERO).unwrap();
    let panel = part(&tester, "panel");
    let dismiss = part(&tester, "close");
    let bounds = tester.tree.bounds(dismiss).unwrap();
    assert_eq!(tester.tree.style(panel).unwrap().opacity, 1.0);
    assert!(!tester.tree.animation_running(panel));
    assert!(tester.draw_list().commands().iter().any(|command| {
        matches!(command, DrawCmd::GlyphRun { source: GlyphRunSource::Icon { bounds: icon, .. }, .. }
            if bounds.contains(icon.x + icon.width * 0.5, icon.y + icon.height * 0.5))
    }));
}

#[test]
fn vertical_slider_drags_up_and_fills_from_the_bottom() {
    let mut store = DataStore::new();
    let value = store.path("host.level");
    assert!(store.set(value, 25.0.into()));
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"

extern slider_level: Number = "host.level"
"#,
        r#"Slider(value <=> slider_level, orientation: .Vertical)"#,
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let thumb_node = part(&tester, "thumb");
    let track = tester.tree.bounds(keyed(&tester, "slider_track")).unwrap();
    let thumb = tester.tree.bounds(thumb_node).unwrap();
    let fill = tester.tree.bounds(part(&tester, "fill")).unwrap();
    assert_eq!(
        tester.tree.semantic_node(thumb_node).unwrap().orientation,
        Some(Orientation::Vertical)
    );
    assert_eq!(track.width, 6.0);
    assert!(track.height >= 120.0);
    assert_eq!(fill.width, track.width);
    let expected_fill = (track.y + track.height) - (thumb.y + thumb.height * 0.5);
    assert!((fill.height - expected_fill).abs() < 0.5);
    assert!(((fill.y + fill.height) - (track.y + track.height)).abs() < 0.01);

    tester
        .drag(
            &Finder::Id(thumb_node),
            [0.0, -0.5 * (track.height - thumb.height)],
            true,
        )
        .unwrap();
    assert!(tester.take_output().actions().iter().any(|action| {
        matches!(action, UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::F64(new)), .. }
            if *path == value && *new == 75.0)
    }));
}

#[test]
fn field_text_is_centered_and_invalid_border_survives_keyboard_focus() {
    let mut store = DataStore::new();
    let name = store.path("host.name");
    let count = store.path("host.count");
    assert!(store.set(name, "Atlas".into()));
    assert!(store.set(count, 8.0.into()));
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"
extern name: String = "host.name"
extern count: Number? = "host.count"
"#,
        r#"
button &before(key: "before", w: 70px, h: 28px, a11y_label: "Before")
Input(label: "Project", value <=> name, error: "Use a unique name")
NumberField(label: "Samples", value <=> count)
"#,
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let input = only(
        &tester,
        Finder::Label("Project").and(Finder::Role(SemanticsRole::TextInput)),
    );
    let frame = tester.tree.parent(input).unwrap();
    let number = only(
        &tester,
        Finder::Label("Samples").and(Finder::Role(SemanticsRole::SpinButton)),
    );
    for id in [input, number] {
        assert_eq!(
            tester.tree.text_vertical_align(id),
            TextVerticalAlign::Center
        );
        assert_eq!(tester.tree.style(id).unwrap().padding.top, Length::Px(0.0));
    }
    tester.click(&Finder::Id(input), true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(tester.tree.focused(), Some(input));
    assert_eq!(ring_width(&tester, frame), 3.0);

    tester.click(&Finder::Key("before"), true).unwrap();
    key(&mut tester, KeyCode::Tab);
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(tester.tree.focused(), Some(input));
    assert_eq!(ring_width(&tester, frame), 3.0);
    let style = tester.tree.style(frame).unwrap();
    assert_eq!(
        quad(&tester, tester.tree.visual_bounds(frame).unwrap()).1,
        fret_render::BorderWidths::all(1.0)
    );
    let palette = registry_palette("app", "light");
    assert_eq!(style.border_color, palette("$status.danger"));
    let decoration = style.decoration.unwrap();
    assert_eq!(decoration.ring_offset, 0.0);
    assert!(decoration.shadows.is_empty());
}

#[test]
fn segments_tabs_and_password_submit_paint_press_without_advancing_time() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut store = DataStore::new();
        let password = store.path("host.password");
        assert!(store.set_privacy(password, PathPrivacy::Secret));
        assert!(store.set(password, "".into()));
        let mut tester = mount(
            "app",
            theme,
            r#"@fret(1)

import "@fret_ui/app/core"
import { Icons } from "@fret_ui/icons"

import { AppTokens } from "@fret_ui/app/themes"
extern password: String = "host.password"
action test_submit() = "test.submit"
"#,
            r#"
button &before(key: "before", w: 70px, h: 28px, a11y_label: "Before")
SegmentedControlRoot::<RowKey>(value: 1u64) {
    SegmentedControlItem::<RowKey>(value: 1u64, label: "Preview")
    SegmentedControlItem::<RowKey>(value: 2u64, label: "Export", icon: $Icons.play)
}
Tabs(items: [{ id: 1, label: "Overview" }, { id: 2, label: "History" }], selected: 1)
PasswordInput(value <=> password, show_submit: true, submit_label: "Submit password")
    as part submit = submit {
    on submit => emit test_submit()
}
frame(key: "press_color", w: 0dp, h: 0dp, bg: $AppTokens.surface.pressed, hit: .none, a11y: .decorative)
frame(key: "primary_ink", w: 0dp, h: 0dp, bg: $AppTokens.text.primary, hit: .none, a11y: .decorative)
"#,
            store,
        );
        tester.pump(Duration::ZERO).unwrap();
        let swatch = |key| tester.tree.style(keyed(&tester, key)).unwrap().background;
        let [press_color, primary_ink] = ["press_color", "primary_ink"].map(swatch);
        let segment = |ui: &FretTester, label| {
            only(
                ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::RadioButton)),
            )
        };
        let item = segment(&tester, "Export");
        let tab = only(
            &tester,
            Finder::Label("History").and(Finder::Role(SemanticsRole::Tab)),
        );
        let submit = part(&tester, "submit");
        for (target, control) in [("item", item), ("tab", tab), ("submit", submit)] {
            let bounds = tester.tree.visual_bounds(control).unwrap();
            let resting = tester.tree.style(control).unwrap().background;
            let pixels = |ui: &FretTester| {
                let image = fret_test::golden::CpuGoldenRenderer::default()
                    .capture(ui)
                    .unwrap()
                    .into_image();
                let mut region = Vec::new();
                for y in bounds.y as u32..(bounds.y + bounds.height) as u32 {
                    for x in bounds.x as u32..(bounds.x + bounds.width) as u32 {
                        region.push(image.pixel(x, y).unwrap());
                    }
                }
                region
            };
            tester.pump(Duration::ZERO).unwrap();
            let rest_pixels = pixels(&tester);
            tester.hover(&Finder::Id(control), true).unwrap();
            tester.pump(Duration::ZERO).unwrap();
            let hovered_frame = tester.pump(Duration::from_millis(120)).unwrap();
            let hovered = tester.tree.style(control).unwrap();
            let hover_fill = hovered.background;
            assert_eq!(hovered.text_color, primary_ink, "{theme}/{target}");
            if target == "submit" {
                assert_ne!(quad(&tester, bounds).0, resting, "{theme}/{target}");
                assert_ne!(hover_fill, press_color);
            }
            let hover_pixels = pixels(&tester);
            assert!(rest_pixels != hover_pixels, "{theme}/{target} hover");
            if target != "submit" {
                let label = if target == "item" {
                    "Export"
                } else {
                    "History"
                };
                let text = crate::craft_harness::required_text(&tester, label);
                assert_eq!(tester.tree.node_foreground(text), primary_ink);
                if theme == "high-contrast" {
                    assert_eq!(
                        quad(&tester, bounds).0,
                        registry_palette("app", theme)("$surface.hover")
                    );
                }
            }
            let point = center(&tester, control);
            let button = PointerButton::Primary;
            tester.dispatch(PointerPhase::Down(button).at(PointerId::Mouse, point));
            let pressed_frame = tester.pump(Duration::ZERO).unwrap();
            let pressed_bounds = tester.tree.visual_bounds(control).unwrap();
            assert_eq!(pressed_frame.elapsed(), hovered_frame.elapsed());
            let pressed_pixels = pixels(&tester);
            assert!(
                pressed_pixels != hover_pixels && pressed_pixels != rest_pixels,
                "{theme}/{target} press"
            );
            if target == "submit" {
                let pressed = quad(&tester, pressed_bounds).0;
                assert_ne!(pressed, hover_fill, "{theme}/{target}: delayed press");
                assert_eq!(pressed, press_color, "{theme}/{target}");
            } else {
                let pressed = tester.tree.style(control).unwrap();
                assert_eq!(pressed.background, resting);
                assert_eq!(pressed.background.a, 0.0);
                assert!(
                    (pressed_bounds.y - bounds.y - 1.).abs() < 0.01,
                    "{theme}/{target}: delayed press"
                );
                assert!(
                    !pressed
                        .decoration
                        .is_some_and(|d| d.shadows.iter().any(|s| s.inset()))
                );
                if theme == "high-contrast" {
                    assert!(
                        contrast_over(
                            primary_ink,
                            registry_palette("app", theme)("$surface.tab-tray")
                        ) >= 7.0
                    );
                }
            }
            assert_eq!(ring_width(&tester, control), 0.0);
            tester.dispatch(PointerPhase::Up(button).at(PointerId::Mouse, [-1.0, -1.0]));
        }

        tester.click(&Finder::Key("before"), true).unwrap();
        key(&mut tester, KeyCode::Tab);
        tester.pump(Duration::ZERO).unwrap();
        let segment = segment(&tester, "Preview");
        assert_eq!(tester.tree.focused(), Some(segment));
        assert!(
            tester
                .tree
                .pseudo_state(segment)
                .contains(PseudoState::CHECKED | PseudoState::FOCUS_VISIBLE)
        );
        let (fill, _, paint) = quad(&tester, tester.tree.visual_bounds(segment).unwrap());
        let decoration = tester
            .draw_list()
            .decoration(paint.unwrap().decoration.unwrap())
            .unwrap();
        assert_eq!(
            decoration.ring_width,
            if theme == "high-contrast" { 2.0 } else { 3.0 }
        );
        assert_eq!(decoration.ring_offset, 0.0);
        let marked = decoration.shadows.iter().any(|mark| {
            mark.inset()
                && mark.blur() == 0.0
                && mark.spread() >= 2.0
                && contrast_over(mark.color(), fill) >= 3.0
        });
        assert_eq!(marked, theme == "high-contrast", "{theme}");
    }
}

const SELECTION_PILLS: &str = r#"@fret(1)
import { AppTokens, SegmentedControl, Tabs, THEME } from "@fret_ui/app"
extern readonly selected: RowKey? = "selection"
export component Scene() {
    col(size: 100%, pad: 10dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: THEME) {
        SegmentedControl(selected: selected, items: [
            { id: 1u64, label: "List" },
            { id: 2u64, label: "Compact cards" },
            { id: 3u64, label: "Grid" },
        ])
        Tabs(w: 224dp, orientation: .AXIS, selected: selected, items: [
            { id: 1u64, label: "Inbox" },
            { id: 2u64, label: "Account settings", closable: true, dirty: true },
            { id: 3u64, label: "Drafts" },
            { id: 4u64, label: "Archive" },
            { id: 5u64, label: "More" },
        ])
    }
}
"#;

const PILL_KEYS: [&str; 2] = ["segment_selection", "tab_selection"];

fn selection_pill(ui: &FretTester, key: &str) -> NodeId {
    let mut visible = ui
        .tree
        .node_ids()
        .filter(|&node| ui.tree.key(node) == Some(key) && ui.tree.is_painted(node));
    let first = visible.next().expect(key);
    assert!(visible.next().is_none(), "multiple visible {key} nodes");
    first
}

#[track_caller]
fn assert_pill_rect(actual: fret_render::Rect, expected: fret_render::Rect) {
    for (channel, (value, target)) in [actual.x, actual.y, actual.width, actual.height]
        .into_iter()
        .zip([expected.x, expected.y, expected.width, expected.height])
        .enumerate()
    {
        assert!(
            (value - target).abs() < 0.75,
            "channel {channel}: {actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn segmented_tabs_and_segments_retarget_the_pill_during_scroll_in_both_directions() {
    use crate::craft_harness::{SceneBuilder, capture_fixture, required_text};
    use fret_core::{WakeDemand, layout::Direction};

    for (axis, orientation) in [(0, "Horizontal"), (1, "Vertical")] {
        for (theme, direction) in [("light", Direction::Ltr), ("dark", Direction::Rtl)] {
            let mut store = DataStore::new();
            let selected = store.path("selection");
            assert!(store.set(selected, 1u64.into()));
            let source = SELECTION_PILLS
                .replace("AXIS", orientation)
                .replace("THEME", theme);
            let mut ui = SceneBuilder::new(&source, [284, 220])
                .store(store)
                .direction(direction)
                .reduced_motion(false)
                .mount();
            let strip = keyed(&ui, "tabs_list");
            let limit = ui.tree.scroll_limit(strip)[axis];
            assert!(limit.abs() > 18.0, "{orientation} {direction:?}");
            let scroll = |ui: &mut FretTester, distance: f32| {
                let mut offset = [0.0; 2];
                offset[axis] = distance.copysign(limit);
                assert!(ui.tree.set_scroll_offset(strip, offset));
                ui.pump(Duration::ZERO).unwrap();
            };
            scroll(&mut ui, 8.0);
            let initial = PILL_KEYS.map(|key| selection_pill(&ui, key));
            let owners = initial.map(|node| ui.tree.parent(node).unwrap());
            let paint = |ui: &FretTester, node| ui.tree.paint_bounds(node).unwrap();
            let before = initial.map(|node| paint(&ui, node));
            let label = required_text(&ui, "Compact cards");
            let label_before = paint(&ui, label);
            let owner_before_scroll = paint(&ui, owners[1]);
            for (pill, owner) in before.into_iter().zip(owners) {
                assert_pill_rect(pill, paint(&ui, owner));
            }

            assert!(ui.store.set(selected, 2u64.into()));
            assert!(ui.pump(Duration::ZERO).unwrap().motion_busy());
            let incoming = PILL_KEYS.map(|key| selection_pill(&ui, key));
            let targets = incoming.map(|node| ui.tree.bounds(node).unwrap());
            assert_ne!(targets[0].width, before[0].width);
            assert_eq!(targets[0].x < before[0].x, direction == Direction::Rtl);
            for (index, pill) in incoming.into_iter().enumerate() {
                assert!(ui.tree.flip_state(pill).is_some());
                assert_pill_rect(paint(&ui, pill), before[index]);
                let style = ui.tree.style(pill).unwrap();
                let palette = registry_palette("app", theme);
                let luma = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
                assert_eq!(style.background, palette("$surface.tab-active"));
                assert_eq!(style.border_color, palette("$border.tab-active"));
                assert!(
                    luma(style.background) > luma(palette("$surface.tab-tray")),
                    "{theme}: selected pill must be brighter than tray"
                );
                assert!(
                    style
                        .decoration
                        .unwrap()
                        .shadows
                        .iter()
                        .any(|shadow| !shadow.inset() && shadow.blur() > 0.0)
                );
            }

            ui.pump(Duration::from_millis(24)).unwrap();
            let middle = incoming.map(|node| paint(&ui, node));
            assert_ne!(middle, before);
            assert_pill_rect(paint(&ui, label), label_before);
            scroll(&mut ui, 16.0);
            let owner_after_scroll = paint(&ui, owners[1]);
            assert_pill_rect(paint(&ui, incoming[0]), middle[0]);
            assert_pill_rect(
                paint(&ui, incoming[1]),
                middle[1].translated([
                    owner_after_scroll.x - owner_before_scroll.x,
                    owner_after_scroll.y - owner_before_scroll.y,
                ]),
            );
            capture_fixture(
                &mut ui,
                &format!("p66-{theme}-{orientation}-mid-flight.png"),
            );

            for (next, elapsed) in [(1u64, 16), (3, 16), (2, 280)] {
                let live = PILL_KEYS.map(|key| paint(&ui, selection_pill(&ui, key)));
                assert!(ui.store.set(selected, next.into()));
                assert!(ui.pump(Duration::ZERO).unwrap().motion_busy());
                for (key, prior) in PILL_KEYS.into_iter().zip(live) {
                    let pill = selection_pill(&ui, key);
                    let current = paint(&ui, pill);
                    assert!(
                        [
                            current.x - prior.x,
                            current.y - prior.y,
                            current.width - prior.width,
                            current.height - prior.height
                        ]
                        .into_iter()
                        .all(|delta| delta.abs() < 1.5),
                        "{theme}/{orientation}/{key}/{next}: {current:?} vs {prior:?}; state {:?}",
                        ui.tree.flip_state(pill)
                    );
                }
                ui.pump(Duration::from_millis(elapsed)).unwrap();
            }
            for key in PILL_KEYS {
                let pill = selection_pill(&ui, key);
                assert!(
                    ui.tree.flip_state(pill).is_none(),
                    "{theme}/{orientation}/{key}: flip_state={:?} pill={:?} parent={:?}",
                    ui.tree.flip_state(pill),
                    paint(&ui, pill),
                    paint(&ui, ui.tree.parent(pill).unwrap()),
                );
                assert_pill_rect(paint(&ui, pill), paint(&ui, ui.tree.parent(pill).unwrap()));
            }
            assert!(ui.tree.is_painted(keyed(&ui, "tab_dirty")));
            assert!(ui.tree.is_painted(keyed(&ui, "tab_close")));
            let marker = keyed(&ui, "tabs_indicator");
            assert_eq!(ui.tree.shared_element_key(marker), None);
            assert_eq!(ui.tree.flip_state(marker), None);
            ui.tree.admit_anim_frame_requests(ui.root());
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);
        }
    }
}

#[test]
fn segmented_tabs_and_segments_snap_for_high_contrast_or_reduced_motion() {
    use crate::craft_harness::{SceneBuilder, capture_fixture};
    use fret_core::WakeDemand;

    for (theme, contrast, reduced) in [
        ("light", true, false),
        ("high_contrast", false, false),
        ("dark", false, true),
    ] {
        let mut store = DataStore::new();
        let selected = store.path("selection");
        assert!(store.set(selected, 1u64.into()));
        let source = SELECTION_PILLS
            .replace("AXIS", "Horizontal")
            .replace("THEME", theme);
        let mut ui = SceneBuilder::new(&source, [284, 220])
            .high_contrast(contrast)
            .reduced_motion(reduced)
            .store(store)
            .mount();
        let palette_theme = theme.replace('_', "-");
        let palette = registry_palette("app", &palette_theme);
        assert!(ui.store.set(selected, 2u64.into()));
        assert!(!ui.pump(Duration::ZERO).unwrap().motion_busy());
        for key in PILL_KEYS {
            let pill = selection_pill(&ui, key);
            let owner = ui.tree.parent(pill).unwrap();
            assert_eq!(ui.tree.flip_state(pill), None);
            assert_pill_rect(
                ui.tree.paint_bounds(pill).unwrap(),
                ui.tree.paint_bounds(owner).unwrap(),
            );
            let style = ui.tree.style(owner).unwrap();
            assert_eq!(
                style.background,
                palette(if reduced {
                    "$surface.tab-active"
                } else {
                    "$accent.primary"
                })
            );
            if reduced {
                assert_eq!(style.border_color, palette("$border.tab-active"));
                let luma = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
                assert!(
                    luma(style.background) > luma(palette("$surface.tab-tray")),
                    "{theme}: reduced-motion selected pill must be brighter than tray"
                );
            }
            assert_eq!(
                style.text_color,
                palette(if reduced {
                    "$text.primary"
                } else {
                    "$text.on-accent"
                })
            );
        }
        ui.tree.admit_anim_frame_requests(ui.root());
        assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);
        capture_fixture(&mut ui, &format!("p66-{theme}-snap.png"));
    }
}

#[test]
fn command_palette_shows_empty_state_only_when_the_query_has_no_matches() {
    let mut store = DataStore::new();
    let commands = [(1u64, "Export PNG"), (2, "Export JPEG")];
    let command_records = |matches: &[(u64, &str)]| {
        UiValue::List(
            matches
                .iter()
                .map(|&(id, label)| {
                    record([
                        ("id", id.into()),
                        ("label", label.into()),
                        ("disabled", false.into()),
                        ("shortcut", UiValue::Null),
                        ("detail", UiValue::Null),
                        ("disabled_reason", UiValue::Null),
                        ("icon", UiValue::Null),
                        ("keywords", UiValue::Null),
                        ("always_visible", false.into()),
                        ("has_submenu", false.into()),
                    ])
                })
                .collect(),
        )
    };
    let query = store.path("host.query");
    let matches = store.path("host.matches");
    assert!(store.set(query, "".into()));
    assert!(store.set(matches, command_records(&commands)));
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"
extern query: String = "host.query"
extern readonly matches: List<CommandOptionData> = "host.matches"
"#,
        r#"CommandPalette(presentation: .Embedded, open: true, query <=> query, matches: matches)"#,
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let results = |ui: &FretTester| parts(ui, "option").collect::<Vec<_>>();
    let empty = |ui: &FretTester| {
        parts(ui, "empty")
            .filter(|&node| ui.tree.eligibility(node).is_painted())
            .collect::<Vec<_>>()
    };
    assert_eq!(results(&tester).len(), 2);
    assert!(empty(&tester).is_empty());

    let input = part(&tester, "input");
    tester.click(&Finder::Id(input), true).unwrap();
    let update_matches = |ui: &mut FretTester, expected: &str| {
        let output = ui.take_output();
        let [action] = output
            .actions()
            .iter()
            .filter(|action| {
                matches!(action,
                    UiAction::SetPath { path, phase: EditPhase::Commit, .. } if *path == query
                )
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap_or_else(|_| panic!("query actions: {:?}", output.actions()));
        assert!(
            matches!(action, UiAction::SetPath { mode: EditMode::Absolute(value), .. }
            if value.as_str() == Some(expected))
        );
        assert!(ui.store.set(query, expected.into()));
        let query = ui
            .store
            .get(query)
            .unwrap()
            .as_str()
            .unwrap()
            .trim()
            .to_lowercase();
        let filtered: Vec<_> = commands
            .into_iter()
            .filter(|(_, label)| label.to_lowercase().contains(&query))
            .collect();
        let filtered = command_records(&filtered);
        let _ = ui.store.set(matches, filtered.clone());
        assert_eq!(ui.store.get(matches), Some(&filtered));
        ui.pump(Duration::ZERO).unwrap();
    };
    assert!(
        tester
            .dispatch(InputEvent::TextCommit("zzz".into()))
            .consumed
    );
    update_matches(&mut tester, "zzz");
    assert!(results(&tester).is_empty());
    assert_eq!(empty(&tester).len(), 1);

    for remaining in ["zz", "z", ""] {
        key(&mut tester, KeyCode::Backspace);
        update_matches(&mut tester, remaining);
    }
    assert!(
        tester
            .dispatch(InputEvent::TextCommit("  PNG  ".into()))
            .consumed
    );
    update_matches(&mut tester, "  PNG  ");
    let [result] = results(&tester).try_into().unwrap();
    assert_eq!(
        tester.tree.semantic_node(result).unwrap().label.as_deref(),
        Some("Export PNG")
    );
    assert!(empty(&tester).is_empty());
}

#[test]
fn custom_tooltip_trigger_has_one_tab_stop_and_shows_on_focus_or_hover() {
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/core"
"#,
        r#"
Tooltip(message: "Open document settings", attached: true) {
    fill trigger(_) {
        button &custom(key: "custom", w: 120px, h: 28px, a11y_label: "Settings")
    }
}
button &after(key: "after", w: 70px, h: 28px, a11y_label: "After")
"#,
        DataStore::new(),
    );
    tester.pump(Duration::ZERO).unwrap();
    let assert_visible = |tester: &FretTester| {
        let layer = tester
            .tree
            .layers()
            .paint_order_in(tester.root())
            .find(|layer| layer.kind == LayerKind::Tooltip)
            .unwrap();
        assert_eq!(
            tester
                .tree
                .text_content(tester.tree.children(layer.root)[0])
                .map(|text| text.as_str()),
            Some("Open document settings")
        );
    };

    tester.hover(&Finder::Key("custom"), true).unwrap();
    tester.pump(Duration::from_millis(500)).unwrap();
    assert_visible(&tester);
    tester.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [342.0, 400.0]));
    tester.pump(Duration::from_secs(1)).unwrap();
    assert!(
        tester
            .tree
            .layers()
            .paint_order_in(tester.root())
            .next()
            .is_none()
    );

    key(&mut tester, KeyCode::Tab);
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(tester.tree.focused(), Some(keyed(&tester, "custom")));
    assert_visible(&tester);
    key(&mut tester, KeyCode::Tab);
    assert_eq!(tester.tree.focused(), Some(keyed(&tester, "after")));
}

#[test]
fn app_button_variants_press_immediately_and_keep_legible_affordances() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut tester = mount(
            "app",
            theme,
            r#"@fret(1)

import "@fret_ui/app/core"
"#,
            r#"
            Button &solid(label: "Apply")
            Button &secondary(label: "Secondary", variant: .Secondary)
            Button &outline(label: "Outline", variant: .Outline)
            Button &ghost(label: "Ghost", variant: .Ghost, size: .Lg)
            Button &danger(label: "Delete", variant: .Destructive)
            Button &danger_solid(label: "Purge", variant: .DestructiveSolid)
            "#,
            DataStore::new(),
        );
        tester.pump(Duration::ZERO).unwrap();
        let ghost = only(
            &tester,
            Finder::Label("Ghost").and(Finder::Role(SemanticsRole::Button)),
        );
        assert_eq!(tester.tree.bounds(ghost).unwrap().height, 36.0);
        let outline = only(
            &tester,
            Finder::Label("Outline").and(Finder::Role(SemanticsRole::Button)),
        );
        let outline_style = tester.tree.style(outline).unwrap();
        let resting_minimum = if theme == "high-contrast" { 3.0 } else { 1.12 };
        assert!(
            contrast_over(outline_style.border_color, outline_style.background) >= resting_minimum
        );
        let secondary = only(
            &tester,
            Finder::Label("Secondary").and(Finder::Role(SemanticsRole::Button)),
        );
        let secondary_style = tester.tree.style(secondary).unwrap();
        let palette = registry_palette("app", theme);
        if theme == "dark" {
            assert_ne!(outline_style.background, palette("$surface.raised"));
        }
        if theme == "high-contrast" {
            assert_eq!(secondary_style.border_color, palette("$border.subtle"));
        } else {
            assert_eq!(secondary_style.border_color.a, 0.0);
        }
        assert_ne!(secondary_style.background, outline_style.background);

        for (which, label) in [
            ("solid", "Apply"),
            ("secondary", "Secondary"),
            ("outline", "Outline"),
            ("ghost", "Ghost"),
            ("danger", "Delete"),
            ("danger_solid", "Purge"),
        ] {
            let finder = Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
            let id = only(&tester, &finder);
            let point = center(&tester, id);
            let caption = tester.tree.children(id)[0];
            let button = PointerButton::Primary;
            let assert_paint = |tester: &FretTester| {
                let style = tester.tree.style(id).unwrap();
                let ink = tester.tree.style(caption).unwrap().text_color;
                let raised = palette("$surface.raised");
                let fill = crate::craft_harness::composite_over(style.background, raised);
                assert!(
                    contrast_over(ink, fill) >= 4.5,
                    "{theme}/{which} state {:?} ink {ink:?} over {fill:?}",
                    tester.tree.pseudo_state(id)
                );
                match which {
                    "ghost" => {
                        if theme != "high-contrast" {
                            assert_eq!(style.border_color.a, 0.0);
                        }
                    }
                    "danger" => {
                        assert_eq!(style.border_width, 1.0);
                        if theme == "high-contrast" {
                            assert!(
                                contrast_over(style.border_color, raised) >= 3.0,
                                "{theme}/{which}"
                            );
                        } else {
                            assert_eq!(style.border_color.a, 0.0, "{theme}/{which}");
                        }
                    }
                    "danger_solid" => {
                        assert_eq!(style.border_width, 1.0);
                        assert!(
                            contrast_over(style.border_color, raised) >= 3.0,
                            "{theme}/{which}"
                        );
                    }
                    "solid" => {
                        assert!(
                            contrast_over(style.background, raised) >= 3.0,
                            "{theme}/{which}"
                        );
                        assert_eq!(style.border_color, style.background);
                    }
                    _ => {}
                }
            };
            assert_paint(&tester);
            if which == "danger_solid" {
                let style = tester.tree.style(id).unwrap();
                assert_eq!(style.background, palette("$status.danger-solid"));
                assert_eq!(
                    tester.tree.style(caption).unwrap().text_color,
                    palette("$status.danger-on-solid")
                );
            } else if which == "danger" {
                let style = tester.tree.style(id).unwrap();
                assert_eq!(style.background, palette("$status.danger-tint"));
                assert_eq!(
                    tester.tree.style(caption).unwrap().text_color,
                    palette("$status.danger-ink")
                );
            }
            tester.hover(&finder, true).unwrap();
            tester.pump(Duration::ZERO).unwrap();
            tester.pump(Duration::from_millis(120)).unwrap();
            assert_paint(&tester);
            let hovered = tester.tree.style(id).unwrap().background;
            if which == "outline" {
                assert_eq!(
                    tester.tree.style(id).unwrap().border_color,
                    palette(if theme == "high-contrast" {
                        "$border.strong"
                    } else {
                        "$border.outline"
                    })
                );
            }
            tester.dispatch(PointerPhase::Down(button).at(PointerId::Mouse, point));
            tester.pump(Duration::ZERO).unwrap();
            let pressed = tester.tree.style(id).unwrap().background;
            assert_ne!(pressed, hovered, "{theme}/{which}: delayed press");
            assert_paint(&tester);
            tester.dispatch(PointerPhase::Up(button).at(PointerId::Mouse, point));
        }
    }
}

#[test]
fn wave2c_dialog_embedded_confirm_dialog_root_style_and_icon_button_regressions() {
    use fret_core::layout::{AxisSizing, ContainerTopology};

    // 1. Embedded Dialog renders inline (not modal), toggles via `open`, and ConfirmDialog
    //    retains its full-width column layout (`W138` + `W140` regression).
    let mut store = DataStore::new();
    let open = store.path("embedded_open");
    let confirm_open = store.path("confirm_open");
    assert!(store.set(open, true.into()));
    assert!(store.set(confirm_open, false.into()));
    let mut ui = mount(
        "app",
        "dark",
        r#"
        import "@fret_ui/app/core"
        extern embedded_open: Bool
        extern confirm_open: Bool
        action confirmed()
        "#,
        r#"
Dialog(
    open <=> embedded_open,
    presentation: .Embedded,
    title: "Inline settings",
    description: "Embedded panel body",
    show_cancel: true,
    show_confirm: true,
) {
    on confirm => emit confirmed()
}
ConfirmDialog(open <=> confirm_open, title: "Archive project")
"#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let dialog_root = keyed(&ui, "dialog");
    let panel = keyed(&ui, "dialog_panel");
    assert!(
        ui.with_mount(|_, _, base, _| base.control(dialog_root).is_none())
            .unwrap(),
        "embedded Dialog should mount a plain inline box instead of a modal dialog controller"
    );
    assert!(
        ui.tree.layers().paint_order().next().is_none() && ui.tree.layer_surface(panel).is_none(),
        "embedded Dialog panel must render inline, not in a modal overlay layer"
    );
    let panel_bounds = ui.tree.bounds(panel).unwrap();
    assert!(
        panel_bounds.width > 100.0 && panel_bounds.height > 40.0,
        "embedded Dialog panel must have visible inline bounds: {panel_bounds:?}"
    );
    let confirm = Finder::Label("Save changes")
        .and(Finder::Role(SemanticsRole::Button))
        .within(Finder::Id(panel));
    let confirm_btn = only(&ui, &confirm);
    ui.click(&confirm, true).unwrap();
    let actions = ui.take_output().into_actions();
    assert!(
        actions.iter().any(
            |action| matches!(action, UiAction::Trigger { source, .. } if *source == confirm_btn)
        ),
        "clicking embedded dialog confirm button should emit confirm action: {actions:?}"
    );

    let confirm_root = keyed(&ui, "confirm_dialog");
    let confirm_style = ui.tree.style(confirm_root).unwrap();
    assert_eq!(
        confirm_style.w,
        Some(AxisSizing::Length(Length::Percent(100.0)))
    );
    assert_eq!(confirm_style.topology, Some(ContainerTopology::Col));

    // Closing `embedded_open` unmounts the inline panel (only ConfirmDialog's parked panel remains).
    assert!(ui.store.set(open, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.find_by_key(dialog_root, "dialog_panel").is_none(),
        "embedded Dialog panel should hide when `open` becomes false"
    );

    // 2. `Button(size: Icon)` with a prefix slot hides the inner text caption while preserving
    //    its accessible label, whereas `Button(size: Icon)` without icon slots keeps fallback text
    //    (`W138` lowercase `size != icon` regression).
    let mut ui = mount(
        "app",
        "dark",
        r#"import "@fret_ui/app/core""#,
        r#"
Button(label: "Close panel", size: .Icon, variant: .Ghost, test_id: "icon_with_prefix") {
    fill prefix {
        frame(w: 14px, h: 14px)
    }
}
Button(label: "Fallback", size: .Icon, variant: .Outline, test_id: "icon_fallback")
"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let with_prefix = only(&ui, Finder::TestId("icon_with_prefix"));
    let prefix_bounds = ui.tree.bounds(with_prefix).unwrap();
    assert_eq!(
        prefix_bounds.width, prefix_bounds.height,
        "icon-size button should be square: {prefix_bounds:?}"
    );
    let has_text_descendant = |root: NodeId| {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if matches!(ui.tree.kind(node), Some(NodeKind::Text(_))) {
                return true;
            }
            stack.extend_from_slice(ui.tree.children(node));
        }
        false
    };
    assert!(
        !has_text_descendant(with_prefix),
        "Button(size: Icon) with prefix slot must suppress the visible caption text"
    );
    assert_eq!(
        only(
            &ui,
            Finder::Label("Close panel").and(Finder::Role(SemanticsRole::Button))
        ),
        with_prefix
    );
    let fallback = only(&ui, Finder::TestId("icon_fallback"));
    assert!(
        has_text_descendant(fallback),
        "Button(size: Icon) without prefix/suffix slots should retain fallback caption text"
    );
}

#[test]
fn standalone_gallery_filters_recent_exports_without_a_host_store() {
    let mut ui = crate::fixtures::mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)
        import { Gallery } from "@fret_ui/app/gallery"
        export component Fixture() {
            col(w: 100vw, h: 100vh) { Gallery(show_palette: false) }
        }
        "#
        .to_owned(),
        (1280.0, 880.0),
        DataStore::new(),
    );
    let combo = only(
        &ui,
        Finder::Role(SemanticsRole::ComboBox).and(Finder::Label("Recent export filter")),
    );
    let root = ui.root();
    let _ = ui.tree.scroll_into_view(root, combo);
    ui.pump(Duration::ZERO).unwrap();
    ui.click(&Finder::Id(combo), true).unwrap();
    ui.pump(Duration::from_millis(200)).unwrap();
    let control = ui
        .base
        .control(combo)
        .unwrap_or_else(|| ui.base.part_owner(combo).unwrap().control());
    let search = ui
        .base
        .state(control)
        .unwrap()
        .part(fret_base::PartId("input"))
        .unwrap();
    assert_eq!(ui.tree.focused(), Some(search));
    assert!(ui.dispatch(InputEvent::TextCommit("draft".into())).consumed);
    ui.pump(Duration::ZERO).unwrap();
    key(&mut ui, KeyCode::Arrow(fret_core::NavDirection::Down));
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::from_millis(200)).unwrap();
    let visible = |text| {
        ui.tree.node_ids().any(|node| {
            ui.tree.eligibility(node).is_painted()
                && ui
                    .tree
                    .text_content(node)
                    .is_some_and(|value| value.as_str() == text)
        })
    };
    assert!(visible("JPEG · 960 × 540"));
    assert!(!visible("PNG · 1920 × 1080"));
}

#[test]
fn breadcrumb_wraps_complete_segments_and_clips_long_links() {
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app""#,
        r#"
        Breadcrumb(w: 132px, interactive: true, items: [
            { id: 1, label: "Workspace" },
            { id: 2, label: "An exceptionally long breadcrumb segment" },
            { id: 3, label: "Current page" },
        ])
    "#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let nav = only(&ui, Finder::Role(SemanticsRole::Navigation));
    let link = |label| {
        only(
            &ui,
            Finder::Key("breadcrumb-link")
                .and(Finder::Label(label))
                .within(Finder::Id(nav)),
        )
    };
    let first = link("Workspace");
    let second = link("An exceptionally long breadcrumb segment");
    let pair = ui.tree.parent(second).unwrap();
    assert_ne!(pair, nav);
    let [chevron, link] = *ui.tree.children(pair) else {
        panic!("A wrapped segment must contain its own separator and link")
    };
    assert_eq!(link, second);
    let bounds = |node| ui.tree.visual_bounds(node).unwrap();
    let (nav, first, second, chevron) =
        (bounds(nav), bounds(first), bounds(second), bounds(chevron));
    assert!(second.y >= first.y + first.height);
    assert!(chevron.y < second.y + second.height && chevron.y + chevron.height > second.y);
    assert!(chevron.x + chevron.width <= second.x + 0.01);
    assert!(second.x + second.width <= nav.x + nav.width + 0.01);
    let caption = ui.tree.children(link)[0];
    let caption = bounds(caption);
    assert!(caption.width > 0.0 && caption.x + caption.width <= second.x + second.width + 0.01);
}

#[test]
fn carousel_pages_match_dots_status_and_visible_slides_at_both_limits() {
    let mut ui = crate::craft_harness::SceneBuilder::new(
        r#"@fret(1)
import { Carousel } from "@fret_ui/app/core"
export component Scene() {
    state page: Int = 1
    col(w: 520dp, h: 148dp, pad: 16dp, bg: #FFFFFF) {
        Carousel(page <=> page, slides_per_page: 2, slides_per_move: 1, slides: [
            { id: 7u64, label: "Atlas" }, { id: 19u64, label: "Orion" },
            { id: 4u64, label: "Nova" }, { id: 31u64, label: "Horizon" },
        ])
    }
}"#,
        [520, 148],
    )
    .mount();
    let previous = part(&ui, "previous");
    let next = part(&ui, "next");
    for (step, page) in [1, 2, 3, 2, 1].into_iter().enumerate() {
        assert_eq!(parts(&ui, "dot").count(), 3);
        assert_eq!(
            ui.tree.text_content(part(&ui, "status")).unwrap().as_str(),
            format!("{page} / 3")
        );
        let mut slides = parts(&ui, "slide")
            .filter(|&node| ui.tree.eligibility(node).is_painted())
            .collect::<Vec<_>>();
        slides.sort_by(|&a, &b| {
            ui.tree
                .visual_bounds(a)
                .unwrap()
                .x
                .total_cmp(&ui.tree.visual_bounds(b).unwrap().x)
        });
        let visible = slides
            .into_iter()
            .map(|node| {
                ui.tree
                    .authored_semantics(node)
                    .unwrap()
                    .label
                    .as_deref()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            visible,
            ["Atlas", "Orion", "Nova", "Horizon"][page - 1..page + 1]
        );
        for (button, disabled) in [(previous, page == 1), (next, page == 3)] {
            assert_eq!(
                ui.tree.pseudo_state(button).contains(PseudoState::DISABLED),
                disabled
            );
        }
        if step == 0 {
            capture_projection(&ui, "carousel-3-dots.png");
        }
        if step == 4 {
            break;
        }
        let target = if step >= 2 { previous } else { next };
        ui.click(&Finder::Id(target), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
    }
}

#[test]
fn p32_button_a11y_forwarding_and_hold_parts() {
    use fret_core::{ActiveInputDevice, Direction, semantics::AriaCurrent};

    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
        action fired() = "test.fired""#,
        r#"
        Button(
            label: "Menu",
            a11y_label: "Open menu",
            a11y_keyshortcuts: "Control+M",
            aria_expanded: true,
            aria_current: .Page,
        ) {
            on activate => emit fired()
        }
        Button(
            label: "Purge",
            hold_duration: 100ms,
            a11y_label: "Hold to purge",
            a11y_keyshortcuts: "Shift+Delete",
            aria_expanded: false,
            aria_current: .Step,
            cancel_threshold: 8dp,
            decay_rate: 1.5,
            hold_key: "e",
        ) as part hold_surface = surface {
            on activate => emit fired()
        }
        "#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.mounted().unwrap().part(part(&ui, "hold_surface")) == Some("hold_surface")
            || part(&ui, "hold_surface") != ui.root()
    );

    let menu_btn = only(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Open menu")),
    );
    let menu_sem = ui.tree.semantic_node(menu_btn).unwrap();
    let menu_props = menu_sem.properties.as_deref().unwrap();
    assert!(menu_sem.flags.contains(SemanticsFlags::EXPANDED));
    assert_eq!(menu_props.current, Some(AriaCurrent::Page));
    assert_eq!(menu_props.keyshortcuts.as_deref(), Some("Control+M"));

    let hold_btn = only(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Hold to purge")),
    );
    let hold_sem = ui.tree.semantic_node(hold_btn).unwrap();
    let hold_props = hold_sem.properties.as_deref().unwrap();
    assert!(hold_sem.flags.contains(SemanticsFlags::COLLAPSED));
    assert_eq!(hold_props.current, Some(AriaCurrent::Step));
    assert_eq!(hold_props.keyshortcuts.as_deref(), Some("Shift+Delete"));

    let fill = ui.tree.find_by_key(hold_btn, "hold_fill").unwrap();
    let ready = ui.tree.find_by_key(hold_btn, "hold_ready").unwrap();
    assert_eq!(ui.tree.transform(fill).unwrap_or_default().scale[0], 0.0);
    assert!(!ui.tree.eligibility(ready).is_painted());

    assert!(ui.tree.set_focus_in(ui.root(), hold_btn));
    let confirm = InputEvent::Confirm {
        device: ActiveInputDevice::Gamepad,
        seat: fret_core::SeatId::PRIMARY,
    };
    ui.dispatch(confirm);
    for _ in 0..4 {
        ui.pump(Duration::from_millis(50)).unwrap();
    }
    assert!(
        ui.tree
            .pseudo_state(hold_btn)
            .contains(PseudoState::CHECKED),
        "HoldButton trigger must set CHECKED when ready"
    );
    assert_eq!(
        ui.tree.semantic_node(hold_btn).unwrap().label.as_deref(),
        Some("Confirm again. Hold to purge")
    );
    assert!(ui.tree.eligibility(ready).is_painted());
    assert_eq!(ui.tree.transform(fill).unwrap().scale[0], 1.0);

    // Verify RTL pivot on HoldButton fill.
    let rtl_ui = crate::craft_harness::SceneBuilder::new(
        r#"@fret(1)
import { HoldButton } from "@fret_ui/app/core"
action fired() = "test.fired"
export component Scene() {
    col(w: 240dp, h: 80dp, pad: 12dp) {
        HoldButton(label: "Confirm", hold_duration: 100ms) { on activate => emit fired() }
    }
}"#,
        [240, 80],
    )
    .direction(Direction::Rtl)
    .mount();
    let rtl_fill = keyed(&rtl_ui, "hold_fill");
    assert_eq!(rtl_ui.tree.transform(rtl_fill).unwrap().origin[0], 1.0);
}

#[test]
fn p32_pin_input_invalid_required_and_numeric_ime() {
    use fret_core::text::{ImePurpose, InputMode};

    let mut store = DataStore::new();
    let secret = store.path("secret_pin");
    assert!(store.set_privacy(secret, PathPrivacy::Secret));
    assert!(store.set(secret, "".into()));
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
        extern secret_pin: String
        action submitted() = "form.submitted""#,
        r#"
        Form(show_submit: true) {
            on submit => emit submitted()
            grid(w: 100%, cols: [1fr, 1fr], gap: 8px) {
                PinInput(label: "OTP", length: 4, pattern: .Numeric, required: true, required_message: "OTP required")
                PinInput(label: "Alpha", length: 4, pattern: .Alphanumeric)
                SecretPinInput(value <=> secret_pin, label: "Vault", length: 4, pattern: .Numeric, required: true)
                SecretPinInput(value <=> secret_pin, label: "VaultErr", length: 4, error: "Invalid vault code")
            }
        }
        "#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let otp = only(
        &ui,
        Finder::Label("OTP").and(Finder::Role(SemanticsRole::TextInput)),
    );
    let alpha = only(
        &ui,
        Finder::Label("Alpha").and(Finder::Role(SemanticsRole::TextInput)),
    );
    let vault = Finder::Role(SemanticsRole::TextInput)
        .find(&ui.snapshot())
        .into_iter()
        .find(|&node| {
            ui.tree
                .semantic_flags(node)
                .contains(SemanticsFlags::SECRET)
        })
        .expect("secret pin input");
    let edit_cfg = |id| ui.tree.text_edit(id).unwrap().config().unwrap();
    assert_eq!(edit_cfg(otp).ime_purpose, ImePurpose::Number);
    assert_eq!(edit_cfg(otp).input_mode, Some(InputMode::Numeric));
    assert_eq!(edit_cfg(alpha).ime_purpose, ImePurpose::Normal);
    assert_eq!(edit_cfg(alpha).input_mode, Some(InputMode::Text));
    assert_eq!(edit_cfg(vault).input_mode, Some(InputMode::Numeric));

    let submit = only(
        &ui,
        Finder::Label("Submit").and(Finder::Role(SemanticsRole::Button)),
    );
    ui.click(&Finder::Id(submit), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.take_output().actions().is_empty());
    let danger = registry_palette("app", "light")("$status.danger");
    assert!(
        ui.tree
            .semantic_flags(otp)
            .contains(SemanticsFlags::INVALID),
        "required PinInput editor must be invalid after empty submit"
    );
    let otp_stack = ui.tree.parent(otp).unwrap();
    let otp_slots: Vec<_> = parts(&ui, "slot")
        .filter(|&node| {
            std::iter::successors(Some(node), |&id| ui.tree.parent(id)).any(|id| id == otp_stack)
        })
        .collect();
    assert_eq!(otp_slots.len(), 4);
    for slot in otp_slots {
        assert_eq!(
            ui.tree.style(slot).unwrap().border_color,
            danger,
            "PinSlot must reflect controller .invalid"
        );
    }
    assert!(
        ui.tree.node_ids().any(|id| {
            ui.tree
                .text_content(id)
                .is_some_and(|t| t.as_str() == "OTP required")
        }),
        "required_message must surface on empty required PinInput submit"
    );
    // SecretPinInput stays firewall-opaque to emptiness (`!private` in form validation),
    // while `required` forwards to its inner Field and `error` still styles its slots.
    let vault_err = Finder::Role(SemanticsRole::TextInput)
        .find(&ui.snapshot())
        .into_iter()
        .find(|&node| {
            node != vault
                && ui
                    .tree
                    .semantic_flags(node)
                    .contains(SemanticsFlags::SECRET)
        })
        .expect("second secret pin input");
    let vault_err_stack = ui.tree.parent(vault_err).unwrap();
    let vault_err_slots: Vec<_> = parts(&ui, "slot")
        .filter(|&node| {
            std::iter::successors(Some(node), |&id| ui.tree.parent(id))
                .any(|id| id == vault_err_stack)
        })
        .collect();
    assert_eq!(vault_err_slots.len(), 4);
    for slot in vault_err_slots {
        assert_eq!(ui.tree.style(slot).unwrap().border_color, danger);
    }
}

#[test]
fn p32_search_input_standalone_and_field_invalid() {
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
        action submitted() = "form.submitted""#,
        r#"
        SearchInput(label: "Standalone", invalid: true)
        Form(show_submit: true) {
            on submit => emit submitted()
            Field(label: "Wrapped", required: true) {
                SearchInput(label: "Wrapped search") as part input = input
            }
        }
        "#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let danger = registry_palette("app", "light")("$status.danger");
    let standalone = only(
        &ui,
        Finder::Label("Standalone").and(Finder::Role(SemanticsRole::SearchBox)),
    );
    let standalone_frame = ui.tree.parent(standalone).unwrap();
    assert!(
        ui.tree
            .semantic_flags(standalone)
            .contains(SemanticsFlags::INVALID)
    );
    assert_eq!(
        ui.tree.style(standalone_frame).unwrap().border_color,
        danger
    );

    let wrapped = only(
        &ui,
        Finder::Label("Wrapped search").and(Finder::Role(SemanticsRole::SearchBox)),
    );
    let wrapped_frame = ui.tree.parent(wrapped).unwrap();
    let submit = only(
        &ui,
        Finder::Label("Submit").and(Finder::Role(SemanticsRole::Button)),
    );
    ui.click(&Finder::Id(submit), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.pseudo_state(wrapped).contains(PseudoState::INVALID),
        "Field-wrapped SearchInput must preserve controller .invalid"
    );
    assert_eq!(ui.tree.style(wrapped_frame).unwrap().border_color, danger);
}

#[test]
fn p32_toggle_icon_size_and_checked_pressed_contrast() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut ui = mount(
            "app",
            theme,
            r#"import "@fret_ui/app/core""#,
            r#"
            Toggle(label: "Mute", size: .Icon) {
                fill prefix { frame(w: 14px, h: 14px) }
            }
            Toggle(label: "Fallback", size: .Icon)
            Toggle(label: "Pinned", checked: true)
            "#,
            DataStore::new(),
        );
        ui.pump(Duration::ZERO).unwrap();
        let has_text = |root: NodeId| {
            let mut stack = vec![root];
            while let Some(node) = stack.pop() {
                if matches!(ui.tree.kind(node), Some(NodeKind::Text(_))) {
                    return true;
                }
                stack.extend_from_slice(ui.tree.children(node));
            }
            false
        };
        let icon_only = only(
            &ui,
            Finder::Label("Mute").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(!has_text(icon_only));
        let fallback = only(
            &ui,
            Finder::Label("Fallback").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(has_text(fallback));

        let pinned = only(
            &ui,
            Finder::Label("Pinned").and(Finder::Role(SemanticsRole::Button)),
        );
        let caption = ui.tree.children(pinned)[0];
        let min_ratio = if theme == "high-contrast" { 7.0 } else { 4.5 };
        let rest_bg = ui.tree.style(pinned).unwrap().background;
        assert_eq!(rest_bg, registry_palette("app", theme)("$surface.elevated"));
        ui.hover(&Finder::Id(pinned), true).unwrap();
        // Resolve hover at t=0 before advancing the transition clock.
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(80)).unwrap();
        let hover_bg = ui.tree.style(pinned).unwrap().background;
        let hover_fg = ui.tree.node_foreground(caption);
        assert_ne!(hover_bg, rest_bg, "{theme}");
        assert!(
            contrast_over(hover_fg, hover_bg) >= min_ratio,
            "{theme} checked+hover {:.2}:1",
            contrast_over(hover_fg, hover_bg)
        );
        let pt = center(&ui, pinned);
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
        ui.pump(Duration::ZERO).unwrap();
        let press_bg = ui.tree.style(pinned).unwrap().background;
        let press_fg = ui.tree.node_foreground(caption);
        assert_ne!(press_bg, hover_bg, "{theme}");
        assert!(
            contrast_over(press_fg, press_bg) >= min_ratio,
            "{theme} checked+pressed {:.2}:1",
            contrast_over(press_fg, press_bg)
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    }
}

#[test]
fn p32_value_controls_emit_change_on_readonly_bindings() {
    let mut store = DataStore::new();
    for (k, v) in [
        ("cb", UiValue::Bool(false)),
        ("sw", UiValue::Bool(false)),
        ("sl", UiValue::F64(10.0)),
        (
            "rs",
            UiValue::from(vec![UiValue::F64(20.0), UiValue::F64(80.0)]),
        ),
        ("rt", UiValue::F64(2.0)),
        ("nf", UiValue::F64(5.0)),
        ("pin", UiValue::from("")),
    ] {
        let p = store.path(k);
        assert!(store.set(p, v));
    }
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
        extern readonly cb: Bool?
        extern readonly sw: Bool
        extern readonly sl: Number
        extern readonly rs: List<Number>
        extern readonly rt: Number
        extern readonly nf: Number?
        extern readonly pin: String
        action on_cb(Bool?) = "cb"
        action on_sw(Bool) = "sw"
        action on_sl(Number) = "sl"
        action on_rs(List<Number>) = "rs"
        action on_rt(Number) = "rt"
        action on_nf(Number?) = "nf"
        action on_pin(String) = "pin""#,
        r#"
        Checkbox(label: "Agree", checked: cb) { on change(v) => emit on_cb(v) }
        Switch(label: "Sync", checked: sw) { on change(v) => emit on_sw(v) }
        Slider(label: "Gain", value: sl, min: 0, max: 100, step: 5, large_step: 20) { on change(v) => emit on_sl(v) }
        RangeSlider(label: "Band", value: rs, min: 0, max: 100, step: 5, large_step: 25) { on change(v) => emit on_rs(v) }
        Rating(a11y_label: "Score", value: rt) { on change(v) => emit on_rt(v) }
        NumberField(label: "Qty", value: nf, min: 0, max: 10, step: 1) { on change(v) => emit on_nf(v) }
        PinInput(label: "Code", value: pin, length: 4) { on change(v) => emit on_pin(v) }
        "#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let take_trigger = |ui: &mut FretTester, expected_name: &str| {
        let actions = ui.take_output().into_actions();
        actions
            .into_iter()
            .find_map(|a| match a {
                UiAction::Trigger {
                    action, payload, ..
                } if ui.store.action_interner().resolve(action) == Some(expected_name) => payload,
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected trigger `{expected_name}`"))
    };

    ui.click(
        &Finder::Label("Agree").and(Finder::Role(SemanticsRole::CheckBox)),
        true,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(take_trigger(&mut ui, "cb"), UiValue::Bool(true));

    ui.click(
        &Finder::Label("Sync").and(Finder::Role(SemanticsRole::Switch)),
        true,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(take_trigger(&mut ui, "sw"), UiValue::Bool(true));

    let gain = only(
        &ui,
        Finder::Label("Gain").and(Finder::Role(SemanticsRole::Slider)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), gain));
    key(&mut ui, KeyCode::PageUp);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(take_trigger(&mut ui, "sl"), UiValue::F64(30.0));

    let band_low = only(
        &ui,
        Finder::Label("Minimum").and(Finder::Role(SemanticsRole::Slider)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), band_low));
    key(&mut ui, KeyCode::PageUp);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        take_trigger(&mut ui, "rs"),
        UiValue::from(vec![UiValue::F64(45.0), UiValue::F64(80.0)])
    );

    let score = only(
        &ui,
        Finder::Label("Score").and(Finder::Role(SemanticsRole::Slider)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), score));
    key(&mut ui, KeyCode::Arrow(fret_core::NavDirection::Right));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(take_trigger(&mut ui, "rt"), UiValue::F64(3.0));

    let inc = part(&ui, "increase");
    ui.click(&Finder::Id(inc), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(take_trigger(&mut ui, "nf"), UiValue::F64(6.0));

    let code = only(
        &ui,
        Finder::Label("Code").and(Finder::Role(SemanticsRole::TextInput)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), code));
    assert!(ui.dispatch(InputEvent::TextCommit("7".into())).consumed);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(take_trigger(&mut ui, "pin"), UiValue::from("7"));
}

#[test]
fn p32_input_textarea_password_number_switch_rating_skeleton_props() {
    use fret_core::text::{EnterKeyHint, ImePurpose, InputMode};

    let mut store = DataStore::new();
    let pw = store.path("pw");
    assert!(store.set_privacy(pw, PathPrivacy::Secret));
    assert!(store.set(pw, "abc".into()));
    let mut ui = crate::craft_harness::SceneBuilder::new(
        r#"@fret(1)
import "@fret_ui/app/core"
extern pw: String
action input_sub() = "input.sub"
action area_sub() = "area.sub"
action form_sub() = "form.sub"
export component Scene() {
    state note: String = ""
    state title: String = "hello"
    state sw: Bool = false
    state qty: Number? = 3
    col(w: 600dp, h: 900dp, pad: 12dp, gap: 6dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Input(
            label: "Email",
            value <=> title,
            max_length: 4,
            select_all_on_focus: true,
            input_mode: .Email,
            ime_purpose: .Email,
            enter_key_hint: .Send,
        ) {
            on submit => emit input_sub()
        }
        Form(show_submit: true) {
            on submit => emit form_sub()
            Input(label: "Plain")
        }
        TextArea(label: "Bio", value <=> note, required: true, max_length: 5, height: 64dp) {
            on submit => emit area_sub()
        }
        PasswordInput(label: "Key", value <=> pw, read_only: true, max_length: 6, required: true)
        NumberField(label: "Count", value <=> qty, integer: true, wheel_adjust: true, wheel_focus_required: true, autofocus: true) as part num_frame = frame
        Switch(label: "NoEnter", checked <=> sw, enter_activates: false)
        Rating(a11y_label: "Stars", invalid: true) as part rating_root = root
        Skeleton(key: "skel", w: 120dp, h: 20dp)
    }
}"#,
        [640, 920],
    )
    .store(store)
    .mount();
    ui.pump(Duration::ZERO).unwrap();

    let email = only(
        &ui,
        Finder::Label("Email").and(Finder::Role(SemanticsRole::TextInput)),
    );
    let cfg = ui.tree.text_edit(email).unwrap().config().unwrap();
    assert_eq!(cfg.max_length, Some(4));
    assert!(cfg.select_all_on_focus);
    assert_eq!(cfg.input_mode, Some(InputMode::Email));
    assert_eq!(cfg.ime_purpose, ImePurpose::Email);
    assert_eq!(cfg.enter_key_hint, Some(EnterKeyHint::Send));
    assert!(ui.tree.set_focus_in(ui.root(), email));
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.take_output().actions().iter().any(|a| matches!(a, UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("input.sub"))));

    // Unsubscribed Input inside Form still submits Form on Enter.
    let plain = only(
        &ui,
        Finder::Label("Plain").and(Finder::Role(SemanticsRole::TextInput)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), plain));
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.take_output().actions().iter().any(|a| matches!(a, UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("form.sub"))));

    // PasswordInput read_only + .readonly on frame + max_length.
    let pw_input = keyed(&ui, "password_input");
    assert!(
        ui.tree
            .semantic_flags(pw_input)
            .contains(SemanticsFlags::SECRET)
    );
    let pw_frame = keyed(&ui, "password_frame");
    assert!(
        ui.tree
            .pseudo_state(pw_input)
            .contains(PseudoState::READ_ONLY)
    );
    assert_ne!(
        ui.tree.style(pw_frame).unwrap().background,
        registry_palette("app", "light")("$surface.input"),
        "password_frame must mirror .readonly background from its editor via @visual_from"
    );
    assert_eq!(
        ui.tree
            .text_edit(pw_input)
            .unwrap()
            .config()
            .unwrap()
            .max_length,
        Some(6)
    );

    // TextArea max_length + forward_focus on frame padding click + submit.
    let bio = only(
        &ui,
        Finder::Label("Bio").and(Finder::Role(SemanticsRole::MultilineTextInput)),
    );
    assert_eq!(
        ui.tree.text_edit(bio).unwrap().config().unwrap().max_length,
        Some(5)
    );
    let bio_frame = keyed(&ui, "text_area_frame");
    let bio_bounds = ui.tree.visual_bounds(bio_frame).unwrap();
    // Click inside the left padding strip (avoiding the rounded top-left corner).
    let frame_edge = [bio_bounds.x + 4.0, bio_bounds.y + bio_bounds.height * 0.5];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, frame_edge));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, frame_edge));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(bio));

    // NumberField part frame exists.
    assert_eq!(part(&ui, "num_frame"), keyed(&ui, "number_frame"));

    // Switch enter_activates: false.
    let sw = only(
        &ui,
        Finder::Label("NoEnter").and(Finder::Role(SemanticsRole::Switch)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), sw));
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    assert!(!ui.tree.pseudo_state(sw).contains(PseudoState::CHECKED));

    // Rating invalid outline and exported root part.
    let rating_root = part(&ui, "rating_root");
    assert_eq!(
        rating_root,
        only(
            &ui,
            Finder::Label("Stars").and(Finder::Role(SemanticsRole::Slider))
        )
    );
    assert_eq!(ring_width(&ui, rating_root), 1.0);
    assert_eq!(
        ui.tree
            .style(rating_root)
            .unwrap()
            .decoration
            .unwrap()
            .ring_color,
        registry_palette("app", "light")("$status.danger")
    );

    // Skeleton pauses under reduced motion (SceneBuilder default) and loops infinitely otherwise.
    let skel = keyed(&ui, "skel");
    assert!(!ui.tree.animation_running(skel));
    let mut anim_ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core""#,
        r#"Skeleton(key: "skel_anim", w: 120dp, h: 20dp)"#,
        DataStore::new(),
    );
    anim_ui.pump(Duration::ZERO).unwrap();
    let skel_anim = keyed(&anim_ui, "skel_anim");
    assert!(anim_ui.tree.animation_running(skel_anim));
    anim_ui.pump(Duration::from_secs(5)).unwrap();
    assert!(anim_ui.tree.animation_running(skel_anim));
}

#[test]
fn readonly_open_disclosure_does_not_poison_descendant_controls() {
    let mut store = DataStore::new();
    let open = store.path("open");
    let expanded = store.path("expanded");
    let note = store.path("note");
    assert!(store.set(open, true.into()));
    assert!(store.set(expanded, 1u64.into()));
    assert!(store.set(note, "hello".into()));
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
extern readonly open: Bool = "open"
extern readonly expanded: RowKey? = "expanded"
extern note: String = "note""#,
        r#"
Collapsible(label: "Section", open: open, reveal_duration: 0ms) {
    text_input(key: "child_input", value <=> note, w: 160dp, h: 32dp)
}
Accordion(
    items: [{ id: 1u64, label: "One" }],
    expanded: expanded,
    reveal_duration: 0ms,
) {
    fill content {
        text_input(key: "acc_input", value <=> note, w: 160dp, h: 32dp)
    }
}
"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    for name in ["child_input", "acc_input"] {
        let input = keyed(&ui, name);
        assert!(
            !ui.tree.pseudo_state(input).contains(PseudoState::READ_ONLY),
            "{name} should not inherit READ_ONLY from a read-only disclosure open/expanded binding"
        );
    }
    let input = keyed(&ui, "child_input");
    assert!(ui.tree.set_focus_in(ui.root(), input));
    assert!(ui.dispatch(InputEvent::TextCommit("!".into())).consumed);
}

#[test]
fn outliner_rename_cancels_on_blur_and_preserves_blur_commit() {
    let mut store = DataStore::new();
    let editing = store.path("editing");
    let commit_draft = store.path("commit_draft");
    assert!(store.set(editing, true.into()));
    assert!(store.set(commit_draft, "before".into()));
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
extern editing: Bool = "editing"
extern commit_draft: String = "commit_draft"
action renamed(String)
action cancelled(RowKey)
action blurred()"#,
        r#"
OutlinerRow(row_key: 7u64, label: "Cube", editing: editing) {
    on rename(_, next) => emit renamed(next)
    on cancel_rename(key) => emit cancelled(key)
}
text_input(key: "blur_commit", value <=> commit_draft using .blur, w: 160dp, h: 28dp) {
    on blur => emit blurred()
}
frame(key: "sink", w: 40dp, h: 28dp, focus_mode: .all)
"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    let editor = only(
        &ui,
        Finder::Label("Object name").and(Finder::Role(SemanticsRole::TextInput)),
    );
    let sink = keyed(&ui, "sink");
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    let _ = ui.take_output();

    // Moving focus away cancels the active rename session.
    assert!(ui.tree.set_focus_in(ui.root(), sink));
    ui.pump_until_settled().unwrap();
    let actions = ui.take_output().into_actions();
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger {
                payload: Some(UiValue::U64(7)),
                ..
            }
        )),
        "expected cancel_rename(7) on blur, got {actions:?}"
    );

    // Submitting and unmounting RenameEditor must not emit a spurious cancel_rename.
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    let _ = ui.take_output();
    key(&mut ui, KeyCode::Enter);
    let actions = ui.take_output().into_actions();
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { payload: Some(UiValue::Str(s)), .. } if s.as_ref() == "Cube"
        )),
        "expected rename('Cube'), got {actions:?}"
    );
    assert!(ui.store.set(editing, false.into()));
    ui.pump_until_settled().unwrap();
    let after_unmount = ui.take_output().into_actions();
    assert!(
        !after_unmount.iter().any(|action| matches!(
            action,
            UiAction::Trigger {
                payload: Some(UiValue::U64(7)),
                ..
            }
        )),
        "unexpected cancel_rename after unmount: {after_unmount:?}"
    );

    // CommitPolicy::Blur still commits before/alongside EventKind::Blur.
    let blur_commit = keyed(&ui, "blur_commit");
    assert!(ui.tree.set_focus_in(ui.root(), blur_commit));
    let len = ui.tree.text_edit(blur_commit).unwrap().draft().len();
    let _ = ui.tree.set_text_selection_utf16(blur_commit, [0, len]);
    assert!(ui.dispatch(InputEvent::TextCommit("after".into())).consumed);
    let _ = ui.take_output();
    assert!(ui.tree.set_focus_in(ui.root(), sink));
    ui.pump_until_settled().unwrap();
    let blur_actions = ui.take_output().into_actions();
    assert!(
        blur_actions.iter().any(|action| matches!(
            action,
            UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::Str(s)), phase: EditPhase::Commit, .. }
                if *path == commit_draft && s.as_ref() == "after"
        )),
        "expected CommitPolicy::Blur commit, got {blur_actions:?}"
    );
    assert!(
        blur_actions
            .iter()
            .any(|action| matches!(action, UiAction::Trigger { .. })),
        "expected blur action alongside commit, got {blur_actions:?}"
    );
}

#[test]
fn autocomplete_local_filter_false_keeps_non_matching_options_visible() {
    for (local_filter, expected_visible) in [(false, 2usize), (true, 0usize)] {
        let mut store = DataStore::new();
        let query = store.path("query");
        assert!(store.set(query, "".into()));
        let body = format!(
            r#"Autocomplete(
    items: [{{ id: 1u64, label: "Alpha" }}, {{ id: 2u64, label: "Beta" }}],
    local_filter: {local_filter},
    open: true,
    value <=> query,
)"#
        );
        let mut ui = mount(
            "app",
            "light",
            r#"import "@fret_ui/app/core"
extern query: String = "query""#,
            &body,
            store,
        );
        ui.pump_until_settled().unwrap();
        let input = only(&ui, Finder::Role(SemanticsRole::ComboBox));
        assert!(ui.tree.set_focus_in(ui.root(), input));
        assert!(ui.dispatch(InputEvent::TextCommit("zzz".into())).consumed);
        ui.pump_until_settled().unwrap();
        let visible = parts(&ui, "option")
            .filter(|&node| ui.tree.eligibility(node).is_painted())
            .count();
        assert_eq!(visible, expected_visible, "local_filter={local_filter}");
    }
}

#[test]
fn tabs_dirty_indicator_renders_only_for_dirty_tabs() {
    let mut store = DataStore::new();
    let dirty = store.path("dirty");
    assert!(store.set(dirty, false.into()));
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
extern dirty: Bool = "dirty""#,
        r#"Tabs(items: [
    { id: 1u64, label: "Clean", dirty: false },
    { id: 2u64, label: "Draft", dirty: dirty },
])"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    assert_eq!(parts(&ui, "dirty_indicator").count(), 0);

    assert!(ui.store.set(dirty, true.into()));
    ui.pump_until_settled().unwrap();
    let indicators: Vec<_> = parts(&ui, "dirty_indicator").collect();
    assert_eq!(indicators.len(), 1);
    assert_eq!(
        ui.tree.state_attr(indicators[0], "data-dirty"),
        Some("true")
    );
}

#[test]
fn command_palette_disabled_reason_renders_only_when_set() {
    let mut store = DataStore::new();
    let disabled = store.path("disabled");
    assert!(store.set(disabled, true.into()));
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/core"
extern disabled: Bool = "disabled""#,
        r#"CommandPalette(
    presentation: .Embedded,
    open: true,
    items: [
        { id: 1u64, label: "Run" },
        { id: 2u64, label: "Delete", disabled: disabled, disabled_reason: "Select a layer first" },
    ],
)"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    let reasons: Vec<_> = parts(&ui, "disabled_reason").collect();
    assert_eq!(reasons.len(), 1);
    assert_eq!(
        ui.tree.text_content(reasons[0]).map(|text| text.as_str()),
        Some("Select a layer first")
    );

    // Re-enabling an item hides its stale disabled_reason without requiring callers to clear it.
    assert!(ui.store.set(disabled, false.into()));
    ui.pump_until_settled().unwrap();
    assert_eq!(parts(&ui, "disabled_reason").count(), 0);
}

#[test]
fn p49_rating_readout_tracks_hover_without_committing_and_keyboard_steps() {
    use crate::craft_harness::{SceneBuilder, capture_fixture, required_bounds, required_text};
    let source = r#"@fret(1)
import { AppTokens, Rating, light } from "@fret_ui/app"
export component Scene() {
    state score: Number = 2.0
    col(w: 100vw, h: 100vh, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Rating(value <=> score, show_value: true, allow_half: true)
    }
}"#;
    let mut ui = SceneBuilder::new(source, [280, 60]).mount();
    let root = only(&ui, Finder::Role(SemanticsRole::Slider));
    let readout = required_text(&ui, "2 / 5");
    let initial = required_bounds(&ui, readout);
    let bounds = required_bounds(&ui, root);
    let hover = |ui: &mut FretTester, x| {
        ui.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [x, bounds.y + 16.0],
            delta: [1.0, 0.0],
        });
        ui.pump(Duration::ZERO).unwrap();
    };
    hover(&mut ui, bounds.x + 104.0);
    assert_eq!(required_text(&ui, "3.5 / 5"), readout);
    assert_eq!(required_bounds(&ui, readout), initial);
    assert!(ui.take_output().actions().is_empty());
    capture_fixture(&mut ui, "rating-half.png");
    hover(&mut ui, 1.0);
    assert_eq!(required_text(&ui, "2 / 5"), readout);
    assert!(ui.tree.set_focus_in(ui.root(), root));
    key(
        &mut ui,
        KeyCode::Arrow(fret_core::input::NavDirection::Right),
    );
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(required_text(&ui, "2.5 / 5"), readout);
}

#[test]
fn p49_tag_error_reflows_and_retry_dispatches_once() {
    use crate::craft_harness::{SceneBuilder, capture_fixture, required_bounds, required_text};
    let source = r#"@fret(1)
import { AppTokens, TagInput, light } from "@fret_ui/app"
action retry_tags()
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        TagInput(label: "Project tags", items: [], error: "Tags could not be saved. Check your connection.", show_error_retry: true, retry_label: "Retry") {
            on retry => emit retry_tags()
        }
    }
}"#;
    for (width, height, scale) in [(204, 230, 1.0), (295, 420, 2.0), (490, 200, 1.0)] {
        let mut ui = SceneBuilder::new(source, [width, height])
            .font_scale(scale)
            .mount();
        let message = required_text(&ui, "Tags could not be saved. Check your connection.");
        let retry = only(
            &ui,
            Finder::Label("Retry").and(Finder::Role(SemanticsRole::Button)),
        );
        let error = required_bounds(&ui, message);
        let button = required_bounds(&ui, retry);
        assert!(error.intersection(button).is_none());
        for rect in [error, button] {
            assert!(
                rect.x >= 0.
                    && rect.x + rect.width <= width as f32
                    && rect.y + rect.height <= height as f32,
                "{rect:?}"
            );
        }
        assert_eq!(
            ui.tree
                .semantic_error_message_target(crate::package_fixtures::field_editor(&ui)),
            Some(message)
        );
        if width == 204 {
            capture_fixture(&mut ui, "tag-retry.png");
        }
        ui.click(&Finder::Id(retry), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            matches!(ui.take_output().actions(), [UiAction::Trigger { action, .. }] if ui.store.action_interner().resolve(*action) == Some("retry_tags"))
        );
    }
}

#[test]
fn p49_narrow_rating_wraps_value_and_plain_tag_error_has_no_retry() {
    use crate::craft_harness::{SceneBuilder, required_bounds, required_text};
    let source = r#"@fret(1)
import { Rating, TagInput } from "@fret_ui/app"
export component Scene() {
    col(w: 100vw, h: 100vh) {
        Rating(w: 100%, count: 9, show_value: true, value: 2.0)
        TagInput(items: [], error: "Invalid tags")
    }
}"#;
    for scale in [1., 2.] {
        let ui = SceneBuilder::new(source, [295, 440])
            .font_scale(scale)
            .mount();
        let slider = only(&ui, Finder::Role(SemanticsRole::Slider));
        let value = required_bounds(&ui, required_text(&ui, "2 / 9"));
        let stars = parts(&ui, "item")
            .map(|node| required_bounds(&ui, node))
            .collect::<Vec<_>>();
        assert_eq!(stars.len(), 9);
        assert!(
            stars
                .iter()
                .all(|star| star.y == stars[0].y && star.y + star.height <= value.y + 0.5),
            "{stars:?} {value:?}"
        );
        assert!(
            value.x + value.width <= 295.
                && value.y + value.height <= required_bounds(&ui, slider).height + 0.5
        );
        required_text(&ui, "Invalid tags");
        assert!(Finder::Label("Retry").find(&ui.snapshot()).is_empty());
    }
}
