//! Plan 79 GPU golden & filmstrip verification for dynamic variable-height virtualization.
//!
//! Covers:
//! - Studio `LogConsole` (`wrap_rows: true`, `VirtualRowSize::Estimated`) scrolling upward from
//!   row 200 across mixed 1-line and 5-line stack-trace entries with 0.0px anchor jump on the
//!   same business key after subtracting user scroll and zero overlapping direct rows.
//! - App `Select` (`rich_adapter`, `variable_height: true`) and `CommandPalette`
//!   (`variable_height: true`) with real icons and wrapping 2-line descriptions at 1.0x
//!   (840x480) and 1.5x (1260x720) DPI/font scale.

use std::{ops::Range, time::Duration};

use fret_core::{
    NodeId, WakeDemand,
    layout::{Direction, ViewportMetrics},
    text::TextContent,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, ValueKey,
    patch::{
        CompiledModule, EnvironmentScope, KeyedVecAdapter, MountOptions, VirtualAdapters,
        VirtualItemKey, VirtualRowSize,
    },
};
use fret_render::DrawCmd;
use fret_test::FretTester;

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, compile_scene, pin_fonts, record, required_bounds, save_fixture_capture,
        set_fixture_locale,
    },
};

const LOG_SIZE: [u32; 2] = [760, 420];
const PICKER_SIZE: [u32; 2] = [840, 480];

fn log_console_source() -> &'static str {
    r#"@fret(1)
import { LogConsole, LogEntry, StudioTokens, studio_dark } from "@fret_ui/studio"

extern readonly logs: VirtualAdapter<LogEntry>? = "plan79.logs"

export component Scene() {
    col(
        w: 760dp,
        h: 420dp,
        pad: 12dp,
        bg: $StudioTokens.surface.frame,
        color: $StudioTokens.text.primary,
        text_style: $StudioTokens.font.body,
    ) @theme(apply: studio_dark) {
        LogConsole(
            key: "console",
            label: "Build Output",
            w: 100%,
            view_height: 340dp,
            filters: false,
            adapter: logs,
            wrap_rows: true,
        )
    }
}
"#
}

fn rich_picker_source() -> &'static str {
    r#"@fret(1)
import {
    AppTokens,
    ChoiceGroupItem,
    CommandOptionData,
    CommandPalette,
    Select,
    light,
} from "@fret_ui/app"
import { Icon, Icons } from "@fret_ui/icons"

extern readonly rich_options: VirtualAdapter<ChoiceGroupItem>? = "plan79.select"
extern readonly commands: VirtualAdapter<CommandOptionData>? = "plan79.commands"

export component Scene() {
    state selected: RowKey? = 2u64
    state select_open: Bool? = true
    state palette_open: Bool = true
    state query: String = ""

    row(
        w: 840dp,
        h: 480dp,
        pad: 16dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        col(w: 360dp, h: 100%, gap: 8dp) {
            row(h: 0dp, display: .none, a11y: .decorative) {
                Icon(glyph: $Icons.layers, size: 16dp, color: null, a11y: .decorative)
                Icon(glyph: $Icons.settings, size: 16dp, color: null, a11y: .decorative)
                Icon(glyph: $Icons.terminal, size: 16dp, color: null, a11y: .decorative)
                Icon(glyph: $Icons.sparkles, size: 16dp, color: null, a11y: .decorative)
            }
            Select(
                key: "rich_select",
                label: "Deployment Region",
                value <=> selected,
                open <=> select_open,
                virtualized: true,
                variable_height: true,
                rich_adapter: rich_options,
                max_popup_height: 360dp,
            )
        }
        col(w: 1fr, h: 100%) {
            CommandPalette(
                key: "rich_palette",
                query <=> query,
                open <=> palette_open,
                presentation: .Embedded,
                show_trigger: false,
                show_footer_hints: false,
                virtualized: true,
                variable_height: true,
                adapter: commands,
                results_height: 340dp,
            )
        }
    }
}
"#
}

