use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, InputEvent, KeyCode, PointerButton, PointerId, PseudoState,
    UiAction, UiValue,
    input::{CursorIcon, PointerPhase},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::{Color, DrawCmd};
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
    let divider = crate::package_fixtures::endpoint(&ui, "handle");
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
            .nodes()
            .iter()
            .filter_map(|node| (mount.part(node.id()) == Some("message")).then_some(node.id()))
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
        Some("×3")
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
            .into_actions()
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
    assert!(ui.take_output().actions().iter().any(|action| matches!(action,
        UiAction::Trigger { source, action, payload: Some(payload), .. }
        if *source == reset && ui.store.action_interner().resolve(*action) == Some("reset_exposure")
            && payload.as_str() == Some("exposure")
    )));
}

#[test]
fn studio_dirty_dock_tab_projects_hover_and_focus_without_moving_focus() {
    check_dirty_dock_tab("light");
}

#[test]
fn studio_dirty_dock_tab_keeps_close_and_dot_exclusive_in_high_contrast() {
    check_dirty_dock_tab("high-contrast");
}

fn check_dirty_dock_tab(theme: &str) {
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
        theme,
        r#"@fret(1)

import "@fret_ui/studio"
extern readonly tabs: List<DockTab>
extern readonly active: RowKey?
"#,
        r#"DockTabBar(tabs: tabs, active: active, show_dirty_close: false)"#,
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let tab = part(&ui, "tab");
    let dot = crate::package_fixtures::endpoint(&ui, "dirty_indicator");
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
    assert!(ui.tree.is_painted(dot));
    assert_eq!(ui.tree.style(dot).unwrap().opacity, 1.0);
    assert!(!ui.tree.is_painted(close));
    assert!(Finder::Id(close).find(&ui.snapshot()).is_empty());
    assert!(!ui.tree.set_accessibility_focus(ui.root(), close));
    let tab_bounds = ui.tree.bounds(tab).unwrap();
    assert!(
        !close_painted(&ui),
        "dirty tabs show their indicator at rest"
    );
    capture_projection(&ui, &format!("studio-dock-dirty-{theme}.png"));
    ui.hover(&Finder::Id(tab), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(close_painted(&ui), "hover reveals the close glyph");
    assert!(!ui.tree.is_painted(dot));
    assert_eq!(ui.tree.bounds(tab), Some(tab_bounds));
    assert_ne!(ui.tree.focused(), Some(close));
    capture_projection(&ui, &format!("studio-dock-close-{theme}.png"));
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
    let dot = crate::package_fixtures::endpoint(&ui, "dirty_indicator");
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
    assert!(tester.take_output().actions().is_empty());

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
fn disabled_inspector_section_dims_its_trigger_and_blocks_toggles() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action toggled(Bool)"#,
        r#"
InspectorSection(label: "Locked", disabled: true) {
    on toggle(next) => emit toggled(next)
    fill { text("Locked body") }
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    let trigger = part(&ui, "trigger");
    let flags = SemanticsFlags::DISABLED | SemanticsFlags::EXPANDED;
    assert!(
        ui.tree
            .semantic_node(trigger)
            .unwrap()
            .flags
            .contains(flags)
    );
    assert!(
        ui.tree
            .pseudo_state(trigger)
            .contains(PseudoState::DISABLED)
    );
    let ink = registry_palette("studio", "dark")("$text.disabled");
    let &[icons, label] = ui.tree.children(trigger) else {
        panic!("expected a disclosure icon stack and label");
    };
    assert_eq!(ui.tree.style(label).unwrap().text_color, ink);
    for &icon in ui.tree.children(icons) {
        assert_eq!(ui.tree.style(icon).unwrap().text_color, ink);
    }
    ui.click(&Finder::Id(trigger), false).unwrap();
    ui.pump_until_settled().unwrap();
    assert!(ui.take_output().actions().is_empty());
    assert!(
        ui.tree
            .semantic_node(trigger)
            .unwrap()
            .flags
            .contains(flags)
    );
}

#[test]
fn workbench_section_proposes_read_only_expansion_and_keeps_editors_writable() {
    let mut store = DataStore::new();
    let expanded = store.path("host.expanded");
    assert!(store.set(expanded, true.into()));
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
extern readonly expanded: Bool = "host.expanded"
action toggled(Bool)
action edited(RowKey)"#,
        r#"
WorkbenchInspector(model: { groups: [{
    id: 1u64, label: "Display", expanded: expanded,
    fields: [{ id: 2u64, label: "Visible", value: .Boolean(true) }],
}] }) {
    on toggle_section(_, next) => emit toggled(next)
    on edit(request) => emit edited(request.field)
}
"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    let trigger = Finder::Label("Display").and(Finder::Role(SemanticsRole::Button));
    let editor = only(
        &ui,
        Finder::Label("Visible").and(Finder::Role(SemanticsRole::CheckBox)),
    );
    for next in [false, true] {
        ui.click(&trigger, true).unwrap();
        ui.pump_until_settled().unwrap();
        let actions = ui.take_output().into_actions();
        assert!(
            matches!(actions.as_slice(),
                [UiAction::Trigger { action, payload: Some(UiValue::Bool(value)), .. }]
                    if *value == next && ui.store.action_interner().resolve(*action) == Some("toggled")
            ),
            "{actions:?}"
        );
        assert_eq!(ui.tree.is_available(editor), !next);
        assert!(ui.store.set(expanded, next.into()));
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.tree.is_available(editor), next);
    }
    ui.click(&Finder::Id(editor), true).unwrap();
    ui.pump_until_settled().unwrap();
    assert!(
        ui.take_output()
            .actions()
            .iter()
            .any(|action| matches!(action,
                UiAction::Trigger { action, payload: Some(UiValue::U64(2)), .. }
                    if ui.store.action_interner().resolve(*action) == Some("edited")
            ))
    );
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
        let divider = crate::package_fixtures::endpoint(&tester, "handle");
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
        let width = if theme == "high-contrast" { 3.0 } else { 2.0 };
        assert_eq!(decoration.ring_width, width);
        assert_eq!(decoration.ring_offset, -width);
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
        palette("$surface.hover")
    );
}

#[test]
fn studio_scrub_bar_and_checkbox_ink_are_visible_in_each_palette() {
    for theme in ["dark", "light", "high-contrast"] {
        let mut store = DataStore::new();
        let exposure = store.path("host.exposure");
        assert!(store.set(exposure, 0.5.into()));
        let mut ui = mount(
            "studio",
            theme,
            r#"import "@fret_ui/studio"
extern exposure: Number? = "host.exposure""#,
            r#"
ScrubNumber(label: "X", value <=> exposure, min: 0.0, max: 1.0)
WorkbenchInspector(model: {groups: [{id: 1u64, label: "Display", fields: [
    {id: 2u64, label: "Visible", value: .Boolean(true)},
    {id: 3u64, label: "Mixed visibility", value: .Boolean(null)},
]}]})
"#,
            store,
        );
        ui.pump_until_settled().unwrap();
        let fill = crate::package_fixtures::endpoint(&ui, "fill");
        let stack = ui.tree.parent(fill).unwrap();
        let bar = ui.tree.bounds(fill).unwrap();
        let track = ui.tree.bounds(stack).unwrap();
        let palette = registry_palette("studio", theme);
        let (&edge, body) = ui.tree.children(fill).split_last().unwrap();
        let marker = ui.tree.bounds(edge).unwrap();
        assert_eq!(marker.height, 2.);
        assert_eq!(marker.width, bar.width);
        let clearance = track.y + track.height - marker.y - marker.height;
        assert_eq!(clearance, 0., "the joined edge must meet its inner frame");
        assert_eq!(
            ui.tree.style(edge).unwrap().background,
            palette("$scrub.range")
        );
        assert_eq!(body.len(), 1);
        let tint = ui.tree.style(body[0]).unwrap();
        if theme == "high-contrast" {
            assert_eq!(tint.opacity, 0.);
            assert_eq!(tint.background.a, 0.);
        } else {
            assert_eq!(ui.tree.bounds(body[0]).unwrap().height, track.height);
            assert!(tint.opacity > 0. && tint.opacity < 0.1);
        }
        let input = only(&ui, Finder::Role(SemanticsRole::SpinButton));
        crate::craft_harness::assert_scrub_paint_order(&ui, fill, input);
        assert_eq!(ui.tree.style(input).unwrap().background.a, 0.);
        for editing in [false, true] {
            if editing {
                ui.click(&Finder::Id(input), true).unwrap();
                ui.pump(Duration::ZERO).unwrap();
                assert!(ui.tree.is_text_editing(input));
            }
            use crate::craft_harness::{contrast_ratio, pixel_luminance};
            let image = fret_test::golden::CpuGoldenRenderer::default()
                .capture(&ui)
                .unwrap()
                .into_image();
            crate::craft_harness::save_fixture_capture(
                &image,
                &format!("scrub-{theme}-{editing}.png"),
            );
            let marker = ui.tree.visual_bounds(edge).unwrap();
            let sample = |dx: f32| {
                pixel_luminance(
                    image
                        .pixel(
                            (marker.x + marker.width + dx) as u32,
                            (marker.y + 1.) as u32,
                        )
                        .unwrap(),
                )
            };
            for dx in [-5., -4.] {
                assert!(
                    contrast_ratio(sample(dx), sample(4.)) >= 3.,
                    "{theme} editing={editing} {marker:?}"
                );
            }
        }
        assert!((bar.width - track.width * 0.5).abs() <= 1.0);
        assert_eq!(bar.y + bar.height, track.y + track.height);
        for name in ["Visible", "Mixed visibility"] {
            let checkbox = only(
                &ui,
                Finder::Label(name).and(Finder::Role(SemanticsRole::CheckBox)),
            );
            let mark = ui.tree.children(checkbox)[0];
            let ink = ui.tree.node_foreground(mark);
            let surface = ui.tree.style(checkbox).unwrap().background;
            let minimum = if theme == "high-contrast" { 7.0 } else { 4.5 };
            assert!(
                contrast_over(ink, surface) >= minimum,
                "{name} in {theme}: {ink:?} over {surface:?}"
            );
        }
        crate::craft_harness::capture_fixture(&mut ui, &format!("studio-ink-{theme}.png"));
    }
}

