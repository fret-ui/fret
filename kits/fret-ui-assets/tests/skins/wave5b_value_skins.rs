use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, NodeStyle, PseudoState, SeatId, UiAction,
    input::{PointerButton, PointerId, PointerPhase},
    semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::{Color, Corners, Rect};
use fret_test::{Finder, FretTester};

use super::common::{key, mount_app_fixture, unique as find};
use crate::craft_harness::{color_contrast, keyed, publish_environment, surface_environment};

const PALETTES: [&str; 3] = ["light", "dark", "high-contrast"];

const VALUE_TOKENS: &str = r#"
stack(w: 0px, h: 0px, overflow: .clip, hit: .none, a11y: .decorative) {
    frame(key: "surface.base", bg: $AppTokens.surface.base)
    frame(key: "surface.raised", bg: $AppTokens.surface.raised)
    frame(key: "surface.elevated", bg: $AppTokens.surface.elevated)
    frame(key: "surface.overlay", bg: $AppTokens.surface.overlay)
    frame(key: "accent.primary", bg: $AppTokens.accent.primary)
    frame(key: "accent.selection", bg: $AppTokens.accent.selection)
    frame(key: "accent.selection_active", bg: $AppTokens.accent.selection_active)
    frame(key: "text.primary", bg: $AppTokens.text.primary)
    frame(key: "border.focus", bg: $AppTokens.border.focus)
    frame(key: "focus.ring_color", bg: $AppTokens.focus.ring_color)
    frame(key: "status.danger", bg: $AppTokens.status.danger)
}
"#;

const IMPORTS: &str = r#"
import "@fret_ui/app/core"
"#;

fn mount(palette: &str, declarations: &str, body: &str, store: DataStore) -> FretTester {
    let body = format!("{body}\n{VALUE_TOKENS}");
    let mut ui = mount_app_fixture(palette, IMPORTS, declarations, &body, (500.0, 630.0), store);
    settle(&mut ui);
    ui
}

fn settle(ui: &mut FretTester) {
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(150)).unwrap();
}

fn style(ui: &FretTester, id: NodeId) -> NodeStyle {
    ui.tree.style(id).unwrap()
}

fn token(ui: &FretTester, name: &str) -> Color {
    style(ui, keyed(ui, name)).background
}

fn center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
}

fn labelled_part(ui: &FretTester, key: &str, label: &str) -> NodeId {
    let caption = ui
        .tree
        .node_ids()
        .find(|&node| {
            ui.tree.key(node) == Some(key)
                && matches!(ui.tree.text_content(node), Some(fret_core::text::TextContent::Plain(value)) if value == label)
        })
        .unwrap_or_else(|| panic!("missing {key} for {label}"));
    ui.tree.parent(caption).unwrap()
}

fn hover(ui: &mut FretTester, id: NodeId) {
    let point = center(ui.tree.visual_bounds(id).unwrap());
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
    settle(ui);
}

fn press(ui: &mut FretTester, id: NodeId) -> [f32; 2] {
    let point = center(ui.tree.visual_bounds(id).unwrap());
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    point
}

fn release(ui: &mut FretTester, point: [f32; 2]) {
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    settle(ui);
}

#[test]
fn slider_track_contrasts_on_all_surfaces_and_pressed_hc_thumb_keeps_its_edge() {
    for palette in PALETTES.into_iter().chain(["pine_light"]) {
        let mut ui = mount(
            palette,
            "state volume: Number = 50",
            r#"
frame &raised(key: "raised", w: 320px, bg: $AppTokens.surface.raised) {
    Slider(value <=> volume)
}
"#,
            DataStore::new(),
        );
        let track = keyed(&ui, "slider_track");
        let thumb = keyed(&ui, "slider_thumb");
        let fill = keyed(&ui, "slider_fill");
        assert_eq!(ui.tree.bounds(track).unwrap().height, 6.0);
        let minimum = if palette == "high-contrast" {
            7.0
        } else {
            1.12
        };
        for surface in [
            "surface.base",
            "surface.raised",
            "surface.elevated",
            "surface.overlay",
        ] {
            let ratio = color_contrast(style(&ui, track).background, token(&ui, surface));
            assert!(ratio >= minimum, "{palette}/{surface}: {ratio:.3}:1");
        }
        if palette != "high-contrast" {
            let ink = style(&ui, fill).background;
            assert_eq!(ink, token(&ui, "accent.primary"), "{palette}");
            assert!(
                color_contrast(ink, style(&ui, track).background) >= 3.,
                "{palette}"
            );
        }
        if palette == "pine_light" {
            crate::craft_harness::capture_fixture(&mut ui, "pine-light-slider.png");
        }
        ui.hover(&Finder::Key("slider_thumb"), true).unwrap();
        settle(&mut ui);
        let hovered = style(&ui, thumb);
        let point = press(&mut ui, thumb);
        let pressed = style(&ui, thumb);
        if palette == "high-contrast" {
            assert_ne!(pressed.background, hovered.background, "{palette}");
            assert!(color_contrast(pressed.border_color, style(&ui, fill).background) >= 3.0);
        } else {
            assert_ne!(
                pressed.border_color,
                hovered.border_color,
                "{palette}: {point:?}, hit={:?}, state={:?}, capture={:?}",
                ui.tree.hit_test(ui.root(), point),
                ui.tree.pseudo_state(thumb),
                ui.tree.pointer_capture(PointerId::Mouse)
            );
            assert_eq!(pressed.decoration.unwrap().ring_width, 4.0, "{palette}");
        }
        release(&mut ui, point);
    }
}

