use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, KeyStroke, PointerButton, PointerId, PseudoState,
    input::{NavDirection, PointerPhase},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::Color;
use fret_test::{Finder, FretTester};

use super::common::unique;
use crate::{
    craft_harness::{color_contrast, keyed},
    package_fixtures::part,
};

fn mount(imports: &str, body: &str) -> FretTester {
    let source = format!(
        r#"@fret(1)
{imports}
export component Fixture() {{
    col(w: 440px, pad: 12px, gap: 12px) {{
        {body}
    }}
}}
"#
    );
    let tags = [
        fret_base::CONTROL_TAGS,
        &[fret_grid::DATA_GRID_TAG],
        &[fret_table::DATA_TABLE_TAG],
        fret_devtools::DevToolsParts::TAGS,
    ]
    .concat();
    let mut ui =
        crate::package_fixtures::mount(&source, "Fixture", (440.0, 420.0), &tags, DataStore::new());
    settle(&mut ui);
    ui
}

fn settle(ui: &mut FretTester) {
    for _ in 0..3 {
        ui.pump(Duration::from_millis(80)).unwrap();
    }
}

fn press_key(ui: &mut FretTester, code: KeyCode) {
    let stroke = KeyStroke::logical(code, Default::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke });
    settle(ui);
}

const HC_APP: &str = r#"
import "@fret_ui/app/themes"
import "@fret_ui/app"
import "@fret_ui/app/core"
"#;

#[test]
fn high_contrast_grid_drop_target_wins_over_hover_and_selected_hover() {
    let mut ui = mount(
        HC_APP,
        r#"
DataGrid() @theme(apply: high_contrast) {
    fill tile {
        frame(key: "drop-target", skin: GridTileSkin, w: 70px, h: 42px)
    }
}
"#,
    );
    let tile = keyed(&ui, "drop-target");
    ui.tree.set_pseudo_state(tile, PseudoState::HOVERED, true);
    for selected in [false, true] {
        ui.tree
            .set_pseudo_state(tile, PseudoState::SELECTED, selected);
        ui.tree
            .set_pseudo_state(tile, PseudoState::DRAG_OVER, false);
        settle(&mut ui);
        let hover = ui.tree.style(tile).unwrap().border_color;
        ui.tree.set_pseudo_state(tile, PseudoState::DRAG_OVER, true);
        settle(&mut ui);
        let drop = ui.tree.style(tile).unwrap();
        assert_ne!(drop.border_color, hover);
        assert!(color_contrast(drop.border_color, drop.background) >= 3.0);
    }
}

