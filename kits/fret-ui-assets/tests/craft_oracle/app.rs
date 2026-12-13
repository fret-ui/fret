#[test]
fn tag_input_projects_invalid_focus_and_anchors_its_results() {
    let source = r#"@fret(1)
import { TagInput, light } from "@fret_ui/app"
export component Scene() {
    state tags: List<RowKey> = [1u64]
    col(w: 100%, h: 100%, pad: 24dp) @theme(apply: light) {
        TagInput(w: 280dp, label: "Project tags", value <=> tags,
            description: "Choose a project tag.",
            error: "MissingProjectTagMissingProjectTagMissingProjectTagMissingProjectTag",
            items: [{ id: 1u64, label: "Design" }, { id: 2u64, label: "QA" }],
        )
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [512, 400]).mount();
    let editor = package_fixtures::part(&ui, "input");
    let frame = ui.tree.parent(editor).unwrap();
    let error = find_plain_text(
        &ui.tree,
        "MissingProjectTagMissingProjectTagMissingProjectTagMissingProjectTag",
    )
    .unwrap();
    assert!(ui.tree.is_text_selectable(error));
    assert!(
        ui.tree
            .semantic_flags(frame)
            .contains(SemanticsFlags::INVALID)
    );
    assert!(
        ui.tree
            .authored_semantics(editor)
            .unwrap()
            .flags
            .contains(SemanticsFlags::INVALID)
    );
    assert_eq!(
        ui.tree.semantic_node(editor).unwrap().described_by,
        Some(error)
    );
    let mut text = std::mem::take(ui.text_cache());
    assert!(text.full_text_metrics(&ui.tree, error).unwrap().lines > 1);
    *ui.text_cache() = text;
    let rest = ui.tree.style(frame).unwrap();
    assert_eq!(rest.decoration.map_or(0.0, |ink| ink.ring_width), 0.0);

    assert!(ui.tree.set_focus_in(ui.root(), editor));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(editor));
    let frame_style = ui.tree.style(frame).unwrap();
    let ring = frame_style.decoration.unwrap();
    assert!(
        ring.ring_width >= 2.0 && ring.ring_color.r > ring.ring_color.g,
        "{ring:?}, editor {:?}, frame {:?}",
        ui.tree.pseudo_state(editor),
        ui.tree.pseudo_state(frame)
    );
    assert!(ui.tree.pseudo_state(editor).contains(PseudoState::FOCUSED));

    let popup = package_fixtures::part(&ui, "content");
    assert!(ui.tree.is_painted(popup));
    let popup = ui.tree.visual_bounds(popup).unwrap();
    let anchor = ui.tree.visual_bounds(frame).unwrap();
    assert!((popup.x - anchor.x).abs() <= 1.0, "{popup:?}, {anchor:?}");
    assert!(
        (popup.y - (anchor.y + anchor.height)).abs() <= 1.0,
        "{popup:?}, {anchor:?}"
    );
}

