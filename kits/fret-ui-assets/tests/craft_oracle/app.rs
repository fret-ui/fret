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
    let editor = package_fixtures::field_editor(&ui);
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
        find_plain_text(&ui.tree, "Choose a project tag.")
    );
    assert_eq!(ui.tree.semantic_error_message_target(editor), Some(error));
    let mut text = std::mem::take(ui.text_cache());
    assert!(text.full_text_metrics(&ui.tree, error).unwrap().lines() > 1);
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
        (popup.y - (anchor.y + anchor.height + 4.0)).abs() < 0.01,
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
    assert_eq!(disabled_style.opacity, 1.0);
    assert_eq!(enabled_style.cursor, Some(CursorIcon::Default));
    assert_eq!(disabled_style.cursor, Some(CursorIcon::Default));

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
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn app_component_craft_dialog_footer_ghost_close_invalid_borders_and_carousel_caption() {
    let source = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes"
import { Button } from "@fret_ui/app/core"
import { Carousel } from "@fret_ui/app/core"
import { Dialog } from "@fret_ui/app/core"
import { SegmentedControl } from "@fret_ui/app/core"
import { Switch } from "@fret_ui/app/core"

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

import { AppTokens, light } from "@fret_ui/app/themes"
import { Carousel } from "@fret_ui/app/core"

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

#[track_caller]
fn check_pin_ink(ui: &FretTester, slot: NodeId, image: &fret_test::golden::RgbaImage) -> u32 {
    let bounds = ui.tree.visual_bounds(slot).unwrap();
    let center = bounds.x + bounds.width / 2.0;
    let inset = 5.0;
    let cols = (bounds.x + inset).ceil() as u32..(bounds.x + bounds.width - inset).floor() as u32;
    let rows = (bounds.y + inset).ceil() as u32..(bounds.y + bounds.height - inset).floor() as u32;
    let mut ink = cols.filter(|&x| rows.clone().any(|y| image.pixel(x, y).unwrap()[0] < 145));
    let first = ink.next().expect("visible PIN ink");
    let last = ink.next_back().unwrap_or(first);
    let ink_center = (first + last + 1) as f32 / 2.0;
    assert!(
        (ink_center - center).abs() <= 1.0,
        "ink {first}..={last} in {bounds:?}"
    );
    last - first + 1
}

#[track_caller]
fn check_pin_slot(ui: &FretTester, slot: NodeId, expected: &str) {
    let center = |id| {
        let b = ui.tree.bounds(id).unwrap();
        b.x + b.width * 0.5
    };
    let children = ui.tree.children(slot);
    assert_eq!(children.len(), 2);
    let (glyph, caret) = (children[0], children[1]);
    assert_eq!(ui.base.part_owner(caret).unwrap().part().0, "caret");
    assert_eq!(ui.tree.state_attr(slot, "data-active"), Some("true"));
    let visible = expected.is_empty();
    assert_eq!(
        ui.tree.state_attr(slot, "data-caret"),
        Some(if visible { "true" } else { "false" })
    );
    assert_eq!(ui.tree.is_painted(caret), visible);
    assert!(
        matches!(ui.tree.text_content(glyph), Some(TextContent::Plain(value)) if value == expected)
    );
    let target = if visible { caret } else { glyph };
    assert!(ui.tree.is_painted(target));
    check_pin_ink(
        ui,
        slot,
        CpuGoldenRenderer::default().capture(ui).unwrap().image(),
    );
    assert!(
        (center(target) - center(slot)).abs() <= 1.0,
        "slot {:?}, target {:?}",
        ui.tree.bounds(slot),
        ui.tree.bounds(target)
    );
}

#[test]
fn app_pin_editor_owns_one_visible_ring_during_keyboard_selection() {
    for theme in ["light", "dark", "high_contrast"] {
        for (kind, ty) in [("SecretPinInput", "String"), ("PinInput", "String")] {
            let source = format!(
                r#"@fret(1)
import {{ {kind}, {theme}, AppTokens }} from "@fret_ui/app"
export component Scene() {{
    state code: {ty} = ""
    col(size: 100%, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        {kind}(value <=> code)
    }}
}}"#
            );
            let mut ui = SceneBuilder::new(&source, [310, 120]).mount();
            key_down(&mut ui, KeyCode::Tab);
            let editor = package_fixtures::field_editor(&ui);
            assert_eq!(ui.tree.focused(), Some(editor));
            ui.dispatch(InputEvent::TextCommit("123456".into()));
            ui.pump(Duration::ZERO).unwrap();
            let group = ui.tree.parent(editor).unwrap();
            let check = |ui: &FretTester, state: &str, expect_group: bool| {
                let rings = ui
                    .tree
                    .node_ids()
                    .filter(|&n| {
                        ui.tree.is_painted(n)
                            && ui
                                .tree
                                .style(n)
                                .unwrap()
                                .decoration
                                .is_some_and(|d| d.ring_width > 0. && d.ring_color.a > 0.)
                    })
                    .collect::<Vec<_>>();
                let expected = if expect_group {
                    group
                } else {
                    package_fixtures::parts(ui, "slot")
                        .find(|&id| ui.tree.state_attr(id, "data-active") == Some("true"))
                        .expect("active PIN slot")
                };
                assert_eq!(rings, [expected], "{theme}/{kind}/{state}");
                let b = required_bounds(ui, expected);
                let image = CpuGoldenRenderer::default()
                    .capture(ui)
                    .unwrap()
                    .into_image();
                let x = (b.x + b.width / 2.) as u32;
                let top = b.y.round() as u32;
                assert_ne!(image.pixel(x, top - 1), image.pixel(x, top - 6));
                save_fixture_capture(&image, &format!("{kind}-{theme}-{state}.png"));
            };
            check(&ui, "focus", kind == "SecretPinInput");
            if kind == "SecretPinInput" {
                for slot in package_fixtures::parts(&ui, "slot") {
                    assert_eq!(ui.tree.state_attr(slot, "data-active"), None);
                }
                continue;
            }
            for (state, key, modifiers, count) in [
                (
                    "select-all",
                    KeyCode::Character("a".into()),
                    ui.tree.shortcut_platform().primary_modifiers(),
                    6,
                ),
                (
                    "shift-left",
                    KeyCode::Arrow(NavDirection::Left),
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    2,
                ),
            ] {
                if count == 2 {
                    key_down(&mut ui, KeyCode::End);
                }
                for _ in 0..if count == 2 { 2 } else { 1 } {
                    craft_harness::modified_key_down(&mut ui, key.clone(), modifiers);
                    ui.pump(Duration::ZERO).unwrap();
                }
                check(&ui, state, true);
                assert_eq!(
                    package_fixtures::parts(&ui, "slot")
                        .filter(|&id| ui.tree.state_attr(id, "data-active") == Some("true"))
                        .count(),
                    count
                );
            }
        }
    }
}

