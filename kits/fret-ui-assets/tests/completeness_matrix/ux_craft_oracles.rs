//! Deliverable 3A: `desktop-ui-craft` Overlay Zero-Layout-Shift Oracle and
//! Motion Restraint & Settled Wake Quiescence Gate.

use std::time::Duration;

use fret_base::Toast;
use fret_core::{InputEvent, KeyCode, PointerButton, PointerId, semantics::SemanticsRole};
use fret_render::Rect;
use fret_syntax::ast::{self, AstNode};
use fret_test::{Finder, FretTester};
use fret_ui_assets::BuiltinAssetProvider;

use super::{assert_wake_parked, hover_node, maybe_save_proof_png, pointer_center, press_key};
use crate::craft_harness::{SceneBuilder, keyed, only, required_bounds, required_text};

fn snapshot_anchor_rects(ui: &FretTester, keys: &[&'static str]) -> Vec<(&'static str, Rect)> {
    keys.iter()
        .map(|&key| (key, required_bounds(ui, keyed(ui, key))))
        .collect()
}

#[track_caller]
fn assert_zero_layout_shift(before: &[(&str, Rect)], after: &[(&str, Rect)], context: &str) {
    assert_eq!(before.len(), after.len());
    for (&(key_b, rb), &(key_a, ra)) in before.iter().zip(after.iter()) {
        assert_eq!(key_b, key_a);
        assert_eq!(
            (rb.x, rb.y, rb.width, rb.height),
            (ra.x, ra.y, ra.width, ra.height),
            "{context}: underlying node {key_b:?} shifted from {rb:?} to {ra:?}"
        );
    }
}

#[test]
fn overlay_zero_layout_shift_oracle_covers_app_and_studio_overlays() {
    const ANCHORS: &[&str] = &[
        "anchor_header",
        "anchor_scroll",
        "anchor_row_1",
        "anchor_row_2",
        "anchor_footer",
    ];

    // Part A: App overlays (ToastViewport/Toast, Popover, Tooltip, HoverCard, ContextMenu, Menu,
    // Dialog, AlertDialog, CommandPalette) must produce 0.0px shift on underlying geometry.
    let app_source = r#"@fret(1)
import {
    AlertDialog, AppTokens, Button, CommandPalette, ContextMenu, Dialog, HoverCard,
    Menu, Popover, ScrollArea, ToastViewport, Tooltip, light,
} from "@fret_ui/app"

export component Scene() {
    state pop_open: Bool = false
    state menu_open: Bool? = false
    state ctx_open: Bool = false
    state dlg_open: Bool = false
    state alert_open: Bool = false
    state cmd_open: Bool = false
    col(w: 100vw, h: 100vh, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        row(key: "anchor_header", w: 100%, gap: 8dp, align_y: .center) {
            Popover(open <=> pop_open, trigger_label: "Open popover", title: "Popover") {
                fill body { text("Floating details") }
            }
            Tooltip(trigger_label: "Hover tip", message: "Helpful tooltip", delay: 0ms)
            HoverCard(trigger_label: "Hover card", title: "Preview", description: "Card body", delay: 0ms)
            Menu(
                open <=> menu_open,
                trigger_label: "Open menu",
                items: [{ id: 1u64, label: "Duplicate" }, { id: 2u64, label: "Export" }],
            )
            ContextMenu(
                open <=> ctx_open,
                label: "Context area",
                items: [{ id: 1u64, label: "Inspect" }],
            )
        }
        row(gap: 8dp) {
            Button(label: "Show dialog") { on activate => set dlg_open = true }
            Button(label: "Show alert") { on activate => set alert_open = true }
            Button(label: "Show palette") { on activate => set cmd_open = true }
        }
        ScrollArea(key: "anchor_scroll", w: 100%, h: 180dp, label: "Feed") {
            row(key: "anchor_row_1", w: 100%, h: 56dp, pad: 8dp) { text("Stable document row 1") }
            row(key: "anchor_row_2", w: 100%, h: 56dp, pad: 8dp) { text("Stable document row 2") }
            row(w: 100%, h: 120dp, pad: 8dp) { text("Scrollable tail row") }
        }
        row(key: "anchor_footer", w: 100%, h: 32dp, align_y: .center) {
            text("Stable footer status")
        }
        Dialog(open <=> dlg_open, attached: true, show_cancel: true, show_confirm: true) {
            fill body { text("Modal dialog content") }
        }
        AlertDialog(open <=> alert_open, attached: true, title: "Delete item?", impact: "Permanent action")
        CommandPalette(
            open <=> cmd_open,
            show_trigger: false,
            items: [{ id: 1u64, label: "Toggle theme" }],
        )
        ToastViewport()
    }
}
"#;
    let mut ui = SceneBuilder::new(app_source, [780, 480]).mount();
    let baseline = snapshot_anchor_rects(&ui, ANCHORS);

    // 1. ToastViewport / Toast
    let toast_vp = ui.base.control(keyed(&ui, "toast_viewport")).unwrap();
    ui.base
        .push_toast(&mut ui.tree, toast_vp, Toast::new("Saved cleanly", None))
        .unwrap();
    ui.pump_until_settled().unwrap();
    assert_zero_layout_shift(&baseline, &snapshot_anchor_rects(&ui, ANCHORS), "App Toast");

    // 2. Popover
    ui.click(
        &Finder::Label("Open popover").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert_zero_layout_shift(
        &baseline,
        &snapshot_anchor_rects(&ui, ANCHORS),
        "App Popover",
    );
    maybe_save_proof_png(&mut ui, "app-overlay-zero-shift.png");
    press_key(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();

    // 3. Tooltip & 4. HoverCard
    let tip = ui
        .tree
        .parent(required_text(&ui, "Hover tip"))
        .expect("Tooltip trigger container");
    hover_node(&mut ui, tip);
    ui.pump_until_settled().unwrap();
    assert_zero_layout_shift(
        &baseline,
        &snapshot_anchor_rects(&ui, ANCHORS),
        "App Tooltip",
    );

    let card = ui
        .tree
        .parent(required_text(&ui, "Hover card"))
        .expect("HoverCard trigger container");
    hover_node(&mut ui, card);
    ui.pump_until_settled().unwrap();
    assert_zero_layout_shift(
        &baseline,
        &snapshot_anchor_rects(&ui, ANCHORS),
        "App HoverCard",
    );

    // 5. Menu
    ui.click(
        &Finder::Label("Open menu").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert_zero_layout_shift(&baseline, &snapshot_anchor_rects(&ui, ANCHORS), "App Menu");
    press_key(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();

    // 6. ContextMenu
    let ctx_target = ui.tree.parent(required_text(&ui, "Context area")).unwrap();
    let ctx_pt = pointer_center(&ui, ctx_target);
    ui.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: ctx_pt,
        button: PointerButton::Secondary,
    });
    ui.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: ctx_pt,
        button: PointerButton::Secondary,
    });
    ui.pump_until_settled().unwrap();
    assert_zero_layout_shift(
        &baseline,
        &snapshot_anchor_rects(&ui, ANCHORS),
        "App ContextMenu",
    );
    press_key(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();

    // 7. Dialog, 8. AlertDialog, 9. CommandPalette
    for (btn_label, name) in [
        ("Show dialog", "App Dialog"),
        ("Show alert", "App AlertDialog"),
        ("Show palette", "App CommandPalette"),
    ] {
        ui.click(
            &Finder::Label(btn_label).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        assert_zero_layout_shift(&baseline, &snapshot_anchor_rects(&ui, ANCHORS), name);
        press_key(&mut ui, KeyCode::Escape);
        ui.pump_until_settled().unwrap();
        assert_zero_layout_shift(
            &baseline,
            &snapshot_anchor_rects(&ui, ANCHORS),
            &format!("{name} after close"),
        );
    }

    // Part B: Studio overlays (AssetPickerPopover, ColorPickerPopover, CommandPalette).
    let studio_source = r##"@fret(1)
import {
    AssetPickerPopover, ColorPickerPopover, CommandPalette, StudioScrollArea,
    StudioTokens, studio_dark,
} from "@fret_ui/studio"

export component Scene() {
    state asset_open: Bool = false
    state color_open: Bool = false
    state cmd_open: Bool = false
    state hex: String = "#3B82F6"
    col(w: 100vw, h: 100vh, pad: 12dp, gap: 8dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        row(key: "anchor_header", w: 100%, gap: 8dp, align_y: .center) {
            AssetPickerPopover(
                w: 180dp,
                open <=> asset_open,
                label: "Mesh",
                items: [{ id: 1u64, label: "Cube.glb" }],
            ) {
                on open => set asset_open = true
                on dismiss => set asset_open = false
            }
            ColorPickerPopover(
                w: 160dp,
                open <=> color_open,
                hex <=> hex,
                label: "Albedo",
            ) {
                on open => set color_open = true
                on dismiss => set color_open = false
            }
            row(
                h: 28dp,
                pad_x: 8dp,
                align_y: .center,
                bg: $StudioTokens.surface.input,
                role: .button,
                focusable: true,
                a11y_label: "Studio palette",
            ) {
                on click => set cmd_open = true
                text("Studio palette", color: $StudioTokens.text.primary, selectable: false)
            }
        }
        StudioScrollArea(key: "anchor_scroll", w: 100%, h: 160dp, label: "Scene tree") {
            row(key: "anchor_row_1", w: 100%, h: 48dp) { text("Camera") }
            row(key: "anchor_row_2", w: 100%, h: 48dp) { text("SunLight") }
            row(w: 100%, h: 120dp) { text("Terrain") }
        }
        row(key: "anchor_footer", w: 100%, h: 28dp) { text("Workbench idle") }
        CommandPalette(
            open <=> cmd_open,
            commands: [{ id: 1u64, label: "Focus selection" }],
        ) {
            on close => set cmd_open = false
        }
    }
}
"##;
    let mut studio_ui = SceneBuilder::new(studio_source, [640, 440]).mount();
    let studio_base = snapshot_anchor_rects(&studio_ui, ANCHORS);

    for (trigger, name) in [
        ("Choose Mesh", "Studio AssetPickerPopover"),
        ("Albedo", "Studio ColorPickerPopover"),
        ("Studio palette", "Studio CommandPalette"),
    ] {
        let btn = only(
            &studio_ui,
            Finder::Label(trigger).and(Finder::Role(SemanticsRole::Button)),
        );
        let pt = pointer_center(&studio_ui, btn);
        studio_ui.dispatch(InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: pt,
            button: PointerButton::Primary,
        });
        studio_ui.dispatch(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: pt,
            button: PointerButton::Primary,
        });
        studio_ui.pump_until_settled().unwrap();
        assert_zero_layout_shift(
            &studio_base,
            &snapshot_anchor_rects(&studio_ui, ANCHORS),
            name,
        );
        press_key(&mut studio_ui, KeyCode::Escape);
        studio_ui.pump_until_settled().unwrap();
        assert_zero_layout_shift(
            &studio_base,
            &snapshot_anchor_rects(&studio_ui, ANCHORS),
            &format!("{name} after dismiss"),
        );
    }
}

#[test]
fn motion_restraint_and_settled_wake_quiescence_gate() {
    // Part A: Static AST gate across ALL official registries — zero popup/menu/banner `@animation`
    // exits may use sluggish `curve: .ease_in` (excluding documented edge slide-outs in
    // `edge_overlays.fret` per `docs/component-craft-standards.md`).
    let provider = BuiltinAssetProvider::new();
    let mut checked_exits = 0usize;
    let mut violations = Vec::new();
    for pkg in &provider.manifest().packages {
        if !matches!(
            pkg.package_id.as_str(),
            "@fret_ui/app" | "@fret_ui/studio" | "@fret_ui/game" | "@fret_ui/hud_recipes"
        ) {
            continue;
        }
        for asset in &pkg.assets {
            if !asset.uri.ends_with(".fret") || asset.uri.ends_with("/edge_overlays.fret") {
                continue;
            }
            let source = crate::package_fixtures::source(&asset.uri);
            let parsed = fret_syntax::parse(source);
            assert!(parsed.is_ok(), "{}: {:?}", asset.uri, parsed.diagnostics());
            for directive in parsed
                .root()
                .descendants()
                .filter_map(ast::DirectiveAttachment::cast)
            {
                let text = directive.syntax().text().to_string();
                if text.starts_with("@animation")
                    && text.contains("phase:")
                    && text.contains(".exit")
                {
                    checked_exits += 1;
                    if text.contains(".ease_in") && !text.contains(".ease_in_out") {
                        violations.push(format!("{}: {}", asset.uri, text.replace('\n', " ")));
                    }
                }
            }
        }
    }
    assert!(
        checked_exits >= 12,
        "expected >= 12 official @animation exit tracks, found {checked_exits}"
    );
    assert!(
        violations.is_empty(),
        "official popup/menu/banner exit animations must not use sluggish .ease_in:\n{}",
        violations.join("\n")
    );

    // Part B: Runtime WakeDemand::Parked check with REAL motion enabled (`reduced_motion(false)`).
    let scene = r#"@fret(1)
import { AppTokens, Button, Dialog, Popover, ToastViewport, light } from "@fret_ui/app"
export component Scene() {
    state pop_open: Bool = false
    state dlg_open: Bool = false
    col(w: 100%, h: 100%, bg: $AppTokens.surface.base) @theme(apply: light) {
        row(pad: 16dp, gap: 10dp) {
            Button(label: "Open modal") { on activate => set dlg_open = true }
            Popover(open <=> pop_open, trigger_label: "Open pop") {
                fill body { text("Settled popover") }
            }
        }
        Dialog(open <=> dlg_open, attached: true, show_cancel: true) {
            fill body { text("Settled dialog") }
        }
        ToastViewport()
    }
}
"#;
    let mut ui = SceneBuilder::new(scene, [560, 360])
        .reduced_motion(false)
        .mount();
    assert_wake_parked(&mut ui, "initial settled surface");

    ui.click(
        &Finder::Label("Open pop").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_wake_parked(&mut ui, "popover open settled");
    press_key(&mut ui, KeyCode::Escape);
    assert_wake_parked(&mut ui, "popover dismissed settled");

    ui.click(
        &Finder::Label("Open modal").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_wake_parked(&mut ui, "dialog open settled");
    press_key(&mut ui, KeyCode::Escape);
    assert_wake_parked(&mut ui, "dialog dismissed settled");
}