#[test]
fn active_grid_tile_and_invalid_destructive_button_keep_their_focus_cues() {
    let source = r#"@fret(1)
import { Button, DataGrid, GridTileSkin, Switch, light } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 8dp) @theme(apply: light) {
        Switch(label: "Enabled switch")
        Switch(label: "Disabled switch", disabled: true)
        Button(label: "Delete", variant: .DestructiveSolid, aria_invalid: true)
        DataGrid(w: 260dp) {
            fill tile {
                frame(key: "file_tile", w: 92dp, h: 54dp, skin: GridTileSkin, item_key: 1u64)
                    as part tile
            }
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [400, 360]).mount();
    let switch = |name| Finder::Label(name).and(Finder::Role(SemanticsRole::Switch));
    let enabled = only(&ui, switch("Enabled switch"));
    let disabled = only(&ui, switch("Disabled switch"));
    let enabled_style = ui.tree.style(enabled).unwrap();
    let disabled_style = ui.tree.style(disabled).unwrap();
    assert!(
        ui.tree
            .semantic_flags(disabled)
            .contains(SemanticsFlags::DISABLED)
    );
    assert!(disabled_style.opacity < enabled_style.opacity);
    assert_eq!(enabled_style.cursor, Some(CursorIcon::Pointer));
    assert_ne!(disabled_style.cursor, Some(CursorIcon::Pointer));

    let destructive = only(
        &ui,
        Finder::Label("Delete").and(Finder::Role(SemanticsRole::Button)),
    );
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(enabled));
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(destructive));
    assert!(
        ui.tree
            .pseudo_state(destructive)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    assert!(
        ui.tree
            .semantic_flags(destructive)
            .contains(SemanticsFlags::INVALID)
    );
    let tile = only(&ui, Finder::Key("file_tile"));
    ui.tree
        .set_pseudo_state(tile, PseudoState::FOCUS_VISIBLE | PseudoState::ACTIVE, true);
    ui.pump(Duration::ZERO).unwrap();
    let ring = |node| ui.tree.style(node).unwrap().decoration.unwrap();
    assert_eq!(ring(destructive).ring_width, 3.0);
    assert_eq!(ring(destructive).ring_offset, 2.0);
    assert!(ring(tile).ring_width >= 2.0);
    assert_eq!(ring(tile).ring_offset, 0.0);
}

#[test]
fn disabled_menu_item_takes_keyboard_focus_and_keeps_its_ring() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { Menu, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp) @theme(apply: high_contrast) {
        Menu(trigger_label: "Commands", items: [
            { id: 1u64, label: "Available" },
            { id: 2u64, label: "Unavailable", disabled: true },
        ])
    }
}
"#,
        [360, 220],
    )
    .mount();
    key_down(&mut ui, KeyCode::Tab);
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    let item = |label| Finder::Role(SemanticsRole::MenuItem).and(Finder::Label(label));
    let first = only(&ui, item("Available"));
    let disabled = only(&ui, item("Unavailable"));
    assert_eq!(ui.tree.focused(), Some(first));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(disabled));
    assert!(
        ui.tree
            .pseudo_state(disabled)
            .contains(PseudoState::DISABLED | PseudoState::FOCUS_VISIBLE)
    );
    let ring = ui.tree.style(disabled).unwrap().decoration.unwrap();
    assert_eq!(ring.ring_width, 2.0);
    assert_eq!(ring.ring_color.a, 1.0);
    key_down(&mut ui, KeyCode::Enter);
    assert_eq!(ui.tree.focused(), Some(disabled));
    assert!(ui.take_output().actions.is_empty());
}