#[test]
fn studio_inline_disclosure_and_touch_keyframe_emit_once() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action expand_branch(RowKey)
action select_row(List<RowKey>)
state chosen: List<RowKey> = [19u64]
action add_key()"#,
        r#"
TreeOutliner(mode: .Inline, selection <=> chosen, items: [{id: 17u64, branch: true, label: "Parent"}, {id: 19u64, label: "Other"}]) {
    on select(keys) => emit select_row(keys)
    on expand(key) => emit expand_branch(key)
}
PropertyRow(label: "Scale", can_keyframe: true) @theme(apply: touch) {
    on keyframe => emit add_key()
    fill control { text("100%") }
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    let trigger = only(
        &ui,
        Finder::Label("Expand or collapse").and(Finder::Role(SemanticsRole::Button)),
    );
    let owner = ui.base.control(keyed(&ui, "outline-inline")).unwrap();
    let expected = UiValue::List([UiValue::U64(19)].into());
    assert_eq!(ui.base.state(owner).unwrap().accepted_value(), &expected);
    let action = only(&ui, Finder::Label("Keyframe Scale"));
    assert!(ui.tree.bounds(action).unwrap().height >= 44.0);
    for (node, name, payload) in [
        (trigger, "expand_branch", Some(UiValue::U64(17))),
        (action, "add_key", None),
    ] {
        let point = center(&ui, node);
        let overlay = ui.tree.parent(node).unwrap();
        assert_eq!(ui.tree.style(overlay).unwrap().opacity, 1.0, "{name}");
        assert_eq!(ui.tree.hit_test(ui.root(), point), Some(node), "{name}");
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Touch(1), point));
        }
        let actions = ui.take_output().into_actions();
        let matches = actions.iter().filter(|event| matches!(event,
            UiAction::Trigger {action, payload: value, ..} if ui.store.action_interner().resolve(*action) == Some(name) && *value == payload
        )).count();
        assert_eq!(matches, 1, "{name}: {actions:?}");
        assert_eq!(actions.len(), 1, "unexpected selection: {actions:?}");
        assert_eq!(ui.base.state(owner).unwrap().accepted_value(), &expected);
    }
}

#[test]
fn studio_menu_toggles_select_once_per_activation() {
    use std::fmt::Write as _;
    let mut source = String::from(
        r#"@fret(1)
import { studio_dark } from "@fret_ui/studio/themes"
import "@fret_ui/studio"
action select_menu(RowKey)
"#,
    );
    let mut cases = Vec::new();
    for kind in [".Checkbox", ".Radio"] {
        for checked in ["null", "false", "true"] {
            let sibling = if kind == ".Radio" && checked == "null" {
                r#"{id: 3u64, label: "Guides", kind: .Radio, group: "mode", default_checked: true},"#
            } else {
                ""
            };
            let entry = format!("Case{}", cases.len());
            writeln!(
                source,
                r#"export component {entry}() {{
    col(w: 360px, h: 420px, align_x: .start, pad: 8px, gap: 8px) @theme(apply: studio_dark) {{
        MenuBar(menus: [{{id: 1u64, label: "View", items: [
            {{id: 2u64, label: "Grid", kind: {kind}, group: "mode", checked: {checked}}},
            {sibling}
        ]}}]) {{ on select(id) => emit select_menu(id) }}
    }}
}}"#
            )
            .unwrap();
            cases.push((entry, kind, checked));
        }
    }
    let module = crate::package_fixtures::compile(&source, &crate::fixtures::tags());
    for (entry, kind, checked) in cases {
        for code in [None, Some(KeyCode::Enter), Some(KeyCode::Space)] {
            let mut ui = FretTester::mount_compiled(
                std::sync::Arc::clone(&module),
                &entry,
                (360.0, 420.0),
                DataStore::new(),
                fret_data::patch::MountOptions::default()
                    .with(|options| options.track_changes = true),
            )
            .unwrap();
            ui.pump_until_settled().unwrap();
            ui.click(
                &Finder::Label("View").and(Finder::Role(SemanticsRole::MenuItem)),
                true,
            )
            .unwrap();
            ui.pump_until_settled().unwrap();
            if let Some(code) = code.clone() {
                key(&mut ui, code);
            } else {
                let role = if kind == ".Radio" {
                    SemanticsRole::MenuItemRadio
                } else {
                    SemanticsRole::MenuItemCheckBox
                };
                ui.click(&Finder::Role(role).and(Finder::Label("Grid")), true)
                    .unwrap();
            }
            let actions = ui.take_output().into_actions();
            assert!(
                matches!(actions.as_slice(), [UiAction::Trigger {action, payload: Some(UiValue::U64(2)), ..}] if ui.store.action_interner().resolve(*action) == Some("select_menu")),
                "{kind} {checked} {code:?}: {actions:?}"
            );
        }
    }
}

#[test]
fn studio_action_toggles_expose_pressed_and_dispatch_once() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action activate()"#,
        r#"
WorkbenchOutlinerRow(item: {id: 1u64, label: "Cube"}) {
    on lock(key) => emit activate()
    on visibility(key) => emit activate()
}
ToolStrip(exclusive: true, active_key: 1u64, tools: [{id: 1u64, label: "Move", icon: null, shortcut: null, checked: null}]) {
    on activate(key) => emit activate()
}
DevTools() {
    on toggle_overlay(which) => emit activate()
    on toggle_state(which) => emit activate()
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for (name, pressed, local) in [
        ("Hide Cube", true, false),
        ("Lock Cube", false, false),
        ("Move", true, false),
        ("Box model", false, true),
        ("Hover", false, true),
    ] {
        let node = only(
            &ui,
            Finder::Label(name).and(Finder::Role(SemanticsRole::Button)),
        );
        assert_eq!(
            ui.tree.semantic_node(node).unwrap().pressed,
            Some(pressed),
            "{name}"
        );
        ui.click(&Finder::Id(node), true).unwrap();
        let actions = ui.take_output().into_actions();
        ui.pump_until_settled().unwrap();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger {action,..}] if ui.store.action_interner().resolve(*action) == Some("activate")),
            "{name}: {actions:?}"
        );
        assert_eq!(
            ui.tree.semantic_node(node).unwrap().pressed,
            Some(pressed || local),
            "{name}"
        );
    }
    for tab in ["Cascade", "Elements"] {
        ui.click(
            &Finder::Label(tab).and(Finder::Role(SemanticsRole::Tab)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        for name in ["Box model", "Hover"] {
            let toggle = Finder::Label(name).and(Finder::Role(SemanticsRole::Button));
            if tab == "Cascade" {
                assert!(toggle.find(&ui.snapshot()).is_empty());
            } else {
                assert_eq!(
                    ui.tree.semantic_node(only(&ui, toggle)).unwrap().pressed,
                    Some(true)
                );
            }
        }
    }
}

#[test]
fn studio_preview_pick_closes_the_inline_picker_and_preserves_source_reference() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state picker_visible: Bool = false
action select_asset(RowKey)"#,
        r#"
PreviewInspector(open <=> picker_visible, inventory: {reference: "mesh/cube", options: [
    {id: 4u64, name: "Sphere", label: "Sphere"},
]}) { on open => set picker_visible = true
 on pick(key) => emit select_asset(key) }
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    crate::craft_harness::required_text(&ui, "mesh/cube");
    ui.click(&Finder::Label("Choose Preview Mesh"), true)
        .unwrap();
    ui.pump_until_settled().unwrap();
    let option = Finder::Label("Sphere").and(Finder::Key("asset-picker-option"));
    ui.click(&option, true).unwrap();
    let actions = ui.take_output().into_actions();
    ui.pump_until_settled().unwrap();
    assert!(
        option.find(&ui.snapshot()).is_empty(),
        "picker remained open {actions:?}"
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger {action, payload: Some(UiValue::U64(4)), ..}] if ui.store.action_interner().resolve(*action) == Some("select_asset")),
        "{actions:?}"
    );
}