#[test]
fn app_disabled_rating_preserves_full_and_logical_half_star_paint() {
    for theme in ["light", "dark", "high_contrast"] {
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, Rating, {theme} }} from "@fret_ui/app"
extern readonly inactive: Bool
export component Scene() {{
    col(size: 100%, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        Rating(value: 0.0, disabled: inactive, allow_half: true)
        Rating(value: 3.5, disabled: inactive, allow_half: true)
        Rating(value: 5.0, disabled: inactive, allow_half: true)
        frame(key: "ink", size: 1dp, bg: inactive ? $AppTokens.text.disabled : $AppTokens.text.primary)
    }}
}}"#
        );
        for dir in [Direction::Ltr, Direction::Rtl] {
            let mut store = DataStore::new();
            let path = store.path("inactive");
            assert!(store.set(path, false.into()));
            let mut ui = SceneBuilder::new(&source, [190, 130])
                .direction(dir)
                .store(store)
                .mount();
            for disabled in [false, true] {
                if disabled {
                    assert!(ui.store.set(path, true.into()));
                    ui.pump(Duration::ZERO).unwrap();
                }
                let ink = ui.tree.style(keyed(&ui, "ink")).unwrap().background;
                let image = CpuGoldenRenderer::default()
                    .capture(&ui)
                    .unwrap()
                    .into_image();
                save_fixture_capture(
                    &image,
                    &format!("rating-{theme}-{dir:?}-disabled-{disabled}.png"),
                );
                let mut items = package_fixtures::parts(&ui, "item").collect::<Vec<_>>();
                items.sort_by_key(|&id| {
                    let b = required_bounds(&ui, id);
                    (
                        b.y as i32,
                        if dir == Direction::Ltr {
                            b.x as i32
                        } else {
                            -(b.x as i32)
                        },
                    )
                });
                assert_eq!(items.len(), 15);
                for (row, score) in items.as_chunks::<5>().0.iter().zip([0.0_f32, 3.5, 5.0]) {
                    for (i, &item) in row.iter().enumerate() {
                        let b = required_bounds(&ui, item);
                        let [empty, fill] = ui.tree.children(item)[..] else {
                            panic!("expected two clips")
                        };
                        let fraction = (score - i as f32).clamp(0., 1.);
                        assert_eq!(
                            ui.tree.is_painted(empty),
                            fraction < 1.,
                            "{dir:?} {score}/{i} disabled={disabled}"
                        );
                        assert_eq!(ui.tree.is_painted(fill), fraction > 0.);
                        if fraction == 0. {
                            continue;
                        }
                        let painted = required_bounds(&ui, fill);
                        assert_eq!(painted.width, b.width * fraction);
                        assert_eq!(
                            painted.x,
                            if dir == Direction::Ltr {
                                b.x
                            } else {
                                b.x + b.width - painted.width
                            }
                        );
                        if fraction == 0.5 {
                            let rest = required_bounds(&ui, empty);
                            assert_eq!(rest.width, painted.width);
                            assert!(!rects_overlap(painted, rest, 0.));
                        }
                        let glyph = ui.tree.children(fill)[0];
                        assert_eq!(ui.tree.node_foreground(glyph), ink);
                        let has_ink =
                            (painted.y as u32..(painted.y + painted.height) as u32).any(|y| {
                                (painted.x as u32..(painted.x + painted.width) as u32).any(|x| {
                                    let [r, g, b, a] = image.pixel(x, y).unwrap();
                                    fret_render::Color::from_srgb8(r, g, b, a) == ink
                                })
                            });
                        assert!(
                            has_ink,
                            "{theme} {dir:?} {score} {i} disabled={disabled} {painted:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn pin_caret_is_centered_only_at_empty_insertions_and_private_slots_are_constant() {
    for scale in [1.0, 2.0] {
        let mut bullet_width = None;
        for mode in ["masked", "plain", "private"] {
            let private = mode == "private";
            let component = if private {
                "SecretPinInput"
            } else {
                "PinInput"
            };
            let ty = "String";
            let mask = if mode == "masked" { ", mask: true" } else { "" };
            let source = format!(
                r#"@fret(1)
import {{ {component}, AppTokens, light }} from "@fret_ui/app"
export component Scene() {{
    state code: {ty} = ""
    col(w: 100vw, h: 100vh, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: light) {{
        {component}(value <=> code{mask})
    }}
}}
"#
            );
            let mut ui = SceneBuilder::new(&source, [364, 166])
                .font_scale(scale)
                .mount();
            let mut slots: Vec<_> = package_fixtures::parts(&ui, "slot").collect();
            slots.sort_by(|a, b| {
                ui.tree
                    .bounds(*a)
                    .unwrap()
                    .x
                    .total_cmp(&ui.tree.bounds(*b).unwrap().x)
            });
            assert_eq!(slots.len(), 6);
            let editor = package_fixtures::field_editor(&ui);
            assert!(ui.tree.set_focus_in(ui.root(), editor));
            key_down(&mut ui, KeyCode::Modifier);
            let stack = ui.tree.parent(editor).unwrap();
            let corners = ui.tree.style(stack).unwrap().corners;
            assert!(corners.top_left > 0.0);
            assert_eq!(corners, ui.tree.style(slots[0]).unwrap().corners);
            let initial_bounds = ui.tree.visual_bounds(editor).unwrap();
            for text in ["", "123", "456"] {
                if !text.is_empty() {
                    ui.dispatch(InputEvent::TextCommit(text.into()));
                    ui.pump(Duration::ZERO).unwrap();
                }
                if private {
                    let image = CpuGoldenRenderer::default()
                        .capture(&ui)
                        .unwrap()
                        .into_image();
                    assert_eq!(package_fixtures::parts(&ui, "caret").count(), 0);
                    assert_eq!(ui.tree.visual_bounds(editor), Some(initial_bounds));
                    let b = initial_bounds;
                    let mid_x = b.x + b.width * 0.5;
                    let mid_y = b.y + b.height * 0.5;
                    for (x, y) in [
                        (mid_x, b.y.floor() - 2.0),
                        (mid_x, (b.y + b.height).ceil() + 1.0),
                        (b.x.floor() - 2.0, mid_y),
                        ((b.x + b.width).ceil() + 1.0, mid_y),
                    ] {
                        let shade = image.pixel(x.round() as u32, y.round() as u32).unwrap()[0];
                        assert!((160..240).contains(&shade), "halo {x},{y}: {shade}, {b:?}");
                    }
                    for &slot in &slots {
                        let children = ui.tree.children(slot);
                        assert_eq!(children.len(), 1);
                        assert_eq!(Some(check_pin_ink(&ui, slot, &image)), bullet_width);
                        let bounds = ui.tree.visual_bounds(slot).unwrap();
                        assert!((bounds.y - b.y).abs() <= 1.0);
                        assert!((bounds.height - b.height).abs() <= 1.0);
                        assert!(
                            matches!(ui.tree.text_content(children[0]), Some(TextContent::Plain(value)) if value == "•")
                        );
                        for attr in ["data-active", "data-caret", "data-filled"] {
                            assert_eq!(ui.tree.state_attr(slot, attr), None);
                        }
                    }
                } else if text != "456" {
                    check_pin_slot(&ui, slots[if text.is_empty() { 0 } else { 3 }], "");
                    if text.is_empty() && scale == 1.0 {
                        capture_fixture(&mut ui, "pin-input-empty.png");
                    }
                }
            }
            assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "123456");
            if mode == "masked" {
                let image = CpuGoldenRenderer::default()
                    .capture(&ui)
                    .unwrap()
                    .into_image();
                bullet_width = Some(check_pin_ink(&ui, slots[0], &image));
            }
            if !private {
                check_pin_slot(&ui, slots[5], if mode == "masked" { "•" } else { "6" });
            }
            if scale == 1.0 {
                capture_fixture(
                    &mut ui,
                    match mode {
                        "private" => "secret-pin-input.png",
                        "masked" => "pin-input-filled.png",
                        _ => "pin-input-unmasked-active.png",
                    },
                );
            }
            if !private {
                let b = ui.tree.visual_bounds(slots[1]).unwrap();
                let point = [b.x + b.width / 2.0, b.y + b.height / 2.0];
                for phase in [
                    fret_core::input::PointerPhase::Down(fret_core::PointerButton::Primary),
                    fret_core::input::PointerPhase::Up(fret_core::PointerButton::Primary),
                ] {
                    ui.dispatch(phase.at(PointerId::Mouse, point));
                }
                ui.pump(Duration::ZERO).unwrap();
                check_pin_slot(&ui, slots[1], if mode == "masked" { "•" } else { "2" });
                assert!(ui.tree.set_text_selection_utf16(editor, [1, 3]));
                key_down(&mut ui, KeyCode::Modifier);
                assert_ne!(
                    ui.tree.style(slots[1]).unwrap().background,
                    ui.tree.style(slots[0]).unwrap().background
                );
            }
        }
    }
}

#[test]
fn masked_pin_uses_retained_slots_across_the_separator() {
    let source = r#"@fret(1)
import { PinInput, AppTokens, light } from "@fret_ui/app"
export component Scene() {
    state code: String = "123456"
    col(w: 100vw, h: 100vh, pad: 16dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        PinInput(value <=> code, mask: true, separator_at: 3, error: "Check the code")
    }
}
"#;
    for (width, scale, direction) in [(390, 1.0, Direction::Ltr), (300, 2.0, Direction::Rtl)] {
        let mut ui = SceneBuilder::new(source, [width, 210])
            .font_scale(scale)
            .direction(direction)
            .mount();
        let mut slots: Vec<_> = package_fixtures::parts(&ui, "slot").collect();
        slots.sort_by(|a, b| {
            ui.tree
                .bounds(*a)
                .unwrap()
                .x
                .total_cmp(&ui.tree.bounds(*b).unwrap().x)
        });
        assert_eq!(slots.len(), 6);
        let editor = only(&ui, Finder::Role(SemanticsRole::TextInput));
        for index in [1, 5, 3] {
            let bounds = ui.tree.bounds(slots[index]).unwrap();
            let point = [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ];
            let id = PointerId::Mouse;
            let button = fret_core::PointerButton::Primary;
            ui.dispatch(InputEvent::PointerDown { id, point, button });
            ui.dispatch(InputEvent::PointerUp { id, point, button });
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.focused(), Some(editor));
            assert_eq!(ui.tree.text_edit(editor).unwrap().caret(), index);
            check_pin_slot(&ui, slots[index], "•");
        }
        if width == 390 {
            assert!(ui.tree.bounds(editor).unwrap().width < 300.0);
            capture_fixture(&mut ui, "pin-input.png");
        }
        ui.dispatch(InputEvent::TextCommit("9".into()));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "123956");
    }
}

#[test]
fn tag_input_tabs_directly_to_the_editor_and_roves_across_chips() {
    let mut ui = SceneBuilder::new(r#"@fret(1)
import { TagInput, AppTokens, light } from "@fret_ui/app"
export component Scene() {
    state tags: List<RowKey> = [1u64, 2u64]
    col(w: 100vw, h: 100vh, pad: 20dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        button(key: "prior", a11y_label: "Previous", w: 24dp, h: 4dp)
        TagInput(value <=> tags, label: "Project tags", description: "Choose a team or area.", items: [
            { id: 1u64, label: "Design" }, { id: 2u64, label: "Research" }, { id: 3u64, label: "Quality" },
        ])
    }
}
"#, [420, 182]).mount();
    let editor = package_fixtures::field_editor(&ui);
    let prior = keyed(&ui, "prior");
    assert!(ui.tree.set_focus_in(ui.root(), prior));
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(editor));
    let mut chips: Vec<_> = package_fixtures::parts(&ui, "chip").collect();
    chips.sort_by(|a, b| {
        ui.tree
            .bounds(*a)
            .unwrap()
            .x
            .total_cmp(&ui.tree.bounds(*b).unwrap().x)
    });
    assert_eq!(chips.len(), 2);
    let chip = ui.tree.visual_bounds(chips[1]).unwrap();
    let input = ui.tree.visual_bounds(editor).unwrap();
    assert!(input.x - (chip.x + chip.width) >= 8.0);
    let caret_alpha = |ui: &FretTester| ui.tree.text_style(editor).unwrap().caret_color.unwrap().a;
    assert!(caret_alpha(&ui) > 0.0);
    for (dir, index) in [
        (NavDirection::Left, 1),
        (NavDirection::Left, 0),
        (NavDirection::Right, 1),
    ] {
        key_down(&mut ui, KeyCode::Arrow(dir));
        assert_eq!(ui.tree.state_attr(editor, "data-active"), Some("true"));
        assert_eq!(caret_alpha(&ui), 0.0);
        assert_eq!(
            ui.tree.semantic_node(editor).unwrap().active_descendant,
            Some(chips[index])
        );
        assert_eq!(
            ui.tree.state_attr(chips[index], "data-active"),
            Some("true")
        );
    }
    capture_fixture(&mut ui, "tag-input-chips.png");
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert!(caret_alpha(&ui) > 0.0);
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(caret_alpha(&ui), 0.0);
    for (key, count) in [(KeyCode::Delete, 1), (KeyCode::Backspace, 0)] {
        key_down(&mut ui, key);
        assert_eq!(ui.tree.focused(), Some(editor));
        assert_eq!(package_fixtures::parts(&ui, "chip").count(), count);
    }
}

#[test]
fn search_tracks_live_editability_and_submits_at_double_scale() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { SearchInput, AppTokens, high_contrast } from "@fret_ui/app"
action submitted()
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: high_contrast) {
        SearchInput(match_count: 3, match_label: "3 résultats") { on submit => emit submitted() }
    }
}
"#,
        [510, 128],
    )
    .font_scale(2.0)
    .mount();
    let editor = keyed(&ui, "search_input");
    let clear = keyed(&ui, "search_clear");
    assert_eq!(
        ui.tree.semantic_node(editor).unwrap().role,
        SemanticsRole::SearchBox
    );
    let status = package_fixtures::part(&ui, "count");
    assert_eq!(
        ui.tree.semantic_node(status).unwrap().label.as_deref(),
        Some("3 résultats")
    );
    assert!(!ui.tree.is_painted(clear));
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    ui.dispatch(InputEvent::TextCommit("Typography".into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.is_painted(clear));
    capture_fixture(&mut ui, "search-input-2x-hc.png");
    key_down(&mut ui, KeyCode::Enter);
    assert_action(&mut ui, "submitted", None);
    ui.click(&Finder::Key("search_clear"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "");
    assert!(!ui.tree.is_painted(clear));
    for props in [
        "query: \"Workspace\"",
        "query: \"Workspace\", read_only: true",
    ] {
        let source = format!(
            "@fret(1)\nimport {{ SearchInput }} from \"@fret_ui/app\"\nexport component Scene() {{ SearchInput({props}) }}"
        );
        let ui = SceneBuilder::new(&source, [300, 100]).mount();
        let editor = keyed(&ui, "search_input");
        assert!(
            ui.tree
                .semantic_flags(editor)
                .contains(SemanticsFlags::READ_ONLY)
        );
        assert!(package_fixtures::parts(&ui, "clear").all(|node| !ui.tree.is_painted(node)));
    }
}

#[test]
fn dropzone_validates_hover_and_drop_and_relays_activation() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { AppTokens, FileDropzone, light } from "@fret_ui/app"
action browse()
action dropped()
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 20dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        FileDropzone(accept: ".png,.jpg", max_files: 2, hint: "PNG or JPG · Up to 2 files") {
            on browse => emit browse()
            on drop => emit dropped()
        }
    }
}
"#,
        [390, 174],
    )
    .mount();
    let target = keyed(&ui, "file_dropzone");
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(target));
    for key in [KeyCode::Enter, KeyCode::Space] {
        key_down(&mut ui, key.clone());
        ui.dispatch(InputEvent::KeyUp {
            stroke: KeyStroke::logical(key, Modifiers::default()),
        });
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, "browse", None);
    }
    ui.click(&Finder::Key("file_dropzone"), true).unwrap();
    assert_action(&mut ui, "browse", None);
    let mut announcements = ui.tree.subscribe_a11y_announcements(ui.root());
    let point = [45.0, 45.0];
    let paths = vec!["one.PNG".into(), "two.jpg".into()];
    ui.dispatch(InputEvent::ExternalFileHover {
        point,
        paths: paths.clone(),
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree
            .pseudo_state(target)
            .contains(PseudoState::DRAG_OVER)
    );
    assert_eq!(ui.tree.state_attr(target, "data-drop-rejected"), None);
    capture_fixture(&mut ui, "file-dropzone-hover.png");
    ui.dispatch(InputEvent::ExternalFileLeave);
    assert!(
        !ui.tree
            .pseudo_state(target)
            .contains(PseudoState::DRAG_OVER)
    );
    ui.dispatch(InputEvent::ExternalFileDrop {
        point,
        paths: paths.clone(),
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        matches!(ui.take_output().actions(), [UiAction::ExternalFileDrop {paths: received,..}, UiAction::Trigger {action, payload: None,..}] if *received == paths && ui.store.action_interner().resolve(*action) == Some("dropped"))
    );
    for paths in [vec!["bad.pdf".into()], vec!["one.png".into(); 3]] {
        ui.dispatch(InputEvent::ExternalFileHover {
            point,
            paths: paths.clone(),
        });
        assert_eq!(
            ui.tree.state_attr(target, "data-drop-rejected"),
            Some("true")
        );
        ui.dispatch(InputEvent::ExternalFileDrop { point, paths });
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.take_output().actions().is_empty());
        assert_eq!(ui.tree.state_attr(target, "data-drop-rejected"), None);
    }
    let messages = announcements.pull(&ui.tree);
    assert_eq!(messages.len(), 6);
    assert!(
        messages
            .iter()
            .all(|m| m.priority() == fret_core::semantics::LiveRegion::Polite)
    );
}

