//! Deliverable 3B: `Break-UI` Worst-Case Stress Suite across App, Studio, and Game:
//! - 120+ character unbroken strings (long filenames / URLs / IDs)
//! - Mixed CJK / Latin / RTL / emoji strings at `1.0x` and `2.0x` text scale
//! - Boundary cardinality (`0`, `1`, and `1,024` virtualized rows)
//! - Extreme narrow/short containers (`420px` narrow split / `180px` short dock panel)
//! - Mid-animation `Escape` / pointer-cancel interrupts with clean focus return & zero wake leaks.

use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, PointerButton, PointerId, PseudoState, layout::Direction,
    semantics::SemanticsRole,
};
use fret_data::{
    DataStore, UiValue, ValueKey,
    patch::{
        EnvironmentScope, MountOptions, VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize,
    },
};
use fret_test::{Finder, FretTester};

use super::{
    assert_clean_at, assert_wake_parked, find_button, maybe_save_proof_png, pointer_center,
    press_key_up,
};
use crate::craft_harness::{
    APP_FONTS, SceneBuilder, compile_scene, only, pin_fonts, record, rects_overlap,
    required_bounds, set_fixture_locale, surface_environment,
};

#[test]
fn break_ui_unbroken_120_char_strings_and_mixed_bidi_cjk_emoji_at_1x_and_2x() {
    let long_id = "VeryLongUnbrokenArchiveFilename_v2_final_2026_production_release_candidate_with_checksum_9f8e7d6c5b4a3210_archive_bundle_extra.tar.zst";
    assert!(long_id.len() >= 120);
    let mixed = "项目Alpha_التقرير_🚀_2026_テスト";

    let source = format!(
        r#"@fret(1)
import {{ AppTokens, Breadcrumb, Button, Card, DataTable, Field, Input, light }} from "@fret_ui/app"
import {{ PropertyRow, ScrubNumber, StatusBar, StudioTokens, studio_dark }} from "@fret_ui/studio"
import {{ CastBar, GameTokens, Scoreboard, VitalBar, desktop }} from "@fret_ui/game"

export component Scene() {{
    state text_val: String = "{long_id}"
    state num: Number? = 42.0
    col(w: 100vw, h: 100vh, pad: 12dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: light) {{
        Breadcrumb(items: [{{ id: 1u64, label: "{long_id}" }}, {{ id: 2u64, label: "{mixed}" }}])
        Card(title: "{long_id}", description: "{mixed}") {{
            Field(label: "{mixed}") {{ Input(value <=> text_val) }}
            Button(label: "{mixed}")
        }}
        DataTable(
            columns: [{{ id: 1u64, label: "Artifact" }}, {{ id: 2u64, label: "Locale" }}],
            rows: [{{ id: 1u64, cells: [{{ id: 1u64, label: "{long_id}" }}, {{ id: 2u64, label: "{mixed}" }}] }}],
        )
        col(w: 100%, pad: 8dp, gap: 6dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {{
            PropertyRow(label: "{long_id}") {{
                fill control {{ ScrubNumber(value <=> num, accessible_name: "Value") }}
            }}
            StatusBar(label: "{long_id}", metric: "{mixed}")
        }}
        col(w: 100%, pad: 8dp, gap: 6dp, bg: $GameTokens.curtain) @theme(apply: desktop) {{
            VitalBar(label: "{mixed}", current: 0.75, readout: "75 / 100", w: 100%)
            CastBar(spell: "{long_id}", progress: 0.5, remaining_seconds: 1.5)
            Scoreboard(teams: [{{
                id: 1u64, label: "{mixed}", faction: .Friendly, affiliation: "Ally",
                players: [{{ id: 1u64, rank: 1, callsign: "{long_id}", kills: 9, deaths: 1, assists: 4, ping_ms: 20 }}],
            }}])
        }}
    }}
}}
"#
    );
    let viewport = [480, 1440];
    for scale in [1.0, 2.0] {
        let ui = SceneBuilder::new(&source, viewport)
            .font_scale(scale)
            .mount();
        for node in ui.tree.node_ids() {
            if !ui.tree.is_painted(node) {
                continue;
            }
            let Some(rect) = ui.tree.visual_bounds(node) else {
                continue;
            };
            assert!(
                [rect.x, rect.y, rect.width, rect.height]
                    .into_iter()
                    .all(f32::is_finite),
                "scale={scale}: non-finite rect {rect:?} on {node:?}"
            );
            if rect.x < -1.0 || rect.x + rect.width > viewport[0] as f32 + 2.0 {
                let offenders: Vec<_> = ui
                    .tree
                    .node_ids()
                    .filter_map(|id| {
                        let r = ui.tree.visual_bounds(id)?;
                        (r.width > viewport[0] as f32 + 2.0 && ui.tree.children(id).is_empty())
                            .then(|| (id, ui.tree.key(id), ui.tree.text_content(id), r))
                    })
                    .collect();
                panic!(
                    "scale={scale}: horizontal blowout {rect:?} on {node:?} (key={:?}); wide leaves={offenders:?}",
                    ui.tree.key(node)
                );
            }
        }
        let btn = required_bounds(&ui, find_button(&ui, mixed));
        assert!(btn.width > 16.0 && btn.height > 16.0);
    }
}

#[test]
fn break_ui_boundary_cardinality_zero_one_and_1024_virtualized_rows() {
    let empty_and_single = r#"@fret(1)
import { AppTokens, DataTable, EmptyState, light } from "@fret_ui/app"
import { AssetGrid, LogConsole, StudioTokens, studio_dark } from "@fret_ui/studio"
import { GameTokens, InventoryGrid, Scoreboard, desktop } from "@fret_ui/game"

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        EmptyState(title: "No items", description: "Create your first entry.")
        DataTable(columns: [{ id: 1u64, label: "Name" }], rows: [])
        DataTable(columns: [{ id: 1u64, label: "Single" }], rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Only item" }] }])
        col(w: 100%, gap: 6dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
            LogConsole(w: 100%, view_height: 72dp, rows: [])
            AssetGrid(w: 100%, view_height: 72dp, assets: [])
        }
        col(w: 100%, gap: 6dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
            Scoreboard(teams: [])
            InventoryGrid(slots: [])
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(empty_and_single, [560, 860]).mount();
    assert_clean_at(&mut ui, [560, 860], 1.0, "0/1 cardinality stress");

    // 1,024-row virtualized Studio LogConsole backed by VirtualAdapterSnapshot.
    let virtual_source = r#"@fret(1)
import { LogConsole, LogEntry, StudioTokens, studio_dark } from "@fret_ui/studio"
extern readonly window: VirtualAdapter<LogEntry> = "stress.logs"
export component Scene() {
    col(w: 100%, h: 100%, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        LogConsole(w: 100%, view_height: 180dp, adapter: window)
    }
}
"#;
    let rows: Vec<_> = (0..1024u64)
        .map(|idx| {
            let value = record([
                ("id", idx.into()),
                ("message", format!("Log entry #{idx}").into()),
                ("level", 0u64.into()),
                ("level_label", UiValue::Null),
                ("time", "12:00".into()),
                ("detail", format!("Detail {idx}").into()),
                ("repeats", 1.into()),
            ]);
            (ValueKey::U64(idx), value)
        })
        .collect();
    let snapshot =
        VirtualAdapterSnapshot::new(1, 1, rows, 0..24, VirtualRowSize::Fixed(24.0)).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("stress.logs", snapshot).unwrap();

    let module = compile_scene(virtual_source, "virtual_1024");
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, Direction::Ltr);
    let size = [560.0, 260.0];
    let env = surface_environment(size).with(|e| e.reduced_motion = Some(true));
    let mut v_ui = FretTester::mount_compiled(
        module,
        "Scene",
        size.into(),
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(env),
            virtual_adapters: Some(adapters),
            track_changes: true,
            ..MountOptions::default()
        },
    )
    .unwrap();
    pin_fonts(&mut v_ui, APP_FONTS);
    v_ui.set_environment(env);
    v_ui.set_screen_overlay(true);
    v_ui.pump_until_settled().unwrap();

    assert!(
        v_ui.tree.node_ids().count() < 512,
        "1024-row virtual LogConsole materialized too many nodes: {}",
        v_ui.tree.node_ids().count()
    );
    assert_clean_at(&mut v_ui, [560, 260], 1.0, "1024-row virtual LogConsole");
}

#[test]
fn break_ui_extreme_narrow_split_and_short_dock_remain_reachable() {
    let narrow_studio = r#"@fret(1)
import {
    DockTabBar, InspectorSection, PropertyRow, ScrubNumber, SplitPanel, StatusBar,
    StudioTokens, ToolStrip, Vec3Row, studio_dark,
} from "@fret_ui/studio"

export component Scene() {
    state tab: RowKey? = 1u64
    state exposure: Number? = 2.4
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body)
        @theme(apply: studio_dark) {
        DockTabBar(active <=> tab, tabs: [{ id: 1u64, label: "Inspector" }, { id: 2u64, label: "Console" }])
        ToolStrip(tools: [
            { id: 1u64, label: "Select", shortcut: null, checked: null },
            { id: 2u64, label: "Move", shortcut: null, checked: null },
        ])
        SplitPanel(w: 100%, h: 1fr, value: 0.45) {
            fill first {
                InspectorSection(label: "Transform", expanded: true) {
                    PropertyRow(label: "Exposure") {
                        fill control { ScrubNumber(value <=> exposure, accessible_name: "Exposure") }
                    }
                    Vec3Row(label: "Position")
                }
            }
            fill second {
                col(pad: 8dp, gap: 6dp) {
                    text("Viewport preview", truncate: true)
                    text("Scale 2.0x narrow split stress", truncate: true)
                }
            }
        }
        StatusBar(label: "Narrow", frame: 48, fps: 60.0)
    }
}
"#;
    let mut narrow = SceneBuilder::new(narrow_studio, [420, 460])
        .font_scale(2.0)
        .mount();
    maybe_save_proof_png(&mut narrow, "studio-break-ui-narrow-2x.png");
    for node in narrow.tree.node_ids() {
        if let Some(rect) = narrow.tree.visual_bounds(node) {
            assert!(
                [rect.x, rect.y, rect.width, rect.height]
                    .into_iter()
                    .all(f32::is_finite),
                "narrow 420px 2x non-finite rect {rect:?}"
            );
        }
    }
    let select_btn = required_bounds(&narrow, find_button(&narrow, "Select"));
    let move_btn = required_bounds(&narrow, find_button(&narrow, "Move"));
    assert!(select_btn.width > 0.0 && select_btn.height > 0.0);
    assert!(!rects_overlap(select_btn, move_btn, 0.5));

    let short_dock = SceneBuilder::new(narrow_studio, [420, 180]).mount();
    for node in short_dock.tree.node_ids() {
        if let Some(rect) = short_dock.tree.visual_bounds(node) {
            assert!(
                [rect.x, rect.y, rect.width, rect.height]
                    .into_iter()
                    .all(f32::is_finite),
                "short 180px dock non-finite rect {rect:?}"
            );
        }
    }
    let tab = required_bounds(
        &short_dock,
        only(
            &short_dock,
            Finder::Label("Inspector").and(Finder::Role(SemanticsRole::Tab)),
        ),
    );
    assert!(tab.width > 0.0 && tab.height > 0.0);
}