#[test]
fn range_and_scroll_skins_highlight_the_controller_capture_target() {
    let mut ui = mount(
        "dark",
        "state bounds: List<Number> = [30, 40]",
        r#"
RangeSlider(value <=> bounds, collision: .swap)
ScrollArea(visibility: .always, h: 120px) {
    frame(h: 360px)
}
"#,
        DataStore::new(),
    );
    let lower = keyed(&ui, "slider_thumb");
    let upper = keyed(&ui, "slider_upper_thumb");
    let track = ui.tree.visual_bounds(keyed(&ui, "slider_track")).unwrap();
    let start = [track.x + track.width * 0.15, center(track)[1]];
    let end = [track.x + track.width * 0.75, start[1]];
    let selection = token(&ui, "accent.selection_active");
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    settle(&mut ui);
    assert_eq!(ui.tree.state_attr(lower, "data-active"), Some("true"));
    assert_eq!(style(&ui, lower).border_color, selection);
    assert_eq!(style(&ui, lower).decoration.unwrap().ring_width, 4.0);
    ui.dispatch(PointerPhase::Move([end[0] - start[0], 0.0]).at(PointerId::Mouse, end));
    settle(&mut ui);
    assert_ne!(ui.tree.state_attr(lower, "data-active"), Some("true"));
    assert_eq!(ui.tree.state_attr(upper, "data-active"), Some("true"));
    assert!(
        style(&ui, lower)
            .decoration
            .is_none_or(|decoration| decoration.ring_width == 0.0)
    );
    assert_eq!(style(&ui, upper).border_color, selection);
    assert_eq!(style(&ui, upper).decoration.unwrap().ring_width, 4.0);
    release(&mut ui, end);

    let scrollbar = keyed(&ui, "scroll_area_track");
    let [thumb] = ui.tree.children(scrollbar).try_into().unwrap();
    let point = press(&mut ui, scrollbar);
    assert_eq!(
        ui.tree.state_attr(thumb, "data-active"),
        Some("true"),
        "track={:?}, thumb={:?}, hit={:?}, offset={:?}, limit={:?}",
        ui.tree.visual_bounds(scrollbar),
        ui.tree.visual_bounds(thumb),
        ui.tree.hit_test(ui.root(), point),
        ui.tree.scroll_offset(keyed(&ui, "scroll_area_viewport")),
        ui.tree.scroll_limit(keyed(&ui, "scroll_area_viewport"))
    );
    assert_eq!(style(&ui, thumb).background, token(&ui, "text.primary"));
    release(&mut ui, point);
    assert_ne!(ui.tree.state_attr(thumb, "data-active"), Some("true"));
}

#[test]
fn selected_segments_and_checked_toggles_stay_distinct_through_pointer_feedback() {
    for palette in PALETTES {
        let mut ui = mount(
            palette,
            r#"
state segment: RowKey? = 1u64
state checked: Bool = true
"#,
            r#"
SegmentedControl(selected <=> segment, items: [
                { id: 1u64, label: "Selected" }, { id: 2u64, label: "Other" },
            ])
SegmentedControl(selected: 3u64, items: [
                { id: 3u64, label: "Disabled selection", disabled: true },
            ])
Toggle(label: "Checked toggle", checked <=> checked)
Toggle(label: "Unchecked toggle", checked: false)
"#,
            DataStore::new(),
        );
        let [selected_id, other, disabled] =
            ["Selected", "Other", "Disabled selection"].map(|label| {
                find(
                    &ui,
                    Finder::Role(SemanticsRole::RadioButton).and(Finder::Label(label)),
                )
            });
        let [checked_id, unchecked_id] = ["Checked toggle", "Unchecked toggle"].map(|label| {
            find(
                &ui,
                Finder::Role(SemanticsRole::Button).and(Finder::Label(label)),
            )
        });
        let track = style(&ui, ui.tree.parent(selected_id).unwrap()).background;
        let track_inset = 3.0;
        let track_style = style(&ui, ui.tree.parent(selected_id).unwrap());
        assert_eq!(track_style.corners, Corners::all(10.0));
        assert_eq!(
            style(&ui, selected_id).corners,
            Corners::all(10.0 - track_inset)
        );
        let &[caption] = ui.tree.children(disabled) else {
            panic!("expected one segment caption")
        };
        assert!(
            color_contrast(
                ui.tree.node_foreground(caption),
                style(&ui, disabled).background
            ) >= 4.5,
            "{palette}"
        );
        let unchecked_rest = style(&ui, unchecked_id);
        hover(&mut ui, unchecked_id);
        let unchecked_hover = style(&ui, unchecked_id);
        hover(&mut ui, other);
        assert_ne!(
            style(&ui, other).text_color,
            style(&ui, disabled).text_color,
            "{palette}"
        );

        let surface_style = |ui: &FretTester, id| {
            ui.tree
                .find_by_key(id, "segment_selection")
                .filter(|&pill| ui.tree.is_painted(pill))
                .and_then(|pill| ui.tree.style(pill))
                .filter(|style| style.background.a > 0.0)
                .unwrap_or_else(|| style(ui, id))
        };
        for id in [selected_id, checked_id] {
            let resting = surface_style(&ui, id);
            hover(&mut ui, id);
            let hovered = surface_style(&ui, id);
            let point = press(&mut ui, id);
            let pressed = surface_style(&ui, id);
            assert_ne!(resting.background, hovered.background, "{palette}/{id:?}");
            assert_ne!(hovered.background, pressed.background, "{palette}/{id:?}");
            for state in [resting, hovered, pressed] {
                if id == selected_id {
                    assert_ne!(state.background, track, "{palette}");
                    assert!(
                        crate::craft_harness::contrast_over(state.border_color, track)
                            >= if palette == "high-contrast" {
                                3.0
                            } else {
                                1.06
                            },
                        "{palette}"
                    );
                } else {
                    assert_ne!(state.background, unchecked_rest.background, "{palette}");
                    if palette == "high-contrast" {
                        assert_ne!(state.background, unchecked_hover.background, "{palette}");
                        assert_ne!(
                            state.border_color, unchecked_hover.border_color,
                            "{palette}"
                        );
                    }
                }
            }
            release(&mut ui, point);
        }
    }
}