#[test]
fn coarse_high_contrast_tags_keep_the_remove_target_inside_long_chips() {
    let mut ui = SceneBuilder::new(r#"@fret(1)
import { TagInput, Tag, high_contrast } from "@fret_ui/app"
export component Scene() {
    state tags: List<RowKey> = [1u64]
    col(w: 260dp, gap: 8dp) @theme(apply: high_contrast) {
        Tag &single(label: "Standalone")
        TagInput(value <=> tags, items: [{id: 1u64, label: "ExtraordinarilyLongChipWithNoLineBreaks"}])
    }
}
"#, [280, 360]).mount();
    ui.set_environment(
        fret_data::SurfaceEnvironment::new(ViewportMetrics::new([280.0, 360.0]), 96.0, 1.0)
            .with_font_scale(2.0)
            .with(|env| env.pointer_coarse = true),
    );
    ui.pump(Duration::ZERO).unwrap();
    let chip = package_fixtures::part(&ui, "chip");
    for node in [chip, ui.mounted().unwrap().named_node("single").unwrap()] {
        let style = ui.tree.style(node).unwrap();
        assert!(craft_harness::contrast_over(style.border_color, style.background) >= 3.0);
    }
    let close = package_fixtures::part(&ui, "chip_remove");
    let target = ui.tree.bounds(close).unwrap();
    let row = ui.tree.bounds(chip).unwrap();
    assert!(target.width >= 44.0 && target.height >= 44.0, "{target:?}");
    assert!(
        target.x + target.width <= row.x + row.width && row.x + row.width <= 260.0,
        "{row:?}, {target:?}"
    );
    let point = [
        target.x + target.width / 2.0,
        target.y + target.height / 2.0,
    ];
    let id = PointerId::Mouse;
    let button = fret_core::PointerButton::Primary;
    ui.dispatch(InputEvent::PointerDown { id, point, button });
    ui.dispatch(InputEvent::PointerUp { id, point, button });
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(package_fixtures::parts(&ui, "chip").count(), 0);
    assert_eq!(ui.tree.focused(), Some(package_fixtures::field_editor(&ui)));
}

#[test]
fn file_dropzone_rechecks_multiple_on_drop_without_a_hover() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { FileDropzone } from "@fret_ui/app"
export component Scene() { FileDropzone(multiple: false) }
"#,
        [360, 200],
    )
    .mount();
    let target = keyed(&ui, "file_dropzone");
    let bounds = ui.tree.bounds(target).unwrap();
    let point = [bounds.x + 4.0, bounds.y + 4.0];
    ui.dispatch(InputEvent::ExternalFileDrop {
        point,
        paths: vec!["one.png".into(), "two.png".into()],
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.take_output().actions().is_empty());
    ui.dispatch(InputEvent::ExternalFileDrop {
        point,
        paths: vec!["one.png".into()],
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        matches!(ui.take_output().actions(), [UiAction::ExternalFileDrop { target: node, .. }] if *node == target)
    );
}

#[test]
fn dropzone_checks_metadata_and_path_on_hover_and_drop() {
    use fret_core::input::FileMetadata::{NonFile, Regular, Unknown};
    let mut ui = SceneBuilder::new(r#"@fret(1)
import { AppTokens, FileDropzone, light } from "@fret_ui/app"
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 20dp, gap: 16dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        FileDropzone(hint: "PNG or JPG · Up to 2 files")
        FileDropzone(error: "This file exceeds the 2 MB limit.")
        FileDropzone(label: "Release to upload", hint: "PNG · Up to 2 MB", accept: ".png", max_file_size: 2000000)
    }
}"#, [408, 510]).mount();
    let error = required_text(&ui, "This file exceeds the 2 MB limit.");
    let error_y = ui.tree.visual_bounds(error).unwrap().y;
    let previous_edge = package_fixtures::parts(&ui, "target")
        .map(|node| ui.tree.visual_bounds(node).unwrap())
        .filter(|b| b.y < error_y)
        .map(|b| b.y + b.height)
        .max_by(f32::total_cmp)
        .unwrap();
    assert!(error_y - previous_edge >= 3.99);
    let target = package_fixtures::parts(&ui, "target")
        .find(|&node| ui.tree.state_attr(node, "data-max-file-size") == Some("2000000"))
        .unwrap();
    let b = ui.tree.visual_bounds(target).unwrap();
    let point = [b.x + 8.0, b.y + 8.0];
    for (path, meta, ok) in [
        ("", Unknown, false),
        ("photos.png/", Regular(0), false),
        ("photos.png", NonFile, false),
        (".png", Regular(1), false),
        ("..png", Regular(1), false),
        ("sample.png", Unknown, false),
        ("sample.png", Regular(2000001), false),
        ("sample.png", Regular(2000000), true),
    ] {
        let paths = vec![path.into()];
        let metadata = [meta];
        let options = fret_core::DispatchOptions::default().with_file_metadata(&metadata);
        let root = ui.root();
        let _ = ui.tree.dispatch(
            root,
            InputEvent::ExternalFileHover {
                paths: paths.clone(),
                point,
            },
            options,
        );
        assert_eq!(
            ui.tree.state_attr(target, "data-drop-rejected"),
            (!ok).then_some("true"),
            "{path}"
        );
        if ok {
            capture_fixture(&mut ui, "file-dropzone.png");
        }
        let response =
            ui.tree
                .dispatch(root, InputEvent::ExternalFileDrop { paths, point }, options);
        assert_eq!(response.target, ok.then_some(target));
        assert_eq!(
            ui.tree
                .drain_actions()
                .filter(|action| matches!(action, UiAction::ExternalFileDrop { .. }))
                .count(),
            usize::from(ok)
        );
    }
}