#[test]
fn studio_log_console_filters_without_counts_and_groups_visible_neighbors() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r#"
LogConsole(collapse: true, rows: [
    {id: 1, message: "Ready"},
    {id: 2, level: .Warning, message: "Stale"},
    {id: 3, message: "Ready"},
])
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for (name, count) in [("Show Warnings", 1), ("Show Info", 0), ("Show Info", 1)] {
        ui.click(
            &Finder::Label(name).and(Finder::Role(SemanticsRole::CheckBox)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        assert_eq!(parts(&ui, "message").count(), count);
        assert_eq!(
            ui.tree.node_ids().any(|id| ui.tree.is_painted(id)
                && ui
                    .tree
                    .text_content(id)
                    .is_some_and(|text| text.as_str() == "No entries")),
            count == 0
        );
        if count == 1 {
            let viewport = ui.tree.visual_bounds(part(&ui, "viewport")).unwrap();
            let fixture = ui.tree.bounds(ui.root()).unwrap();
            assert!(
                viewport.x + viewport.width <= fixture.x + fixture.width - 8.0,
                "filtered console escaped the fixture padding: {viewport:?} in {fixture:?}"
            );
            let badge = ui
                .tree
                .visual_bounds(crate::craft_harness::required_text(&ui, "×2"))
                .unwrap();
            assert!(
                badge.x + badge.width <= viewport.x + viewport.width,
                "{badge:?} in {viewport:?}"
            );
        }
    }
}

#[test]
fn studio_inline_rename_owns_the_caret_and_keeps_selection() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state chosen: List<RowKey> = [2u64]
action select_row(List<RowKey>)
action renamed(String)"#,
        r#"
TreeOutliner(mode: .Inline, selection <=> chosen, items: [
    {id: 1u64, label: "Cube", editing: true}, {id: 2u64, label: "Light"},
]) {
    on select(keys) => emit select_row(keys)
    on rename(_, label) => emit renamed(label)
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    let editor = only(&ui, Finder::Role(SemanticsRole::TextInput));
    let list = keyed(&ui, "outline-inline");
    assert_eq!(ui.tree.focused(), Some(editor));
    for finish in [KeyCode::Escape, KeyCode::Enter] {
        assert!(ui.tree.set_focus_in(ui.root(), list));
        ui.click(&Finder::Id(editor), true).unwrap();
        assert_eq!(ui.tree.focused(), Some(editor));
        assert_eq!(
            ui.base
                .state(ui.base.control(list).unwrap())
                .unwrap()
                .accepted_value()
                .as_list(),
            Some(&[UiValue::U64(2)][..])
        );
        assert!(ui.take_output().actions().is_empty());
        let _ = ui.tree.set_text_selection_utf16(editor, [0, 4]);
        assert!(ui.dispatch(InputEvent::TextCommit("Ball".into())).consumed);
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "Ball");
        key(&mut ui, finish.clone());
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.tree.focused(), Some(list));
        let actions = ui.take_output().into_actions();
        if finish == KeyCode::Escape {
            assert!(actions.is_empty(), "{actions:?}");
        } else {
            assert!(
                matches!(actions.as_slice(), [UiAction::Trigger{payload: Some(s), ..}] if s.as_str()==Some("Ball")),
                "{actions:?}"
            );
        }
    }
}

#[test]
fn studio_rename_rebases_at_the_same_callsite_when_the_owner_changes() {
    use crate::{fixtures::mount_registry_blueprint, package_fixtures};

    // The v1 bundle fixes each extern to one scalar type (RowKey lowers to u64).
    // Specialize the registry row's signature in memory and reload the same call
    // site to cross the type boundary without changing its rename body.
    fn fixture(string_key: bool) -> fret_data::UiBlueprint {
        const URI: &str = "@fret_ui/studio/src/components/outliner_row.fret";
        let module = package_fixtures::source(URI);
        let start = module.find("export component OutlinerRow(").unwrap();
        let row = module[start..].split_once("\n}").unwrap().0;
        let mut probe = row.replacen("OutlinerRow(", "RenameProbe(", 1);
        let (ty, input) = if string_key {
            probe = probe
                .replace("RowKey = 0u64", "String")
                .replace("RowKey", "String");
            ("String", "text_id")
        } else {
            ("RowKey", "numeric_id")
        };
        let source = format!(
            r#"@fret(1)
import {{ RenameProbe }} from "@fret_ui/studio"
extern readonly numeric_id: RowKey
extern readonly text_id: String
extern readonly name: String
struct Rename {{ target: {ty}, value: String }}
action rename(Rename)
export component Fixture() {{
    col(w: 360px, h: 420px) {{
        RenameProbe(row_key: {input}, label: name, editing: true) {{
            on rename(id, label) => emit rename({{target: id, value: label}})
        }}
    }}
}}
"#
        );
        package_fixtures::fixture_with_files(&source, &[(URI, &format!("{module}\n{probe}\n}}\n"))])
    }

    let mut store = DataStore::new();
    let numeric = store.path("numeric_id");
    let text = store.path("text_id");
    let name = store.path("name");
    assert!(store.set(numeric, UiValue::U64(10)));
    assert!(store.set(text, "10".into()));
    assert!(store.set(name, "Cube".into()));
    let mut ui =
        mount_registry_blueprint("studio", "Fixture", fixture(false), (360.0, 420.0), store);
    ui.pump_until_settled().unwrap();
    let mut path = numeric;
    for (owner, label) in [
        (UiValue::U64(20), "Sphere"),
        (UiValue::U64(20), "Corrected"),
        (UiValue::U64(10), "Cube"),
        ("10".into(), "Cube"),
        ("a:b".into(), "c"),
        ("a".into(), "b:c"),
    ] {
        let editor = only(&ui, Finder::Role(SemanticsRole::TextInput));
        ui.click(&Finder::Id(editor), true).unwrap();
        assert!(ui.dispatch(InputEvent::TextCommit("stale".into())).consumed);
        ui.pump_until_settled().unwrap();
        assert!(ui.tree.text_edit(editor).unwrap().draft().contains("stale"));
        if path == numeric && owner.as_str().is_some() {
            ui.reload(fixture(true)).unwrap();
            path = text;
        } else {
            let changed_owner = ui.store.set(path, owner.clone());
            let changed_label = ui.store.set(name, label.into());
            assert!(changed_owner || changed_label);
        }
        assert_eq!(ui.store.get(path), Some(&owner));
        ui.pump_until_settled().unwrap();
        let next = only(&ui, Finder::Role(SemanticsRole::TextInput));
        assert_eq!(ui.tree.focused(), Some(next));
        assert_eq!(ui.tree.text_edit(next).unwrap().draft(), label);
        key(&mut ui, KeyCode::Enter);
        let actions = ui.take_output().into_actions();
        let [
            UiAction::Trigger {
                payload: Some(rename),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("{actions:?}");
        };
        let rename = rename.as_object().unwrap();
        assert_eq!(rename["target"], owner);
        assert_eq!(rename["value"].as_str(), Some(label));
    }
}

#[test]
fn studio_wrapping_vectors_disable_link_but_keep_numeric_editing() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state point: Vec3 = {x: 2.0, y: 3.0, z: 4.0}"#,
        r#"
Vec3Row(value <=> point, min: 0.0, max: 10.0, step: 1.0, drag_speed: 0.5, show_link: true, wrap_around: true, proportional: true)
text(f"Position {point.x:.1} / {point.y:.1}")
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    let link = only(&ui, Finder::Label("Link Position axes"));
    assert!(ui.tree.pseudo_state(link).contains(PseudoState::DISABLED));
    assert_eq!(ui.tree.semantic_node(link).unwrap().pressed, Some(false));
    let editor = only(&ui, Finder::Label("Position X"));
    key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(editor));
    key(&mut ui, KeyCode::Enter);
    let len = ui.tree.text_edit(editor).unwrap().draft().len();
    let _ = ui.tree.set_text_selection_utf16(editor, [0, len]);
    assert!(ui.dispatch(InputEvent::TextCommit("7".into())).consumed);
    key(&mut ui, KeyCode::Enter);
    ui.pump_until_settled().unwrap();
    crate::craft_harness::required_text(&ui, "Position 7.0 / 3.0");
    let handle = crate::package_fixtures::endpoints(&ui, "handle")
        .find(|&h| {
            ui.tree
                .children(h)
                .iter()
                .any(|&c| ui.tree.text_content(c).is_some_and(|t| t.as_str() == "X"))
        })
        .expect("X axis scrub handle");
    ui.drag(&Finder::Id(handle), [12.0, 0.0], true).unwrap();
    ui.pump_until_settled().unwrap();
    crate::craft_harness::required_text(&ui, "Position 3.0 / 3.0");
}