fn log_entry_value(index: usize) -> UiValue {
    let key = (index + 1) as u64;
    let is_stack_trace = index.is_multiple_of(3);
    // LogSeverity enum discriminants: Info = 0, Warning = 1, Error = 2, Success = 3.
    let level: u64 = if is_stack_trace { 2 } else { 0 };
    let message = if is_stack_trace {
        format!(
            "Unhandled shader pipeline panic while binding descriptor set #{index} in pass::deferred_lighting"
        )
    } else {
        format!("Compiled chunk #{index} in 1.2ms")
    };
    let detail = if is_stack_trace {
        format!(
            "  at fret_wgpu::pipeline::bind_group (pipeline.rs:412)\n  at fret_wgpu::pass::execute_draw_list (pass.rs:198)\n  at fret_host::shell::present_frame (window.rs:744)\n  cause: dynamic height row #{index} stack trace line 4\n  hint: verify virtual row bounds converge on frame 0"
        )
    } else {
        String::new()
    };
    record([
        ("id", key.into()),
        (
            "time",
            format!("12:{:02}:{:02}", (index / 60) % 60, index % 60).into(),
        ),
        ("level", level.into()),
        ("level_label", UiValue::Null),
        ("message", message.into()),
        ("repeats", 1i64.into()),
        ("detail", detail.into()),
    ])
}

fn assert_no_overlapping_direct_rows(ui: &FretTester, viewport: NodeId) {
    let mut rects: Vec<(f32, f32)> = ui
        .tree
        .children(viewport)
        .iter()
        .filter_map(|&child| ui.tree.local_bounds(child))
        .filter(|rect| rect.height > 0.0)
        .map(|rect| (rect.y, rect.y + rect.height))
        .collect();
    rects.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(
        !rects.is_empty(),
        "expected materialized virtual rows in viewport {viewport:?}"
    );
    for pair in rects.windows(2) {
        assert!(
            pair[0].1 <= pair[1].0 + 0.5,
            "overlapping virtual rows detected: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }
}

fn has_glyph_draws(ui: &FretTester) -> bool {
    ui.draw_list()
        .commands()
        .iter()
        .any(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
}

fn find_scroll_viewports(ui: &FretTester, root: NodeId) -> Vec<NodeId> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if ui.tree.scroll_axes(node)[1] && !ui.tree.children(node).is_empty() {
            found.push(node);
        }
        stack.extend(ui.tree.children(node).iter().copied().rev());
    }
    found
}

fn find_scroll_viewport(ui: &FretTester, root: NodeId) -> NodeId {
    find_scroll_viewports(ui, root)
        .into_iter()
        .next()
        .expect("expected a vertical scroll viewport with virtual children")
}

fn find_virtual_row_by_key(ui: &FretTester, viewport: NodeId, key: u64) -> Option<NodeId> {
    let mount = ui.mounted()?;
    ui.tree.children(viewport).iter().copied().find(|&child| {
        matches!(
            mount.virtual_item_key(&ui.tree, child),
            Some(VirtualItemKey::Row(ValueKey::U64(id))) if *id == key
        )
    })
}

fn first_visible_row_key(ui: &FretTester, viewport: NodeId) -> (u64, NodeId, f32) {
    let mount = ui.mounted().expect("mounted scene");
    let vp_rect = ui
        .tree
        .visual_bounds(viewport)
        .expect("viewport visual bounds");
    let mut best: Option<(u64, NodeId, f32)> = None;
    for &child in ui.tree.children(viewport) {
        let Some(VirtualItemKey::Row(ValueKey::U64(id))) = mount.virtual_item_key(&ui.tree, child)
        else {
            continue;
        };
        let Some(rect) = ui.tree.visual_bounds(child) else {
            continue;
        };
        if rect.height <= 0.0 || rect.y + rect.height <= vp_rect.y + 1.0 {
            continue;
        }
        if best.is_none_or(|(_, _, y)| rect.y < y) {
            best = Some((*id, child, rect.y));
        }
    }
    best.expect("expected a visible virtual row inside viewport")
}

fn find_text_containing(ui: &FretTester, needle: &str) -> NodeId {
    ui.tree
        .node_ids()
        .find(|&id| {
            matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s.contains(needle))
                && ui
                    .tree
                    .visual_bounds(id)
                    .is_some_and(|b| b.width > 0.0 && b.height > 0.0)
        })
        .unwrap_or_else(|| panic!("expected visible text containing {needle:?}"))
}