#[test]
fn app_component_craft_dialog_footer_ghost_close_invalid_borders_and_carousel_caption() {
    let source = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"
import { Button } from "@fret_ui/app/components/button.fret"
import { Carousel } from "@fret_ui/app/components/carousel.fret"
import { Dialog } from "@fret_ui/app/components/dialog.fret"
import { SegmentedControl } from "@fret_ui/app/components/segmented_control.fret"
import { Switch } from "@fret_ui/app/components/switch.fret"

export component Scene() {
    state writing: Bool = true
    state segment: RowKey? = 1u64
    state page: Int = 1
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, gap: $AppTokens.space.md, bg: $AppTokens.surface.base) @theme(apply: light) {
        Switch(checked <=> writing, label: "Write", aria_invalid: true)
        SegmentedControl(
            items: [{ id: 1u64, label: "Summary" }, { id: 2u64, label: "Details" }],
            selected <=> segment,
            aria_invalid: true,
        )
        Carousel(
            page <=> page,
            autoplay: 1500,
            slides: [{ id: 1u64, label: "Morning" }, { id: 2u64, label: "Evening" }],
        )
        Dialog(open: true, title: "Project settings") {
            fill body { text("Body copy") }
            fill footer {
                Button(label: "Cancel", variant: .Secondary)
                Button(label: "Save", variant: .Solid)
            }
        }
    }
}
"#;
    let ui = SceneBuilder::new(source, [720, 560]).mount();

    // 1. Resting invalid Switch and checked SegmentedControl both show a visible danger border.
    for (name, role) in [
        ("Write", SemanticsRole::Switch),
        ("Summary", SemanticsRole::RadioButton),
    ] {
        let [node]: [_; 1] = Finder::Label(name)
            .and(Finder::Role(role))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let style = ui.tree.style(node).unwrap();
        let has_border = style.border_width > 0.0
            || style
                .border_width_overrides
                .into_iter()
                .flatten()
                .any(|w| w > 0.0);
        assert!(
            has_border,
            "{name}: invalid control must have non-zero resting border width"
        );
        assert!(
            style.border_color.r > style.border_color.g && style.border_color.a > 0.7,
            "{name}: invalid resting border must be danger-tinted, got {:?}",
            style.border_color
        );
    }

    // 2. Dialog footer spans panel width and right-aligns buttons; close button is ghost (no resting border/fill).
    let [dialog]: [_; 1] = Finder::Role(SemanticsRole::Dialog)
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let dialog_bounds = ui.tree.bounds(dialog).unwrap();
    let [cancel]: [_; 1] = Finder::Label("Cancel")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let cancel_bounds = ui.tree.bounds(cancel).unwrap();
    assert!(
        cancel_bounds.x > dialog_bounds.x + dialog_bounds.width * 0.4,
        "Dialog footer Cancel ({cancel_bounds:?}) must align toward logical end of panel ({dialog_bounds:?})"
    );
    let close = ui
        .tree
        .find_by_key(dialog, "dialog_close")
        .expect("Dialog close button");
    let close_style = ui.tree.style(close).unwrap();
    assert_eq!(
        close_style.background.a, 0.0,
        "Dialog close button should use ghost transparent resting background"
    );
    assert_eq!(
        close_style.border_color.a, 0.0,
        "Dialog close button should use ghost transparent resting border"
    );

    // 3. Carousel autoplay toggle updates both visible caption and a11y_label on activation.
    let toggle = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| ui.mounted().unwrap().part(n) == Some("autoplay_toggle"))
        .expect("Carousel autoplay_toggle part");
    let visible_text = |ui: &FretTester| {
        ui.tree
            .children(toggle)
            .iter()
            .copied()
            .filter(|&c| {
                ui.tree.style(c).is_some_and(|s| {
                    s.display != Display::None
                        && s.display_mode != fret_core::layout::DisplayMode::None
                })
            })
            .find_map(|c| match ui.tree.text_content(c) {
                Some(TextContent::Plain(t)) => Some(t.to_owned()),
                _ => None,
            })
    };
    let visible_icon_count = |ui: &FretTester| {
        ui.tree
            .children(toggle)
            .iter()
            .copied()
            .filter(|&c| {
                matches!(ui.tree.kind(c), Some(NodeKind::Icon { .. }))
                    && ui.tree.style(c).is_some_and(|s| {
                        s.display != Display::None
                            && s.display_mode != fret_core::layout::DisplayMode::None
                    })
            })
            .count()
    };
    assert_eq!(visible_text(&ui).as_deref(), Some("Pause slide rotation"));
    assert_eq!(visible_icon_count(&ui), 1);

    // Focus toggle directly (Dialog is modal, so activate via programmatic focus + Enter or direct press on a non-modal scene).
    let carousel_only = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"
import { Carousel } from "@fret_ui/app/components/carousel.fret"