#[test]
fn studio_inline_picker_can_reopen_and_pick_the_same_asset() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action pick_asset(RowKey)"#,
        r#"
AssetPickerPopover(items: [{id: 4u64, label: "Sphere"}]) {
    on pick(key) => emit pick_asset(key)
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for attempt in 1..=2 {
        ui.click(&Finder::Label("Choose Asset"), true).unwrap();
        ui.pump_until_settled().unwrap();
        let option = Finder::Label("Sphere").and(Finder::Key("asset-picker-option"));
        let [item] = option.find(&ui.snapshot()).try_into().unwrap();
        let root = keyed(&ui, "asset_picker_results");
        let owner = ui.base.control(root).unwrap();
        assert_eq!(
            ui.base.state(owner).unwrap().draft_phase(),
            None,
            "attempt {attempt}"
        );
        assert_eq!(
            ui.base.state(owner).unwrap().accepted_value(),
            &UiValue::Null,
            "attempt {attempt}"
        );
        assert_eq!(
            ui.tree.semantic_node(item).unwrap().role,
            SemanticsRole::Option
        );
        assert!(!ui.tree.pseudo_state(item).contains(PseudoState::DISABLED));
        ui.click(&option, true).unwrap();
        let actions = ui.take_output().into_actions();
        ui.pump_until_settled().unwrap();
        assert!(
            matches!(
                actions.as_slice(),
                [UiAction::Trigger {
                    payload: Some(UiValue::U64(4)),
                    ..
                }]
            ),
            "pick {attempt}: {actions:?}"
        );
        assert!(option.find(&ui.snapshot()).is_empty());
    }
}

#[test]
fn studio_controlled_preview_respects_a_vetoed_open_request() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action requested()"#,
        r#"
PreviewInspector(open: false, inventory: {inline_items: [{id: 1u64, label: "Sphere"}]}) {
    on open => emit requested()
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    ui.click(&Finder::Label("Choose Preview Mesh"), true)
        .unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.take_output().actions().len(), 1);
    assert!(
        Finder::Key("asset-picker-option")
            .find(&ui.snapshot())
            .is_empty()
    );
}

#[test]
fn studio_uncontrolled_preview_opens_and_picks_inline_by_keyboard() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action pick_asset(RowKey)"#,
        r#"
PreviewInspector(inventory: {inline_items: [
    {id: 2u64, label: "Unavailable", disabled: true}, {id: 4u64, label: "Sphere"},
]}) { on pick(key) => emit pick_asset(key) }
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    ui.click(&Finder::Label("Choose Preview Mesh"), true)
        .unwrap();
    ui.pump_until_settled().unwrap();
    let option = Finder::Label("Sphere").and(Finder::Key("asset-picker-option"));
    assert_eq!(option.find(&ui.snapshot()).len(), 1);
    let list = keyed(&ui, "asset_picker_results");
    assert_eq!(ui.tree.focused(), Some(list));
    key(&mut ui, KeyCode::Arrow(fret_core::NavDirection::Down));
    key(&mut ui, KeyCode::Enter);
    ui.pump_until_settled().unwrap();
    let actions = ui.take_output().into_actions();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Trigger {
                payload: Some(UiValue::U64(4)),
                ..
            }]
        ),
        "{actions:?}"
    );
    assert!(option.find(&ui.snapshot()).is_empty());
}

#[test]
fn studio_virtual_asset_grid_replaces_the_previous_pointer_selection() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state keys: List<RowKey> = []
action selection_changed(List<RowKey>)"#,
        r#"
AssetGrid(virtualized: true, multiple: true, selected_keys <=> keys, content_height: 110dp) {
    on select_multiple(next) => emit selection_changed(next)
    fill virtual_rows {
        row(w: 1fr, h: 100dp) {
            AssetTile(asset_key: 1u64, label: "Asset A") @wire(headless::Listbox::Option) as part option = option
            AssetTile(asset_key: 2u64, label: "Asset B") @wire(headless::Listbox::Option) as part option = option
        }
    }
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for (label, id) in [("Asset A", 1), ("Asset B", 2)] {
        ui.click(&Finder::Label(label).and(Finder::Key("tile")), true)
            .unwrap();
        ui.pump_until_settled().unwrap();
        let owner = ui.base.control(keyed(&ui, "assets-listbox")).unwrap();
        assert_eq!(
            ui.base.state(owner).unwrap().accepted_value().as_list(),
            Some(&[UiValue::U64(id)][..])
        );
    }
}

#[test]
fn studio_log_console_sums_filtered_runs_and_preserves_positional_fallbacks() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r#"
LogConsole(collapse: true, warning: false, rows: [
    {id: 1u64, message: "Ready", repeats: 2},
    {id: 2u64, level: .Warning, message: "Hidden", repeats: 100},
    {id: 3u64, level: .Warning, message: "Hidden again"},
    {id: 4u64, message: "Ready", repeats: 5},
    {id: 5u64, message: "Ready"}, {id: 6u64, message: "Ready"},
    {message: "No ID"}, {message: "Also no ID"},
])
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    assert_eq!(parts(&ui, "message").count(), 3);
    for text in ["×9", "No ID", "Also no ID"] {
        crate::craft_harness::required_text(&ui, text);
    }
}

#[test]
fn studio_coarse_pointer_expands_disclosures_and_actions_without_hover() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r#"
WorkbenchOutlinerRow(item: {id: 1u64, label: "Cube", branch: true})
PropertyRow(label: "Scale", can_keyframe: true) { fill control { text("1") } }
"#,
        DataStore::new(),
    );
    let mut env = fret_data::SurfaceEnvironment::new(
        fret_core::layout::ViewportMetrics::new([360., 420.]),
        1.,
        1.,
    );
    env.pointer_coarse = true;
    ui.set_environment(env);
    ui.pump_until_settled().unwrap();
    for name in [
        "Hide Cube",
        "Lock Cube",
        "Change layer for Cube",
        "Keyframe Scale",
    ] {
        let node = only(
            &ui,
            Finder::Label(name).and(Finder::Role(SemanticsRole::Button)),
        );
        let rect = ui.tree.bounds(node).unwrap();
        assert!(rect.width >= 44. && rect.height >= 44., "{name}: {rect:?}");
        assert_eq!(ui.tree.hit_test(ui.root(), center(&ui, node)), Some(node));
    }
    let trigger = only(
        &ui,
        Finder::Label("Expand or collapse").and(Finder::Role(SemanticsRole::Button)),
    );
    assert!(
        ui.tree
            .semantic_flags(trigger)
            .contains(SemanticsFlags::COLLAPSED)
    );
    let rect = ui.tree.bounds(trigger).unwrap();
    assert!(
        rect.width >= 44. && rect.height >= 44.,
        "disclosure: {rect:?}"
    );
}

#[test]
fn studio_reasons_use_caption_ink_in_all_palettes() {
    for theme in ["dark", "light", "high-contrast"] {
        let mut ui = mount(
            "studio",
            theme,
            r#"import "@fret_ui/studio""#,
            r#"
PropertyRow(label: "Scale", reason: "Host locked") { fill control { text("1") } }
Vec4Row(label: "Rotation", reason: "Local axes")
"#,
            DataStore::new(),
        );
        ui.pump_until_settled().unwrap();
        let palette = registry_palette("studio", theme);
        for reason in ["Host locked", "Local axes"] {
            let text = crate::craft_harness::required_text(&ui, reason);
            let ink = ui.tree.node_foreground(text);
            assert_eq!(
                ui.tree.effective_font_size(text),
                Some(fret_core::layout::Length::Rem(0.6875))
            );
            assert_eq!(ink, palette("$text.secondary"), "{theme} {reason}");
            assert!(contrast_over(ink, palette("$surface.panel")) >= 4.5);
        }
    }
}

