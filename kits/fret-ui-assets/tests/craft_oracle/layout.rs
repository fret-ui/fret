#[track_caller]
fn assert_reaches_scroll_end(ui: &mut FretTester, viewport: NodeId, tail: NodeId, axis: usize) {
    let content = std::iter::successors(Some(tail), |node| ui.tree.parent(*node))
        .find(|&node| ui.tree.parent(node) == Some(viewport))
        .expect("last item is inside the scroll viewport");
    let style = ui.tree.style(content).unwrap();
    assert_eq!([style.w, style.h][axis], Some(AxisSizing::Fit));
    let range = ui.tree.scroll_limit(viewport);
    assert!(range[axis] > 16.0, "scroll range: {range:?}");
    let bounds = ui.tree.visual_bounds(viewport).unwrap();
    let mut delta = [0.0; 2];
    delta[axis] = 30.0;
    ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ],
        delta,
        modifiers: Modifiers::default(),
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.scroll_offset(viewport)[axis] > 0.0);
    let _ = ui.tree.set_scroll_offset(viewport, range);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.scroll_offset(viewport)[axis], range[axis]);
    let tail = ui.tree.visual_bounds(tail).unwrap();
    let [start, end, tail_start, tail_end] = if axis == 0 {
        [
            bounds.x,
            bounds.x + bounds.width,
            tail.x,
            tail.x + tail.width,
        ]
    } else {
        [
            bounds.y,
            bounds.y + bounds.height,
            tail.y,
            tail.y + tail.height,
        ]
    };
    assert!(
        tail_start >= start - 0.5 && tail_end <= end + 0.5,
        "{tail:?} in {bounds:?}"
    );
}

#[test]
fn official_scroll_views_keep_the_last_row_reachable() {
    let source = r#"@fret(1)
import { DataGrid, GridTileSkin, ScrollArea, Tabs } from "@fret_ui/app"
import { AssetGrid, LogConsole } from "@fret_ui/studio"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp) {
        row(w: 100%, gap: 12dp) {
            LogConsole(w: 320dp, view_height: 64dp, filters: false, can_clear: false, rows: [
                { id: 1u64, message: "First log" }, { id: 2u64, message: "Second log" },
                { id: 3u64, message: "Third log" }, { id: 4u64, message: "Fourth log" },
                { id: 5u64, message: "Final log" },
            ])
            ScrollArea(w: 250dp, h: 64dp, label: "Queue") {
                for index in [1, 2, 3, 4] key index {
                    row(w: 100%, h: 36dp) { text(f"Queue {index}") }
                }
            }
        }
        row(w: 100%, gap: 12dp) {
            Tabs(w: 360dp, orientation: .Vertical, items: [
                { id: 1u64, label: "Tab 1" }, { id: 2u64, label: "Tab 2" },
                { id: 3u64, label: "Tab 3" }, { id: 4u64, label: "Tab 4" },
                { id: 5u64, label: "Tab 5" }, { id: 6u64, label: "Tab 6" },
                { id: 7u64, label: "Tab 7" }, { id: 8u64, label: "Tab 8" },
                { id: 9u64, label: "Tab 9" }, { id: 10u64, label: "Tab 10" },
                { id: 11u64, label: "Tab 11" }, { id: 12u64, label: "Tab 12" },
                { id: 13u64, label: "Tab 13" }, { id: 14u64, label: "Final tab" },
            ])
            AssetGrid(label: "Asset browser", w: 240dp, view_height: 96dp, assets: [
                { id: 1u64, label: "Asset A" }, { id: 2u64, label: "Asset B" },
                { id: 3u64, label: "Asset C" }, { id: 4u64, label: "Asset D" },
                { id: 5u64, label: "Asset E" }, { id: 6u64, label: "Final asset" },
            ])
        }
        DataGrid(w: 250dp, viewport_height: 92dp, show_header: false) {
            fill tile {
                for index in [1, 2, 3, 4, 5, 6, 7, 8] key index {
                    row(w: 92dp, h: 54dp, skin: GridTileSkin, item_key: index)
                        as part tile {
                        text(f"Tile {index}")
                    }
                }
            }
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [720, 650]).mount();
    for tail in ["Final log", "Queue 4", "Final tab", "Final asset", "Tile 8"] {
        let last = find_plain_text(&ui.tree, tail).unwrap_or_else(|| panic!("missing {tail}"));
        let viewport = std::iter::successors(ui.tree.parent(last), |node| ui.tree.parent(*node))
            .find(|&node| ui.tree.scroll_viewport_rect(node).is_some())
            .unwrap_or_else(|| panic!("no scroll viewport for {tail}"));
        assert_reaches_scroll_end(&mut ui, viewport, last, 1);
    }
}