export component Scene() {
    state page: Int = 1
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) @theme(apply: light) {
        Carousel(
            page <=> page,
            autoplay: 1500,
            slides: [{ id: 1u64, label: "Morning" }, { id: 2u64, label: "Evening" }],
        )
    }
}
"#;
    let mut c_ui = SceneBuilder::new(carousel_only, [440, 180]).mount();
    let c_toggle = c_ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| c_ui.mounted().unwrap().part(n) == Some("autoplay_toggle"))
        .unwrap();
    assert!(c_ui.tree.set_focus_in(c_ui.root(), c_toggle));
    c_ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
        repeat: false,
    });
    c_ui.pump(Duration::ZERO).unwrap();
    let visible_after = c_ui
        .tree
        .children(c_toggle)
        .iter()
        .copied()
        .filter(|&c| {
            c_ui.tree.style(c).is_some_and(|s| {
                s.display != Display::None && s.display_mode != fret_core::layout::DisplayMode::None
            })
        })
        .find_map(|c| match c_ui.tree.text_content(c) {
            Some(TextContent::Plain(t)) => Some(t.to_owned()),
            _ => None,
        });
    assert_eq!(visible_after.as_deref(), Some("Start slide rotation"));
    assert_eq!(
        c_ui.tree.semantic_node(c_toggle).unwrap().label.as_deref(),
        Some("Start slide rotation")
    );
}