#[test]
fn hovered_scroll_track_keeps_three_to_one_contrast_with_idle_thumb() {
    let mut ui = mount(
        HC_APP,
        r#"
ScrollArea(orientation: .Both, visibility: .always, w: 180px, h: 96px) @theme(apply: high_contrast) {
    override part viewport { bg: #000000 }
    frame(w: 540px, h: 320px)
}
"#,
    );
    for (axis, track, thumb) in [
        (1, "vertical_track", "vertical_thumb"),
        (0, "horizontal_track", "horizontal_thumb"),
    ] {
        let track = part(&ui, track);
        let thumb = part(&ui, thumb);
        let rect = ui.tree.bounds(track).unwrap();
        let thumb_rect = ui.tree.bounds(thumb).unwrap();
        let mut point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        let track_end = [rect.x + rect.width, rect.y + rect.height][axis];
        let thumb_end = [
            thumb_rect.x + thumb_rect.width,
            thumb_rect.y + thumb_rect.height,
        ][axis];
        // Avoid the corner where both tracks overlap.
        point[axis] = (thumb_end + track_end) * 0.5;
        assert!(point[axis] > thumb_end && point[axis] < track_end);
        assert_eq!(ui.tree.hit_test(ui.root(), point), Some(track));
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
        settle(&mut ui);
        assert!(ui.tree.pseudo_state(track).contains(PseudoState::HOVERED));
        assert!(!ui.tree.pseudo_state(thumb).contains(PseudoState::HOVERED));
        let track_fill = ui.tree.style(track).unwrap().background;
        assert!(color_contrast(track_fill, Color::BLACK) >= 3.0);
        assert!(color_contrast(ui.tree.style(thumb).unwrap().background, track_fill) >= 3.0);
    }
}

#[test]
fn combobox_option_keeps_its_active_indicator_during_pointer_press() {
    for theme in ["light", "dark", "high_contrast"] {
        let mut ui = mount(
            HC_APP,
            &format!(
                r#"col(w: 100%, h: 100%, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
                    Combobox(value: null, open: true, items: [{{ id: 1u64, label: "Scene" }}])
                    frame(key: "palette", bg: $AppTokens.surface.pressed,
                        color: $AppTokens.contrast.high ? $AppTokens.accent.selection : $AppTokens.accent.primary,
                        border_color: $AppTokens.border.strong)
                }}"#
            ),
        );
        press_key(&mut ui, KeyCode::Arrow(NavDirection::Down));
        let option = part(&ui, "option");
        let palette = ui.tree.style(keyed(&ui, "palette")).unwrap();
        let highlight = |ui: &FretTester| {
            assert_eq!(ui.tree.state_attr(option, "data-active"), Some("true"));
            let style = ui.tree.style(option).unwrap();
            if theme == "high_contrast" {
                assert_eq!(style.border_inline_widths[0], Some(2.0));
                let marker = style.border_inline_colors[0].expect("active start marker");
                assert_eq!(marker, palette.text_color, "{theme}");
                assert_eq!(marker.a, 1.0);
                assert_eq!(style.border_color, palette.border_color);
                assert!(color_contrast(style.border_color, style.background) >= 3.0);
                assert!(color_contrast(marker, style.background) >= 3.0, "{theme}");
                (Some(marker), style.background)
            } else {
                assert_eq!(style.border_color.a, 0.0);
                assert!(style.border_inline_widths[0].is_none_or(|w| w == 0.0));
                (None, style.background)
            }
        };
        let (marker, active) = highlight(&ui);
        let rect = ui.tree.visual_bounds(option).unwrap();
        let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        settle(&mut ui);
        assert!(ui.tree.pseudo_state(option).contains(PseudoState::ACTIVE));
        let (pressed_marker, pressed) = highlight(&ui);
        crate::craft_harness::capture_fixture(&mut ui, &format!("combobox-pressed-{theme}.png"));
        assert_eq!(pressed_marker, marker, "{theme}");
        assert_eq!(pressed, palette.background, "{theme}");
        assert_ne!(
            pressed, active,
            "{theme}: press needs immediate fill feedback"
        );
    }
}