#[test]
fn scroll_area_keeps_horizontal_and_two_axis_overflow() {
    for orientation in ["Horizontal", "Both"] {
        let source = format!(
            r#"@fret(1)
import {{ ScrollArea }} from "@fret_ui/app"
export component Scene() {{
    ScrollArea(w: 144dp, h: 80dp, orientation: .{orientation}) {{
        row(w: 160dp, h: 48dp) {{ text("First") }}
        row(w: 280dp, h: 72dp) {{ text("Last", w: 100%, text_align: .end) }}
    }}
}}
"#
        );
        let mut ui = SceneBuilder::new(&source, [400, 200]).mount();
        let viewport = only(&ui, Finder::Key("scroll_area_viewport"));
        let content = ui.tree.children(viewport)[0];
        let range = ui.tree.scroll_limit(viewport);
        assert_eq!(ui.tree.style(content).unwrap().w, Some(AxisSizing::Fit));
        assert!(range[0] > 100.0, "{orientation}: {range:?}");
        if orientation == "Both" {
            let last = find_plain_text(&ui.tree, "Last").unwrap();
            assert_reaches_scroll_end(&mut ui, viewport, last, 1);
        }
    }
}

#[test]
fn color_picker_retains_its_scrollable_controls_in_a_short_surface() {
    let source = r##"@fret(1)
import { ColorPickerPopover } from "@fret_ui/studio"
export component Scene() {
    state hex: String = "#4488ff"
    col(w: 100%, h: 100%, pad: 12dp) {
        ColorPickerPopover(open: true, hex <=> hex, hdr: true, w: 220dp) {
            fill tools {
                col(h: 420dp) { text("Picker tools") }
            }
        }
    }
}
"##;
    let mut ui = SceneBuilder::new(source, [440, 450]).mount();
    let viewport = only(&ui, Finder::Key("color-picker-panel"));
    let last = only(
        &ui,
        Finder::Label("Save swatch").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_reaches_scroll_end(&mut ui, viewport, last, 1);
}

#[test]
fn scaled_password_pin_table_and_inventory_leave_room_for_glyphs() {
    let source = r#"@fret(1)
import { AppTokens, DataTable, PasswordInput, PinInput, light } from "@fret_ui/app"
import { InventoryGrid } from "@fret_ui/game"
export component Scene() {
    state password: String = "abc"
    state other_password: String = "a-longer-password-fixture"
    state digits: String = "812"
    col(w: 286dp, h: 100%, pad: 12dp, gap: 8dp, text_style: $AppTokens.font.body)
        @theme(apply: light) {
        PasswordInput(label: "Password", value <=> password)
        PasswordInput(label: "New password", value <=> other_password)
        PinInput(value <=> digits, length: 3)
        DataTable(
            columns: [{ id: 1u64, label: "Files" }],
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Sky.png" }] }],
        )
        InventoryGrid(slots: [{ id: 1u64, label: "Medkit", quantity: 3 }])
    }
}
"#;
    let viewport = [286, 830];
    let normal = SceneBuilder::new(source, viewport).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    let editors = |ui: &FretTester| {
        let editors = Finder::Role(SemanticsRole::TextInput)
            .find(&ui.snapshot())
            .into_iter()
            .filter(|&node| {
                ui.tree
                    .semantic_flags(node)
                    .contains(SemanticsFlags::SECRET)
            })
            .collect::<Vec<_>>();
        let [first, second]: [_; 2] = editors.try_into().expect("two password editors");
        let sizes = [first, second].map(|node| {
            let bounds = ui.tree.bounds(node).unwrap();
            let semantic = ui.tree.semantic_node(node).unwrap();
            assert_eq!(semantic.value, None);
            [bounds.width, bounds.height]
        });
        assert_eq!(
            sizes[0], sizes[1],
            "password geometry depends on public metrics"
        );
        sizes[0]
    };
    let [width, height] = editors(&scaled);
    assert!(width > 0.0 && width < viewport[0] as f32);
    // Nova regular density reserves 32dp minus two 4dp insets. At 2x, 1.25rem wins.
    assert_eq!(editors(&normal)[1], 24.0);
    assert_eq!(height, 40.0);
    let draw = scaled.draw_list();
    let mut masked_glyphs = 0;
    for command in draw.commands() {
        if let DrawCmd::GlyphRun {
            source: GlyphRunSource::PrivateText { start, count },
            ..
        } = command
        {
            masked_glyphs += *count;
            assert!(
                draw.glyphs()[*start as usize..(*start + *count) as usize]
                    .iter()
                    .all(|glyph| f32::from(glyph.key.size_px_q4) / 16.0 <= height)
            );
        }
    }
    assert!(
        masked_glyphs > 0,
        "the password fixture must draw masked ink"
    );

    let normal_digit = find_plain_text(&normal.tree, "8").unwrap();
    let scaled_digit = find_plain_text(&scaled.tree, "8").unwrap();
    let normal_digit = normal.tree.bounds(normal_digit).unwrap();
    let scaled_digit = scaled.tree.bounds(scaled_digit).unwrap();
    assert!(scaled_digit.width > normal_digit.width && scaled_digit.height > normal_digit.height);
    let stack = package_fixtures::parts(&scaled, "input")
        .find(|&input| {
            scaled
                .tree
                .semantic_node(input)
                .and_then(|node| node.label)
                .as_deref()
                == Some("Verification code")
        })
        .and_then(|input| scaled.tree.parent(input))
        .expect("PIN editor stack");
    assert!(scaled.tree.bounds(stack).unwrap().height >= scaled_digit.height);

    let mut text = std::mem::take(scaled.text_cache());
    for caption in ["8", "1", "2", "Files", "Sky.png", "Medkit", "×3"] {
        let node =
            find_plain_text(&scaled.tree, caption).unwrap_or_else(|| panic!("missing {caption}"));
        let content = scaled.tree.content_bounds(node).unwrap();
        let metrics = text.full_text_metrics(&scaled.tree, node).unwrap();
        let parent = scaled.tree.parent(node).unwrap();
        let available = scaled.tree.content_bounds(parent).unwrap();
        assert!(
            metrics.size()[0] <= content.width.min(available.width) + 0.5
                && metrics.size()[1] <= content.height.min(available.height) + 0.5,
            "{caption}: text {metrics:?} inside {content:?} and {available:?}"
        );
    }
    for caption in ["Files", "Sky.png", "Medkit"] {
        let extent = |ui: &FretTester| {
            let node = find_plain_text(&ui.tree, caption).unwrap();
            let parent = ui.tree.parent(node).unwrap();
            ui.tree.bounds(parent).unwrap()
        };
        if caption == "Medkit" {
            assert!(extent(&scaled).width > extent(&normal).width * 1.5);
        } else {
            assert!(extent(&scaled).height > extent(&normal).height);
        }
    }
}

#[test]
fn six_digit_pin_and_separator_fit_the_narrow_high_contrast_rtl_column() {
    let source = r#"@fret(1)
import { PinInput, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(w: 286dp, pad: 8dp) @theme(apply: high_contrast) {
        PinInput(value: "123456", separator_at: 3)
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [286, 180])
        .direction(Direction::Rtl)
        .font_scale(2.0)
        .mount();
    let labels = ["1", "2", "3", "–", "4", "5", "6"];
    let mut right = 0.0;
    let mut text = std::mem::take(ui.text_cache());
    for label in labels {
        let node = find_plain_text(&ui.tree, label).unwrap();
        let bounds = ui.tree.bounds(node).unwrap();
        let content = ui.tree.content_bounds(node).unwrap();
        let metrics = text.full_text_metrics(&ui.tree, node).unwrap();
        assert!(
            bounds.x >= right - 0.5 && bounds.x + bounds.width <= 286.0,
            "{label} {bounds:?} {right}"
        );
        assert!(metrics.size()[0] <= content.width + 0.5 && metrics.size()[1] <= content.height + 0.5);
        right = bounds.x + bounds.width;
    }
}
#[track_caller]
fn assert_caption_centered(ui: &mut FretTester, caption: &str, horizontal: bool) {
    let node = required_text(ui, caption);
    let (tree, text) = ui.tree_and_text_cache();
    let parent = tree.parent(node).unwrap();
    let actual = tree.content_bounds(node).unwrap();
    let available = tree.content_bounds(parent).unwrap();
    let metrics = text.full_text_metrics(tree, node).unwrap();
    assert!(
        metrics.size()[0] <= actual.width.min(available.width) + 0.75
            && metrics.size()[1] <= actual.height.min(available.height) + 0.75,
        "{caption}: {metrics:?} in {actual:?} within {available:?}"
    );
    let x_offset = actual.x + actual.width / 2.0 - available.x - available.width / 2.0;
    let y_offset = actual.y + actual.height / 2.0 - available.y - available.height / 2.0;
    assert!(
        y_offset.abs() <= 1.0,
        "{caption}: vertical center off by {y_offset}px"
    );
    if horizontal {
        assert!(
            x_offset.abs() <= 1.0,
            "{caption}: horizontal center off by {x_offset}px"
        );
    }
}

#[test]
fn fixed_controls_center_their_captions_in_both_directions() {
    let source = r#"@fret(1)
import { AppTokens, SegmentedControl, Toggle, ToggleGroup, light } from "@fret_ui/app"
import { HudButton } from "@fret_ui/game"
import { InventoryTransfer } from "@fret_ui/hud_recipes"
export component Scene() {
    state option: RowKey? = 1u64
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: light) {
        Toggle(label: "Toggle item", size: .Lg, w: 264dp)
        ToggleGroup(selected <=> option, items: [{ id: 1u64, label: "Grid" }])
        SegmentedControl(items: [{ id: 1u64, label: "Tiles" }])
        HudButton(label: "Equip", w: 200dp)
        InventoryTransfer(slots: [{ id: 1u64, label: "Ring" }])
    }
}
"#;
    let viewport = [420, 420];
    for (direction, name) in [(Direction::Ltr, "ltr"), (Direction::Rtl, "rtl")] {
        let mut ui = SceneBuilder::new(source, viewport)
            .direction(direction)
            .font_scale(2.0)
            .mount();
        for caption in ["Toggle item", "Grid", "Tiles", "Equip", "Ring"] {
            assert_caption_centered(&mut ui, caption, true);
        }
        capture_fixture(&mut ui, &format!("d2-centered-controls-{name}.png"));
    }
}

#[test]
fn inventory_transfer_truncates_long_labels_in_a_narrow_hud_at_double_scale() {
    use fret_core::text::TextOverflow;

    let source = r#"@fret(1)
import { GameTokens } from "@fret_ui/game"
import { InventoryTransfer } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 8px, bg: $GameTokens.curtain) {
        InventoryTransfer(slots: [
            { id: 1u64, label: "Greater restorative draught of the nightwatch" },
            { id: 2u64, label: "Map" },
        ])
    }
}
"#;
    for width in [76, 136] {
        let mut ui = SceneBuilder::new(source, [width, 196])
            .font_scale(2.0)
            .mount();
        let long_name = "Greater restorative draught of the nightwatch";
        let label = required_text(&ui, long_name);
        let slot = ui.tree.parent(label).unwrap();
        let flow = ui.tree.parent(slot).unwrap();
        let available = ui.tree.content_bounds(flow).unwrap();
        let panel = ui.tree.parent(flow).unwrap();
        let panel_content = ui.tree.content_bounds(panel).unwrap();
        let outer = required_bounds(&ui, slot);
        let inner = ui.tree.content_bounds(slot).unwrap();
        let caption = ui.tree.content_bounds(label).unwrap();
        let right_edge = width as f32 - 8.0;
        for name in [long_name, "Map"] {
            let node = required_text(&ui, name);
            let cell = ui.tree.parent(node).unwrap();
            let bounds = required_bounds(&ui, cell);
            assert!(
                bounds.x >= panel_content.x - 0.5
                    && bounds.x + bounds.width <= panel_content.x + panel_content.width + 0.5
                    && bounds.x + bounds.width <= right_edge + 0.5,
                "{name}: {bounds:?} escapes {panel_content:?} at {width}px, flow {available:?}"
            );
        }
        assert!(
            outer.x >= available.x - 0.5
                && outer.x + outer.width <= available.x + available.width + 0.5,
            "{outer:?} escapes {available:?}"
        );
        assert!(
            caption.width > 0.0
                && caption.x >= inner.x - 0.5
                && caption.x + caption.width <= inner.x + inner.width + 0.5,
            "{caption:?} escapes {inner:?}"
        );
        assert!(
            caption.y >= inner.y - 0.5
                && caption.y + caption.height <= inner.y + inner.height + 0.5,
            "{caption:?} escapes {inner:?}"
        );
        assert_eq!(
            ui.tree.semantic_node(slot).unwrap().label.as_deref(),
            Some(long_name)
        );
        let (tree, text) = ui.tree_and_text_cache();
        let metrics = text.full_text_metrics(tree, label).unwrap();
        assert_eq!(metrics.max_lines(), Some(1));
        assert_eq!(metrics.overflow(), TextOverflow::Ellipsis);
        assert!(
            metrics.lines() > 1 || metrics.size()[0] > caption.width,
            "{metrics:?}, {caption:?}"
        );
        capture_fixture(
            &mut ui,
            &format!("d2-audit-narrow-inventory-2x-{width}.png"),
        );
    }
}