#[test]
fn checked_toggles_and_segments_keep_a_distinct_indicator_with_keyboard_focus() {
    for palette in PALETTES {
        let mut ui = mount(
            palette,
            r#"state segment: RowKey? = 1u64"#,
            r#"
Toggle(label: "Checked toggle", checked: true)
Toggle(label: "Unchecked toggle", checked: false)
SegmentedControl(
    selected <=> segment,
    activation: .Manual,
    items: [
                { id: 1u64, label: "Selected segment" },
                { id: 2u64, label: "Unselected segment" },
            ],
)
"#,
            DataStore::new(),
        );
        let [checked_toggle, unchecked_toggle] =
            ["Checked toggle", "Unchecked toggle"].map(|label| {
                find(
                    &ui,
                    Finder::Role(SemanticsRole::Button).and(Finder::Label(label)),
                )
            });
        let [selected, unselected] = ["Selected segment", "Unselected segment"].map(|label| {
            find(
                &ui,
                Finder::Role(SemanticsRole::RadioButton).and(Finder::Label(label)),
            )
        });
        let focus = token(&ui, "border.focus");
        let ring = token(&ui, "focus.ring_color");
        let hc = palette == "high-contrast";
        key(&mut ui, KeyCode::Tab);
        for (checked, unchecked) in [(checked_toggle, unchecked_toggle), (selected, unselected)] {
            for (node, is_checked) in [(checked, true), (unchecked, false)] {
                assert!(
                    ui.tree
                        .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, node)
                );
                settle(&mut ui);
                let state = ui.tree.pseudo_state(node);
                assert!(state.contains(PseudoState::FOCUS_VISIBLE));
                assert_eq!(state.contains(PseudoState::CHECKED), is_checked);
                let painted = style(&ui, node);
                let decoration = painted.decoration.unwrap();
                assert_eq!(painted.border_color, focus);
                assert_eq!(decoration.ring_width, if hc { 2.0 } else { 3.0 });
                assert_eq!(decoration.ring_offset, 0.0);
                assert_eq!(
                    decoration.ring_color,
                    if hc { focus } else { ring.modulate_alpha(0.50) }
                );
                assert_eq!(
                    decoration.shadows.iter().any(|mark| {
                        mark.inset()
                            && mark.spread() >= 2.0
                            && mark.color().a == 1.0
                            && color_contrast(mark.color(), painted.background) >= 3.0
                    }),
                    is_checked && hc,
                    "{palette}/{node:?}"
                );
            }
        }
        key(&mut ui, KeyCode::Arrow(NavDirection::Left));
        assert_eq!(ui.tree.focused(), Some(selected));
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        settle(&mut ui);
        assert_eq!(ui.tree.focused(), Some(unselected));
        assert!(
            ui.tree
                .pseudo_state(selected)
                .contains(PseudoState::CHECKED)
        );
        assert!(
            !ui.tree
                .pseudo_state(unselected)
                .contains(PseudoState::CHECKED)
        );
    }
}

#[test]
fn invalid_destructive_button_adds_a_contrasting_focus_border_inside_the_danger_halo() {
    for palette in PALETTES {
        let mut ui = mount(
            palette,
            "",
            r#"Button(label: "Delete", variant: .DestructiveSolid, aria_invalid: true)"#,
            DataStore::new(),
        );
        let button = find(
            &ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label("Delete")),
        );
        let resting = style(&ui, button);
        let danger = token(&ui, "status.danger");
        assert_eq!(resting.border_color, danger);
        key(&mut ui, KeyCode::Tab);
        settle(&mut ui);
        assert!(
            ui.tree
                .pseudo_state(button)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        let focused = style(&ui, button);
        let halo = focused.decoration.unwrap();
        let hc = palette == "high-contrast";
        assert_eq!(focused.background, resting.background);
        assert_eq!(focused.border_color.a, 1.0);
        for adjacent in [resting.border_color, focused.background] {
            let ratio = color_contrast(focused.border_color, adjacent);
            assert!(ratio >= 3.0, "{palette}: {ratio:.3}:1");
        }
        assert_eq!(halo.ring_width, if hc { 2.0 } else { 3.0 });
        let expected_ring = danger.modulate_alpha(if hc {
            1.0
        } else if palette == "dark" {
            0.40
        } else {
            0.20
        });
        assert!(
            (halo.ring_color.r - expected_ring.r).abs() <= 1e-5
                && (halo.ring_color.g - expected_ring.g).abs() <= 1e-5
                && (halo.ring_color.b - expected_ring.b).abs() <= 1e-5
                && (halo.ring_color.a - expected_ring.a).abs() <= 1e-5,
            "{palette}: {:?} != {expected_ring:?}",
            halo.ring_color
        );
    }
}