fn mount_compiled_scene(
    module: std::sync::Arc<CompiledModule>,
    context: &str,
    size: [u32; 2],
    scale: f32,
    font_scale: f32,
    adapters: VirtualAdapters,
) -> FretTester {
    let viewport = ViewportMetrics::new(size.map(|p| p as f32));
    let env = SurfaceEnvironment::new(viewport, 96.0 * scale, scale)
        .with_font_scale(font_scale)
        .with(|env| env.reduced_motion = Some(true));
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, Direction::Ltr);
    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        viewport.size().into(),
        store,
        MountOptions::default().with(|options| {
            options.track_changes = true;
            options.environment = EnvironmentScope::Initial(env);
            options.virtual_adapters = Some(adapters);
        }),
    )
    .expect(context);
    ui.set_environment(env);
    ui.tree.set_reduced_motion(true);
    pin_fonts(&mut ui, APP_FONTS);
    ui
}

fn pump_to_parked(ui: &mut FretTester) -> WakeDemand {
    let mut wake = ui.pump_until_settled().unwrap().wake();
    for _ in 0..8 {
        if wake == WakeDemand::Parked {
            break;
        }
        wake = ui.pump(Duration::from_millis(250)).unwrap().wake();
    }
    wake
}

fn bundle_icon_ids(module: &CompiledModule) -> Vec<u32> {
    let bundle = module.bundle().expect("compiled bundle");
    let ids: Vec<u32> = (0..bundle.asset_count())
        .filter(|&id| bundle.asset(id).is_some_and(|asset| asset.kind() == 1))
        .collect();
    assert!(
        !ids.is_empty(),
        "expected compiled icon assets in rich picker bundle"
    );
    ids
}