#[test]
fn coarse_search_clear_has_contrasting_feedback() {
    let mut ui = SceneBuilder::new(r#"@fret(1)
import { SearchInput, AppTokens, light, high_contrast } from "@fret_ui/app"
export component Scene() {
    state query: String = "Typography"
    col(w: 100vw, h: 100vh) {
        col(w: 100%, h: 104dp, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: light) { SearchInput() }
        col(w: 100%, h: 104dp, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: high_contrast) { SearchInput(query <=> query) }
    }
}"#, [420,208]).mount();
    ui.set_environment(
        fret_data::SurfaceEnvironment::new(ViewportMetrics::new([420.0, 208.0]), 96.0, 1.0)
            .with(|env| env.pointer_coarse = true),
    );
    ui.pump(Duration::ZERO).unwrap();
    let clear = package_fixtures::parts(&ui, "clear")
        .find(|&node| ui.tree.is_painted(node))
        .unwrap();
    let bounds = ui.tree.visual_bounds(clear).unwrap();
    assert!(bounds.width >= 44.0 && bounds.height >= 44.0, "{bounds:?}");
    let point = [bounds.x + 3.0, bounds.y + 3.0];
    assert!(ui.tree.set_focus_in(ui.root(), clear));
    for (phase, state) in [
        (
            fret_core::input::PointerPhase::Move([1.0, 1.0]),
            PseudoState::HOVERED,
        ),
        (
            fret_core::input::PointerPhase::Down(fret_core::PointerButton::Primary),
            PseudoState::ACTIVE,
        ),
    ] {
        ui.dispatch(phase.at(PointerId::Mouse, point));
        ui.pump(Duration::from_millis(120)).unwrap();
        assert!(ui.tree.pseudo_state(clear).contains(state));
        let style = ui.tree.style(clear).unwrap();
        assert!(craft_harness::contrast_over(style.border_color, style.background) >= 3.0);
        if state == PseudoState::HOVERED {
            capture_fixture(&mut ui, "search-input.png");
        }
    }
}

#[test]
fn input_group_observes_only_child_flags_and_preserves_focus_within() {
    let mut store = DataStore::new();
    let path = store.path("mode");
    assert!(store.set(path, UiValue::I64(0)));
    let mut ui = SceneBuilder::new(r#"@fret(1)
import { InputGroup, light } from "@fret_ui/app"
extern mode: Int
export component Scene() {
    col(w: 320dp) @theme(apply: light) {
        InputGroup(prefix_text: "Cost", suffix_text: "USD") {
            text_input(key: "child", w: 1fr, h: 24dp, aria_invalid: mode == 1, read_only: mode == 2, disabled: mode == 3)
        }
    }
}"#, [340, 100]).store(store).mount();
    let frame = keyed(&ui, "input_group");
    let editor = keyed(&ui, "child");
    let prefix = required_text(&ui, "Cost");
    let suffix = required_text(&ui, "USD");
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    ui.pump(Duration::ZERO).unwrap();
    let style = |ui: &FretTester| {
        let s = ui.tree.style(frame).unwrap();
        (
            s.border_color,
            s.background,
            s.opacity,
            [prefix, suffix].map(|node| ui.tree.style(node).unwrap().text_color),
        )
    };
    let initial = style(&ui);
    for mode in [1, 2, 3, 0] {
        assert!(ui.store.set(path, UiValue::I64(mode)));
        ui.pump(Duration::ZERO).unwrap();
        let current = style(&ui);
        if mode == 1 {
            assert_ne!(current.0, initial.0);
            assert!(
                ui.tree
                    .pseudo_state(frame)
                    .contains(PseudoState::FOCUS_WITHIN)
            );
        }
        if mode == 2 {
            assert_ne!(current.1, initial.1);
        }
        if mode == 3 {
            assert_ne!(current.1, initial.1);
            assert_eq!(current.2, 1.0);
        }
        if mode == 0 {
            assert_eq!(current.3, initial.3);
        } else {
            for index in 0..2 {
                assert_ne!(current.3[index], initial.3[index]);
            }
        }
    }
}

#[test]
fn tag_input_form_error_and_chip_focus() {
    let mut ui = SceneBuilder::new(r#"@fret(1)
import { Form, TagInput, AppTokens, light } from "@fret_ui/app"
export component Scene() {
    state tags: List<RowKey> = [1u64, 2u64]
    col(w: 100vw, h: 100vh, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Form {
            TagInput(value <=> tags, label: "Project tags", error: "Choose at least three tags.", items: [
                { id: 1u64, label: "Design" }, { id: 2u64, label: "Research" }, { id: 3u64, label: "Quality" },
            ])
        }
    }
}"#, [454,160]).mount();
    let editor = only(&ui, Finder::Role(SemanticsRole::ComboBox));
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert!(
        ui.tree
            .semantic_node(editor)
            .unwrap()
            .active_descendant
            .is_some()
    );
    capture_fixture(&mut ui, "tag-input.png");
}

#[test]
fn remote_tags_are_keyed_by_selection_even_when_the_page_is_empty() {
    let ui=SceneBuilder::new(r#"@fret(1)
import { TagInput, light } from "@fret_ui/app"
export component Scene() {
    state picked: List<RowKey> = [2u64,1u64,7u64]
    col(w:100vw, h:100vh,pad:12dp) @theme(apply:light) {
        TagInput(value <=> picked,items:[],selected_items:[{id:1u64,label:"Design"},{id:2u64,label:"Core",disabled:true,reason:"Policy"}])
    }
}"#,[480,150]).mount();
    let mut chips: Vec<_> = package_fixtures::parts(&ui, "chip").collect();
    chips.sort_by(|a, b| {
        ui.tree
            .bounds(*a)
            .unwrap()
            .x
            .total_cmp(&ui.tree.bounds(*b).unwrap().x)
    });
    assert_eq!(
        chips
            .iter()
            .map(|&id| ui.tree.text_content(id).unwrap().as_str().to_owned())
            .collect::<Vec<_>>(),
        ["Core", "Design", "7"]
    );
    assert_eq!(
        ui.tree.state_attr(chips[0], "data-disabled-reason"),
        Some("Policy")
    );
    let buttons: Vec<_> = package_fixtures::parts(&ui, "chip_remove").collect();
    assert_eq!(buttons.len(), 3);
    for (label, locked) in [
        ("Remove Core", true),
        ("Remove Design", false),
        ("Remove 7", false),
    ] {
        let button = *buttons
            .iter()
            .find(|&&n| ui.tree.semantic_node(n).unwrap().label.as_deref() == Some(label))
            .unwrap();
        assert_eq!(
            ui.tree
                .is_painted(ui.tree.find_by_key(button, "lock_icon").unwrap()),
            locked
        );
        assert_eq!(
            ui.tree
                .is_painted(ui.tree.find_by_key(button, "remove_icon").unwrap()),
            !locked
        );
    }
    assert_eq!(package_fixtures::parts(&ui, "option").count(), 0);
}

#[test]
fn remote_popup_status_slots_replace_only_the_current_state() {
    for component in ["TagInput", "Combobox"] {
        for (props, expected) in [
            ("loading: true", "Searching"),
            (r#"load_error: "Timeout""#, "Offline"),
            ("loading: false", "Nothing found"),
        ] {
            let source = format!(
                r#"@fret(1)
import {{ {component}, light }} from "@fret_ui/app"
export component Scene() {{
    col(w:100vw,h:100vh,pad:12dp) @theme(apply:light) {{
        {component}(items:[],open:true,{props}) {{
            fill loading {{ text("Searching", role:.status, selectable:false) }}
            fill load_error {{ text("Offline", role:.alert, selectable:false) }}
            fill retry {{ button(a11y_label:"Reconnect") {{ text("Reconnect",selectable:false) }} }}
            fill empty {{ text("Nothing found", role:.status, selectable:false) }}
        }}
    }}
}}"#
            );
            let ui = SceneBuilder::new(&source, [420, 360]).mount();
            for label in ["Searching", "Offline", "Reconnect", "Nothing found"] {
                let painted =
                    find_plain_text(&ui.tree, label).is_some_and(|node| ui.tree.is_painted(node));
                assert_eq!(
                    painted,
                    label == expected || label == "Reconnect" && expected == "Offline",
                    "{component} {props} {label}"
                );
            }
        }
    }
}

// Each strip is a separate, settled CPU frame so mutually exclusive pointer states stay real.
mod app_wave3 {
    use super::*;
    use fret_render::{Color, Rect};
    use fret_test::golden::RgbaImage;

    fn capture_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("FRET_CAPTURE_P46_W3_PNG_DIR").map(Into::into)
    }

    fn save_frames(name: &str, frames: &[RgbaImage]) {
        let Some(dir) = capture_dir() else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let width = frames[0].size()[0];
        let mut height = 0;
        let mut bytes = Vec::new();
        for frame in frames {
            assert_eq!(frame.size()[0], width);
            height += frame.size()[1];
            bytes.extend_from_slice(frame.bytes());
        }
        let image = RgbaImage::from_rgba8([width, height], bytes).unwrap();
        craft_harness::save_capture(&image, &dir.join(name));
    }

    fn capture(ui: &mut FretTester) -> RgbaImage {
        CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .into_image()
    }

    fn center(rect: Rect) -> [f32; 2] {
        [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
    }

    #[track_caller]
    fn inside(inner: Rect, outer: Rect) {
        assert!(
            inner.x >= outer.x - 0.01
                && inner.y >= outer.y - 0.01
                && inner.x + inner.width <= outer.x + outer.width + 0.01
                && inner.y + inner.height <= outer.y + outer.height + 0.01,
            "{inner:?} outside {outer:?}"
        );
    }

    #[test]
    fn segmented_control_wraps_eight_clickable_options_at_double_scale() {
        let source = r#"@fret(1)
import { SegmentedControl, AppTokens, light } from "@fret_ui/app"
export component Scene() {
    state selected: RowKey? = 8u64
    col(w: 180dp, h: 100vh, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: light) {
        SegmentedControl(selected <=> selected, items: [
            {id: 1u64, label: "One"}, {id: 2u64, label: "Two"},
            {id: 3u64, label: "Three"}, {id: 4u64, label: "Four"},
            {id: 5u64, label: "Five"}, {id: 6u64, label: "Six"},
            {id: 7u64, label: "Seven"}, {id: 8u64, label: "Eight"},
        ])
    }
}
"#;
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut ui = SceneBuilder::new(source, [180, 304])
                .direction(direction)
                .font_scale(2.0)
                .mount();
            let root = only(&ui, Finder::Role(SemanticsRole::RadioGroup));
            let panel = required_bounds(&ui, root);
            inside(panel, Rect::new(0.0, 0.0, 180.0, 304.0));
            let labels = [
                "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
            ];
            let items = labels.map(|label| {
                let text = required_text(&ui, label);
                let item = ui.tree.parent(text).unwrap();
                let bounds = required_bounds(&ui, item);
                inside(required_bounds(&ui, text), bounds);
                inside(bounds, panel);
                (item, bounds)
            });
            if direction == Direction::Rtl && capture_dir().is_some() {
                save_frames("segmented-8-180dp-2x-rtl.png", &[capture(&mut ui)]);
            }
            for (index, &(item, bounds)) in items.iter().enumerate() {
                for &(_, other) in &items[..index] {
                    assert!(
                        !rects_overlap(bounds, other, 0.0),
                        "{bounds:?} vs {other:?}"
                    );
                }
                ui.click(
                    &Finder::Label(labels[index]).and(Finder::Role(SemanticsRole::RadioButton)),
                    true,
                )
                .unwrap();
                ui.pump(Duration::ZERO).unwrap();
                assert!(ui.tree.pseudo_state(item).contains(PseudoState::CHECKED));
            }
            key_down(&mut ui, KeyCode::Home);
            for &(item, _) in &items {
                assert_eq!(ui.tree.focused(), Some(item));
                assert!(ui.tree.pseudo_state(item).contains(PseudoState::CHECKED));
                let next = if direction == Direction::Rtl {
                    NavDirection::Left
                } else {
                    NavDirection::Right
                };
                key_down(&mut ui, KeyCode::Arrow(next));
            }
        }
    }

    #[test]
    fn tooltip_and_hover_card_bound_long_titles_and_bodies_at_double_scale() {
        let mut frames = Vec::new();
        for direction in [Direction::Ltr, Direction::Rtl] {
            for arrow in [false, true] {
                let align = if arrow { ".center" } else { ".start" };
                for (popup, interactive) in [
                    (
                        r#"Tooltip(message: "Save changes before leaving.\nUnsaved material will be lost.\nWorkspaceRevisionIdentifier", interactive: true,"#,
                        true,
                    ),
                    (
                        r#"Tooltip(message: "Changes are saved automatically.\nWorkspaceRevisionIdentifier","#,
                        false,
                    ),
                    (
                        r#"HoverCard(title: "Team plan\nReview notes", description: "Invite your collaborators to review this project.\nWorkspaceRevisionIdentifier","#,
                        true,
                    ),
                ] {
                    let source = format!(
                        r#"@fret(1)
import {{ Tooltip, HoverCard, AppTokens, light }} from "@fret_ui/app"
export component Scene() {{
    col(w: 100vw, h: 100vh, pad: 8dp, align_y: {align}, bg: $AppTokens.surface.base) @theme(apply: light) {{
        {popup} delay: 0ms, show_arrow: {arrow})
    }}
}}
"#
                    );
                    let mut ui = SceneBuilder::new(&source, [220, 240])
                        .direction(direction)
                        .font_scale(2.0)
                        .mount();
                    ui.hover(&Finder::Key("tooltip_trigger"), true).unwrap();
                    ui.pump(Duration::from_millis(160)).unwrap();
                    let content = package_fixtures::part(&ui, "content");
                    assert!(ui.tree.layers().contains(content));
                    let panel = required_bounds(&ui, content);
                    inside(panel, Rect::new(0.0, 0.0, 220.0, 240.0));
                    assert!(panel.width <= 204.0 && panel.height <= 224.0, "{panel:?}");
                    if !interactive {
                        assert!(
                            ui.tree
                                .children(content)
                                .iter()
                                .all(|&id| { ui.tree.scroll_viewport_rect(id).is_none() })
                        );
                        let message = if arrow {
                            required_text(
                                &ui,
                                "Changes are saved automatically.\nWorkspaceRevisionIdentifier",
                            )
                        } else {
                            assert!(ui.tree.text_content(content).is_some());
                            content
                        };
                        let text = required_bounds(&ui, message);
                        assert!(text.width > 0.0 && text.height > 0.0, "{text:?}");
                        assert!(
                            text.x >= panel.x
                                && text.x + text.width <= panel.x + panel.width + 0.01
                        );
                        continue;
                    }
                    let scroll = ui
                        .tree
                        .children(content)
                        .iter()
                        .copied()
                        .find(|&id| ui.tree.scroll_viewport_rect(id).is_some())
                        .unwrap();
                    let viewport = required_bounds(&ui, scroll);
                    inside(viewport, panel);
                    let [x, y] = ui.tree.scroll_limit(scroll);
                    assert!(x <= 0.01 && y > 0.0, "scroll range {x}, {y}");
                    for &child in ui.tree.children(scroll) {
                        let text = ui.tree.visual_bounds(child).unwrap();
                        assert!(
                            text.x >= viewport.x - 0.01
                                && text.x + text.width <= viewport.x + viewport.width + 0.01,
                            "{text:?} vs {viewport:?}"
                        );
                    }
                    if !arrow && capture_dir().is_some() {
                        frames.push(capture(&mut ui));
                    }
                    let tail = *ui.tree.children(scroll).last().unwrap();
                    ui.dispatch(InputEvent::Wheel {
                        id: PointerId::Mouse,
                        point: center(viewport),
                        delta: [0.0, y + 10.0],
                        modifiers: Modifiers::default(),
                    });
                    ui.pump(Duration::ZERO).unwrap();
                    assert!(ui.tree.scroll_offset(scroll)[1] > 0.0);
                    let _ = ui.tree.set_scroll_offset(scroll, [0.0, y]);
                    ui.pump(Duration::ZERO).unwrap();
                    let last = required_bounds(&ui, tail);
                    assert!(
                        (last.y + last.height - viewport.y - viewport.height).abs() < 1.0,
                        "{last:?} vs {viewport:?}"
                    );
                }
            }
        }
        save_frames("tooltip-hovercard-220x240-2x.png", &frames);
    }

    const THEMES: [&str; 4] = ["light", "dark", "pine_light", "high_contrast"];

    fn themed(theme: &str, controls: &str, height: u32) -> FretTester {
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, {theme}, Input, TextArea, SearchInput, Checkbox, RadioGroup, Switch, Carousel, FileDropzone }} from "@fret_ui/app"
export component Scene() {{
    state page: Int = 1
    state value: String = "Project settings"
    col(key: "paper", w: 100vw, h: 100vh, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: {theme}) {{
        {controls}
        frame(key: "raised", size: 0dp, bg: $AppTokens.surface.raised)
        frame(key: "hover", size: 0dp, bg: $AppTokens.surface.hover)
    }}
}}
"#
        );
        SceneBuilder::new(&source, [400, height])
            .high_contrast(theme == "high_contrast")
            .mount()
    }

    // Color is linear sRGB. Blend before taking WCAG relative luminance, as in Core paint.
    #[track_caller]
    fn contrast(ink: Color, surface: Color, minimum: f32, context: &str) {
        assert_eq!(surface.a, 1.0);
        let ratio = craft_harness::contrast_over(ink, surface);
        assert!(
            ratio >= minimum,
            "{context}: {ink:?} on {surface:?} = {ratio:.5}:1"
        );
    }

    fn background(ui: &FretTester, key: &str) -> Color {
        ui.tree.style(keyed(ui, key)).unwrap().background
    }

    #[test]
    fn selected_button_edges_contrast_with_fill_and_surface() {
        use fret_core::{PointerButton, input::PointerPhase};
        let variants = [
            "Solid",
            "Secondary",
            "Outline",
            "Ghost",
            "Destructive",
            "DestructiveSolid",
        ];
        let buttons = variants
            .map(|variant| {
                format!(r#"Button(label: "{variant}", variant: .{variant}, selected: true)"#)
            })
            .join("\n");
        for theme in THEMES {
            let source = format!(
                r#"@fret(1)
import {{ AppTokens, {theme}, Button }} from "@fret_ui/app"
export component Scene() {{
    col(key: "paper", w: 100vw, h: 100vh, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        {buttons}
    }}
}}"#
            );
            let mut ui = SceneBuilder::new(&source, [360, 400])
                .high_contrast(theme == "high_contrast")
                .mount();
            let surface = background(&ui, "paper");
            for variant in variants {
                let node = only(
                    &ui,
                    Finder::Label(variant).and(Finder::Role(SemanticsRole::Button)),
                );
                let point = center(required_bounds(&ui, node));
                for (state, phase) in [
                    ("rest", None),
                    ("hover", Some(PointerPhase::Move([0.0; 2]))),
                    ("pressed", Some(PointerPhase::Down(PointerButton::Primary))),
                ] {
                    if let Some(phase) = phase {
                        ui.dispatch(phase.at(PointerId::Mouse, point));
                    }
                    ui.pump(Duration::from_millis(160)).unwrap();
                    let context = format!("{theme}/{variant}/{state}");
                    let flags = ui.tree.pseudo_state(node);
                    assert!(flags.contains(PseudoState::SELECTED), "{context}");
                    assert_eq!(
                        flags.contains(PseudoState::HOVERED),
                        state != "rest",
                        "{context}"
                    );
                    assert_eq!(
                        flags.contains(PseudoState::ACTIVE),
                        state == "pressed",
                        "{context}"
                    );
                    let style = ui.tree.style(node).unwrap();
                    let fill = craft_harness::composite_over(style.background, surface);
                    if theme == "high_contrast" {
                        contrast(style.border_color, fill, 3.0, &context);
                        contrast(style.border_color, surface, 3.0, &context);
                    } else if matches!(variant, "Outline" | "Destructive" | "DestructiveSolid") {
                        assert!(
                            style.border_color.a > 0.0,
                            "{context}: expected visible border on selected {variant}"
                        );
                    }
                    let button = required_bounds(&ui, node);
                    let (ink, _) = craft_harness::text_glyphs(&ui)
                        .find(|(_, glyph)| button.contains(glyph.x, glyph.y))
                        .expect("button caption glyph");
                    contrast(ink, fill, 4.5, &context);
                }
                ui.dispatch(
                    PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [1.0; 2]),
                );
            }
        }
    }

    #[test]
    fn effective_high_contrast_paints_solid_focus_rings_and_disabled_dashes() {
        use fret_render::BorderStyle;

        for (theme, host_high, alpha) in [
            ("light", false, 0.50),
            ("dark", false, 0.50),
            ("light", true, 1.0),
            ("high_contrast", false, 1.0),
            ("high_contrast", true, 1.0),
        ] {
            let source = format!(
                r#"@fret(1)
import {{ AppTokens, Button, Input, Slider, Switch, Tabs, SegmentedControl, {theme} }} from "@fret_ui/app"
export component Scene() {{
    state value: Number = 40.0
    col(key: "paper", w: 100%, h: 100%, pad: 8dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        Button(label: "Action", variant: .Ghost)
        Button(label: "Invalid action", variant: .DestructiveSolid, aria_invalid: true)
        Input(label: "Field", value: "Draft", error: "Enter a valid value")
        Slider(value <=> value, label: "Gain", aria_invalid: true)
        Switch(label: "Shared ring")
        Button(label: "Ghost", variant: .Ghost, disabled: true)
        Button(label: "Outline", variant: .Outline, disabled: true)
        Tabs(items: [{{id: 1u64, label: "First tab"}}, {{id: 2u64, label: "Unavailable tab", disabled: true}}])
        SegmentedControl(items: [{{id: 1u64, label: "Unavailable segment", disabled: true}}])
    }}
}}
"#
            );
            let mut ui = SceneBuilder::new(&source, [420, 620])
                .high_contrast(host_high)
                .mount();
            key_down(&mut ui, KeyCode::Tab);
            for (label, role) in [
                ("Action", SemanticsRole::Button),
                ("Invalid action", SemanticsRole::Button),
                ("Field", SemanticsRole::TextInput),
                ("Gain", SemanticsRole::Slider),
                ("Shared ring", SemanticsRole::Switch),
            ] {
                let node = only(&ui, Finder::Role(role).and(Finder::Label(label)));
                assert!(ui.tree.set_focus_in(ui.root(), node));
                ui.pump(Duration::ZERO).unwrap();
                let surface = if label == "Field" {
                    keyed(&ui, "input_frame")
                } else {
                    node
                };
                let ring = ui.tree.style(surface).unwrap().decoration.unwrap();
                assert!(ring.ring_width > 0.0, "{theme}/{host_high}/{label}");
                let expected =
                    if alpha < 1.0 && matches!(label, "Invalid action" | "Field" | "Gain") {
                        if theme == "light" { 0.2 } else { 0.4 }
                    } else {
                        alpha
                    };
                assert_eq!(ring.ring_color.a, expected, "{theme}/{host_high}/{label}");
                if alpha == 1.0 {
                    contrast(ring.ring_color, background(&ui, "paper"), 3.0, label);
                }
            }
            for (label, role) in [
                ("Ghost", SemanticsRole::Button),
                ("Outline", SemanticsRole::Button),
                ("Unavailable tab", SemanticsRole::Tab),
                ("Unavailable segment", SemanticsRole::RadioButton),
            ] {
                let node = only(&ui, Finder::Role(role).and(Finder::Label(label)));
                let style = ui.tree.style(node).unwrap();
                let border = style
                    .decoration
                    .map_or(BorderStyle::Solid, |paint| paint.border_style);
                if alpha == 1.0 {
                    assert_eq!(border, BorderStyle::Dashed, "{theme}/{host_high}/{label}");
                    assert_eq!(style.border_color.a, 1.0, "{theme}/{host_high}/{label}");
                } else {
                    assert_eq!(border, BorderStyle::Solid, "{label}");
                }
            }
        }
    }

    #[test]
    fn disabled_switch_and_field_keep_readable_composited_text() {
        for theme in ["light", "dark", "pine_light"] {
            let source = format!(
                r#"@fret(1)
import {{ AppTokens, Input, Switch, {theme} }} from "@fret_ui/app"
export component Scene() {{
    col(w: 100%, h: 100%, pad: 16dp, gap: 16dp, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        Switch(label: "Inactive", checked: true, disabled: true)
        Input(label: "Locked", value: "Read only", disabled: true)
    }}
}}
"#
            );
            let mut ui = SceneBuilder::new(&source, [360, 240])
                .font_scale(2.0)
                .mount();
            let switch = only(
                &ui,
                Finder::Role(SemanticsRole::Switch).and(Finder::Label("Inactive")),
            );
            let field = keyed(&ui, "input_frame");
            let image = capture(&mut ui);
            let editor = keyed(&ui, "input");
            let field_bounds = required_bounds(&ui, field);
            for (label, node, surface, ground) in [
                ("switch", required_text(&ui, "Inactive"), switch, [2, 2]),
                (
                    "field",
                    editor,
                    field,
                    [
                        (field_bounds.x + field_bounds.width - 12.0) as u32,
                        (field_bounds.y + field_bounds.height / 2.0) as u32,
                    ],
                ),
            ] {
                assert_eq!(ui.tree.style(surface).unwrap().opacity, 1.0);
                let rect = required_bounds(&ui, node);
                let background = pixel_luminance(image.pixel(ground[0], ground[1]).unwrap());
                let strongest = (rect.y.ceil() as u32..(rect.y + rect.height).floor() as u32)
                    .flat_map(|y| {
                        (rect.x.ceil() as u32..(rect.x + rect.width).floor() as u32)
                            .map(move |x| (x, y))
                    })
                    .map(|(x, y)| {
                        contrast_ratio(pixel_luminance(image.pixel(x, y).unwrap()), background)
                    })
                    .fold(1.0, f32::max);
                assert!(
                    strongest >= 4.5,
                    "{theme}/{label}: composited text {strongest:.2}:1"
                );
            }
        }
    }

    #[test]
    fn full_width_hover_card_aligns_to_the_trigger_in_both_directions() {
        let source = r#"@fret(1)
import { AppTokens, Button, HoverCard, dark } from "@fret_ui/app"
export component Scene() {
    col(w: 100vw, h: 100vh, gap: 20dp, pad: 24dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: dark) {
        row(gap: 12dp) {
            Button(label: "Selected", selected: true)
            Button(label: "Default")
            Button(label: "Secondary", variant: .Secondary, selected: true)
            Button(label: "Delete", variant: .DestructiveSolid, selected: true)
        }
        HoverCard(w: .fill, pad_start: 240dp, pad_end: 20dp, align: .End, delay: 0ms,
            trigger_label: "Project details", title: "Project details", description: "Last updated by the design team.")
    }
}
"#;
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut ui = SceneBuilder::new(source, [680, 264])
                .direction(direction)
                .mount();
            ui.hover(&Finder::Key("tooltip_trigger"), true).unwrap();
            ui.pump(Duration::from_millis(160)).unwrap();
            let host = required_bounds(&ui, keyed(&ui, "hover_card"));
            let trigger = required_bounds(&ui, keyed(&ui, "tooltip_trigger"));
            let panel = required_bounds(&ui, package_fixtures::part(&ui, "content"));
            let end = |rect: Rect| {
                if direction == Direction::Ltr {
                    rect.x + rect.width
                } else {
                    rect.x
                }
            };
            assert!(
                (end(host) - end(trigger)).abs() > 100.0,
                "{host:?} {trigger:?}"
            );
            assert!(
                (end(panel) - end(trigger)).abs() < 1.0,
                "{direction:?} {panel:?} {trigger:?}"
            );
            assert!(
                (panel.y - trigger.y - trigger.height - 8.0).abs() < 1.0,
                "{panel:?} {trigger:?}"
            );
            if let Some(dir) = std::env::var_os("FRET_CAPTURE_P46_FIX_B_PNG_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                let name = if direction == Direction::Ltr {
                    "dark-solid-button-and-hovercard.png"
                } else {
                    "dark-solid-button-and-hovercard-rtl.png"
                };
                craft_harness::save_capture(&capture(&mut ui), &dir.join(name));
            }
        }
    }

    const EDITORS: &str = r#"
        Input(label: "Workspace", value <=> value)
        TextArea(value <=> value, height: 56)
        SearchInput(query <=> value)
    "#;

    #[test]
    fn editor_selection_separates_the_surface_and_preserves_glyph_contrast() {
        for theme in THEMES {
            let mut ui = themed(theme, EDITORS, 244);
            for (editor, frame) in [
                ("input", "input_frame"),
                ("text_area", "text_area_frame"),
                ("search_input", "search_frame"),
            ] {
                let id = keyed(&ui, editor);
                assert!(ui.tree.set_focus_in(ui.root(), id));
                assert!(ui.tree.set_text_selection_utf16(id, [0, 7]));
                ui.pump(Duration::ZERO).unwrap();
                let fill = background(&ui, frame);
                let selection = ui.tree.text_style(id).unwrap().selection_color.unwrap();
                let selected = craft_harness::composite_over(selection, fill);
                let context = format!("{theme}/{editor}");
                contrast(selection, fill, 3.0, &context);
                // Selection is behind glyphs. The editor keeps its normal foreground.
                contrast(
                    ui.tree.style(id).unwrap().text_color,
                    selected,
                    4.5,
                    &context,
                );
                let bounds = required_bounds(&ui, id);
                let image = capture(&mut ui);
                let selected_pixels = (bounds.y as u32..(bounds.y + bounds.height) as u32)
                    .flat_map(|y| {
                        (bounds.x as u32..(bounds.x + bounds.width) as u32).map(move |x| (x, y))
                    })
                    .filter(|&(x, y)| {
                        let pixel = image.pixel(x, y).unwrap();
                        (pixel_luminance(pixel) - craft_harness::luminance(selected)).abs() < 0.001
                    })
                    .count();
                assert!(
                    selected_pixels > 100,
                    "{context}: selection missing from CPU paint"
                );
            }
        }
    }

    fn choice_row(
        ui: &FretTester,
        row: NodeId,
        indicator: NodeId,
        label: &str,
        checked: bool,
        context: &str,
    ) {
        let flags = ui.tree.pseudo_state(row);
        assert_eq!(flags.contains(PseudoState::CHECKED), checked, "{context}");
        let style = ui.tree.style(row).unwrap();
        let base = background(ui, "paper");
        let surface = craft_harness::composite_over(style.background, base);
        let mark = ui.tree.style(indicator).unwrap();
        let borderless = label == "Switch" && !context.contains("high_contrast");
        if borderless {
            assert_eq!(mark.border_width, 0.0, "{context}");
        } else {
            assert!(mark.border_width > 0.0, "{context}");
        }
        let edge_min = if checked || mark.border_color.a == 1.0 {
            3.0
        } else {
            1.06
        };
        if !borderless {
            contrast(mark.border_color, surface, edge_min, context);
        }
        contrast(
            ui.tree.node_foreground(required_text(ui, label)),
            surface,
            4.5,
            context,
        );
        if flags.contains(PseudoState::FOCUS_VISIBLE) {
            contrast(style.border_color, base, 3.0, context);
            contrast(style.border_color, surface, 3.0, context);
        }
        if checked {
            let ink = match label {
                "Checkbox" => ui.tree.node_foreground(keyed(ui, "checkbox_glyph")),
                "Radio" => background(ui, "radio_dot"),
                "Switch" => background(ui, "switch_thumb"),
                _ => unreachable!(),
            };
            contrast(ink, mark.background, 4.5, context);
        } else if !borderless {
            contrast(mark.border_color, mark.background, edge_min, context);
        }
    }

    fn choice_controls(checked: bool) -> String {
        let selected = if checked { "1u64" } else { "null" };
        format!(
            r#"
            Checkbox(checked: {checked}, label: "Checkbox")
            RadioGroup(label: "Selection", selected: {selected}, items: [{{id: 1u64, label: "Radio"}}])
            Switch(checked: {checked}, label: "Switch")
        "#
        )
    }

    const CHOICES: [(&str, &str, &str); 3] = [
        ("checkbox", "checkbox_mark", "Checkbox"),
        ("radio_option", "radio_indicator", "Radio"),
        ("switch", "switch_track", "Switch"),
    ];

    #[test]
    fn choice_indicators_and_text_contrast_in_combined_states() {
        use fret_core::{PointerButton, input::PointerPhase};
        for theme in THEMES {
            for checked in [false, true] {
                let mut ui = themed(theme, &choice_controls(checked), 180);
                for (key, indicator, label) in CHOICES {
                    let row = keyed(&ui, key);
                    let mark = keyed(&ui, indicator);
                    let point = center(required_bounds(&ui, row));
                    for (state, phase) in [
                        ("rest", None),
                        ("hover", Some(PointerPhase::Move([0.0; 2]))),
                        ("pressed", Some(PointerPhase::Down(PointerButton::Primary))),
                    ] {
                        if let Some(phase) = phase {
                            ui.dispatch(phase.at(PointerId::Mouse, point));
                        }
                        ui.pump(Duration::from_millis(120)).unwrap();
                        let flags = ui.tree.pseudo_state(row);
                        let context = format!("{theme}/{key}/{checked}/{state}");
                        assert_eq!(
                            flags.contains(PseudoState::HOVERED),
                            state != "rest",
                            "{context}"
                        );
                        assert_eq!(
                            flags.contains(PseudoState::ACTIVE),
                            state == "pressed",
                            "{context}"
                        );
                        choice_row(&ui, row, mark, label, checked, &context);
                    }
                    ui.dispatch(
                        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [1.0; 2]),
                    );
                }
                key_down(&mut ui, KeyCode::Tab);
                for (key, indicator, label) in CHOICES {
                    let row = keyed(&ui, key);
                    let mark = keyed(&ui, indicator);
                    assert!(
                        ui.tree
                            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, row)
                    );
                    ui.pump(Duration::from_millis(120)).unwrap();
                    assert!(
                        ui.tree
                            .pseudo_state(row)
                            .contains(PseudoState::FOCUS_VISIBLE)
                    );
                    choice_row(&ui, row, mark, label, checked, theme);
                }
            }
        }
    }

    const INDICATORS: &str = r#"
        Carousel(page <=> page, slides: [{id: 1u64, label: "Overview"}, {id: 2u64, label: "History"}])
        FileDropzone(label: "Drop files here")
    "#;

    fn drag_over(ui: &mut FretTester) {
        let target = keyed(ui, "file_dropzone");
        ui.dispatch(InputEvent::ExternalFileHover {
            point: center(required_bounds(ui, target)),
            paths: vec!["image.png".into()],
        });
        ui.pump(Duration::from_millis(120)).unwrap();
        assert!(
            ui.tree
                .pseudo_state(target)
                .contains(PseudoState::DRAG_OVER)
        );
    }

    #[test]
    fn current_page_and_file_hover_edges_contrast_on_both_sides() {
        for theme in THEMES {
            let mut ui = themed(theme, INDICATORS, 224);
            drag_over(&mut ui);
            let dot = only(&ui, Finder::Label("Page 1"));
            let marker = ui.tree.find_by_key(dot, "carousel_dot").unwrap();
            let bounds = required_bounds(&ui, marker);
            assert_eq!([bounds.width, bounds.height], [7.0; 2]);
            contrast(
                ui.tree.style(marker).unwrap().background,
                background(&ui, "paper"),
                3.0,
                theme,
            );
            {
                let (node, text) = (keyed(&ui, "file_dropzone"), "Drop files here");
                let style = ui.tree.style(node).unwrap();
                assert!(style.border_width > 0.0);
                let context = format!("{theme}/{text}");
                for surface in [
                    style.background,
                    background(&ui, "paper"),
                    background(&ui, "raised"),
                    background(&ui, "hover"),
                ] {
                    contrast(style.border_color, surface, 3.0, &context);
                }
                contrast(
                    ui.tree.node_foreground(required_text(&ui, text)),
                    style.background,
                    4.5,
                    &context,
                );
            }
        }
    }

    #[test]
    fn dark_selection_and_interaction_capture() {
        if capture_dir().is_none() {
            return;
        }
        let mut ui = themed("dark", r#"Input(label: "Workspace", value <=> value)"#, 88);
        let editor = keyed(&ui, "input");
        assert!(ui.tree.set_focus_in(ui.root(), editor));
        assert!(ui.tree.set_text_selection_utf16(editor, [0, 7]));
        ui.pump(Duration::ZERO).unwrap();
        let mut frames = vec![capture(&mut ui)];
        for pressed in [false, true] {
            let mut ui = themed("dark", &choice_controls(true), 180);
            for (row, _, _) in CHOICES {
                let rect = required_bounds(&ui, keyed(&ui, row));
                ui.hover(&Finder::Key(row), true).unwrap();
                if pressed {
                    ui.dispatch(InputEvent::PointerDown {
                        id: PointerId::Mouse,
                        point: center(rect),
                        button: fret_core::PointerButton::Primary,
                    });
                }
                ui.pump(Duration::from_millis(120)).unwrap();
                let frame = capture(&mut ui);
                let [w, _] = frame.size();
                let start = rect.y as u32 - 4;
                let end = (rect.y + rect.height).ceil() as u32 + 4;
                let rows = &frame.bytes()[(start * w * 4) as usize..(end * w * 4) as usize];
                frames.push(RgbaImage::from_rgba8([w, end - start], rows.to_vec()).unwrap());
                if pressed {
                    ui.dispatch(InputEvent::PointerUp {
                        id: PointerId::Mouse,
                        point: [1.0; 2],
                        button: fret_core::PointerButton::Primary,
                    });
                }
            }
        }
        let mut ui = themed("dark", INDICATORS, 224);
        drag_over(&mut ui);
        frames.push(capture(&mut ui));
        save_frames("dark-selection-and-borders.png", &frames);
    }
}

