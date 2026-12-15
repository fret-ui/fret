use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, InputEvent, KeyCode, PointerButton, PointerId, PseudoState,
    UiAction, UiValue,
    input::{CursorIcon, PointerPhase},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::DrawCmd;
use fret_test::{Finder, FretTester};

use super::{capture_projection, center, key, mount, ring_width};
use crate::{
    craft_harness::{contrast_over, keyed, only, record},
    fixtures::{ExpectedWrite, accept_write},
    package_fixtures::{part, parts},
    palette::registry_palette,
    visual_qa::quad,
};

#[test]
fn asset_picker_inline_rows_resolve_the_same_height_as_the_tree_view() {
    for (font_scale, height) in [(1.0, 28.4), (2.0, 50.8)] {
        for (windowed, body) in [
            (
                false,
                r#"AssetPickerPopover(open: true, items: [{ id: 1u64, label: "First mesh" }, { id: 2u64, label: "Second mesh" }])"#,
            ),
            (true, "AssetPickerPopover(open: true)"),
        ] {
            let mut ui = mount(
                "studio",
                "dark",
                r#"import { AssetPickerPopover } from "@fret_ui/studio""#,
                body,
                DataStore::new(),
            );
            let env = fret_data::SurfaceEnvironment::new(
                fret_core::layout::ViewportMetrics::new([360.0, 420.0]),
                1.0,
                1.0,
            )
            .with_font_scale(font_scale);
            ui.store.set_surface_environment(&ui.tree, ui.root(), env);
            ui.pump(Duration::from_millis(200)).unwrap();
            let results = keyed(&ui, "asset_picker_results");
            let control = ui.base.control(results).unwrap();
            let items = [(1, "First mesh"), (2, "Second mesh")];
            if windowed {
                ui.with_mount(|tree, store, base, _| {
                    base.set_tree_view_rows_by_key(
                        tree,
                        store,
                        control,
                        items.map(|(id, label)| {
                            fret_base::TreeRow::new_typed(fret_base::RowKey::Uint(id), label)
                        }),
                    )
                    .unwrap();
                })
                .unwrap();
                ui.pump(Duration::ZERO).unwrap();
                ui.pump(Duration::ZERO).unwrap();
            }
            let [first, second] = items.map(|(id, label)| {
                let node = if windowed {
                    ui.base
                        .tree_view(control)
                        .unwrap()
                        .row_node_by_key(&fret_base::RowKey::Uint(id))
                        .unwrap()
                } else {
                    only(
                        &ui,
                        Finder::Label(label)
                            .and(Finder::Key("asset-picker-option"))
                            .within(Finder::Id(results)),
                    )
                };
                ui.tree.visual_bounds(node).unwrap()
            });
            assert!((first.height - height).abs() < 0.02, "{windowed} {first:?}");
            assert!(
                (second.height - height).abs() < 0.02,
                "{windowed} {second:?}"
            );
            assert!(
                (second.y - first.y - height).abs() < 0.02,
                "{first:?} {second:?}"
            );
        }
    }
}

#[test]
fn studio_split_panel_caps_both_panes() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r#"SplitPanel(max_first: 230, max_second: 195, w: 320px, h: 100px)"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let divider = part(&ui, "handle");
    for (delta, pane, limit) in [
        ([250.0, 0.0], "first", 230.0),
        ([-250.0, 0.0], "second", 195.0),
    ] {
        ui.drag(&Finder::Id(divider), delta, true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let width = ui.tree.bounds(part(&ui, pane)).unwrap().width;
        assert!((width - limit).abs() <= 1.0, "{pane} width: {width}");
    }
}