#[test]
fn app_components_honor_caller_skin_inline_color_and_header_part_overrides() {
    let source = r#"@fret(1)

import { AppTokens, CardFrame, Fieldset, Form, Frame, ProgressBar, Switch, light } from "@fret_ui/app"

skin InverseSkin {
    bg: #000000
    color: #FFFFFF
}

export component Scene() {
    state enabled: Bool = false
    col(w: 100%, h: 100%, pad: 12dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Fieldset(label: "Inverse fieldset", skin: InverseSkin)
        Switch(label: "Inverse switch", checked <=> enabled, skin: InverseSkin)
        ProgressBar(label: "Inverse progress", value: 50.0, show_value: false, skin: InverseSkin)
        Form(label: "Inverse form", skin: InverseSkin)
        Frame(title: "Root color frame", bg: #000000, color: #FFFFFF)
        CardFrame(title: "Header override card", show_footer: false) {
            override part header {
                bg: #000000
                color: #FFFFFF
            }
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [640, 480]).mount();
    for label in [
        "Inverse fieldset",
        "Inverse switch",
        "Inverse progress",
        "Root color frame",
        "Header override card",
    ] {
        let node = find_plain_text(&ui.tree, label)
            .unwrap_or_else(|| panic!("expected visible text {label:?}"));
        let fg = ui.tree.node_foreground(node);
        assert!(
            fg.r > 0.95 && fg.g > 0.95 && fg.b > 0.95,
            "{label:?} must honor caller white foreground override, got {fg:?}"
        );
    }
    let form_root = only(&ui, Finder::Label("Inverse form"));
    let form_fg = ui.tree.node_foreground(form_root);
    assert!(
        form_fg.r > 0.95 && form_fg.g > 0.95 && form_fg.b > 0.95,
        "Form root must honor caller skin white foreground override, got {form_fg:?}"
    );
    assert_drawlist_text_contrast(
        &mut ui,
        [640, 480],
        "app/caller-override-inverse",
        false,
        16.0,
    );
}
#[test]
fn carousel_autoplay_toggle_exposes_the_current_action_and_caption() {
    let source = r#"@fret(1)
import { Carousel, AppTokens } from "@fret_ui/app"
export component Scene() {
    state page: Int = 1
    col(w: 100%, h: 100%, pad: 12dp, text_style: $AppTokens.font.body) {
        Carousel(page <=> page, autoplay: 1000, slides: [
            { id: 1u64, label: "Atlas" }, { id: 2u64, label: "Harbor" },
        ])
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [420, 260])
        .reduced_motion(false)
        .mount();
    for (label, checked) in [
        ("Pause slide rotation", false),
        ("Start slide rotation", true),
        ("Pause slide rotation", false),
    ] {
        let toggle = only(
            &ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label(label)),
        );
        assert_eq!(
            ui.tree.pseudo_state(toggle).contains(PseudoState::CHECKED),
            checked
        );
        let caption = required_text(&ui, label);
        assert_eq!(ui.tree.parent(caption), Some(toggle));
        assert_eq!(
            ui.tree
                .children(toggle)
                .iter()
                .filter(|&&node| {
                    matches!(ui.tree.kind(node), Some(NodeKind::Icon(_)))
                        && ui.tree.is_painted(node)
                })
                .count(),
            1
        );
        ui.click(&Finder::Id(toggle), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
    }
}

#[test]
fn toggle_group_forwards_native_proposals_for_both_selection_modes() {
    for (ty, initial, multiple, proposed) in [
        ("RowKey?", 1u64.into(), false, 2u64.into()),
        (
            "List<RowKey>",
            UiValue::from(vec![UiValue::from(1u64)]),
            true,
            UiValue::from(vec![UiValue::from(1u64), UiValue::from(2u64)]),
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ ToggleGroup }} from "@fret_ui/app"
extern readonly selection: {ty}
action proposed({ty})
export component Scene() {{
    ToggleGroup(selected: selection, multiple: {multiple}, items: [
        {{ id: 1u64, label: "Grid" }}, {{ id: 2u64, label: "List" }},
    ]) {{
        on change(value) => emit proposed(value)
    }}
}}
"#
        );
        let mut store = DataStore::new();
        let selection = store.path("selection");
        assert!(store.set(selection, initial.clone()));
        let mut ui = SceneBuilder::new(&source, [320, 160]).store(store).mount();
        ui.click(
            &Finder::Role(SemanticsRole::Button).and(Finder::Label("List")),
            true,
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, "proposed", Some(proposed));
        assert_eq!(ui.store.get(selection), Some(&initial));
    }
}

#[test]
fn high_contrast_disabled_controls_keep_full_opacity_and_discrete_outlines() {
    use fret_render::BorderStyle;

    let source = r#"@fret(1)
import { AppTokens, Collapsible, Input, Switch, high_contrast, light } from "@fret_ui/app"
import { GameTokens, HudButton, hud_high_contrast } from "@fret_ui/game"
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 12dp, bg: $AppTokens.surface.base)
        @theme(apply: [light, GameTokens]) {
        Collapsible(label: "Disabled disclosure", disabled: true)
        Switch(label: "Disabled switch", disabled: true)
        Switch(label: "Invalid disabled switch", disabled: true, aria_invalid: true)
        Input(label: "Disabled input", disabled: true, value: "Readout")
        HudButton(label: "Disabled HUD action", disabled: true)
        frame(key: "app-disabled-ink", color: $AppTokens.text.disabled)
        frame(key: "app-danger-ink", color: $AppTokens.status.danger)
        frame(key: "hud-disabled-ink", color: $GameTokens.muted)
    }
}
"#;
    let themed = source.replace("[light, GameTokens]", "[high_contrast, hud_high_contrast]");
    for (source, environment, capture) in [
        (source, true, "d2-disabled-high-contrast.png"),
        (
            themed.as_str(),
            false,
            "d2-disabled-high-contrast-theme.png",
        ),
    ] {
        let mut ui = SceneBuilder::new(source, [480, 360])
            .high_contrast(environment)
            .mount();
        let input = only(&ui, Finder::Key("input_frame"));
        let app_color = ui.tree.node_foreground(keyed(&ui, "app-disabled-ink"));
        let game_color = ui.tree.node_foreground(keyed(&ui, "hud-disabled-ink"));
        let switch = |label| {
            only(
                &ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::Switch)),
            )
        };
        let invalid_switch = switch("Invalid disabled switch");
        let danger = ui.tree.node_foreground(keyed(&ui, "app-danger-ink"));
        assert_eq!(ui.tree.style(invalid_switch).unwrap().border_color, danger);
        for (node, ink) in [
            (keyed(&ui, "collapsible_toggle"), app_color),
            (switch("Disabled switch"), app_color),
            (invalid_switch, app_color),
            (input, app_color),
            (
                ui.tree
                    .parent(required_text(&ui, "Disabled HUD action"))
                    .unwrap(),
                game_color,
            ),
        ] {
            let style = ui.tree.style(node).unwrap();
            assert_eq!(style.opacity, 1.0);
            assert_eq!(ui.tree.node_foreground(node), ink);
            assert_eq!(style.decoration.unwrap().border_style, BorderStyle::Dashed);
        }
        capture_fixture(&mut ui, capture);
    }
}