#[test]
fn app_switch_thumb_tracks_its_effective_direction() {
    let mut store = DataStore::new();
    let direction = store.path("reading_direction");
    assert!(store.set(direction, true.into()));
    let mut ui = mount(
        "light",
        r#"
extern rtl: Bool = "reading_direction"
state checked: Bool = true
"#,
        r#"
col(key: "mirrored", direction: rtl ? .rtl : .ltr) {
    Switch(label: "Mirrored", checked <=> checked)
    col(key: "explicit-ltr", direction: .ltr) {
        Switch(label: "Explicit LTR", checked <=> checked)
    }
}
"#,
        store,
    );
    settle(&mut ui);
    let thumb = |parent| {
        ui.tree
            .find_by_key(keyed(&ui, parent), "switch_thumb")
            .unwrap()
    };
    let [inherited, overridden] = [thumb("mirrored"), thumb("explicit-ltr")];
    let travel = |ui: &FretTester, thumb| ui.tree.transform(thumb).unwrap().translate[0];
    let forward = travel(&ui, overridden);
    assert!(forward > 0.0);
    assert_eq!(travel(&ui, inherited), -forward);
    assert!(ui.store.set(direction, false.into()));
    settle(&mut ui);
    assert_eq!(travel(&ui, inherited), forward);
    assert_eq!(travel(&ui, overridden), forward);
}

#[test]
fn value_controls_draw_the_same_focus_edge_and_halo() {
    for palette in PALETTES {
        let mut ui = mount(
            palette,
            r#"
state value: Number = 50
state checked: Bool = false
state selected: RowKey? = 1u64
state choices: List<RowKey> = [1u64]
"#,
            r#"
            ButtonGroup {
                Button(label: "Action", variant: .Outline)
                Button(label: "Neighbor", variant: .Outline)
            }
            Toggle(checked <=> checked)
            Switch(checked <=> checked)
            Checkbox(checked: false, aria_invalid: true)
            CheckboxGroup(items: [{ id: 1u64, label: "Group choice" }], selected <=> choices, aria_invalid: true)
            RadioGroup(items: [{ id: 1u64, label: "Radio choice" }], selected <=> selected, aria_invalid: true)
            SegmentedControl(items: [{ id: 2u64, label: "Segment choice" }])
            Slider(value <=> value)
            "#,
            DataStore::new(),
        );
        let hc = palette == "high-contrast";
        let focus = token(&ui, "border.focus");
        let ring = token(&ui, "focus.ring_color");
        let danger = token(&ui, "status.danger");
        let slider_thumb = keyed(&ui, "slider_thumb");
        let action = find(
            &ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label("Action")),
        );
        let neighbor = find(
            &ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label("Neighbor")),
        );
        let group_choice = find(
            &ui,
            Finder::Role(SemanticsRole::CheckBox).and(Finder::Label("Group choice")),
        );
        key(&mut ui, KeyCode::Tab);
        for (node, edge, is_danger) in [
            (action, focus, false),
            (
                find(
                    &ui,
                    Finder::Role(SemanticsRole::Button).and(Finder::Label("Toggle")),
                ),
                focus,
                false,
            ),
            (keyed(&ui, "switch"), focus, false),
            (keyed(&ui, "checkbox"), danger, true),
            (group_choice, danger, true),
            (keyed(&ui, "radio_option"), danger, true),
            (
                find(
                    &ui,
                    Finder::Role(SemanticsRole::RadioButton).and(Finder::Label("Segment choice")),
                ),
                focus,
                false,
            ),
            (slider_thumb, focus, false),
        ] {
            assert!(
                ui.tree
                    .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, node)
            );
            settle(&mut ui);
            assert!(
                ui.tree
                    .pseudo_state(node)
                    .contains(PseudoState::FOCUS_VISIBLE)
            );
            let painted = style(&ui, node);
            let decoration = painted.decoration.unwrap();
            assert_eq!(
                painted.border_color,
                edge,
                "{palette}/{:?}: {:?}",
                ui.tree.semantic_node(node).unwrap().label,
                ui.tree.pseudo_state(node)
            );
            let expected_width = if hc {
                2.0
            } else if node == slider_thumb {
                4.0
            } else {
                3.0
            };
            assert_eq!(decoration.ring_width, expected_width, "{palette}/{node:?}");
            assert_eq!(
                decoration.ring_offset,
                if hc && node == action { 1.0 } else { 0.0 }
            );
            let expected_ring = if hc {
                edge
            } else if is_danger {
                danger.modulate_alpha(if palette == "dark" { 0.40 } else { 0.20 })
            } else {
                ring.modulate_alpha(0.50)
            };
            assert!(
                (decoration.ring_color.r - expected_ring.r).abs() <= 1e-5
                    && (decoration.ring_color.g - expected_ring.g).abs() <= 1e-5
                    && (decoration.ring_color.b - expected_ring.b).abs() <= 1e-5
                    && (decoration.ring_color.a - expected_ring.a).abs() <= 1e-5,
                "{palette}/{node:?}: {:?} != {expected_ring:?}",
                decoration.ring_color
            );
            assert!(decoration.shadows.is_empty());
            if node == group_choice {
                let surface_bg = if painted.background.a > 0.0 {
                    painted.background
                } else {
                    token(&ui, "surface.base")
                };
                assert!(
                    color_contrast(painted.border_color, surface_bg) >= 3.0,
                    "{palette}"
                );
                assert!(
                    color_contrast(painted.text_color, surface_bg) >= 4.5,
                    "{palette}"
                );
            }
            if node == action {
                assert!(painted.z_index > style(&ui, neighbor).z_index);
            }
        }
    }
}