#[test]
fn plan79_log_console_variable_scroll_filmstrip() {
    let module = compile_scene(log_console_source(), "plan79_log_console");
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..260usize).collect(),
        VirtualRowSize::Estimated(28.0),
        |&index| ValueKey::U64((index + 1) as u64),
        |&index| Some(log_entry_value(index)),
    );
    let mut last_visible: Range<usize> = 198..214;
    adapter.set_visible(last_visible.clone()).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("plan79.logs", adapter.snapshot().unwrap())
        .unwrap();

    let mut ui = mount_compiled_scene(module, "plan79_log_console", LOG_SIZE, 1.0, 1.0, adapters);
    let first = ui.pump(Duration::ZERO).unwrap();
    assert_eq!(first.wake(), WakeDemand::Parked);
    assert_eq!(ui.store.evaluation_faults(), Default::default());
    let scroller = find_scroll_viewport(&ui, ui.root());
    assert_no_overlapping_direct_rows(&ui, scroller);

    // Jump to row 200 and establish a settled reading anchor.
    let anchor_start_y = 200.0 * 24.0;
    assert!(
        ui.tree
            .set_scroll_offset_for_reveal_f64(scroller, [0.0, anchor_start_y])
    );
    assert_eq!(
        pump_to_parked(&mut ui),
        WakeDemand::Parked,
        "post-jump must park; wake_snapshot={:?} scroll={:?}",
        ui.tree
            .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns()),
        ui.tree.scroll_offset_f64(scroller)
    );
    let mut observed_tall_row = false;

    // Scroll upward across 8 filmstrip frames revealing unmeasured tall stack-trace rows above.
    for frame_idx in 0..8usize {
        let (anchor_key, _, anchor_visual_before) = first_visible_row_key(&ui, scroller);
        let start = 196usize.saturating_sub(frame_idx * 2);
        let end = (start + 18).min(260);
        let current_scroll = ui.tree.scroll_offset_f64(scroller)[1];
        let step_scroll = (current_scroll - 24.0).max(0.0);
        let user_scroll_delta = current_scroll - step_scroll;
        assert!(
            ui.tree
                .set_scroll_offset_for_reveal_f64(scroller, [0.0, step_scroll])
        );
        let next_visible = start..end;
        if next_visible != last_visible {
            adapter.set_visible(next_visible.clone()).unwrap();
            let next = adapter.snapshot().unwrap();
            ui.with_mount(|_, _, _, mount| mount.stage_virtual_adapter("plan79.logs", next))
                .unwrap()
                .unwrap();
            last_visible = next_visible;
        }
        // Frame 0 immediately after scroll + adapter update must converge with 0 overlap and 0.0px anchor jump!
        let _ = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.store.evaluation_faults(), Default::default());
        assert_no_overlapping_direct_rows(&ui, scroller);
        assert!(has_glyph_draws(&ui));

        let anchor_node = find_virtual_row_by_key(&ui, scroller, anchor_key).unwrap_or_else(|| {
            panic!("frame {frame_idx}: business key {anchor_key} disappeared during upward scroll")
        });
        let anchor_visual_after = ui
            .tree
            .visual_bounds(anchor_node)
            .expect("anchor visual bounds")
            .y;
        let anchor_jump = (anchor_visual_after - anchor_visual_before) - user_scroll_delta as f32;
        assert!(
            anchor_jump.abs() <= 0.05,
            "frame {frame_idx}: expected 0.0px anchor delta for key {anchor_key}, got {anchor_jump:.3}px (before={anchor_visual_before}, after={anchor_visual_after}, scroll_delta={user_scroll_delta})"
        );
        for &child in ui.tree.children(scroller) {
            if let Some(bounds) = ui.tree.local_bounds(child)
                && bounds.height > 60.0
            {
                observed_tall_row = true;
            }
        }
        let sample_text = find_text_containing(&ui, "pass::deferred_lighting");
        let text_bounds = required_bounds(&ui, sample_text);
        assert!(
            text_bounds.width > 40.0 && text_bounds.height >= 6.0,
            "frame {frame_idx}: unexpected log text bounds {text_bounds:?}"
        );

        let capture = capture_gpu(&ui, LOG_SIZE).expect("GPU capture for LogConsole filmstrip");
        assert_eq!(capture.image.size(), LOG_SIZE);
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        save_fixture_capture(
            &capture.image,
            &format!("plan79-log-console-frame-{frame_idx}.png"),
        );
        // Scrollbar hover fade-out timer settles deterministically back to Parked with zero drift.
        assert_eq!(
            pump_to_parked(&mut ui),
            WakeDemand::Parked,
            "frame {frame_idx} must settle deterministically to Parked"
        );
    }
    assert!(
        observed_tall_row,
        "expected at least one multi-line stack-trace row taller than 60px during filmstrip"
    );
}

