//! Deliverable 3B: `Break-UI` Worst-Case Stress Suite across App, Studio, and Game:
//! - 120+ character unbroken strings (long filenames / URLs / IDs)
//! - Mixed CJK / Latin / RTL / emoji strings at `1.0x` and `2.0x` text scale
//! - Boundary cardinality (`0`, `1`, and `1,024` virtualized rows with tail scroll & interaction)
//! - Extreme narrow/short containers (`420px` narrow split / `180px` short dock with real clip,
//!   hit-test, pointer, and keyboard activation checks)
//! - Mid-animation `Escape` / pointer-cancel interrupts verified while motion is actively running.

use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, PointerButton, PointerId, PseudoState, WakeDemand, input::NavDirection,
    layout::Direction, semantics::SemanticsRole,
};
use fret_data::{
    DataStore, UiValue, ValueKey,
    patch::{
        EnvironmentScope, MountOptions, VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize,
    },
};
use fret_test::{Finder, FretTester};

use super::{
    assert_clean_at, assert_text_present, assert_wake_parked, assert_within_clip_and_hit_testable,
    drained_action_names, find_button, is_descendant_of, is_text_painted, maybe_save_proof_png,
    pointer_center, press_key, press_key_up,
};
use crate::craft_harness::{
    APP_FONTS, SceneBuilder, compile_scene, only, pin_fonts, record, rects_overlap,
    required_bounds, required_text, set_fixture_locale, surface_environment,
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
    // P2-19: Explicitly verify single-item `"Only item"` and empty-state copy actually render!
    assert_text_present(&ui, "No items", "0 cardinality EmptyState");
    assert_text_present(&ui, "Only item", "1 cardinality DataTable single item");

    // 1,024-row virtualized Studio LogConsole backed by VirtualAdapterSnapshot.
    let virtual_source = r#"@fret(1)
import { LogConsole, LogEntry, StudioTokens, studio_dark } from "@fret_ui/studio"
extern readonly window: VirtualAdapter<LogEntry> = "stress.logs"
action log_picked(String)
export component Scene() {
    col(w: 100%, h: 100%, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        LogConsole(w: 100%, view_height: 180dp, adapter: window) {
            on select(key) => emit log_picked(f"{key}")
        }
    }
}
"#;
    let make_row = |idx: u64| {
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
    };
    let initial_rows: Vec<_> = (0..1024u64).map(make_row).collect();
    let initial_snapshot = VirtualAdapterSnapshot::new(
        1,
        1,
        initial_rows.clone(),
        0..24,
        VirtualRowSize::Fixed(24.0),
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("stress.logs", initial_snapshot).unwrap();

    let module = compile_scene(virtual_source, "virtual_1024");
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, Direction::Ltr);
    let size = [560.0, 280.0];
    let env = surface_environment(size).with(|e| e.reduced_motion = Some(true));
    let mut v_ui = FretTester::mount_compiled(
        module,
        "Scene",
        size.into(),
        store,
        MountOptions::default().with(|options| {
            options.environment = EnvironmentScope::Initial(env);
            options.virtual_adapters = Some(adapters);
            options.track_changes = true;
        }),
    )
    .unwrap();
    pin_fonts(&mut v_ui, APP_FONTS);
    v_ui.set_environment(env);
    v_ui.set_screen_overlay(true);
    v_ui.pump_until_settled().unwrap();

    // P2-19: Verify bounded materialization AND non-empty initial rows actually rendered!
    let node_count = v_ui.tree.node_ids().count();
    assert!(
        node_count < 512,
        "1024-row virtual LogConsole materialized too many nodes: {node_count}"
    );
    let initial_rendered = (0..24u64)
        .filter(|idx| is_text_painted(&v_ui, &format!("Log entry #{idx}")))
        .count();
    assert!(
        initial_rendered >= 4,
        "1024-row virtual LogConsole rendered only {initial_rendered} initial rows (expected >=4)"
    );
    assert_text_present(&v_ui, "Log entry #0", "virtual LogConsole initial head");
    assert!(
        !is_text_painted(&v_ui, "Log entry #1023"),
        "tail row #1023 should not be materialized before scrolling to tail"
    );
    assert_clean_at(&mut v_ui, [560, 280], 1.0, "1024-row virtual LogConsole");

    // P2-19: Scroll the virtual viewport to the tail AND advance the virtual adapter window to
    // the final slice (1000..1024), verifying Log entry #1023 renders, is visible, and responds
    // to pointer activation!
    let tail_snapshot =
        VirtualAdapterSnapshot::new(1, 2, initial_rows, 1000..1024, VirtualRowSize::Fixed(24.0))
            .unwrap();
    v_ui.with_mount(|_, _, _, mount| mount.stage_virtual_adapter("stress.logs", tail_snapshot))
        .unwrap()
        .unwrap();
    let scroll_node = v_ui
        .tree
        .node_ids()
        .find(|&id| {
            v_ui.tree.is_painted(id)
                && v_ui
                    .tree
                    .semantic_node(id)
                    .is_some_and(|s| s.role == SemanticsRole::ScrollView)
        })
        .expect("missing LogConsole ScrollView");
    let _ = v_ui
        .tree
        .set_scroll_offset(scroll_node, [0.0, 24.0 * 1024.0]);
    v_ui.pump_until_settled().unwrap();

    let tail_text = required_text(&v_ui, "Log entry #1023");
    let tail_row = v_ui.tree.parent(tail_text).unwrap_or(tail_text);
    assert_within_clip_and_hit_testable(
        &v_ui,
        tail_row,
        [560, 280],
        "virtual LogConsole tail row #1023",
    );
    let _ = v_ui.take_output();
    let tail_pt = pointer_center(&v_ui, tail_text);
    v_ui.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: tail_pt,
        button: PointerButton::Primary,
    });
    v_ui.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: tail_pt,
        button: PointerButton::Primary,
    });
    v_ui.pump_until_settled().unwrap();
    let actions = drained_action_names(&mut v_ui);
    assert!(
        actions
            .iter()
            .any(|(name, arg)| name == "log_picked" && arg.as_deref() == Some("1023")),
        "clicking virtual tail row Log entry #1023 did not emit select(1023): {actions:?}"
    );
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
    state tool: RowKey? = 1u64
    state exposure: Number? = 2.4
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body)
        @theme(apply: studio_dark) {
        DockTabBar(active <=> tab, tabs: [{ id: 1u64, label: "Inspector" }, { id: 2u64, label: "Console" }])
        ToolStrip(
            active_key: tool,
            exclusive: true,
            tools: [
                { id: 1u64, label: "Select", shortcut: null, checked: null },
                { id: 2u64, label: "Move", shortcut: null, checked: null },
            ],
        ) {
            on activate(id) => set tool = id
        }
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
    let narrow_vp = [420, 460];
    let mut narrow = SceneBuilder::new(narrow_studio, narrow_vp)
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

    // P2-20: Verify targets lie within effective clip rects, are hit-testable, AND actually
    // change tab/tool state on REAL pointer AND keyboard activation!
    let select_node = find_button(&narrow, "Select");
    let move_node = find_button(&narrow, "Move");
    let select_btn =
        assert_within_clip_and_hit_testable(&narrow, select_node, narrow_vp, "narrow Select");
    let move_btn =
        assert_within_clip_and_hit_testable(&narrow, move_node, narrow_vp, "narrow Move");
    assert!(!rects_overlap(select_btn, move_btn, 0.5));

    // Real pointer activation changes active tool from Select -> Move.
    assert!(
        narrow
            .tree
            .pseudo_state(select_node)
            .contains(PseudoState::CHECKED)
    );
    narrow
        .click(
            &Finder::Label("Move").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    narrow.pump_until_settled().unwrap();
    assert!(
        narrow
            .tree
            .pseudo_state(find_button(&narrow, "Move"))
            .contains(PseudoState::CHECKED),
        "narrow 420px 2x: clicking Move tool did not switch active tool"
    );

    // Real keyboard navigation switches tool back Move -> Select.
    press_key_up(&mut narrow, KeyCode::Arrow(NavDirection::Left));
    press_key_up(&mut narrow, KeyCode::Space);
    narrow.pump_until_settled().unwrap();
    assert!(
        narrow
            .tree
            .pseudo_state(find_button(&narrow, "Select"))
            .contains(PseudoState::CHECKED),
        "narrow 420px 2x: keyboard activation did not switch tool back to Select"
    );

    // Short 180px dock stress: verify clip + hit-test + pointer & keyboard tab switching!
    let short_vp = [420, 180];
    let mut short_dock = SceneBuilder::new(narrow_studio, short_vp).mount();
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
    let inspector_tab = only(
        &short_dock,
        Finder::Label("Inspector").and(Finder::Role(SemanticsRole::Tab)),
    );
    let console_tab = only(
        &short_dock,
        Finder::Label("Console").and(Finder::Role(SemanticsRole::Tab)),
    );
    assert_within_clip_and_hit_testable(
        &short_dock,
        inspector_tab,
        short_vp,
        "short dock Inspector tab",
    );
    assert_within_clip_and_hit_testable(
        &short_dock,
        console_tab,
        short_vp,
        "short dock Console tab",
    );
    // Pointer click activates Console tab.
    short_dock
        .click(
            &Finder::Label("Console").and(Finder::Role(SemanticsRole::Tab)),
            true,
        )
        .unwrap();
    short_dock.pump_until_settled().unwrap();
    assert!(
        short_dock
            .tree
            .pseudo_state(console_tab)
            .contains(PseudoState::SELECTED),
        "short 180px dock: pointer click did not activate Console tab"
    );
    // Keyboard ArrowLeft switches back to Inspector tab.
    press_key_up(&mut short_dock, KeyCode::Arrow(NavDirection::Left));
    short_dock.pump_until_settled().unwrap();
    assert!(
        short_dock
            .tree
            .pseudo_state(inspector_tab)
            .contains(PseudoState::SELECTED),
        "short 180px dock: keyboard navigation did not switch tab back to Inspector"
    );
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
    assert_wake_parked(&mut ui, "initial mid-animation interrupt fixture");

    // P1-3: Assert closed -> mounted & actively animating (WakeDemand != Parked) BEFORE Escape,
    // then assert clean wake parking, exit cleanup (content no longer painted), and focus return!
    for (trigger_label, overlay_text) in [
        ("Launch dialog", "Interruptible dialog"),
        ("Launch popover", "Interruptible popover"),
        ("Launch menu", "Action one"),
        ("Launch palette", "Quick jump"),
    ] {
        assert!(
            !is_text_painted(&ui, overlay_text),
            "{trigger_label}: overlay {overlay_text:?} should start closed"
        );
        let trigger = find_button(&ui, trigger_label);
        ui.click(
            &Finder::Label(trigger_label).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump(Duration::from_millis(16)).unwrap();

        assert_text_present(
            &ui,
            overlay_text,
            &format!("{trigger_label} mounted open before mid-animation Escape"),
        );
        let now_ns = ui.tree.frame_monotonic_ns();
        let demand = ui.tree.surface_wake_demand(ui.root(), now_ns).demand();
        assert_ne!(
            demand,
            WakeDemand::Parked,
            "P1-3: {trigger_label} enter animation was NOT actively running before Escape interrupt (demand={demand:?})"
        );

        press_key_up(&mut ui, KeyCode::Escape);
        assert_wake_parked(&mut ui, &format!("mid-animation Escape {trigger_label}"));
        assert!(
            !is_text_painted(&ui, overlay_text),
            "{trigger_label}: overlay {overlay_text:?} did not clean up after mid-animation Escape"
        );
        let focused = ui.tree.focused();
        assert!(
            focused.is_some_and(|f| is_descendant_of(&ui, f, trigger)),
            "{trigger_label}: focus did not return cleanly after mid-animation Escape (focused={focused:?}, trigger={trigger:?})"
        );
    }

    // PointerCancel mid-press/transition interrupt: verify active press + clean cancel recovery.
    let pop_trigger = find_button(&ui, "Launch popover");
    let pt = pointer_center(&ui, pop_trigger);
    ui.dispatch(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: pt,
        delta: [0.0, 0.0],
    });
    ui.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: pt,
        button: PointerButton::Primary,
    });
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(
        ui.tree
            .pseudo_state(pop_trigger)
            .contains(PseudoState::ACTIVE),
        "P1-3: trigger did not enter :pressed before PointerCancel"
    );
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(
        !ui.tree
            .pseudo_state(pop_trigger)
            .contains(PseudoState::ACTIVE),
        "PointerCancel left trigger stuck in :pressed"
    );
    assert!(
        !is_text_painted(&ui, "Interruptible popover"),
        "PointerCancel must not leave popover open"
    );
    assert_wake_parked(&mut ui, "pointer-cancel interrupt");

    // Ensure Tab focus remains alive after interrupts.
    press_key(&mut ui, KeyCode::Tab);
    assert!(ui.tree.focused().is_some());
}