#[test]
fn checkbox_and_radio_markers_center_on_the_first_line_and_groups_wrap() {
    for direction in ["ltr", "rtl"] {
        let ui = mount(
            "light",
            "",
            &format!(
                r#"
col(w: 164px, gap: 8px, direction: .{direction}) {{
    Checkbox(checked: true, label: "One line")
    Checkbox(checked: false, label: "A longer option that wraps naturally across lines")
    RadioGroup(items: [
                    {{ id: 1u64, label: "One short radio" }},
                    {{ id: 2u64, label: "Another longer option that wraps across lines" }},
                ], selected: 1u64)
    CheckboxGroup(
        items: [
                    {{ id: 2u64, label: "A grouped checkbox option that wraps across lines" }},
                ],
        selected: [],
        select_all_label: "All grouped choices including the long option",
    )
}}
"#
            ),
            DataStore::new(),
        );
        for (role, labels, marker_key, caption_key) in [
            (
                SemanticsRole::CheckBox,
                [
                    "One line",
                    "A longer option that wraps naturally across lines",
                ],
                "checkbox_mark",
                "checkbox_label",
            ),
            (
                SemanticsRole::RadioButton,
                [
                    "One short radio",
                    "Another longer option that wraps across lines",
                ],
                "radio_dot",
                "radio_caption",
            ),
        ] {
            let [short, long] = labels.map(|label| labelled_part(&ui, caption_key, label));
            let marker = |row| {
                let part = ui.tree.find_by_key(row, marker_key).unwrap();
                let id = if role == SemanticsRole::RadioButton {
                    ui.tree.parent(part).unwrap()
                } else {
                    part
                };
                center(ui.tree.bounds(id).unwrap())[1] - ui.tree.bounds(row).unwrap().y
            };
            let row_center = ui.tree.bounds(short).unwrap().height / 2.0;
            assert!(
                (marker(short) - row_center).abs() <= 1.0,
                "{direction}/{role:?}, marker={}, row={row_center}",
                marker(short)
            );
            assert!(
                (marker(short) - marker(long)).abs() <= 1.0,
                "{direction}/{role:?}"
            );
            let short_bounds = ui.tree.bounds(short).unwrap();
            let long_bounds = ui.tree.bounds(long).unwrap();
            assert!(
                long_bounds.width <= 164.0,
                "{direction}/{role:?}, {long_bounds:?}"
            );
            assert!(
                long_bounds.height > short_bounds.height + 12.0,
                "{direction}/{role:?}, short={short_bounds:?}, long={long_bounds:?}"
            );
        }
        for label in [
            "A grouped checkbox option that wraps across lines",
            "All grouped choices including the long option",
        ] {
            let row = find(
                &ui,
                Finder::Role(SemanticsRole::CheckBox).and(Finder::Label(label)),
            );
            assert!(
                ui.tree.bounds(row).unwrap().height >= 40.0,
                "{direction}/{label}"
            );
        }
    }
}

#[test]
fn disabled_checkbox_group_items_keep_a_visible_checked_indicator() {
    for palette in PALETTES {
        let ui = mount(
            palette,
            "",
            r#"
CheckboxGroup(selected: [1u64], items: [
                { id: 1u64, label: "Checked", disabled: true },
                { id: 2u64, label: "Unchecked", disabled: true },
            ])
"#,
            DataStore::new(),
        );
        for (label, checked) in [("Checked", true), ("Unchecked", false)] {
            let item = find(
                &ui,
                Finder::Role(SemanticsRole::CheckBox).and(Finder::Label(label)),
            );
            let state = ui.tree.pseudo_state(item);
            assert!(state.contains(PseudoState::DISABLED));
            assert_eq!(state.contains(PseudoState::CHECKED), checked);
            let mark = ui
                .tree
                .find_by_key(item, "checkbox_mark")
                .expect("checkbox mark inside group item");
            let mark_style = style(&ui, mark);
            let glyph = ui.tree.children(mark)[0];
            let glyph_style = style(&ui, glyph);
            if checked {
                assert_eq!(
                    glyph_style.opacity, 1.0,
                    "{palette}/{label}: checked glyph visible"
                );
                assert!(
                    color_contrast(glyph_style.text_color, mark_style.background) >= 3.0,
                    "{palette}/{label}: checked glyph contrast"
                );
            } else {
                assert_eq!(
                    glyph_style.opacity, 0.0,
                    "{palette}/{label}: unchecked glyph hidden"
                );
            }
        }
    }
}