#[test]
fn break_ui_mid_animation_escape_and_pointer_cancel_interrupts() {
    let source = r#"@fret(1)
import { AppTokens, Button, CommandPalette, Dialog, Menu, Popover, light } from "@fret_ui/app"

export component Scene() {
    state dlg_open: Bool = false
    state pop_open: Bool = false
    state menu_open: Bool? = false
    state cmd_open: Bool = false
    col(w: 100vw, h: 100vh, bg: $AppTokens.surface.base) @theme(apply: light) {
        row(pad: 16dp, gap: 10dp) {
            Button(label: "Launch dialog") { on activate => set dlg_open = true }
            Popover(open <=> pop_open, trigger_label: "Launch popover") {
                fill body { text("Interruptible popover") }
            }
            Menu(
                open <=> menu_open,
                trigger_label: "Launch menu",
                items: [{ id: 1u64, label: "Action one" }],
            )
            Button(label: "Launch palette") { on activate => set cmd_open = true }
        }
        Dialog(open <=> dlg_open, attached: true, show_cancel: true) {
            fill body { text("Interruptible dialog") }
        }
        CommandPalette(
            open <=> cmd_open,
            show_trigger: false,
            items: [{ id: 1u64, label: "Quick jump" }],
        )
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [640, 420])
        .reduced_motion(false)
        .mount();

    for trigger_label in [
        "Launch dialog",
        "Launch popover",
        "Launch menu",
        "Launch palette",
    ] {
        let trigger = find_button(&ui, trigger_label);
        ui.click(
            &Finder::Label(trigger_label).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump(Duration::from_millis(48)).unwrap();
        press_key_up(&mut ui, KeyCode::Escape);
        assert_wake_parked(&mut ui, &format!("mid-animation Escape {trigger_label}"));
        let focused = ui.tree.focused();
        assert!(
            focused.is_some_and(|f| {
                std::iter::successors(Some(f), |&n| ui.tree.parent(n)).any(|n| n == trigger)
            }),
            "{trigger_label}: focus did not return cleanly after mid-animation Escape (focused={focused:?}, trigger={trigger:?})"
        );
    }

    let pop_trigger = find_button(&ui, "Launch popover");
    let pt = pointer_center(&ui, pop_trigger);
    ui.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: pt,
        button: PointerButton::Primary,
    });
    ui.pump(Duration::from_millis(24)).unwrap();
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    ui.pump(Duration::from_millis(24)).unwrap();
    assert!(
        !ui.tree
            .pseudo_state(pop_trigger)
            .contains(PseudoState::ACTIVE),
        "PointerCancel left trigger stuck in :pressed"
    );
    assert_wake_parked(&mut ui, "pointer-cancel interrupt");
}