#[test]
fn plan79_select_rich_virtual_filmstrip() {
    let module = compile_scene(rich_picker_source(), "plan79_rich_pickers");
    let icon_ids = bundle_icon_ids(&module);

    let select_icons = icon_ids.clone();
    let mut select_adapter = KeyedVecAdapter::new(
        1,
        (0..120usize).collect(),
        VirtualRowSize::Estimated(36.0),
        |&index| ValueKey::U64((index + 1) as u64),
        move |&index| {
            let desc = if index % 2 == 0 {
                format!(
                    "Multi-region active cluster #{index} with automatic failover across availability zones and low-latency routing."
                )
            } else {
                format!("Standard edge node #{index}")
            };
            let icon_id = select_icons[index % select_icons.len()] as u64;
            Some(record([
                ("id", ((index + 1) as u64).into()),
                ("label", format!("Region cluster #{index}").into()),
                ("disabled", false.into()),
                ("icon", UiValue::U64(icon_id)),
                ("description", desc.into()),
            ]))
        },
    );
    select_adapter.set_visible(0..10).unwrap();

    let cmd_icons = icon_ids;
    let mut cmd_adapter = KeyedVecAdapter::new(
        1,
        (0..120usize).collect(),
        VirtualRowSize::Estimated(44.0),
        |&index| ValueKey::U64((index + 1) as u64),
        move |&index| {
            let detail = if index % 2 == 0 {
                format!(
                    "Rebuild virtualized shader cache and re-measure dynamic row bounds for scene #{index} across active viewports."
                )
            } else {
                format!("Quick action #{index}")
            };
            let icon_id = cmd_icons[index % cmd_icons.len()] as u64;
            Some(record([
                ("id", ((index + 1) as u64).into()),
                ("label", format!("Command action #{index}").into()),
                ("disabled", (index % 5 == 4).into()),
                ("shortcut", "Ctrl+Shift+P".into()),
                ("detail", detail.into()),
                (
                    "disabled_reason",
                    if index % 5 == 4 {
                        "Unavailable while GPU capture is active".into()
                    } else {
                        UiValue::Null
                    },
                ),
                ("icon", UiValue::U64(icon_id)),
                ("keywords", UiValue::Null),
                ("always_visible", false.into()),
                ("has_submenu", false.into()),
            ]))
        },
    );
    cmd_adapter.set_visible(0..10).unwrap();

    for (tag, scale, font_scale) in [("1x", 1.0_f32, 1.0_f32), ("1_5x", 1.5_f32, 1.5_f32)] {
        let physical_size = [
            (PICKER_SIZE[0] as f32 * scale).round() as u32,
            (PICKER_SIZE[1] as f32 * scale).round() as u32,
        ];
        let mut adapters = VirtualAdapters::default();
        adapters
            .insert("plan79.select", select_adapter.snapshot().unwrap())
            .unwrap();
        adapters
            .insert("plan79.commands", cmd_adapter.snapshot().unwrap())
            .unwrap();

        let mut ui = mount_compiled_scene(
            std::sync::Arc::clone(&module),
            "plan79_rich_pickers",
            PICKER_SIZE,
            scale,
            font_scale,
            adapters,
        );
        let result = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(
            result.wake(),
            WakeDemand::Parked,
            "{tag} must park on frame 1"
        );
        assert_eq!(ui.store.evaluation_faults(), Default::default());
        assert!(has_glyph_draws(&ui));
        assert!(
            !ui.draw_list().icons().is_empty(),
            "{tag}: expected real icons rendered in rich Select and CommandPalette"
        );
        let select_text = find_text_containing(&ui, "Region cluster #0");
        let cmd_text = find_text_containing(&ui, "Command action #0");
        let select_bounds = required_bounds(&ui, select_text);
        let cmd_bounds = required_bounds(&ui, cmd_text);
        assert!(
            select_bounds.width > 40.0 && select_bounds.height >= 8.0,
            "{tag}: select option bounds {select_bounds:?}"
        );
        assert!(
            cmd_bounds.width > 40.0 && cmd_bounds.height >= 8.0,
            "{tag}: command option bounds {cmd_bounds:?}"
        );
        let viewports = find_scroll_viewports(&ui, ui.root());
        assert!(
            viewports.len() >= 2,
            "{tag}: expected both Select and CommandPalette scroll viewports, got {}",
            viewports.len()
        );
        for vp in viewports {
            assert_no_overlapping_direct_rows(&ui, vp);
        }

        let capture =
            capture_gpu(&ui, physical_size).expect("GPU capture for rich virtual pickers");
        assert_eq!(capture.image.size(), physical_size);
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        save_fixture_capture(
            &capture.image,
            &format!("plan79-rich-virtual-pickers-{tag}.png"),
        );
    }
}