#[test]
fn disabled_toggles_keep_a_contrasting_checked_inset_and_the_same_caption_ink() {
    for palette in PALETTES {
        let ui = mount(
            palette,
            "state selected: RowKey = 1u64",
            r#"
Toggle(label: "Pinned", checked: true, disabled: true)
Toggle(label: "Unpinned", checked: false, disabled: true)
ToggleGroup(selected <=> selected, items: [
                { id: 1u64, label: "Checked item", disabled: true },
                { id: 2u64, label: "Unchecked item", disabled: true },
            ])
"#,
            DataStore::new(),
        );
        for labels in [["Pinned", "Unpinned"], ["Checked item", "Unchecked item"]] {
            let [checked, unchecked] = labels.map(|label| {
                let caption = ui.tree.node_ids().find(|&node| {
                    matches!(ui.tree.text_content(node), Some(fret_core::text::TextContent::Plain(text)) if text == label)
                }).expect("toggle caption");
                let button = ui.tree.parent(caption).unwrap();
                assert_eq!(
                    ui.tree.semantic_node(button).unwrap().role,
                    SemanticsRole::Button
                );
                button
            });
            let captions = [checked, unchecked]
                .map(|node| ui.tree.style(ui.tree.children(node)[0]).unwrap().text_color);
            assert_eq!(captions[0], captions[1], "{palette}: disabled ink");
            assert_ne!(captions[0], token(&ui, "text.primary"));
            let hc = palette == "high-contrast";
            let unchecked_bg = style(&ui, unchecked).background;
            for (node, checked) in [(checked, true), (unchecked, false)] {
                let state = ui.tree.pseudo_state(node);
                assert!(state.contains(PseudoState::DISABLED));
                assert_eq!(state.contains(PseudoState::CHECKED), checked);
                let style = style(&ui, node);
                if hc {
                    assert_eq!(
                        style.decoration.is_some_and(|decoration| {
                            decoration.shadows.iter().any(|mark| {
                                mark.inset()
                                    && mark.spread() >= 2.0
                                    && color_contrast(mark.color(), style.background) >= 3.0
                            })
                        }),
                        checked,
                        "{palette}/{labels:?}"
                    );
                } else {
                    assert_eq!(
                        style.background != unchecked_bg,
                        checked,
                        "{palette}/{labels:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn loading_keeps_button_and_caption_geometry_and_suppresses_activation() {
    let mut store = DataStore::new();
    let pending = store.path("pending");
    assert!(store.set(pending, false.into()));
    let mut ui = mount(
        "light",
        r#"
extern pending: Bool
action save() = "save"
"#,
        r#"
Button(label: "Save these changes", loading: pending, variant: .Outline) {
    on activate => emit save()
    fill prefix {
        frame(w: 12px, h: 12px, bg: #333)
    }
}
"#,
        store,
    );
    let button = find(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Save these changes")),
    );
    let caption = keyed(&ui, "caption");
    let content = keyed(&ui, "button_content");
    let content_children = ui.tree.children(content).to_vec();
    assert_eq!(content_children.len(), 2);
    assert!(content_children.contains(&caption));
    let initial = (ui.tree.bounds(button), ui.tree.bounds(caption));
    assert!(
        ui.tree
            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, button)
    );
    assert!(ui.store.set(pending, true.into()));
    assert!(ui.pump(Duration::from_millis(150)).unwrap().motion_busy());
    assert_eq!((ui.tree.bounds(button), ui.tree.bounds(caption)), initial);
    assert_eq!(ui.tree.focused(), Some(button));
    assert_eq!(ui.tree.state_attr(button, "data-loading"), Some("true"));
    assert_eq!(
        ui.tree
            .semantic_node(button)
            .unwrap()
            .properties
            .unwrap()
            .busy,
        Some(true)
    );
    let spinner = keyed(&ui, "button_spinner");
    assert_eq!(ui.tree.children(button), [content, spinner]);
    assert_eq!(ui.tree.children(content), content_children);
    assert_eq!(style(&ui, content).opacity, 0.0);
    let [rotation] = ui.tree.children(spinner) else {
        panic!("expected one spinner glyph")
    };
    assert_eq!(
        center(ui.tree.bounds(*rotation).unwrap()),
        center(initial.0.unwrap())
    );

    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
        repeat: false,
    });
    let point = press(&mut ui, button);
    release(&mut ui, point);
    assert!(ui.take_output().actions().is_empty());

    let mut environment = surface_environment([500.0, 630.0]);
    environment.reduced_motion = Some(true);
    publish_environment(&mut ui, environment);
    assert!(!ui.pump(Duration::from_millis(150)).unwrap().motion_busy());
    assert!(ui.store.set(pending, false.into()));
    assert!(!ui.pump(Duration::from_millis(150)).unwrap().motion_busy());
    assert_eq!(ui.tree.children(button), [content]);
    assert_eq!(ui.tree.children(content), content_children);
    assert_eq!(style(&ui, content).opacity, 1.0);
    assert_eq!((ui.tree.bounds(button), ui.tree.bounds(caption)), initial);
    ui.click(&Finder::Id(button), true).unwrap();
    assert!(matches!(
        ui.take_output().actions(),
        [UiAction::Trigger { .. }]
    ));
}

#[test]
fn keyed_choices_accept_numeric_selection_bindings_and_row_key_events() {
    let ui = mount(
        "light",
        r#"
state radio: RowKey? = 42u64
state segment: RowKey? = 9223372036854775808u64
action choose(RowKey) = "choose"
"#,
        r#"
RadioGroup(items: [{ id: 42u64, label: "Low key" }], selected <=> radio) {
    on change(key) => emit choose(key)
}
SegmentedControl(items: [{ id: 9223372036854775808u64, label: "High key" }], selected <=> segment) {
    on change(key) => emit choose(key)
}
"#,
        DataStore::new(),
    );
    assert_ne!(
        keyed(&ui, "radio_option"),
        find(
            &ui,
            Finder::Role(SemanticsRole::RadioButton).and(Finder::Label("High key"))
        )
    );
}

#[test]
fn readonly_choice_wrappers_emit_the_proposed_value_without_overwriting_the_input() {
    use fret_core::UiValue;

    for (body, label, role, expected) in [
        (
            r#"Tabs(selected: selected, items: [{ id: 1u64, label: "First" }, { id: 2u64, label: "Next" }]) {
                on change(key) => emit key_changed(key)
            }"#,
            "Next",
            SemanticsRole::Tab,
            UiValue::U64(2),
        ),
        (
            r#"RadioGroup(selected: selected, items: [{ id: 1u64, label: "First" }, { id: 2u64, label: "Next" }]) {
                on change(key) => emit key_changed(key)
            }"#,
            "Next",
            SemanticsRole::RadioButton,
            UiValue::U64(2),
        ),
        (
            r#"SegmentedControl(selected: selected, items: [{ id: 1u64, label: "First" }, { id: 2u64, label: "Next" }]) {
                on change(key) => emit key_changed(key)
            }"#,
            "Next",
            SemanticsRole::RadioButton,
            UiValue::U64(2),
        ),
        (
            r#"CheckboxGroup(selected: picks, items: [{ id: 1u64, label: "First" }, { id: 2u64, label: "Next" }]) {
                on change(keys) => emit keys_changed(keys)
            }"#,
            "Next",
            SemanticsRole::CheckBox,
            UiValue::List(vec![UiValue::U64(1), UiValue::U64(2)].into()),
        ),
        (
            r#"Toggle(checked: checked, label: "Next") { on change(value) => emit bool_changed(value) }"#,
            "Next",
            SemanticsRole::Button,
            UiValue::Bool(true),
        ),
    ] {
        let mut store = DataStore::new();
        let selected = store.path("selected");
        let picks = store.path("picks");
        let checked = store.path("checked");
        let old_picks = UiValue::List(vec![UiValue::U64(1)].into());
        assert!(store.set(selected, UiValue::U64(1)));
        assert!(store.set(picks, old_picks.clone()));
        assert!(store.set(checked, UiValue::Bool(false)));
        let mut ui = mount(
            "light",
            r#"
extern readonly selected: RowKey?
extern readonly picks: List<RowKey>
extern readonly checked: Bool
 action key_changed(RowKey)
 action keys_changed(List<RowKey>)
 action bool_changed(Bool)
"#,
            body,
            store,
        );
        ui.click(&Finder::Role(role).and(Finder::Label(label)), true)
            .unwrap();
        settle(&mut ui);
        let actions = ui.take_output().into_actions();
        let [UiAction::Trigger { payload, .. }] = actions.as_slice() else {
            panic!("{body}: {actions:?}");
        };
        assert_eq!(payload.as_ref(), Some(&expected), "{body}");
        assert_eq!(ui.store.get(selected), Some(&UiValue::U64(1)));
        assert_eq!(ui.store.get(picks), Some(&old_picks));
        assert_eq!(ui.store.get(checked), Some(&UiValue::Bool(false)));
    }
}

