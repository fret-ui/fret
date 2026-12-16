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
    assert!(disabled_style.opacity < enabled_style.opacity);
    assert_eq!(enabled_style.cursor, Some(CursorIcon::Default));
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
    assert_eq!(ui.base.part_owner(caret).unwrap().part.0, "caret");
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
        &CpuGoldenRenderer::default().capture(ui).unwrap().image,
    );
    assert!(
        (center(target) - center(slot)).abs() <= 1.0,
        "slot {:?}, target {:?}",
        ui.tree.bounds(slot),
        ui.tree.bounds(target)
    );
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
            let ty = if private { "Secret<String>" } else { "String" };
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
                    let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
                    assert_eq!(package_fixtures::parts(&ui, "caret").count(), 0);
                    assert_eq!(ui.tree.visual_bounds(editor), Some(initial_bounds));
                    let b = initial_bounds;
                    let mid_x = b.x + b.width * 0.5;
                    let mid_y = b.y + b.height * 0.5;
                    for (x, y) in [
                        (mid_x, b.y - 2.0),
                        (mid_x, b.y + b.height + 1.0),
                        (b.x - 2.0, mid_y),
                        (b.x + b.width + 1.0, mid_y),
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
                let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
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
        matches!(ui.take_output().actions.as_slice(), [UiAction::ExternalFileDrop {paths: received,..}, UiAction::Trigger {action, payload: None,..}] if *received == paths && ui.store.action_interner().resolve(*action) == Some("dropped"))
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
        assert!(ui.take_output().actions.is_empty());
        assert_eq!(ui.tree.state_attr(target, "data-drop-rejected"), None);
    }
    let messages = announcements.pull(&ui.tree);
    assert_eq!(messages.len(), 6);
    assert!(
        messages
            .iter()
            .all(|m| m.priority == fret_core::semantics::LiveRegion::Polite)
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
    assert!(ui.take_output().actions.is_empty());
    ui.dispatch(InputEvent::ExternalFileDrop {
        point,
        paths: vec!["one.png".into()],
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        matches!(ui.take_output().actions.as_slice(), [UiAction::ExternalFileDrop { target: node, .. }] if *node == target)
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
            assert!(current.2 < initial.2);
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