#[test]
fn tool_strip_compact_focus_exposes_shortcut_and_touch_target() {
    let mut ui = mount(
        "studio",
        "high-contrast",
        r#"import "@fret_ui/studio"
import { touch } from "@fret_ui/studio/themes"
import { Icons } from "@fret_ui/icons""#,
        r#"
ToolStrip(compact: true, separator_before: [2u64], tools: [
    {id: 1u64, label: "Save", icon: $Icons.file, shortcut: primary_shortcut("S", false), checked: null},
    {id: 2u64, label: "Copy", icon: $Icons.copy, shortcut: primary_shortcut("C", false), checked: null},
]) @theme(apply: touch)
button &after(key: "after", w: 70px, h: 44px, a11y_label: "After")
"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let save = only(
        &ui,
        Finder::Label("Save").and(Finder::Role(SemanticsRole::Button)),
    );
    let bounds = ui.tree.bounds(save).unwrap();
    assert!(bounds.width >= 44. && bounds.height >= 44., "{bounds:?}");
    key(&mut ui, KeyCode::Tab);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(save));
    let hint = ui.tree.surface_layers(ui.root()).next().unwrap();
    let words: Vec<_> = ui
        .tree
        .children(hint.root)
        .iter()
        .filter_map(|&node| ui.tree.text_content(node).map(|text| text.as_str()))
        .collect();
    assert_eq!(words, ["Save", "Ctrl+S"]);
    key(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.surface_layers(ui.root()).count(), 0);
    assert_eq!(ui.tree.focused(), Some(save));
    key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(keyed(&ui, "after")));
}

#[test]
fn tool_strip_roves_the_current_enabled_triggers() {
    use fret_core::NavDirection;
    let mut store = DataStore::new();
    let disabled = store.path("undo_disabled");
    assert!(store.set(disabled, UiValue::Bool(true)));
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
extern readonly undo_disabled: Bool
action activate(RowKey)"#,
        r#"
ToolStrip(tools: [
    {id: 1u64, label: "Save", icon: null, shortcut: "", checked: null},
    {id: 2u64, label: "Undo", icon: null, shortcut: "Ctrl+Z", checked: null, disabled: undo_disabled},
    {id: 3u64, label: "Redo", icon: null, shortcut: null, checked: null},
]) { on activate(key) => emit activate(key) }
"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    let button = |ui: &FretTester, name| {
        only(
            ui,
            Finder::Label(name).and(Finder::Role(SemanticsRole::Button)),
        )
    };
    let save = button(&ui, "Save");
    key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(save));
    assert!(ui.store.set(disabled, UiValue::Bool(false)));
    ui.pump_until_settled().unwrap();
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(button(&ui, "Undo")));
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    let actions = ui.take_output().into_actions();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Trigger {
                payload: Some(UiValue::U64(2)),
                ..
            }]
        ),
        "{actions:?}"
    );
    key(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(ui.tree.focused(), Some(save));
    assert!(ui.store.set(disabled, UiValue::Bool(true)));
    ui.pump_until_settled().unwrap();
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(button(&ui, "Redo")));
}

#[test]
fn studio_property_row_keeps_control_mounted_when_reason_toggles_and_dims_disabled_label() {
    let mut store = DataStore::new();
    let reason = store.path("reason");
    let disabled = store.path("is_disabled");
    assert!(store.set(reason, "".into()));
    assert!(store.set(disabled, false.into()));
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
extern readonly reason: String
extern readonly is_disabled: Bool"#,
        r#"
PropertyRow(label: "Roughness", reason: reason, disabled: is_disabled) {
    fill control {
        text_input(key: "roughness-input", a11y_label: "Roughness value", w: 1fr)
    }
}
"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    let input_before = keyed(&ui, "roughness-input");
    let label = crate::craft_harness::required_text(&ui, "Roughness");
    let enabled_ink = ui.tree.node_foreground(label);
    assert!(ui.tree.set_focus_in(ui.root(), input_before));
    assert!(ui.store.set(reason, "Driven by shader graph".into()));
    assert!(ui.store.set(disabled, true.into()));
    ui.pump_until_settled().unwrap();
    let input_after = keyed(&ui, "roughness-input");
    assert_eq!(input_before, input_after, "slot control must not remount");
    assert_eq!(
        ui.tree.node_foreground(label),
        Color::from_srgb8(0x93, 0x93, 0x9C, 0xFF)
    );
    assert_ne!(ui.tree.node_foreground(label), enabled_ink);
    assert!(ui.store.set(reason, "".into()));
    ui.pump_until_settled().unwrap();
    assert_eq!(keyed(&ui, "roughness-input"), input_before);
}

#[test]
fn studio_tree_outliner_empty_items_stays_inline_and_preview_inspector_windowed_is_not_empty() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state open: Bool = true"#,
        r#"
TreeOutliner(mode: .Inline, items: [])
PreviewInspector(
    open <=> open,
    windowed: true,
    inventory: {},
) {
    fill results {
        text("Windowed host row", key: "windowed-row", selectable: false)
    }
}
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    assert!(ui.tree.find_by_key(ui.root(), "outline-inline").is_some());
    assert!(ui.tree.find_by_key(ui.root(), "outline").is_none());
    let results = ui
        .tree
        .find_by_key(ui.root(), "asset_picker_results")
        .expect("windowed results tree");
    assert!(ui.tree.is_available(results));
    assert!(ui.tree.find_by_key(ui.root(), "windowed-row").is_some());

    // Inline mode renders `inline_items` exclusively when non-null instead of concatenating `options`.
    let mut inline_ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state open: Bool = true"#,
        r#"
PreviewInspector(
    open <=> open,
    inventory: {
        options: [{ id: 1u64, name: "Cube", label: "From options" }],
        inline_items: [{ id: 1u64, label: "From inline" }],
    },
)
"#,
        DataStore::new(),
    );
    inline_ui.pump_until_settled().unwrap();
    crate::craft_harness::required_text(&inline_ui, "From inline");
    assert!(!inline_ui.tree.node_ids().any(|id| {
        inline_ui
            .tree
            .text_content(id)
            .is_some_and(|text| text.as_str() == "From options")
    }));
}