#[test]
fn independent_accents_reach_every_selection_surface() {
    for palette in ["light", "dark"] {
        for brand in ["blue", "pine", "rose", "amber"] {
            let body = r#"
col(w: 360dp, gap: 10dp) @theme(apply: accent_BRAND) {
    frame(key: "expected", size: 1dp, bg: $AppAccentTokens.accent.primary)
    frame(key: "dark_fill", size: 1dp, bg: $AppAccentTokens.accent.on_dark)
    Button(label: "Save")
    Switch(checked: true)
    Checkbox(checked: true)
    ProgressBar(key: "meter", value: 45)
    Tabs(variant: .Underline, selected: 1u64, items: [{id: 1u64, label: "Document"}])
    Slider(value: 55)
}"#
            .replace("BRAND", brand);
            let ui = mount(palette, "", &body, DataStore::new());
            let meter = keyed(&ui, "meter");
            let progress = ui
                .mounted()
                .unwrap()
                .live_nodes()
                .find(|&id| {
                    ui.mounted().unwrap().part(id) == Some("indicator")
                        && std::iter::successors(Some(id), |&n| ui.tree.parent(n))
                            .any(|n| n == meter)
                })
                .unwrap();
            let expected = token(&ui, "expected");
            assert_ne!(expected, token(&ui, "accent.primary"));
            let rail = token(&ui, "slider_track");
            let fill = if palette == "dark" {
                token(&ui, "dark_fill")
            } else {
                expected
            };
            assert_eq!(token(&ui, "slider_fill"), fill);
            assert!(color_contrast(fill, rail) >= 3.);
            for surface in [
                "surface.base",
                "surface.raised",
                "surface.elevated",
                "surface.overlay",
            ] {
                assert!(
                    color_contrast(rail, token(&ui, surface)) >= 1.12,
                    "{palette}/{brand}/{surface}"
                );
            }
            for key in ["button", "switch_track", "checkbox_mark", "tabs_indicator"] {
                assert_eq!(token(&ui, key), expected, "{palette}/{brand}/{key}");
            }
            assert_eq!(
                style(&ui, progress).background,
                fill,
                "{palette}/{brand}/progress"
            );
        }
    }
}