#[test]
fn studio_log_console_collapses_adjacent_duplicates_and_retains_the_first_row() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r#"
LogConsole(
    collapsible: true,
    view_height: 140px,
    rows: [
            { id: 1, time: "11:00", message: "Loaded", repeats: 2 },
            { id: 2, time: "11:01", message: "Loaded" },
            { id: 3, message: "Loaded", detail: "Materials" },
            { id: 4, message: "Loaded" },
        ],
)
"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let messages = |ui: &FretTester| {
        let mount = ui.mounted().unwrap();
        ui.snapshot()
            .nodes
            .into_iter()
            .filter_map(|node| (mount.part(node.id) == Some("message")).then_some(node.id))
            .collect::<Vec<_>>()
    };
    let [first, duplicate, detail, last] = messages(&ui).try_into().unwrap();
    let occupant = ui.tree.occupant_id(first);
    let collapse =
        Finder::Label("Collapse repeated messages").and(Finder::Role(SemanticsRole::Button));
    ui.click(&collapse, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(messages(&ui), [first, detail, last]);
    assert!(ui.tree.kind(duplicate).is_none());
    assert_eq!(ui.tree.occupant_id(first), occupant);
    let repeats = part(&ui, "repeats");
    assert_eq!(
        ui.tree.text_content(repeats).map(|text| text.as_str()),
        Some("×2")
    );
    ui.click(&collapse, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let [still_first, _, still_detail, still_last] = messages(&ui).try_into().unwrap();
    assert_eq!(
        [still_first, still_detail, still_last],
        [first, detail, last]
    );
    assert_eq!(ui.tree.occupant_id(still_first), occupant);
}

#[test]
fn studio_property_projection_reveals_actions_without_retargeting_focus() {
    let mut ui = mount(
        "studio",
        "light",
        r#"@fret(1)

import "@fret_ui/studio"

action reset_exposure(String)

action key_exposure(String)
"#,
        r#"
PropertyRow(label: "Exposure", overridden: true, can_reset: true, can_keyframe: true) {
    on reset => emit reset_exposure("exposure")
    on keyframe => emit key_exposure("exposure")
    fill control(field_label, field_reason, field_disabled, field_readonly) {
        button &editor(key: "editor", a11y_label: "Edit", w: 70px, h: 22px)
    }
}
"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let editor = keyed(&ui, "editor");
    let property = part(&ui, "property");
    let reset = only(&ui, Finder::Label("Revert Exposure"));
    let keyframe = only(&ui, Finder::Label("Keyframe Exposure"));
    let reveal = ui.tree.parent(reset).unwrap();
    assert_eq!(ui.tree.parent(keyframe), Some(reveal));
    let opacity = |ui: &FretTester| {
        [reset, keyframe].map(|node| {
            ui.tree.style(node).unwrap().opacity * ui.tree.style(reveal).unwrap().opacity
        })
    };
    assert_eq!(
        opacity(&ui),
        [1.0; 2],
        "stored overrides remain discoverable"
    );
    let resting = ui.tree.bounds(editor).unwrap();
    let tap = |ui: &mut FretTester, node| {
        let point = center(ui, node);
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Touch(1), point));
        }
        let output = ui.take_output();
        output
            .actions
            .into_iter()
            .filter_map(|action| match action {
                UiAction::Trigger { action, .. } => ui
                    .store
                    .action_interner()
                    .resolve(action)
                    .map(str::to_owned),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    ui.tree
        .set_pseudo_state(property, PseudoState::SELECTED, true);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(tap(&mut ui, reset), ["reset_exposure"]);
    assert_eq!(tap(&mut ui, keyframe), ["key_exposure"]);
    ui.tree
        .set_pseudo_state(property, PseudoState::SELECTED, false);
    ui.pump(Duration::ZERO).unwrap();
    ui.tree.set_focus(Some(editor));
    let point = center(&ui, property);
    ui.dispatch(PointerPhase::Move([8.0, 0.0]).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(opacity(&ui), [1.0; 2]);
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.tree.bounds(editor).unwrap(), resting);
    capture_projection(&ui, "studio-property-hover.png");
    ui.dispatch(InputEvent::PointerLeave {
        id: PointerId::Mouse,
    });
    ui.tree
        .set_pseudo_state(property, PseudoState::SELECTED, true);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(opacity(&ui), [1.0; 2]);
    ui.tree
        .set_pseudo_state(property, PseudoState::SELECTED, false);
    key(&mut ui, KeyCode::Tab);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(reset));
    assert!(
        ui.tree
            .pseudo_state(reset)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    assert_eq!(
        ui.tree
            .state_attr(reset, "data-visual-focus-visible-within"),
        None
    );
    assert_eq!(opacity(&ui), [1.0; 2]);
    assert_eq!(
        ui.tree.state_attr(reveal, "data-visual-focus-within"),
        Some("true")
    );
    assert!(
        !ui.tree
            .semantic_flags(reset)
            .intersects(SemanticsFlags::EXPANDED | SemanticsFlags::COLLAPSED)
    );
    key(&mut ui, KeyCode::Enter);
    assert!(ui.take_output().actions.iter().any(|action| matches!(action,
        UiAction::Trigger { source, action, payload: Some(payload), .. }
        if *source == reset && ui.store.action_interner().resolve(*action) == Some("reset_exposure")
            && payload.as_str() == Some("exposure")
    )));
}

#[test]
fn studio_dirty_dock_tab_projects_hover_and_focus_without_moving_focus() {
    let mut store = DataStore::new();
    let tabs = store.path("tabs");
    let active = store.path("active");
    assert!(
        store.set(
            tabs,
            vec![record([
                ("id", 1u64.into()),
                ("label", "Shader".into()),
                ("dirty", true.into()),
                ("closable", true.into()),
                ("close_label", UiValue::Null),
                ("disabled", false.into()),
                ("reorder_target", UiValue::Null),
            ])]
            .into()
        )
    );
    assert!(store.set(active, 1u64.into()));
    let mut ui = mount(
        "studio",
        "light",
        r#"@fret(1)

import "@fret_ui/studio"
extern readonly tabs: List<DockTab>
extern readonly active: RowKey?
"#,
        r#"DockTabBar(tabs: tabs, active: active)"#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let tab = part(&ui, "tab");
    let dot = part(&ui, "dirty_indicator");
    let close = part(&ui, "close");
    let [close_icon] = *ui.tree.children(close) else {
        panic!("expected a close glyph");
    };
    let close_painted = |ui: &FretTester| {
        let icon = ui.tree.content_bounds(close_icon).unwrap();
        ui.draw_list().commands().iter().any(|cmd| {
            matches!(
                cmd,
                DrawCmd::GlyphRun {
                    source: fret_render::GlyphRunSource::Icon { bounds, .. },
                    color,
                    ..
                } if *bounds == icon && color.a > 0.0
            )
        })
    };
    assert_eq!(ui.tree.style(dot).unwrap().opacity, 1.0);
    assert!(!ui.tree.is_painted(close));
    assert!(Finder::Id(close).find(&ui.snapshot()).is_empty());
    assert!(!ui.tree.set_accessibility_focus(ui.root(), close));
    let tab_bounds = ui.tree.bounds(tab).unwrap();
    assert!(
        !close_painted(&ui),
        "dirty tabs show their indicator at rest"
    );
    capture_projection(&ui, "studio-dock-dirty.png");
    ui.hover(&Finder::Id(tab), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(close_painted(&ui), "hover reveals the close glyph");
    assert!(!ui.tree.is_painted(dot));
    assert_eq!(ui.tree.bounds(tab), Some(tab_bounds));
    assert_ne!(ui.tree.focused(), Some(close));
    capture_projection(&ui, "studio-dock-close.png");
    ui.dispatch(InputEvent::PointerLeave {
        id: PointerId::Mouse,
    });
    ui.tree.set_focus(Some(tab));
    ui.pump(Duration::ZERO).unwrap();
    assert!(close_painted(&ui), "focus reveals the close glyph");
    assert!(!ui.tree.is_painted(dot));
    assert_eq!(ui.tree.focused(), Some(tab));
    assert!(
        !ui.tree
            .semantic_flags(dot)
            .intersects(SemanticsFlags::FOCUSABLE | SemanticsFlags::EXPANDED)
    );
}

#[test]
fn studio_dirty_nonclosable_tab_keeps_its_dot_on_hover_and_focus() {
    let mut store = DataStore::new();
    let tabs = store.path("tabs");
    let active = store.path("active");
    assert!(
        store.set(
            tabs,
            vec![record([
                ("id", 1u64.into()),
                ("label", "Shader".into()),
                ("dirty", true.into()),
                ("closable", false.into()),
                ("close_label", UiValue::Null),
                ("disabled", false.into()),
                ("reorder_target", UiValue::Null),
            ])]
            .into()
        )
    );
    assert!(store.set(active, 1u64.into()));
    let mut ui = mount(
        "studio",
        "light",
        r#"@fret(1)

import "@fret_ui/studio"
extern readonly tabs: List<DockTab>
extern readonly active: RowKey?
"#,
        r#"DockTabBar(tabs: tabs, active: active)"#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let tab = part(&ui, "tab");
    let dot = part(&ui, "dirty_indicator");
    assert!(parts(&ui, "close").next().is_none());
    ui.hover(&Finder::Id(tab), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.style(dot).unwrap().opacity, 1.0);
    capture_projection(&ui, "studio-dock-dirty-nonclosable-hover.png");
    ui.dispatch(InputEvent::PointerLeave {
        id: PointerId::Mouse,
    });
    ui.tree.set_focus(Some(tab));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(tab));
    assert_eq!(ui.tree.style(dot).unwrap().opacity, 1.0);
    capture_projection(&ui, "studio-dock-dirty-nonclosable-focus.png");
}

#[test]
fn inspector_disclosure_uses_local_state_or_a_writable_host_path() {
    let mut store = DataStore::new();
    let expanded = store.path("host.expanded");
    assert!(store.set(expanded, false.into()));
    let mut tester = mount(
        "studio",
        "light",
        r#"@fret(1)

import "@fret_ui/studio"
extern expanded: Bool = "host.expanded"
"#,
        r#"
        InspectorSection &local(label: "Local") {
            text("Local body")
        }
        InspectorSection &controlled(label: "Controlled", expanded <=> expanded) {
            text("Controlled body")
        }
        "#,
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let local = Finder::Label("Local").and(Finder::Role(SemanticsRole::Button));
    let controlled = Finder::Label("Controlled").and(Finder::Role(SemanticsRole::Button));
    let assert_expanded = |tester: &FretTester, finder: &Finder<'_>, expanded: bool| {
        let button = only(tester, finder);
        let header = tester.tree.parent(button).unwrap();
        let section = tester.tree.parent(header).unwrap();
        let [body] = parts(tester, "content")
            .filter(|&node| tester.tree.parent(node) == Some(section))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let semantic = tester.tree.semantic_node(button).unwrap();
        assert_eq!(semantic.role, SemanticsRole::Button);
        assert_eq!(semantic.flags.contains(SemanticsFlags::EXPANDED), expanded);
        assert_eq!(
            semantic.flags.contains(SemanticsFlags::COLLAPSED),
            !expanded
        );
        assert_eq!(tester.tree.is_available(body), expanded, "{finder:?}");
    };
    assert_expanded(&tester, &local, true);
    assert_expanded(&tester, &controlled, false);

    tester.click(&local, true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert_expanded(&tester, &local, false);
    tester.click(&local, true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert_expanded(&tester, &local, true);
    assert!(tester.take_output().actions.is_empty());

    tester.click(&controlled, true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert_expanded(&tester, &controlled, false);
    let controlled_button = only(&tester, &controlled);
    let controlled_section = tester
        .tree
        .parent(tester.tree.parent(controlled_button).unwrap())
        .unwrap();
    accept_write(
        &mut tester,
        controlled_section,
        expanded,
        true,
        ExpectedWrite::AtomicBase,
        (ChangeSource::Mouse, ChangeReason::TriggerToggle),
    );
    assert_expanded(&tester, &controlled, true);
}

#[test]
fn studio_scrub_and_vec3_keep_invalid_borders_inside_keyboard_focus_rings() {
    for (body, input_label, ring_part) in [
        (
            r#"ScrubNumber(value <=> exposure, accessible_name: "Exposure")"#,
            "Exposure",
            None,
        ),
        (
            r#"Vec3Row(value <=> position) as part axes = axes"#,
            "Position X",
            Some("axes"),
        ),
    ] {
        let mut store = DataStore::new();
        let exposure = store.path("host.exposure");
        let position = store.path("host.position");
        assert!(store.set(exposure, 5.0.into()));
        assert!(store.set(position, UiValue::Vec3([0.0; 3])));
        let mut tester = mount(
            "studio",
            "dark",
            r#"@fret(1)

import "@fret_ui/studio"
extern exposure: Number? = "host.exposure"
extern position: Vec3 = "host.position"
"#,
            body,
            store,
        );
        tester.pump(Duration::ZERO).unwrap();
        let input = only(
            &tester,
            Finder::Label(input_label).and(Finder::Role(SemanticsRole::SpinButton)),
        );
        let frame = input;
        let axes = ring_part.map(|name| part(&tester, name));
        key(&mut tester, KeyCode::Tab);
        assert_eq!(tester.tree.focused(), Some(input));
        key(&mut tester, KeyCode::Enter);
        let edit = tester.dispatch(InputEvent::TextCommit("4.3.2".into()));
        assert!(edit.consumed);
        key(&mut tester, KeyCode::Enter);
        tester.pump(Duration::ZERO).unwrap();
        let state = tester.tree.pseudo_state(input);
        assert!(
            state.contains(PseudoState::INVALID | PseudoState::FOCUS_VISIBLE),
            "{input_label}"
        );
        let palette = registry_palette("studio", "dark");
        assert_eq!(
            tester.tree.style(input).unwrap().border_color,
            palette("$status.danger")
        );
        assert_eq!(ring_width(&tester, frame), 2.0);
        if let Some(axes) = axes {
            assert_eq!(ring_width(&tester, axes), 0.0);
            for label in ["Position Y", "Position Z"] {
                let other = only(
                    &tester,
                    Finder::Label(label).and(Finder::Role(SemanticsRole::SpinButton)),
                );
                assert_eq!(ring_width(&tester, other), 0.0);
            }
        }
        let decoration = tester.tree.style(frame).unwrap().decoration.unwrap();
        assert_eq!(decoration.ring_color, palette("$border.focus"));
    }
}

#[test]
fn split_panel_paints_a_one_pixel_resting_divider_with_a_wider_hit_target() {
    for (theme, orientation, expected_border, cursor) in [
        (
            "light",
            "Horizontal",
            [1.0, 0.0, 0.0, 0.0],
            CursorIcon::ColResize,
        ),
        (
            "dark",
            "Vertical",
            [0.0, 0.0, 1.0, 0.0],
            CursorIcon::RowResize,
        ),
    ] {
        let mut tester = mount(
            "studio",
            theme,
            r#"@fret(1)

import "@fret_ui/studio"
"#,
            &format!("SplitPanel(orientation: .{orientation}, w: 320px, h: 100px)"),
            DataStore::new(),
        );
        tester.pump(Duration::ZERO).unwrap();
        let divider = part(&tester, "handle");
        let bounds = tester.tree.visual_bounds(divider).unwrap();
        let [offset_x, offset_y] = if orientation == "Horizontal" {
            assert_eq!(bounds.width, 1.0);
            [-3.0, bounds.height / 2.0]
        } else {
            assert_eq!(bounds.height, 1.0);
            [bounds.width / 2.0, -3.0]
        };
        let (_, border, paint) = quad(&tester, bounds);
        assert_eq!(border.0, expected_border, "{theme}");
        let palette = registry_palette("studio", theme);
        assert_eq!(paint.unwrap().border_color, palette("$border.separator"));
        let hit_slop_point = [bounds.x + offset_x, bounds.y + offset_y];
        assert_eq!(
            tester.tree.hit_test(tester.root(), hit_slop_point),
            Some(divider)
        );
        tester.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, hit_slop_point));
        assert_eq!(tester.tree.cursor_icon(PointerId::Mouse), cursor);
    }
}

#[test]
fn studio_checked_checkbox_keeps_its_keyboard_focus_stroke_visible() {
    for theme in ["dark", "light", "high-contrast"] {
        let mut ui = mount(
            "studio",
            theme,
            r#"import "@fret_ui/studio""#,
            r#"
WorkbenchInspector(model: {
    groups: [{
        id: 1u64,
        label: "Display",
        fields: [{ id: 2u64, label: "Visible", value: .Boolean(true) }],
    }],
})
"#,
            DataStore::new(),
        );
        ui.pump(Duration::ZERO).unwrap();
        let section = only(
            &ui,
            Finder::Label("Display").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(ui.tree.set_focus_in(ui.root(), section));
        key(&mut ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        let checkbox = only(
            &ui,
            Finder::Label("Visible").and(Finder::Role(SemanticsRole::CheckBox)),
        );
        assert_eq!(ui.tree.focused(), Some(checkbox));
        let style = ui.tree.style(checkbox).unwrap();
        let decoration = style.decoration.unwrap();
        let palette = registry_palette("studio", theme);
        assert_eq!(decoration.ring_width, 2.0);
        assert_eq!(decoration.ring_offset, -2.0);
        assert_eq!(decoration.ring_color, palette("$text.on-accent"));
        assert!(
            contrast_over(decoration.ring_color, style.background) >= 3.0,
            "{theme}"
        );
    }
}

#[test]
fn studio_destructive_menu_option_paints_its_press_with_readable_ink() {
    for theme in ["dark", "light", "high-contrast"] {
        let mut ui = mount(
            "studio",
            theme,
            r#"import "@fret_ui/studio""#,
            r#"
ContextMenu(label: "Actions", items: [{ id: 1, label: "Delete selection", destructive: true }]) {
    fill target {
        text("Actions", selectable: false)
    }
}
"#,
            DataStore::new(),
        );
        ui.pump(Duration::ZERO).unwrap();
        let trigger = part(&ui, "trigger");
        let point = center(&ui, trigger);
        for phase in [
            PointerPhase::Down(PointerButton::Secondary),
            PointerPhase::Up(PointerButton::Secondary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
        }
        ui.pump_until_settled().unwrap();
        let option = only(
            &ui,
            Finder::Label("Delete selection").and(Finder::Role(SemanticsRole::MenuItem)),
        );
        let label = ui
            .tree
            .children(option)
            .iter()
            .flat_map(|&node| ui.tree.children(node))
            .copied()
            .find(|&node| {
                ui.tree.text_content(node).map(|text| text.as_str()) == Some("Delete selection")
            })
            .unwrap();
        let rect = ui.tree.visual_bounds(option).unwrap();
        let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(80)).unwrap();
        let palette = registry_palette("studio", theme);
        assert_eq!(
            ui.tree.style(option).unwrap().background,
            palette("$status.danger-tint")
        );
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        let background = ui.tree.style(option).unwrap().background;
        let ink = ui.tree.style(label).unwrap().text_color;
        assert_eq!(ink, palette("$status.danger"));
        assert_ne!(background, palette("$status.danger-tint"));
        assert!(contrast_over(ink, background) >= 4.5, "{theme}");
    }
}

#[test]
fn studio_palette_launcher_focus_and_result_highlight_paint_independently() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"
        import "@fret_ui/studio"
        state open: Bool = false
        state query: String = ""
        "#,
        r#"CommandPalette(open <=> open, query <=> query, commands: [{ id: 1u64, label: "Snap to grid" }])"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    key(&mut ui, KeyCode::Tab);
    ui.pump(Duration::ZERO).unwrap();
    let launcher = part(&ui, "trigger");
    assert_eq!(ui.tree.focused(), Some(launcher));
    let style = ui.tree.style(launcher).unwrap();
    let decoration = style.decoration.unwrap();
    let palette = registry_palette("studio", "dark");
    assert_eq!(decoration.ring_width, 2.0);
    assert_eq!(decoration.ring_offset, -2.0);
    assert_eq!(decoration.ring_color, palette("$border.focus"));

    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::from_millis(200)).unwrap();
    let search = part(&ui, "input");
    assert_eq!(ui.tree.focused(), Some(search));
    let option = only(
        &ui,
        Finder::Label("Snap to grid").and(Finder::Role(SemanticsRole::Option)),
    );
    assert_eq!(
        ui.tree.style(option).unwrap().background,
        palette("$accent.subtle")
    );
}