#[test]
fn studio_p32_w6_devtools_inspector_picker_timeline_and_canvas_wiring() {
    // 1. DevTools: controlled overlays/previews, hard reset guard, event filter chips, redacted path.
    let mut devtools_store = DataStore::new();
    let can_reset = devtools_store.path("can_reset");
    let view = devtools_store.path("dt_view");
    assert!(devtools_store.set(can_reset, false.into()));
    assert!(devtools_store.set(view, 1u64.into()));
    let mut dt = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
extern readonly can_reset: Bool
extern dt_view: RowKey?
action did_reset()
action did_filter(String)
action did_apply()"#,
        r#"
DevTools(
    view <=> dt_view,
    overlays: [true, false, false, false],
    previews: [false, true, false, false],
    can_reset_state: can_reset,
    store_selected: { id: 1u64, label: "secret", can_edit: true, redacted: true },
) {
    on hard_reset_state => emit did_reset()
    on filter_events(filter) => emit did_filter(filter)
    on apply_draft(_, _) => emit did_apply()
}
"#,
        devtools_store,
    );
    dt.pump_until_settled().unwrap();
    let box_model = only(
        &dt,
        Finder::Label("Box model").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_eq!(
        dt.tree.semantic_node(box_model).unwrap().pressed,
        Some(true)
    );
    let reset = only(
        &dt,
        Finder::Label("Hard Reset State").and(Finder::Role(SemanticsRole::Button)),
    );
    assert!(dt.tree.pseudo_state(reset).contains(PseudoState::DISABLED));
    assert!(dt.store.set(can_reset, true.into()));
    dt.pump_until_settled().unwrap();
    assert!(!dt.tree.pseudo_state(reset).contains(PseudoState::DISABLED));
    dt.click(&Finder::Id(reset), true).unwrap();
    dt.pump_until_settled().unwrap();
    let actions = dt.take_output().into_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, UiAction::Trigger { action, .. } if dt.store.action_interner().resolve(*action) == Some("did_reset"))),
        "{actions:?}"
    );
    // Switch to Events tab and click "Cue" filter chip.
    assert!(dt.store.set(view, 4u64.into()));
    dt.pump_until_settled().unwrap();
    dt.click(
        &Finder::Label("Cue").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    dt.pump_until_settled().unwrap();
    let actions = dt.take_output().into_actions();
    assert!(
        actions.iter().any(|a| matches!(
            a,
            UiAction::Trigger { action, payload: Some(UiValue::Str(s)), .. }
                if dt.store.action_interner().resolve(*action) == Some("did_filter") && &**s == "cue"
        )),
        "{actions:?}"
    );
    // Switch to Store tab and confirm redacted path Apply button is disabled.
    assert!(dt.store.set(view, 3u64.into()));
    dt.pump_until_settled().unwrap();
    let apply = only(
        &dt,
        Finder::Label("Apply").and(Finder::Role(SemanticsRole::Button)),
    );
    assert!(dt.tree.pseudo_state(apply).contains(PseudoState::DISABLED));

    // 2. WorkbenchInspector / PropertyInspector: section fold sync, .Asset default, .Collection controls, re-exported parts.
    let mut insp = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action toggled(RowKey)
action chose_asset(RowKey)
action added_item(String)"#,
        r#"
PropertyInspector(
    feedback: "Check field",
    model: {
        targets: [1u64],
        groups: [{
            id: 10u64,
            label: "Assets",
            expanded: true,
            fields: [
                { id: 1u64, label: "Count", kind: .Int, numeric: { kind: .Int }, value: .Number(3.0) },
                { id: 2u64, label: "Mesh", path: "mesh", value: .Asset("cube.glb") },
                { id: 3u64, label: "Tags", path: "tags", kind: .List, count: 2, value: .Collection },
            ],
        }],
    },
) {
    on toggle_section(id, _) => emit toggled(id)
    on asset_choose(field, _) => emit chose_asset(field)
    on collection_add(path) => emit added_item(path)
}
"#,
        DataStore::new(),
    );
    insp.pump_until_settled().unwrap();
    let _ = part(&insp, "inspector");
    let _ = part(&insp, "filter");
    let _ = part(&insp, "sections");
    assert!(parts(&insp, "feedback").any(|node| {
        insp.tree
            .text_content(node)
            .is_some_and(|text| text.as_str() == "Check field")
    }));
    insp.click(
        &Finder::Label("Assets").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    insp.pump_until_settled().unwrap();
    assert!(insp.take_output().actions().iter().any(|a| matches!(
        a,
        UiAction::Trigger { action, payload: Some(UiValue::U64(10)), .. }
            if insp.store.action_interner().resolve(*action) == Some("toggled")
    )));
    insp.click(
        &Finder::Label("Mesh: cube.glb").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    insp.pump_until_settled().unwrap();
    assert!(insp.take_output().actions().iter().any(|a| matches!(
        a,
        UiAction::Trigger { action, payload: Some(UiValue::U64(2)), .. }
            if insp.store.action_interner().resolve(*action) == Some("chose_asset")
    )));
    insp.click(
        &Finder::Label("Add to Tags").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    insp.pump_until_settled().unwrap();
    assert!(insp.take_output().actions().iter().any(|a| matches!(
        a,
        UiAction::Trigger { action, payload: Some(UiValue::Str(s)), .. }
            if insp.store.action_interner().resolve(*action) == Some("added_item") && &**s == "tags"
    )));

    // 3. AssetPickerPopover: disabled prop, empty items auto-message, clear/drop_target parts, delegate_open: false.
    let mut picker = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state open: Bool = false"#,
        r#"
AssetPickerPopover(open <=> open, delegate_open: false, items: [])
AssetPickerPopover(label: "Locked", disabled: true)
"#,
        DataStore::new(),
    );
    picker.pump_until_settled().unwrap();
    let _ = parts(&picker, "drop_target")
        .next()
        .expect("drop_target part");
    picker.click(&Finder::Label("Choose Asset"), true).unwrap();
    picker.pump_until_settled().unwrap();
    crate::craft_harness::required_text(&picker, "No matching assets");
    let _ = parts(&picker, "clear").next().expect("clear part");
    let locked_trigger = only(
        &picker,
        Finder::Label("Choose Locked").and(Finder::Role(SemanticsRole::Button)),
    );
    assert!(
        picker
            .tree
            .pseudo_state(locked_trigger)
            .contains(PseudoState::DISABLED)
    );

    // 4. TimelineEditor: interactive ruler/range_bar, transport controls, track_select.
    let mut tl = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action did_play()
action picked_track(String)"#,
        r#"
TimelineEditor(
    show_transport: true,
    zoom: 1.5,
    rows: [{ id: "t1", label: "Position", top: 0dp, height: 24dp }],
    range_bar: { domain_start: 0.0, domain_end: 10.0, start: 1.0, end: 5.0, start_fraction: 0.1, end_fraction: 0.5 },
) {
    on play_pause => emit did_play()
    on track_select(id) => emit picked_track(id)
}
"#,
        DataStore::new(),
    );
    tl.pump_until_settled().unwrap();
    let ruler = keyed(&tl, "timeline_ruler");
    assert_eq!(tl.tree.style(ruler).unwrap().cursor, Some(CursorIcon::Grab));
    let range_bar = part(&tl, "range_bar");
    assert_eq!(range_bar, keyed(&tl, "timeline_range_bar"));
    tl.click(
        &Finder::Label("Play").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    tl.pump_until_settled().unwrap();
    assert!(tl.take_output().actions().iter().any(|a| matches!(
        a,
        UiAction::Trigger { action, .. }
            if tl.store.action_interner().resolve(*action) == Some("did_play")
    )));
    tl.click(&Finder::Label("Select Position"), true).unwrap();
    tl.pump_until_settled().unwrap();
    assert!(tl.take_output().actions().iter().any(|a| matches!(
        a,
        UiAction::Trigger { action, payload: Some(UiValue::Str(s)), .. }
            if tl.store.action_interner().resolve(*action) == Some("picked_track") && &**s == "t1"
    )));

    // 5. CanvasEditors: show_controls toolbar and typed events.
    let mut canvas = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action added_key()
action set_broken()"#,
        r#"
CanvasEditors(
    show_controls: true,
    selected_key_count: 1,
    selected_key_x: 0.25,
    selected_key_y: 0.75,
    selected_stop_position: 0.5,
    zoom: 2.0,
) {
    on add_key => emit added_key()
    on tangent_mode_change(mode) => {
        if mode == .Broken {
            emit set_broken()
        }
    }
}
"#,
        DataStore::new(),
    );
    canvas.pump_until_settled().unwrap();
    canvas
        .click(
            &Finder::Label("Add curve key").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    canvas
        .click(
            &Finder::Label("Broken").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    canvas.pump_until_settled().unwrap();
    let names: Vec<_> = canvas
        .take_output()
        .actions()
        .iter()
        .filter_map(|a| match a {
            UiAction::Trigger { action, .. } => canvas
                .store
                .action_interner()
                .resolve(*action)
                .map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(names, vec!["added_key", "set_broken"]);
}

#[test]
fn workbench_inspector_consumes_animated_unkeyed_picker_view_and_can_copy() {
    // 1. Keyframe precedence: Driven > Keyed > Animated (animated_unkeyed) > None.
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r#"
WorkbenchInspector(
    model: {
        targets: [1u64],
        groups: [{
            id: 1u64,
            label: "Animation",
            fields: [
                { id: 10u64, label: "Opacity", path: "opacity", value: .Number(0.5),
                  status: { animated_unkeyed: true } },
                { id: 11u64, label: "Scale", path: "scale", value: .Number(1.0),
                  status: { keyframed: true, animated_unkeyed: true } },
                { id: 12u64, label: "Gain", path: "gain", value: .Number(2.0),
                  status: { driven: true, keyframed: true, animated_unkeyed: true } },
            ],
        }],
    },
    w: 100%,
    h: 100%,
)
"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for label in ["Opacity: Animated", "Scale: Keyed", "Gain: Driven"] {
        assert_eq!(
            Finder::Label(label)
                .and(Finder::Role(SemanticsRole::Status))
                .find(&ui.snapshot())
                .len(),
            1,
            "missing status {label}"
        );
    }
    assert_eq!(
        Finder::Label("Keyframe Opacity")
            .and(Finder::Role(SemanticsRole::Button))
            .find(&ui.snapshot())
            .len(),
        1
    );

    // 2. Per-field status.can_copy enables Copy button on Source without affecting Locked.
    let mut copy_ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action copied_id(RowKey)
action copied_path(String)"#,
        r#"
WorkbenchInspector(
    model: {
        targets: [1u64],
        groups: [{
            id: 1u64,
            label: "Metadata",
            fields: [
                { id: 13u64, label: "Source", path: "source", value: .Text("hero.glb"),
                  status: { read_only: true, can_copy: true } },
                { id: 14u64, label: "Locked", path: "locked", value: .Text("fixed"),
                  status: { read_only: true } },
            ],
        }],
    },
    w: 100%,
    h: 100%,
) {
    on copy(field, path) => {
        emit copied_id(field)
        if let p = path {
            emit copied_path(p)
        }
    }
}
"#,
        DataStore::new(),
    );
    copy_ui.pump_until_settled().unwrap();
    assert!(
        Finder::Label("Copy Locked")
            .find(&copy_ui.snapshot())
            .is_empty()
    );
    copy_ui
        .click(
            &Finder::Label("Copy Source").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    copy_ui.pump_until_settled().unwrap();
    let actions = copy_ui.take_output().into_actions();
    assert!(actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, payload: Some(UiValue::U64(13)), .. }
            if copy_ui.store.action_interner().resolve(*action) == Some("copied_id")
    )));
    assert!(actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, payload: Some(UiValue::Str(payload)), .. }
            if copy_ui.store.action_interner().resolve(*action) == Some("copied_path")
                && &**payload == "source"
    )));

    // 3. picker_view feeds confirmed_view into the targeted color picker (OKHSL + Hex selected).
    let mut color_ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio""#,
        r##"