mod app_p51_geometry {
    use super::*;
    use fret_core::{PointerButton, input::PointerPhase};

    fn coarse_target(ui: &FretTester, node: NodeId) -> fret_render::Rect {
        let mut bounds = required_bounds(ui, node);
        if ui.tree.key(node) == Some("tab_close") {
            assert_eq!([bounds.width, bounds.height], [28.; 2]);
            bounds = fret_render::Rect::new(bounds.x - 8., bounds.y - 8., 44., 44.);
        }
        assert!(
            bounds.width >= 44.0 && bounds.height >= 44.0,
            "{node:?}: {bounds:?}"
        );
        for point in [
            [bounds.x + bounds.width / 2.0, bounds.y + 1.0],
            [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height - 1.0,
            ],
        ] {
            let hit = ui.tree.hit_test(ui.root(), point);
            assert!(
                std::iter::successors(hit, |&id| ui.tree.parent(id)).any(|id| id == node),
                "{node:?} at {point:?} hit {hit:?}"
            );
        }
        bounds
    }

    #[test]
    fn app_coarse_pointer_targets_are_44dp_with_no_sibling_overlap() {
        let source = r#"@fret(1)
import { Button, HoldButton, Switch, Checkbox, ChoiceItem, RadioGroup, SegmentedControl, Slider, RangeSlider, Tabs, compact } from "@fret_ui/app"
import "@fret_ui/studio" as studio
const choices: List<ChoiceItem> = [{ id: 1u64, label: "First" }, { id: 2u64, label: "Second" }]
export component Scene() {
    state level: Number = 40.0
    state limits: List<Number> = [20.0, 80.0]
    col(w: 100%, pad: 8dp, gap: 4dp) @theme(apply: compact) {
        row(gap: 4dp) {
            Button(label: "A", size: .Xs, test_id: "short")
            HoldButton(label: "B", size: .Xs, test_id: "hold")
            studio::IconButton(label: "Studio action", key: "studio_action")
        }
        Switch(label: "Toggle")
        Checkbox(label: "Enable")
        RadioGroup(label: "Radio", items: choices, orientation: .Horizontal)
        SegmentedControl(label: "Segments", items: choices)
        Tabs(items: [{id: 1u64, label: "Notes", closable: true}, {id: 2u64, label: "Assets", closable: true}])
        Slider(value <=> level, test_id: "single")
        RangeSlider(value <=> limits, test_id: "range")
    }
}
"#;
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut ui = SceneBuilder::new(source, [420, 520])
                .pointer_coarse()
                .direction(direction)
                .mount();
            let mut rects = [
                only(&ui, Finder::TestId("short")),
                only(&ui, Finder::TestId("hold")),
                keyed(&ui, "studio_action"),
                only(&ui, Finder::Role(SemanticsRole::Switch)),
                only(&ui, Finder::Role(SemanticsRole::CheckBox)),
            ]
            .map(|node| coarse_target(&ui, node))
            .to_vec();
            for node in Finder::Role(SemanticsRole::RadioButton).find(&ui.snapshot()) {
                rects.push(coarse_target(&ui, node));
            }
            for label in ["Close Notes", "Close Assets"] {
                let node = only(
                    &ui,
                    Finder::Role(SemanticsRole::Button).and(Finder::Label(label)),
                );
                rects.push(coarse_target(&ui, node));
            }
            for (id, value) in [("single", "level"), ("range", "limits")] {
                let root = only(&ui, Finder::TestId(id));
                let rail = ui.tree.find_by_key(root, "slider_track").unwrap();
                let track = ui.tree.parent(rail).unwrap();
                let target = ui.tree.parent(track).unwrap();
                let bounds = required_bounds(&ui, target);
                let track_bounds = required_bounds(&ui, rail);
                assert!(bounds.height >= 44.0);
                assert_eq!(track_bounds.height, 6.0);
                for key in ["slider_thumb", "slider_upper_thumb"] {
                    if let Some(thumb) = ui.tree.find_by_key(root, key) {
                        let thumb = required_bounds(&ui, thumb);
                        assert_eq!([thumb.width, thumb.height], [16.0; 2]);
                    }
                }
                let value_path = ui.mounted().unwrap().state_path(None, value).unwrap();
                let before = ui.store.get(value_path).cloned();
                for (offset, y) in [
                    (0.45, bounds.y + 1.0),
                    (0.55, bounds.y + bounds.height - 1.0),
                ] {
                    let point = [bounds.x + bounds.width * offset, y];
                    assert_eq!(
                        ui.tree.hit_test(ui.root(), point),
                        Some(track),
                        "{direction:?}/{id}/{point:?}"
                    );
                    for phase in [
                        PointerPhase::Down(PointerButton::Primary),
                        PointerPhase::Up(PointerButton::Primary),
                    ] {
                        ui.dispatch(phase.at(PointerId::Mouse, point));
                    }
                    ui.pump(Duration::ZERO).unwrap();
                }
                assert_ne!(
                    ui.store.get(value_path),
                    before.as_ref(),
                    "{direction:?}/{id}"
                );
                rects.push(bounds);
            }
            for (index, rect) in rects.iter().enumerate() {
                for other in &rects[index + 1..] {
                    assert!(
                        !rects_overlap(*rect, *other, 0.01),
                        "{direction:?}: {rect:?} vs {other:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn app_coarse_dialog_actions_are_independent_hit_targets() {
        for (control, cancel_key, confirm) in [
            (
                r#"Dialog(open <=> dialog_open, presentation: .Embedded, show_cancel: true, show_confirm: true)"#,
                "dialog_cancel",
                "Save changes",
            ),
            (
                r#"ConfirmDialog(open <=> dialog_open)"#,
                "confirm_dialog_cancel",
                "Confirm",
            ),
        ] {
            let source = format!(
                r#"@fret(1)
import {{ Dialog, ConfirmDialog, compact }} from "@fret_ui/app"
export component Scene() {{
    state dialog_open: Bool = true
    col(w: 100%, h: 100%) @theme(apply: compact) {{ {control} }}
}}
"#
            );
            let mut ui = SceneBuilder::new(&source, [400, 420])
                .pointer_coarse()
                .reduced_motion(true)
                .mount();
            ui.pump_until_settled().unwrap();
            let cancel = coarse_target(&ui, keyed(&ui, cancel_key));
            let confirm = coarse_target(
                &ui,
                only(
                    &ui,
                    Finder::Role(SemanticsRole::Button).and(Finder::Label(confirm)),
                ),
            );
            assert!(!rects_overlap(cancel, confirm, 0.0), "{control}");
        }
    }

    #[test]
    fn switch_sibling_tracks_align_trailing_in_ltr_and_rtl_and_inline_stays_compact() {
        let source = r#"@fret(1)
import { AppTokens, Button, Switch, light } from "@fret_ui/app"
export component Scene() {
    state a: Bool = false
    state b: Bool = true
    state c: Bool = false
    state inline_snap: Bool = true
    col(w: 260dp, h: 100vh, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: light) {
        Switch(block: true, checked <=> a, label: "Sync", test_id: "sw-short")
        Switch(
            w: 100%,
            checked <=> b,
            label: "Automatically synchronize workspace snapshots and shader caches in the background",
            test_id: "sw-long",
        )
        Switch(
            w: .fill,
            checked <=> c,
            label: "VeryLongUnbrokenSettingIdentifierWithoutAnySpacesAtAll",
            test_id: "sw-unbroken",
        )
        row(w: .fit, gap: 8dp, align_y: .center) {
            Switch(checked <=> inline_snap, label: "Snap", test_id: "sw-inline")
            Button(label: "Apply", test_id: "toolbar-apply")
        }
    }
}
"#;
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut ui = SceneBuilder::new(source, [280, 320])
                .direction(direction)
                .mount();
            let sw = |tid: &str| only(&ui, Finder::TestId(tid));
            let track_of = |node: NodeId| ui.tree.find_by_key(node, "switch_track").unwrap();
            let label_of = |node: NodeId| {
                ui.tree
                    .children(node)
                    .iter()
                    .copied()
                    .find(|&child| ui.tree.text_content(child).is_some())
                    .unwrap()
            };

            let short = sw("sw-short");
            let long = sw("sw-long");
            let unbroken = sw("sw-unbroken");
            let inline = sw("sw-inline");
            let apply = sw("toolbar-apply");

            let trailing = |rect: fret_render::Rect| {
                if direction == Direction::Ltr {
                    rect.x + rect.width
                } else {
                    rect.x
                }
            };

            let short_track = required_bounds(&ui, track_of(short));
            let short_label = required_bounds(&ui, label_of(short));
            for (name, node) in [("short", short), ("long", long), ("unbroken", unbroken)] {
                let row_rect = required_bounds(&ui, node);
                let track_rect = required_bounds(&ui, track_of(node));
                let label_rect = required_bounds(&ui, label_of(node));
                assert!(
                    (row_rect.width - 236.0).abs() < 0.01,
                    "{direction:?}/{name}: stretched switch width must be 236dp, got {row_rect:?}"
                );
                assert!(
                    (trailing(track_rect) - trailing(short_track)).abs() < 0.01,
                    "{direction:?}/{name}: trailing track edge mismatch {track_rect:?} vs {short_track:?}"
                );
                assert!(
                    !rects_overlap(label_rect, track_rect, 0.0),
                    "{direction:?}/{name}: label {label_rect:?} overlaps track {track_rect:?}"
                );
                if direction == Direction::Ltr {
                    assert!(track_rect.x >= label_rect.x + label_rect.width - 0.01);
                } else {
                    assert!(label_rect.x >= track_rect.x + track_rect.width - 0.01);
                }
            }

            // Long and unbroken labels must wrap onto multiple lines cleanly.
            let long_label = label_of(long);
            let unbroken_label = label_of(unbroken);
            let mut cache = std::mem::take(ui.text_cache());
            for (name, label) in [("long", long_label), ("unbroken", unbroken_label)] {
                let metrics = cache.full_text_metrics(&ui.tree, label).unwrap();
                assert!(
                    metrics.lines() > 1,
                    "{direction:?}/{name}: expected wrapped label (>1 line), got {metrics:?}"
                );
                assert!(required_bounds(&ui, label).height > short_label.height);
            }
            *ui.text_cache() = cache;

            // Inline toolbar switch stays compact, never collapses to 0dp, and does not overlap sibling Button.
            let inline_rect = required_bounds(&ui, inline);
            let apply_rect = required_bounds(&ui, apply);
            assert!(
                inline_rect.width > 50.0 && inline_rect.width < 150.0,
                "{direction:?}: inline toolbar switch must stay compact, got {inline_rect:?}"
            );
            assert!(
                !rects_overlap(inline_rect, apply_rect, 0.0),
                "{direction:?}: inline switch {inline_rect:?} overlaps toolbar button {apply_rect:?}"
            );
            fret_test::check_a11y_invariants(&ui.snapshot()).unwrap();
        }
    }

    #[test]
    fn slider_16dp_circular_thumb_and_non_overlapping_value_slot() {
        let source = r#"@fret(1)
import { AppTokens, RangeSlider, Slider, light } from "@fret_ui/app"
export component Scene() {
    state level: Number = 40.0
    state custom_level: Number = 60.0
    state bounds: List<Number> = [20.0, 80.0]
    col(w: 240dp, h: 100vh, pad: 12dp, gap: 16dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: light) {
        Slider(
            value <=> level,
            label: "Exposure compensation",
            value_text: f"{level:.0}%",
            test_id: "slider-formatted",
        )
        Slider(
            value <=> custom_level,
            label: "Gain",
            test_id: "slider-slot",
        ) {
            fill value {
                text(f"+{custom_level:.1} dB", key: "custom_slider_value", font_numeric: .tabular, selectable: false)
            }
        }
        RangeSlider(
            value <=> bounds,
            label: "Range",
            value_text: "20-80",
            test_id: "slider-range",
        )
    }
}
"#;
        for direction in [Direction::Ltr, Direction::Rtl] {
            for scale in [1.0_f32, 2.0_f32] {
                let mut ui = SceneBuilder::new(source, [260, 420])
                    .direction(direction)
                    .font_scale(scale)
                    .mount();

                let formatted_root = only(&ui, Finder::TestId("slider-formatted"));
                let thumb = ui.tree.find_by_key(formatted_root, "slider_thumb").unwrap();
                let track = ui.tree.find_by_key(formatted_root, "slider_track").unwrap();
                let readout = ui.tree.find_by_key(formatted_root, "slider_value").unwrap();
                let label = required_text(&ui, "Exposure compensation");

                let thumb_rect = required_bounds(&ui, thumb);
                let track_rect = required_bounds(&ui, track);
                let readout_rect = required_bounds(&ui, readout);
                let label_rect = required_bounds(&ui, label);

                // 16dp circular pill thumb with 8dp corner radius centered on 4dp track.
                assert!(
                    (thumb_rect.width - 16.0).abs() < 0.01
                        && (thumb_rect.height - 16.0).abs() < 0.01,
                    "{direction:?}@{scale}x: thumb must be 16x16dp, got {thumb_rect:?}"
                );
                let corners = ui.tree.style(thumb).unwrap().corners;
                assert!(
                    (corners.top_left - 8.0).abs() < 0.01
                        && (corners.top_right - 8.0).abs() < 0.01
                        && (corners.bottom_left - 8.0).abs() < 0.01
                        && (corners.bottom_right - 8.0).abs() < 0.01,
                    "{direction:?}@{scale}x: thumb must be circular (8dp radius), got {corners:?}"
                );
                let thumb_mid_y = thumb_rect.y + thumb_rect.height * 0.5;
                let track_mid_y = track_rect.y + track_rect.height * 0.5;
                assert!(
                    (thumb_mid_y - track_mid_y).abs() < 0.5,
                    "{direction:?}@{scale}x: thumb {thumb_rect:?} must center on track {track_rect:?}"
                );

                // Non-overlapping value display (both value_text and custom fill value) at 1x and 2x.
                assert!(!rects_overlap(readout_rect, label_rect, 0.0));
                assert!(!rects_overlap(readout_rect, track_rect, 0.0));
                assert!(!rects_overlap(readout_rect, thumb_rect, 0.0));

                let custom_root = only(&ui, Finder::TestId("slider-slot"));
                let custom_val = required_bounds(&ui, keyed(&ui, "custom_slider_value"));
                let custom_thumb = required_bounds(
                    &ui,
                    ui.tree.find_by_key(custom_root, "slider_thumb").unwrap(),
                );
                let custom_track = required_bounds(
                    &ui,
                    ui.tree.find_by_key(custom_root, "slider_track").unwrap(),
                );
                assert!(!rects_overlap(custom_val, custom_thumb, 0.0));
                assert!(!rects_overlap(custom_val, custom_track, 0.0));

                // RangeSlider thumbs must also both be 18dp circular.
                let range_root = only(&ui, Finder::TestId("slider-range"));
                for key in ["slider_thumb", "slider_upper_thumb"] {
                    let r = required_bounds(&ui, ui.tree.find_by_key(range_root, key).unwrap());
                    assert!(
                        (r.width - 16.0).abs() < 0.01 && (r.height - 16.0).abs() < 0.01,
                        "{direction:?}@{scale}x: range {key} must be 16x16dp, got {r:?}"
                    );
                }

                // Keyboard & pointer interaction accuracy across LTR and RTL at 1x.
                if (scale - 1.0).abs() < 0.01 {
                    let before_x = thumb_rect.x;
                    assert!(ui.tree.set_focus_in(ui.root(), thumb));
                    key_down(
                        &mut ui,
                        KeyCode::Arrow(if direction == Direction::Ltr {
                            NavDirection::Right
                        } else {
                            NavDirection::Left
                        }),
                    );
                    let after_key = required_bounds(&ui, thumb);
                    if direction == Direction::Ltr {
                        assert!(after_key.x > before_x);
                    } else {
                        assert!(after_key.x < before_x);
                    }
                    assert_eq!(
                        ui.tree.text_content(readout).map(|t| t.as_str()),
                        Some("41%")
                    );

                    // Pointer drag toward the high end (right in LTR, left in RTL).
                    let start = [
                        after_key.x + after_key.width * 0.5,
                        after_key.y + after_key.height * 0.5,
                    ];
                    let target_x = if direction == Direction::Ltr {
                        track_rect.x + track_rect.width * 0.8
                    } else {
                        track_rect.x + track_rect.width * 0.2
                    };
                    let end = [target_x, start[1]];
                    ui.dispatch(
                        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
                    );
                    ui.dispatch(
                        PointerPhase::Move([end[0] - start[0], 0.0]).at(PointerId::Mouse, end),
                    );
                    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
                    ui.pump(Duration::ZERO).unwrap();
                    let val = ui.tree.semantic_node(thumb).unwrap().numeric.unwrap().value();
                    assert!(
                        val >= 70.0,
                        "{direction:?}: drag toward high end should reach >=70, got {val}"
                    );
                }
            }
        }
    }

    #[test]
    fn progress_bar_8dp_track_is_isolated_from_meter_and_spark_bar() {
        let source = r#"@fret(1)
import { AppTokens, CapacityMeter, Meter, Progress, ProgressBar, SparkBar, light } from "@fret_ui/app"
export component Scene() {
    col(w: 280dp, h: 100vh, pad: 12dp, gap: 12dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: light) {
        ProgressBar(label: "Build", value: 64.0, test_id: "pb")
        Progress(label: "Alias", value: 42.0, test_id: "pb-alias")
        Meter(label: "Cache", value: 72.0, test_id: "meter")
        SparkBar(label: "Rate", value: 55.0, test_id: "spark")
        CapacityMeter(label: "Disk", value: 60.0, test_id: "capacity")
    }
}
"#;
        let ui = SceneBuilder::new(source, [300, 320]).mount();
        let track_of = |tid: &str| {
            let root = only(&ui, Finder::TestId(tid));
            let mount = ui.mounted().unwrap();
            let mut stack = vec![root];
            while let Some(node) = stack.pop() {
                if mount.part(node) == Some("track") {
                    return node;
                }
                stack.extend(ui.tree.children(node).iter().copied());
            }
            panic!("missing track part under {tid}");
        };

        for (tid, expected_h) in [
            ("pb", 8.0_f32),
            ("pb-alias", 8.0_f32),
            ("meter", 6.0_f32),
            ("spark", 6.0_f32),
            ("capacity", 12.0_f32),
        ] {
            let track = track_of(tid);
            let rect = required_bounds(&ui, track);
            assert!(
                (rect.height - expected_h).abs() < 0.01,
                "{tid}: expected track height {expected_h}dp, got {rect:?}"
            );
        }

        let pb_corners = ui.tree.style(track_of("pb")).unwrap().corners;
        assert!(
            pb_corners.top_left >= 4.0 && pb_corners.bottom_right >= 4.0,
            "ProgressBar track must have crisp rounded pill caps, got {pb_corners:?}"
        );
    }
}

#[path = "app_perfection.rs"]
mod app_perfection;

#[test]
fn selected_segmented_tab_preserves_disabled_close_contrast() {
    let source = r#"@fret(1)
import { AppTokens, TabsRoot, TabsScrollArea, TabsList, TabsTrigger, TabsClose, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(size: 100%, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: high_contrast) {
        TabsRoot::<String>(default_selected: "billing", variant: .Segmented) {
            TabsScrollArea {
                TabsList {
                    TabsTrigger(value: "billing", label: "Billing", closable: true) {
                        fill close { TabsClose(value: "billing", label: "Billing", disabled: true) }
                    }
                }
            }
        }
    }
}"#;
    let ui = SceneBuilder::new(source, [300, 100]).mount();
    let close = keyed(&ui, "tab_close");
    let icon = keyed(&ui, "close_icon");
    assert!(
        ui.tree
            .pseudo_state(keyed(&ui, "tab"))
            .contains(PseudoState::SELECTED)
    );
    assert!(ui.tree.pseudo_state(close).contains(PseudoState::DISABLED));
    assert_eq!(ui.tree.state_attr(close, "data-active"), Some("true"));
    let image = CpuGoldenRenderer::default()
        .capture(&ui)
        .unwrap()
        .into_image();
    save_fixture_capture(&image, "disabled-close.png");
    let rect = required_bounds(&ui, icon);
    let paper = pixel_luminance(image.pixel(rect.x as u32, rect.y as u32).unwrap());
    let contrast = (rect.y.ceil() as u32..(rect.y + rect.height).floor() as u32)
        .flat_map(|y| {
            (rect.x.ceil() as u32..(rect.x + rect.width).floor() as u32).map(move |x| (x, y))
        })
        .map(|(x, y)| contrast_ratio(pixel_luminance(image.pixel(x, y).unwrap()), paper))
        .fold(1.0, f32::max);
    assert!(
        contrast >= 4.5,
        "disabled close contrast {contrast:.2}:1, button {:?}, icon {:?}",
        ui.tree.node_foreground(close),
        ui.tree.node_foreground(icon)
    );
    assert_eq!(
        ui.tree.node_foreground(close),
        ui.tree.node_foreground(icon)
    );
}