#[test]
fn tag_chips_wrap_past_the_form_control_height_at_double_text_scale() {
    let source = r#"@fret(1)
import { AppTokens, TagInput } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, text_style: $AppTokens.font.body, bg: $AppTokens.surface.base) {
        TagInput(w: 215dp, value: [1u64, 2u64, 3u64, 4u64, 5u64, 6u64, 7u64], items: [
            { id: 1u64, label: "Amber" }, { id: 2u64, label: "Birch" },
            { id: 3u64, label: "Cedar" }, { id: 4u64, label: "Fir" },
            { id: 5u64, label: "Hazel" }, { id: 6u64, label: "Maple" },
            { id: 7u64, label: "Spruce" },
        ])
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [420, 540])
        .font_scale(2.0)
        .mount();
    let chips: Vec<_> = package_fixtures::parts(&ui, "chip").collect();
    let frame = package_fixtures::part(&ui, "frame");
    let frame_bounds = ui.tree.content_bounds(frame).unwrap();
    assert_eq!(chips.len(), 7);
    assert!(frame_bounds.height > 88.0);
    for chip in chips {
        let [_, close] = *ui.tree.children(chip) else {
            panic!("expected a caption and chip close button");
        };
        let bounds = ui.tree.bounds(chip).unwrap();
        assert!(bounds.y >= frame_bounds.y - 0.5);
        assert!(bounds.y + bounds.height <= frame_bounds.y + frame_bounds.height + 0.5);
        let close = ui.tree.bounds(close).unwrap();
        assert_eq!([close.width, close.height], [40.0, 40.0]);
        assert!(close.x + close.width <= bounds.x + bounds.width + 0.5);
    }
    capture_fixture(&mut ui, "d2-tag-input-2x.png");
}

#[test]
fn hud_readouts_grow_to_contain_double_scale_text() {
    let source = r#"@fret(1)
import { GameTokens } from "@fret_ui/game"
import { CombatFeed, CompassBar, DamageNumberPool, HoldAction } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 8dp, bg: $GameTokens.curtain) {
        CombatFeed(events: [{ id: 1u64, text: "Guard up", kind: .Block }])
        CompassBar(heading: "045° NE", marks: [{ id: 1u64, glyph: "SE", angle: 0deg }])
        DamageNumberPool(h: 80dp, values: [{ id: 1u64, value: "128!", x: 20.0, y: 8.0, kind: .Critical }])
        HoldAction(label: "Deploy beacon")
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [480, 520])
        .font_scale(2.0)
        .mount();
    for caption in ["Guard up", "SE", "128!", "Deploy beacon"] {
        assert_caption_centered(&mut ui, caption, false);
    }
    capture_fixture(&mut ui, "d2-hud-2x.png");
}