WorkbenchInspector(
    model: {
        targets: [1u64],
        groups: [{
            id: 1u64,
            label: "Shading",
            fields: [
                { id: 15u64, label: "Tint", path: "tint", kind: .Color, value: .Color(#336699),
                  picker_view: { linear: #336699, plane_color: #336699, plane_mode: 1.0, readout: "hex", hex: "#336699" } },
                { id: 16u64, label: "Rim", path: "rim", kind: .Color, value: .Color(#996633) },
            ],
        }],
    },
    w: 100%,
    h: 100%,
)
"##,
        DataStore::new(),
    );
    color_ui.pump_until_settled().unwrap();
    let accent_subtle = registry_palette("studio", "dark")("$accent.subtle");
    color_ui
        .click(
            &Finder::Label("Tint").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    color_ui.pump_until_settled().unwrap();
    let okhsl = only(
        &color_ui,
        Finder::Label("OKHSL").and(Finder::Role(SemanticsRole::Button)),
    );
    let hsv = only(
        &color_ui,
        Finder::Label("HSV").and(Finder::Role(SemanticsRole::Button)),
    );
    let hex_tab = only(
        &color_ui,
        Finder::Label("Hex").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_eq!(
        color_ui.tree.style(okhsl).unwrap().background,
        accent_subtle
    );
    assert_ne!(color_ui.tree.style(hsv).unwrap().background, accent_subtle);
    assert_eq!(
        color_ui.tree.style(hex_tab).unwrap().background,
        accent_subtle
    );
}

#[test]
fn asset_picker_popover_delegates_dismiss_and_disables_results_when_locked() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
state open: Bool = false
action dismissed()"#,
        r#"
AssetPickerPopover(
    open <=> open,
    delegate_open: false,
    delegate_dismiss: true,
    items: [{ id: 1u64, label: "Sphere" }],
) {
    on dismiss => emit dismissed()
}
"#,
        DataStore::new(),
    );
    let open_path = ui.mounted().unwrap().state_path(None, "open").unwrap();
    ui.pump_until_settled().unwrap();
    ui.click(&Finder::Label("Choose Asset"), true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.store.get(open_path), Some(&true.into()));
    let _ = ui.take_output();
    key(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert!(ui.take_output().actions().iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, .. }
            if ui.store.action_interner().resolve(*action) == Some("dismissed")
    )));
    assert_eq!(
        ui.store.get(open_path),
        Some(&true.into()),
        "delegate_dismiss should leave open state unchanged until host accepts"
    );

    let mut locked = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action picked(RowKey)"#,
        r#"
AssetPickerPopover(
    open: true,
    disabled: true,
    items: [{ id: 1u64, label: "Sphere" }],
) {
    on pick(key) => emit picked(key)
}
"#,
        DataStore::new(),
    );
    locked.pump_until_settled().unwrap();
    let results = keyed(&locked, "asset_picker_results");
    assert!(
        locked
            .tree
            .pseudo_state(results)
            .contains(PseudoState::DISABLED)
    );
    let option = locked
        .tree
        .node_ids()
        .find(|&node| locked.tree.key(node) == Some("asset-picker-option"))
        .expect("mounted asset-picker-option node");
    assert!(
        locked
            .tree
            .pseudo_state(option)
            .contains(PseudoState::DISABLED)
    );
    assert!(
        Finder::Label("Sphere")
            .and(Finder::Key("asset-picker-option"))
            .find(&locked.snapshot())
            .is_empty(),
        "disabled popover should not expose its option layer"
    );
    assert!(
        !locked
            .tree
            .layers()
            .contains(keyed(&locked, "asset-picker-panel")),
        "disabled popover should not present its layer"
    );
    assert_ne!(locked.tree.focused(), Some(results));
    let response = locked.dispatch(InputEvent::KeyDown {
        stroke: fret_core::KeyStroke::logical(KeyCode::Enter, Default::default()),
        repeat: false,
    });
    assert!(!response.consumed);
    locked.pump_until_settled().unwrap();
    assert!(locked.take_output().actions().is_empty());
}

fn workspace_payloads(ui: &mut FretTester) -> Vec<UiValue> {
    ui.pump_until_settled().unwrap();
    ui.take_output()
        .into_actions()
        .into_iter()
        .filter_map(|action| match action {
            UiAction::Trigger {
                payload: Some(value),
                ..
            } => Some(value),
            _ => None,
        })
        .collect()
}

#[test]
fn workspace_log_select_collapse_and_reopen() {
    for compact in [false, true] {
        let mut ui = mount(
            "studio",
            "dark",
            r#"import "@fret_ui/studio"
action picked(RowKey)"#,
            &format!(
                r#"LogConsole(
    compact: {compact},
    filters: false,
    rows: [{{id: 99u64, message: "Compile"}}],
    metadata: [{{category: "Shaders", stack_trace: "build.rs"}}],
    view_height: 220dp,
) {{
 on select(id) => emit picked(id)
 }}"#
            ),
            DataStore::new(),
        );
        ui.pump_until_settled().unwrap();
        let row = Finder::Label("Compile").and(Finder::Role(SemanticsRole::Button));
        let message = crate::craft_harness::find_plain_text(&ui.tree, "Compile").unwrap();
        let bounds = ui.tree.visual_bounds(message).unwrap();
        let start = [bounds.x + 1., bounds.y + bounds.height / 2.];
        let end = [start[0] + 32., start[1]];
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        ui.dispatch(PointerPhase::Move([32., 0.]).at(PointerId::Mouse, end));
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
        ui.pump_until_settled().unwrap();
        assert!(
            ui.tree
                .copy_selection(ui.root())
                .is_some_and(|s| s.starts_with("Com"))
        );
        assert!(workspace_payloads(&mut ui).is_empty());
        ui.click(&row, true).unwrap();
        ui.pump_until_settled().unwrap();
        assert_eq!(workspace_payloads(&mut ui), [UiValue::U64(99)]);
        for (label, visible) in [("Hide details", false), ("Show details", true)] {
            ui.click(&Finder::Label(label), true).unwrap();
            ui.pump_until_settled().unwrap();
            assert_eq!(
                crate::craft_harness::find_plain_text(&ui.tree, "build.rs").is_some(),
                visible
            );
        }
    }
}

#[test]
fn workspace_reorder_alt_arrows_preserve_full_width_row_keys() {
    use fret_base::{RowKey, TreeRow};
    use fret_core::{Modifiers, NavDirection};
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
struct MoveRequest { sources: List<RowKey>, target: RowKey, zone: String }
action moved(MoveRequest)
action chosen(List<RowKey>)"#,
        r#"ReorderableList() {
 on select(keys) => emit chosen(keys)
 on reorder(rows, dest, placement) => emit moved({
     sources: rows, target: dest, zone: placement,
 })
 }"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    let control = ui.base.control(keyed(&ui, "reorder-list")).unwrap();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(
            tree,
            store,
            control,
            [
                TreeRow::new_typed(RowKey::Uint(u64::MAX), "Top"),
                TreeRow::new_typed(RowKey::Uint(11), "Center"),
                TreeRow::new_typed(RowKey::Uint(12), "Bottom"),
            ],
        )
    })
    .unwrap()
    .unwrap();
    ui.pump_until_settled().unwrap();
    let row = ui
        .base
        .tree_view(control)
        .unwrap()
        .row_node_by_key(&RowKey::Uint(11))
        .unwrap();
    ui.click(&Finder::Id(row), true).unwrap();
    assert_eq!(
        workspace_payloads(&mut ui),
        [UiValue::List(vec![UiValue::U64(11)].into())]
    );
    for (direction, value) in [
        (NavDirection::Up, UiValue::U64(u64::MAX)),
        (NavDirection::Down, UiValue::U64(12)),
    ] {
        let result = crate::craft_harness::modified_key_down(
            &mut ui,
            KeyCode::Arrow(direction),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        assert!(result.consumed);
        ui.pump_until_settled().unwrap();
        assert!(ring_width(&ui, keyed(&ui, "reorder-list")) > 0.);
        assert!(ring_width(&ui, row) > 0.);
        assert_eq!(
            workspace_payloads(&mut ui),
            [record([
                ("sources", UiValue::List(vec![UiValue::U64(11)].into())),
                ("target", value),
                (
                    "zone",
                    UiValue::from(if direction == NavDirection::Up {
                        "before"
                    } else {
                        "after"
                    })
                )
            ])]
        );
    }
}