#[test]
fn disclosure_hover_ink_follows_intrinsic_label_width() {
    use crate::craft_harness::{capture_fixture, required_bounds, required_text, text_glyphs};
    for width in [500, 142] {
        let mut ui = mount_app_fixture(
            "light",
            IMPORTS,
            "state expanded: RowKey? = null",
            r#"
Accordion(items: [{ id: 1u64, label: "Account" }], expanded <=> expanded)
Collapsible(label: "Privacy", open: false) { text("More") }
Collapsible(label: "Long labels should wrap across narrow panels", open: false) { text("More") }
"#,
            (width as f32, 330.),
            DataStore::new(),
        );
        settle(&mut ui);
        for (label, file) in [
            ("Account", "accordion-hover.png"),
            ("Privacy", "collapsible-hover.png"),
        ] {
            let title = required_text(&ui, label);
            hover(&mut ui, title);
            let rect = required_bounds(&ui, title);
            if width == 500 {
                capture_fixture(&mut ui, file);
            }
            assert!(
                crate::craft_harness::paint_commands(&ui).any(|(cmd, world)| {
                    matches!(cmd, fret_render::DrawCmd::SdfQuad { bounds, fill, .. } if {
                        let drawn = world.bounds(*bounds);
                        fill.a > 0.0
                            && drawn.height > 0.0
                            && drawn.height <= 3.0
                            && drawn.x >= rect.x - 1.0
                            && drawn.x + drawn.width <= rect.x + rect.width + 1.0
                            && drawn.width >= rect.width * 0.5
                            && drawn.y >= rect.y + rect.height * 0.5
                            && drawn.y <= rect.y + rect.height + 6.0
                    })
                }),
                "missing underline on {label} {rect:?}"
            );
            let right = text_glyphs(&ui)
                .filter(|(_, g)| rect.contains(g.x, g.y))
                .map(|(_, g)| g.x)
                .reduce(f32::max)
                .unwrap();
            assert!(
                (rect.x + rect.width - right).abs() <= 18.,
                "{label} {rect:?}, last glyph {right}"
            );
        }
        if width == 142 {
            let long = required_bounds(
                &ui,
                required_text(&ui, "Long labels should wrap across narrow panels"),
            );
            assert!(
                long.height > 2. * required_bounds(&ui, required_text(&ui, "Privacy")).height
                    && long.x + long.width <= width as f32
            );
        }
    }
}

#[test]
fn disabled_disclosures_never_draw_interactive_underlines() {
    use crate::craft_harness::{required_bounds, required_text};
    let mut ui = mount_app_fixture(
        "light",
        IMPORTS,
        "state expanded: RowKey? = null",
        r#"
Accordion(items: [{ id: 1u64, label: "Account", disabled: true }], expanded <=> expanded)
Collapsible(label: "Privacy", open: false, disabled: true) { text("More") }
"#,
        (360., 220.),
        DataStore::new(),
    );
    settle(&mut ui);
    for label in ["Account", "Privacy"] {
        let title = required_text(&ui, label);
        let rect = required_bounds(&ui, title);
        let point = center(rect);
        let rest = style(&ui, title);
        for phase in [
            PointerPhase::Move([0.; 2]),
            PointerPhase::Down(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
            settle(&mut ui);
            let current = style(&ui, title);
            assert_eq!(current.border_color, rest.border_color, "{label}");
            assert_eq!(current.decoration, rest.decoration, "{label}");
        }
        release(&mut ui, point);
    }
}

#[test]
fn range_gestures_publish_bounded_work_and_release_capture() {
    for component in [
        "Slider(value <=> volume)",
        "RangeSlider(value <=> bounds, collision: .swap)",
    ] {
        let mut ui = mount(
            "light",
            "state volume: Number = 10\nstate bounds: List<Number> = [10, 80]",
            component,
            DataStore::new(),
        );
        let track = ui.tree.visual_bounds(keyed(&ui, "slider_track")).unwrap();
        let mut point = [track.x + 1., center(track)[1]];
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        let start = ui.store.value_revision();
        for step in 0..20 {
            let x = track.x + track.width * step as f32 / 19.;
            let previous = ui.store.value_revision();
            let dx = x - point[0];
            point[0] = x;
            ui.dispatch(PointerPhase::Move([dx, 0.]).at(PointerId::Mouse, point));
            ui.pump(Duration::from_millis(16)).unwrap();
            assert!(ui.tree.pointer_capture(PointerId::Mouse).is_some());
            assert!(
                ui.store.value_revision() - previous <= 2,
                "{component} at {step}"
            );
        }
        release(&mut ui, point);
        assert!(ui.store.value_revision() > start);
        assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    }
}