#[test]
fn table_selection_stays_visible_when_hovered_without_keyboard_focus() {
    for theme in ["light", "dark", "high_contrast"] {
        let mut ui = mount(
            &format!(r#"import {{ DataTable, {theme} }} from "@fret_ui/app""#),
            &format!(
                r#"
DataTable(viewport_height: 120dp, rows: [{{ id: 1u64, cells: [{{ id: 1u64, label: "Readme" }}] }}])
    @theme(apply: {theme})
"#
            ),
        );
        for key in ["row", "cell"] {
            let node = part(&ui, key);
            ui.tree.set_pseudo_state(node, PseudoState::HOVERED, true);
            settle(&mut ui);
            let hovered = ui.tree.style(node).unwrap().background;
            ui.tree.set_pseudo_state(node, PseudoState::SELECTED, true);
            settle(&mut ui);
            let selection = ui.tree.style(node).unwrap();
            assert_ne!(selection.background, hovered, "{theme}/{key}");
            let inset = selection
                .decoration
                .as_ref()
                .and_then(|decoration| decoration.shadows.iter().find(|shadow| shadow.inset()));
            if theme == "high_contrast" {
                let edge = inset.expect("high contrast selection edge");
                assert!(edge.spread() > 0.0);
                assert!(color_contrast(edge.color(), hovered) >= 3.0);
                assert!(color_contrast(edge.color(), selection.background) >= 3.0);
            } else {
                assert!(
                    inset.is_none(),
                    "{theme}/{key} must use only the selected fill"
                );
            }
            if key == "cell" {
                assert!(
                    color_contrast(selection.text_color, selection.background) >= 4.5,
                    "{theme}: selected cell text must remain readable"
                );
            }
        }
    }
}

#[test]
fn studio_property_exposes_state_and_a_copyable_reason() {
    let ui = mount(
        r#"
        import "@fret_ui/studio/themes"
        import "@fret_ui/studio"
        "#,
        r#"
PropertyRow(label: "Exposure", mixed: true, keyframe_state: .Driven, reason: "Driven by lighting rig")
PropertyRow(label: "Gain", keyframe_state: .Animated)
"#,
    );
    let assert_status = |label: &str| {
        assert!(
            ui.tree.node_ids().any(|node| {
                ui.tree.semantic_node(node).is_some_and(|semantic| {
                    semantic.role == SemanticsRole::Status
                        && semantic.label.as_deref() == Some(label)
                })
            }),
            "missing status {label}"
        );
    };
    for label in [
        "Exposure: Driven",
        "Exposure: Mixed values",
        "Gain: Animated",
    ] {
        assert_status(label);
    }
    let reason = ui
        .tree
        .node_ids()
        .find(|&node| {
            matches!(ui.tree.text_content(node), Some(fret_core::text::TextContent::Plain(text)) if text == "Driven by lighting rig")
        })
        .unwrap();
    assert!(ui.tree.is_text_selectable(reason));
    let bounds = ui.tree.visual_bounds(reason).unwrap();
    assert!(bounds.width > 0.0 && bounds.height >= 12.0);
}

#[test]
fn studio_dock_tab_announces_unsaved_changes_and_centers_the_dot() {
    let ui = mount(
        r#"
        import "@fret_ui/studio/themes"
        import "@fret_ui/studio"
        "#,
        r#"
DockTabBar(
    active: 1u64,
    group_focused: false,
    tabs: [{ id: 1u64, label: "Scene", dirty: true, closable: true }],
)
"#,
    );
    let tab = part(&ui, "tab");
    let dirty = part(&ui, "dirty_indicator");
    let sem = ui.tree.semantic_node(tab).unwrap();
    assert_eq!(sem.role, SemanticsRole::Tab);
    assert!(sem.label.unwrap().contains("unsaved changes"));
    let tab = ui.tree.visual_bounds(tab).unwrap();
    let dirty = ui.tree.visual_bounds(dirty).unwrap();
    assert!((tab.y + tab.height * 0.5 - (dirty.y + dirty.height * 0.5)).abs() <= 1.0);
}

#[test]
fn studio_command_palette_custom_trigger_is_the_only_tab_stop() {
    let mut ui = mount(
        r#"
        import "@fret_ui/studio/themes"
        import "@fret_ui/studio"
        state opened: Bool = false
        "#,
        r#"
CommandPalette(
    open <=> opened,
    query: "",
    commands: [{ id: 1u64, label: "Save scene" }],
) {
    on close => set opened = false
    fill trigger {
        button(value: "Commands", a11y_label: "Commands", key: "custom-trigger", w: 96px, h: 24px)
    }
}
button(value: "Next", a11y_label: "Next", key: "after-trigger", w: 96px, h: 24px)
"#,
    );
    let trigger = keyed(&ui, "custom-trigger");
    let after = keyed(&ui, "after-trigger");
    press_key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(trigger));
    press_key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(after));

    // Custom trigger still connects through the Display::Contents Trigger proxy:
    // pointer click, Enter, and Space all open the palette, focus search, and Escape restores trigger focus.
    let search = keyed(&ui, "studio_command_palette_search");
    ui.click(&Finder::Label("Commands"), true).unwrap();
    ui.pump(Duration::from_millis(80)).unwrap();
    assert_eq!(ui.tree.focused(), Some(search));
    press_key(&mut ui, KeyCode::Escape);
    ui.pump(Duration::from_millis(80)).unwrap();
    assert_eq!(ui.tree.focused(), Some(trigger));

    for key in [KeyCode::Enter, KeyCode::Space] {
        press_key(&mut ui, key);
        ui.pump(Duration::from_millis(80)).unwrap();
        assert_eq!(ui.tree.focused(), Some(search));
        press_key(&mut ui, KeyCode::Escape);
        ui.pump(Duration::from_millis(80)).unwrap();
        assert_eq!(ui.tree.focused(), Some(trigger));
    }
}