#[test]
fn workspace_table_filter_and_column_intents() {
    let mut ui = mount(
        "studio",
        "light",
        r#"import "@fret_ui/studio"
action remove(RowKey)
action clear_all(Bool)
action show(Bool)
action move_to(Int)
action resize_to(Number)"#,
        r#"DataTable(
    filters: [{id: 91u64, label: "Mesh"}],
    column_options: [
        {id: 1u64, label: "Name", width: 128.0},
        {id: 2u64, label: "Size", visible: false, width: 64.0},
    ],
    empty: true,
) {
 on remove_filter(id) => emit remove(id)
 on clear_filters => emit clear_all(true)
 on column_visibility(id,visible) => emit show(visible)
 on move_column(id,index) => emit move_to(index)
 on column_width(id,width) => emit resize_to(width)
 }"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for (label, expected) in [
        ("Remove Mesh", vec![UiValue::U64(91)]),
        ("Clear all", vec![true.into()]),
        ("Configure columns", vec![]),
        ("Show Size", vec![true.into()]),
        ("Move Size earlier", vec![UiValue::I64(0)]),
    ] {
        ui.click(
            &Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        assert_eq!(workspace_payloads(&mut ui), expected, "{label}");
    }
    let width = only(
        &ui,
        Finder::Role(SemanticsRole::SpinButton).and(Finder::Label("Name width")),
    );
    ui.click(&Finder::Id(width), true).unwrap();
    let len = ui
        .tree
        .text_edit(width)
        .unwrap()
        .draft()
        .encode_utf16()
        .count();
    assert!(ui.tree.set_text_selection_utf16(width, [0, len]));
    assert!(ui.dispatch(InputEvent::TextCommit("129".into())).consumed);
    key(&mut ui, KeyCode::Enter);
    let sizes = workspace_payloads(&mut ui);
    assert!(sizes.contains(&UiValue::F64(129.)), "{sizes:?}");
    key(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert_eq!(
        ui.tree.focused(),
        Some(only(&ui, Finder::Label("Configure columns")))
    );
}

#[test]
fn workspace_profiler_selection_zoom_and_titlebar_commands() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action zoom_request(Number)
action select_span(String)
action maximize_window(Bool)"#,
        r#"WorkbenchTitlebar() { on maximize => emit maximize_window(true) }
 ProfilerFlameGraph(view: {end_ms: 12.0, bars: [{id: "12:3",label: "Bindings",ms: 12.0,start: 0.0,width: 1.0,row: 0,selected: false}]}) {
 on select(id) => emit select_span(id)
 on zoom(factor) => emit zoom_request(factor)
 }"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for (label, expected) in [
        ("Maximize", UiValue::Bool(true)),
        ("Zoom in", UiValue::F64(2.)),
        ("Zoom out", UiValue::F64(0.5)),
        ("Fit recording", UiValue::F64(0.)),
        ("Bindings 12.00 ms", UiValue::from("12:3")),
    ] {
        ui.click(&Finder::Label(label), true).unwrap();
        assert_eq!(workspace_payloads(&mut ui), [expected]);
    }
}

#[test]
fn workspace_curve_and_gradient_publish_edit_requests() {
    let mut ui = mount(
        "studio",
        "dark",
        r#"import "@fret_ui/studio"
action lock_key(Bool)
action move_key(Number)
action select_stop(u64)
action edit_stop(u64)
action move_stop(Number)"#,
        r#"BezierCurve(view: {
    active: {id: 7u64, x: 0.5, y: 0.5, linked: false},
    handles: [{id: 7u64, x: 0.5, y: 0.5, side: .Key, active: true}],
}) {
    on lock(id, linked) => emit lock_key(linked)
    on move_handle(id, side, fraction) => emit move_key(fraction)
}
GradientRamp(view: {
    active: {id: 1u64, position: 0.5, color: #d70},
    stops: [
        {id: 1u64, position: 0.5, color: #d70},
        {id: 2u64, position: 0.9, color: #f0a},
    ],
}) {
    on edit_color(id) => emit edit_stop(id)
    on select(id) => emit select_stop(id)
    on position(id, value) => emit move_stop(value)
}"#,
        DataStore::new(),
    );
    ui.pump_until_settled().unwrap();
    for (label, expected) in [
        ("Link tangents", UiValue::Bool(true)),
        ("Select stop 2", UiValue::U64(2)),
        ("Edit stop color", UiValue::U64(1)),
    ] {
        ui.click(
            &Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        assert_eq!(workspace_payloads(&mut ui), [expected], "{label}");
    }
    for (label, delta) in [("Curve key 7", [0., -12.]), ("Active stop", [24., 0.])] {
        let handle = only(
            &ui,
            Finder::Role(SemanticsRole::Slider).and(Finder::Label(label)),
        );
        ui.drag(&Finder::Id(handle), delta, true).unwrap();
        let edits = workspace_payloads(&mut ui);
        assert!(
            matches!(edits.last(), Some(UiValue::F64(v)) if *v > 0.5 && *v <= 1.),
            "{label} {edits:?}"
        );
    }
}

#[test]
fn workspace_named_icons_rebind_without_replacing_the_trigger() {
    let mut store = DataStore::new();
    let name = store.path("glyph");
    assert!(store.set(name, "single".into()));
    store
        .publish_icon_svg(
            "single",
            br#"<svg viewBox="0 0 24 24"><path d="M2 2H22V22H2Z"/></svg>"#,
        )
        .unwrap();
    store.publish_icon_svg("double", br#"<svg viewBox="0 0 24 24"><path d="M2 2H22V10H2Z"/><path d="M2 14H22V22H2Z"/></svg>"#).unwrap();
    let mut ui = mount(
        "studio",
        "high-contrast",
        r#"import "@fret_ui/studio"
extern glyph: String
action invoke(Bool)"#,
        r#"IconButton(key: "named", label: "Build", icon_name: glyph) {
    on activate => emit invoke(true)
}
ToolStrip(compact: true, active_key: 3u64, icon_names: [glyph], tools: [
    {id: 3u64, label: "Tool", shortcut: null, checked: null, disabled: true},
])"#,
        store,
    );
    ui.pump_until_settled().unwrap();
    let button = keyed(&ui, "named");
    let tool = only(&ui, Finder::Label("Tool"));
    let marker = ui.tree.style(tool).unwrap().border_color;
    let panel = Color::from_srgb8(17, 17, 20, 255);
    assert!(crate::craft_harness::color_contrast(marker, panel) > 3.);
    for (value, paths) in [("single", 1), ("double", 2)] {
        if paths == 2 {
            assert!(ui.store.set(name, UiValue::from(value)));
        }
        ui.pump_until_settled().unwrap();
        assert_eq!(button, keyed(&ui, "named"));
        let icons = ui.draw_list().icons();
        assert!(icons.iter().any(|icon| icon.paths().len() == paths));
        ui.click(&Finder::Id(button), true).unwrap();
        assert_eq!(workspace_payloads(&mut ui), [UiValue::Bool(true)]);
    }
}

#[test]
fn workspace_sort_preserves_named_column_icon_in_both_directions() {
    let [ascending, descending] = ["Ascending", "Descending"].map(|direction| {
        let mut store = DataStore::new();
        store.publish_icon_svg(
            "column",
            br#"<svg viewBox="0 0 24 24"><path d="M2 2H22V10H2Z"/><path d="M2 14H22V22H2Z"/></svg>"#,
        ).unwrap();
        let mut ui = mount(
            "studio",
            "dark",
            r#"import "@fret_ui/studio""#,
            &format!(r#"DataTable(rows: [], icon_names: ["column"], columns: [
                {{id: 1u64, label: "Name", sortable: true, sort_direction: .{direction}}},
            ])"#),
            store,
        );
        ui.pump_until_settled().unwrap();
        let icons = ui.draw_list().icons();
        assert!(icons.iter().any(|icon| icon.paths().len() == 2));
        icons.iter().map(|icon| icon.id()).collect::<Vec<_>>()
    });
    assert!(ascending.iter().any(|id| !descending.contains(id)));
    assert!(descending.iter().any(|id| !ascending.contains(id)));
}