#[test]
fn studio_virtual_asset_grid_keeps_one_tab_stop_and_moves_its_active_option() {
    let mut ui = mount(
        r#"
        import "@fret_ui/studio/themes"
        import "@fret_ui/studio"
        "#,
        r#"
AssetGrid(virtualized: true, content_height: 112px) {
    fill virtual_rows {
        row() {
            AssetTile(asset_key: 1u64, label: "Scene", w: 90px, h: 54px) @wire(headless::Listbox::Option) as part option = option
            AssetTile(asset_key: 2u64, label: "Texture", w: 90px, h: 54px) @wire(headless::Listbox::Option) as part option = option
        }
    }
}
button(a11y_label: "Next", key: "after-grid", h: 24px)
"#,
    );
    let grid = keyed(&ui, "assets-listbox");
    press_key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(grid));
    let active = |ui: &FretTester| ui.tree.semantic_node(grid).unwrap().active_descendant;
    press_key(&mut ui, KeyCode::Home);
    let first = active(&ui).unwrap();
    let first = ui.tree.semantic_node(first).unwrap();
    assert_eq!(first.position_in_set, Some(1));
    assert_eq!(first.size_of_set, Some(2));
    press_key(&mut ui, KeyCode::Arrow(NavDirection::Down));
    let second = active(&ui).unwrap();
    assert_eq!(
        ui.tree.semantic_node(second).unwrap().position_in_set,
        Some(2)
    );
    press_key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(keyed(&ui, "after-grid")));
}

#[test]
fn studio_devtools_tabs_use_roving_keyboard_focus() {
    let mut ui = mount(
        r#"
        import "@fret_ui/studio/themes"
        import "@fret_ui/studio"
        "#,
        "DevTools()",
    );
    for (key, tab, panel) in [
        (KeyCode::Tab, "Elements", "elements"),
        (KeyCode::Arrow(NavDirection::Right), "Cascade", "cascade"),
        (KeyCode::End, "Performance", "performance"),
        (KeyCode::Arrow(NavDirection::Left), "Events", "events"),
        (KeyCode::Home, "Elements", "elements"),
    ] {
        press_key(&mut ui, key);
        let node = unique(
            &ui,
            Finder::Role(SemanticsRole::Tab).and(Finder::Label(tab)),
        );
        assert_eq!(ui.tree.focused(), Some(node), "{tab}");
        assert!(
            ui.tree.pseudo_state(node).contains(PseudoState::SELECTED),
            "{tab}"
        );
        let panel = part(&ui, panel);
        assert!(
            !ui.tree
                .semantic_flags(panel)
                .contains(SemanticsFlags::HIDDEN),
            "{tab} panel is hidden"
        );
    }
    press_key(&mut ui, KeyCode::Tab);
    assert_eq!(
        ui.tree.focused(),
        Some(unique(
            &ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label("Pick an element"))
        ))
    );
}
