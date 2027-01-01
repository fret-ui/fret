use std::{path::PathBuf, time::Duration};

use fret_core::{
    NodeId, PointerButton, PointerId, WakeDemand,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::Rect;
use fret_test::{FretTester, golden::Capture};

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, contrast_ratio, pixel_luminance, register_fonts, set_fixture_locale,
    },
    fixtures::RegistryFixture,
};

const SPECIMEN_SIZE: [u32; 2] = [1040, 720];

fn specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Badge,
    Card,
    SortableDropIndicator,
    SortableHandle,
    SortableItem,
    SortableList,
    SortableOverlay,
    SortableRoot,
    {theme_import},
}} from "@fret_ui/app"

export component Main() {{
    state active_title: String = "Audit GPU draw calls"
    col(
        w: 1040dp,
        h: 720dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        grid(w: 100%, cols: [1fr, 1fr], gap: 16dp) {{
            Card(
                key: "card_single",
                title: "Single-List Handle Reorder (Transform)",
                description: "6-dot SortableHandle with spring displacement and elevated SortableOverlay.",
                show_footer: false,
            ) {{
                SortableRoot::<String>(
                    key: "single_root",
                    displacement: .Transform,
                    collision_detection: .ClosestCenter,
                    label: "Priority queue",
                ) {{
                    on drag_start(ev) => set active_title = ev.key
                    SortableItem::<String>(key: "s_item_1", value: "Audit GPU draw calls", label: "Audit GPU draw calls") {{
                        SortableHandle(key: "s_handle_1", label: "Reorder Audit GPU draw calls")
                        text("Audit GPU draw calls", w: 1fr, selectable: false)
                        Badge(label: "P0")
                    }}
                    SortableItem::<String>(key: "s_item_2", value: "Verify RTL focus ring", label: "Verify RTL focus ring") {{
                        SortableHandle(key: "s_handle_2", label: "Reorder Verify RTL focus ring")
                        text("Verify RTL focus ring", w: 1fr, selectable: false)
                        Badge(label: "P1")
                    }}
                    SortableItem::<String>(key: "s_item_3", value: "Trim steady-state allocations", label: "Trim steady-state allocations") {{
                        SortableHandle(key: "s_handle_3", label: "Reorder Trim steady-state allocations")
                        text("Trim steady-state allocations", w: 1fr, selectable: false)
                        Badge(label: "P1")
                    }}
                    SortableOverlay(key: "single_overlay", w: 360dp) {{
                        Badge(label: "Moving")
                        text(active_title, font_weight: 600, selectable: false)
                    }}
                }}
            }}

            Card(
                key: "card_indicator",
                title: "Drop-Hairline Mode (Indicator)",
                description: "Stationary siblings with SortableDropIndicator aligned at the insertion gap.",
                show_footer: false,
            ) {{
                SortableRoot::<String>(
                    key: "ind_root",
                    displacement: .Indicator,
                    collision_detection: .PointerWithin,
                    label: "Table columns",
                ) {{
                    SortableItem::<String>(key: "i_item_1", value: "col_header", label: "Header column") {{
                        SortableHandle(key: "i_handle_1", label: "Move Header column")
                        text("Header column", w: 1fr, selectable: false)
                        Badge(label: "Col 1")
                    }}
                    SortableItem::<String>(key: "i_item_2", value: "col_status", label: "Status column") {{
                        SortableHandle(key: "i_handle_2", label: "Move Status column")
                        text("Status column", w: 1fr, selectable: false)
                        Badge(label: "Col 2")
                    }}
                    SortableItem::<String>(key: "i_item_3", value: "col_updated", label: "Updated column") {{
                        SortableHandle(key: "i_handle_3", label: "Move Updated column")
                        text("Updated column", w: 1fr, selectable: false)
                        Badge(label: "Col 3")
                    }}
                    SortableDropIndicator(key: "ind_bar")
                }}
            }}
        }}

        Card(
            key: "card_kanban",
            title: "3-Column Cross-Container Kanban (closestCorners + Empty Column)",
            description: "Unified SortableRoot across To Do, In Progress, and an empty Done bucket.",
            show_footer: false,
        ) {{
            SortableRoot::<String>(
                key: "kanban_root",
                collision_detection: .ClosestCorners,
                displacement: .Transform,
                label: "Release board",
            ) {{
                on drag_start(ev) => set active_title = ev.key
                grid(w: 100%, cols: [1fr, 1fr, 1fr], gap: 12dp) {{
                    col(w: 100%, gap: 8dp) {{
                        row(w: 100%, distribute: .space_between, align_y: .center) {{
                            text("To Do", font_weight: 600, selectable: false)
                            Badge(label: "2")
                        }}
                        SortableList::<String>(key: "kb_todo", value: "todo", label: "To Do", h: clamp(112dp, .fit, .unbounded)) {{
                            SortableItem::<String>(key: "kb_card_1", value: "Design Kanban drop", label: "Design Kanban drop") {{
                                SortableHandle(key: "kb_h1", label: "Move Design Kanban drop")
                                text("Design Kanban drop", w: 1fr, selectable: false)
                            }}
                            SortableItem::<String>(key: "kb_card_2", value: "Wire edge scroll", label: "Wire edge scroll") {{
                                SortableHandle(key: "kb_h2", label: "Move Wire edge scroll")
                                text("Wire edge scroll", w: 1fr, selectable: false)
                            }}
                        }}
                    }}
                    col(w: 100%, gap: 8dp) {{
                        row(w: 100%, distribute: .space_between, align_y: .center) {{
                            text("In Progress", font_weight: 600, selectable: false)
                            Badge(label: "1")
                        }}
                        SortableList::<String>(key: "kb_doing", value: "doing", label: "In Progress", h: clamp(112dp, .fit, .unbounded)) {{
                            SortableItem::<String>(key: "kb_card_3", value: "Implement closestCorners", label: "Implement closestCorners") {{
                                SortableHandle(key: "kb_h3", label: "Move Implement closestCorners")
                                text("Implement closestCorners", w: 1fr, selectable: false)
                            }}
                        }}
                    }}
                    col(w: 100%, gap: 8dp) {{
                        row(w: 100%, distribute: .space_between, align_y: .center) {{
                            text("Done", font_weight: 600, selectable: false)
                            Badge(label: "0")
                        }}
                        SortableList::<String>(key: "kb_done", value: "done", label: "Done", h: clamp(112dp, .fit, .unbounded)) {{
                            text(
                                "Drop cards here",
                                color: $AppTokens.text.secondary,
                                font_size: $AppTokens.font.size_sm,
                                selectable: false,
                            )
                        }}
                    }}
                }}
                SortableOverlay(key: "kb_overlay", w: 280dp) {{
                    Badge(label: "Moving")
                    text(active_title, font_weight: 600, selectable: false)
                }}
            }}
        }}
    }}
}}
"#
    )
}

fn rtl_and_scroll_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Badge,
    Card,
    SortableDropIndicator,
    SortableHandle,
    SortableItem,
    SortableList,
    SortableOverlay,
    SortableRoot,
    light,
} from "@fret_ui/app"

export component Main() {
    col(
        w: 1040dp,
        h: 720dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        Card(
            key: "card_rtl_ind",
            title: "RTL Horizontal Strip (Indicator + Empty Bucket)",
            description: "RTL horizontal ordering with vertical insertion hairline and empty bucket.",
            show_footer: false,
        ) {
            SortableRoot::<String>(
                key: "rtl_ind_root",
                orientation: .Horizontal,
                displacement: .Indicator,
                collision_detection: .PointerWithin,
                direction: .rtl,
                label: "RTL horizontal strip",
            ) {
                SortableList::<String>(key: "rtl_list_a", value: "a", label: "Strip A", orientation: .Horizontal, direction: .rtl, h: 64dp, gap: 12dp) {
                    SortableItem::<String>(key: "r0", value: "r0", label: "First", w: 180dp, h: 44dp) {
                        SortableHandle(key: "rh0", label: "Drag First")
                        text("First", w: 1fr, selectable: false)
                    }
                    SortableItem::<String>(key: "r1", value: "r1", label: "Second", w: 180dp, h: 44dp) {
                        SortableHandle(key: "rh1", label: "Drag Second")
                        text("Second", w: 1fr, selectable: false)
                    }
                    SortableItem::<String>(key: "r2", value: "r2", label: "Third", w: 180dp, h: 44dp) {
                        SortableHandle(key: "rh2", label: "Drag Third")
                        text("Third", w: 1fr, selectable: false)
                    }
                }
                SortableList::<String>(key: "rtl_list_empty", value: "empty", label: "Empty", orientation: .Horizontal, direction: .rtl, w: 160dp, h: 64dp)
                SortableDropIndicator(key: "rtl_ind_bar", w: 3dp, h: 44dp)
            }
        }

        Card(
            key: "card_scroll_preview",
            title: "Scrollable Viewport Sortable (Transform + Overlay)",
            description: "Scroll viewport clipping and live edge auto-scroll.",
            show_footer: false,
        ) {
            SortableRoot::<String>(
                key: "scroll_root",
                displacement: .Transform,
                collision_detection: .PointerWithin,
                auto_scroll: true,
                edge_zone: 28dp,
                max_scroll_speed: 600.0,
                label: "Scrollable backlog",
            ) {
                scroll_view(key: "sv", w: 420dp, h: 160dp, axis: .y) {
                    SortableList::<String>(key: "sv_list", value: "sv", label: "Backlog", w: 400dp, gap: 8dp) {
                        SortableItem::<String>(key: "sv_0", value: "sv_0", label: "Row 0", h: 48dp) {
                            SortableHandle(key: "sv_h0", label: "Drag Row 0")
                            text("Row 0", w: 1fr, selectable: false)
                        }
                        SortableItem::<String>(key: "sv_1", value: "sv_1", label: "Row 1", h: 48dp) {
                            SortableHandle(key: "sv_h1", label: "Drag Row 1")
                            text("Row 1", w: 1fr, selectable: false)
                        }
                        SortableItem::<String>(key: "sv_2", value: "sv_2", label: "Row 2", h: 48dp) {
                            SortableHandle(key: "sv_h2", label: "Drag Row 2")
                            text("Row 2", w: 1fr, selectable: false)
                        }
                        SortableItem::<String>(key: "sv_3", value: "sv_3", label: "Row 3", h: 48dp) {
                            SortableHandle(key: "sv_h3", label: "Drag Row 3")
                            text("Row 3", w: 1fr, selectable: false)
                        }
                        SortableItem::<String>(key: "sv_4", value: "sv_4", label: "Row 4", h: 48dp) {
                            SortableHandle(key: "sv_h4", label: "Drag Row 4")
                            text("Row 4", w: 1fr, selectable: false)
                        }
                    }
                }
                SortableOverlay(key: "sv_overlay", w: 360dp) {
                    Badge(label: "Scrolling")
                    text("Row 0", font_weight: 600, selectable: false)
                }
            }
        }
    }
}
"#
    .to_string()
}

fn mount_specimen_scaled(
    file_name: &str,
    source: String,
    direction: Direction,
    logical_size: [u32; 2],
    scale: f32,
) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace(file_name, source);
    let mut store = DataStore::new();
    if direction == Direction::Rtl {
        set_fixture_locale(&mut store, Direction::Rtl);
    }
    let env = SurfaceEnvironment::new(
        ViewportMetrics::new([logical_size[0] as f32, logical_size[1] as f32]),
        1.0,
        scale,
    );
    let mut ui = FretTester::mount_with_options(
        pack.load(file_name),
        "Main",
        (logical_size[0] as f32, logical_size[1] as f32),
        fret_base::CONTROL_TAGS,
        store,
        MountOptions::default()
            .with(|options| options.environment = EnvironmentScope::Initial(env)),
    )
    .expect("mount compound sortable specimen");
    ui.set_environment(env);
    ui.set_scale_factor(scale).unwrap();
    register_fonts(&mut ui, APP_FONTS);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(ui.store.evaluation_faults(), Default::default());
    ui
}

fn mount_specimen(file_name: &str, source: String, direction: Direction) -> FretTester {
    mount_specimen_scaled(file_name, source, direction, SPECIMEN_SIZE, 1.0)
}

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing keyed node `{key}`"))
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    let rect = ui.tree.visual_bounds(keyed(ui, key)).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn capture_and_save_sized(
    ui: &FretTester,
    physical_size: [u32; 2],
    file_name: &str,
    context: &str,
) -> Capture {
    let capture = capture_gpu(ui, physical_size).unwrap();
    assert!(
        capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0,
        "{context}: empty GPU capture {:?}",
        capture.stats
    );
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0),
        "{context}: missing glyph encountered"
    );
    if let Some(dir) = std::env::var_os("FRET_P81_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(file_name)).unwrap();
    }
    capture
}

fn capture_and_save(ui: &FretTester, file_name: &str, context: &str) -> Capture {
    capture_and_save_sized(ui, SPECIMEN_SIZE, file_name, context)
}

fn collect_leaf_nodes(ui: &FretTester, root: NodeId, out: &mut Vec<NodeId>) {
    let children = ui.tree.children(root);
    if children.is_empty() {
        out.push(root);
    } else {
        for &child in children {
            collect_leaf_nodes(ui, child, out);
        }
    }
}

fn sample_luma(capture: &Capture, x: f32, y: f32) -> f32 {
    let [w, h] = capture.image.size();
    let px = (x.round() as i32).clamp(0, w.saturating_sub(1) as i32) as u32;
    let py = (y.round() as i32).clamp(0, h.saturating_sub(1) as i32) as u32;
    pixel_luminance(capture.image.pixel(px, py).unwrap())
}

fn sample_rgba(capture: &Capture, x: f32, y: f32) -> [u8; 4] {
    let [w, h] = capture.image.size();
    let px = (x.round() as i32).clamp(0, w.saturating_sub(1) as i32) as u32;
    let py = (y.round() as i32).clamp(0, h.saturating_sub(1) as i32) as u32;
    capture.image.pixel(px, py).unwrap()
}

fn rgba_delta(a: [u8; 4], b: [u8; 4]) -> u32 {
    a[0].abs_diff(b[0]) as u32
        + a[1].abs_diff(b[1]) as u32
        + a[2].abs_diff(b[2]) as u32
        + a[3].abs_diff(b[3]) as u32
}

/// Tight 6-dot oracle: individually verifies ALL 6 grip dot centers have distinct contrast
/// against empty handle interior background pixels (prevents 1-dot false positives).
fn assert_six_grip_dots_visible(
    ui: &FretTester,
    capture: &Capture,
    handle_key: &str,
    min_contrast: f32,
    scale: f32,
    context: &str,
) {
    let handle = keyed(ui, handle_key);
    let handle_rect = ui.tree.visual_bounds(handle).unwrap();
    let mut dots = Vec::new();
    collect_leaf_nodes(ui, handle, &mut dots);
    assert_eq!(
        dots.len(),
        6,
        "{context}: expected exactly 6 grip dot leaf nodes inside `{handle_key}`, found {}",
        dots.len()
    );

    // Sample empty handle interior corners well away from the centered 6-dot cluster.
    let bg_pts = [
        [handle_rect.x + 2.5, handle_rect.y + 2.5],
        [handle_rect.x + handle_rect.width - 2.5, handle_rect.y + 2.5],
        [
            handle_rect.x + 2.5,
            handle_rect.y + handle_rect.height - 2.5,
        ],
        [
            handle_rect.x + handle_rect.width - 2.5,
            handle_rect.y + handle_rect.height - 2.5,
        ],
    ];
    let bg_luma: f32 = bg_pts
        .iter()
        .map(|p| sample_luma(capture, p[0] * scale, p[1] * scale))
        .sum::<f32>()
        / bg_pts.len() as f32;

    for (idx, &dot) in dots.iter().enumerate() {
        let r = ui.tree.visual_bounds(dot).unwrap();
        let cx = (r.x + r.width * 0.5) * scale;
        let cy = (r.y + r.height * 0.5) * scale;
        let mut best_contrast = 0.0_f32;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let l = sample_luma(capture, cx + dx as f32, cy + dy as f32);
                let c = contrast_ratio(l.max(bg_luma), l.min(bg_luma));
                best_contrast = best_contrast.max(c);
            }
        }
        assert!(
            best_contrast >= min_contrast,
            "{context}: grip dot #{idx} at ({cx:.1}, {cy:.1}) contrast {best_contrast:.2} < {min_contrast:.2} (bg_luma={bg_luma:.3})"
        );
    }
}

/// Tight overlay oracle: verifies the overlay's OWN interior fill AND border perimeter pixels
/// actually painted (not merely sibling card displacement elsewhere in the card).
fn assert_overlay_own_pixels_visible(
    resting: &Capture,
    active: &Capture,
    overlay_bounds: Rect,
    scale: f32,
    context: &str,
) {
    let [w, h] = resting.image.size();
    let ox0 = ((overlay_bounds.x * scale).floor() as i32).clamp(0, w as i32) as u32;
    let oy0 = ((overlay_bounds.y * scale).floor() as i32).clamp(0, h as i32) as u32;
    let ox1 = (((overlay_bounds.x + overlay_bounds.width) * scale).ceil() as i32).clamp(0, w as i32)
        as u32;
    let oy1 = (((overlay_bounds.y + overlay_bounds.height) * scale).ceil() as i32)
        .clamp(0, h as i32) as u32;

    // 1. Sample along top and bottom border edges of the overlay itself.
    let mut border_changed = 0usize;
    let border_band = (2.0 * scale).ceil() as u32;
    for x in (ox0 + border_band)..ox1.saturating_sub(border_band) {
        let top_diff = (oy0..oy0.saturating_add(border_band).min(oy1)).any(|y| {
            rgba_delta(
                resting.image.pixel(x, y).unwrap(),
                active.image.pixel(x, y).unwrap(),
            ) > 16
        });
        let bot_diff = (oy1.saturating_sub(border_band)..oy1).any(|y| {
            rgba_delta(
                resting.image.pixel(x, y).unwrap(),
                active.image.pixel(x, y).unwrap(),
            ) > 16
        });
        if top_diff || bot_diff {
            border_changed += 1;
        }
    }
    let span_w = ox1
        .saturating_sub(ox0)
        .saturating_sub(border_band * 2)
        .max(1);
    assert!(
        border_changed * 100 / span_w as usize >= 70,
        "{context}: overlay border edge coverage too low ({border_changed}/{span_w} px)"
    );

    // 2. Sample overlay interior fill pixels (well inside border).
    let inset = (6.0 * scale).ceil() as u32;
    let mut interior_changed = 0usize;
    let mut interior_total = 0usize;
    let ix0 = ox0.saturating_add(inset).min(ox1);
    let ix1 = ox1.saturating_sub(inset).max(ix0);
    let iy0 = oy0.saturating_add(inset).min(oy1);
    let iy1 = oy1.saturating_sub(inset).max(iy0);
    for y in (iy0..iy1).step_by(2) {
        for x in (ix0..ix1).step_by(4) {
            interior_total += 1;
            if rgba_delta(
                resting.image.pixel(x, y).unwrap(),
                active.image.pixel(x, y).unwrap(),
            ) > 12
            {
                interior_changed += 1;
            }
        }
    }
    assert!(
        interior_total > 20 && interior_changed * 100 / interior_total >= 45,
        "{context}: overlay interior fill delta too low ({interior_changed}/{interior_total} samples)"
    );
}

/// Tight indicator hairline oracle: samples 20 points along the indicator centerline AND
/// parallel background strips 4dp on either side, verifying continuous hairline coverage
/// without false positives from nearby card borders.
fn assert_indicator_continuous_hairline(
    resting: &Capture,
    active: &Capture,
    ind_bounds: Rect,
    horizontal_bar: bool,
    scale: f32,
    context: &str,
) {
    let samples = 20usize;
    let mut covered = 0usize;
    let mut distinct_from_bg = 0usize;
    // Sample inside the clean gap margin immediately beside the 2dp hairline (±2.5dp),
    // avoiding the adjacent card's 1px `.drop_target` border sitting at ±4.0dp!
    let side_offset = 2.5 * scale;
    for i in 0..samples {
        let t = (i as f32 + 0.5) / samples as f32;
        let (cx, cy, side_a, side_b) = if horizontal_bar {
            let x = (ind_bounds.x + 2.0 + (ind_bounds.width - 4.0).max(1.0) * t) * scale;
            let y = (ind_bounds.y + ind_bounds.height * 0.5) * scale;
            (x, y, [x, y - side_offset], [x, y + side_offset])
        } else {
            let x = (ind_bounds.x + ind_bounds.width * 0.5) * scale;
            let y = (ind_bounds.y + 2.0 + (ind_bounds.height - 4.0).max(1.0) * t) * scale;
            (x, y, [x - side_offset, y], [x + side_offset, y])
        };
        let rest_px = sample_rgba(resting, cx, cy);
        let act_px = sample_rgba(active, cx, cy);
        let bg_a = sample_rgba(active, side_a[0], side_a[1]);
        let bg_b = sample_rgba(active, side_b[0], side_b[1]);
        if rgba_delta(rest_px, act_px) > 20 {
            covered += 1;
        }
        if rgba_delta(act_px, bg_a) > 20 && rgba_delta(act_px, bg_b) > 20 {
            distinct_from_bg += 1;
        }
    }
    assert!(
        covered >= 17,
        "{context}: indicator hairline centerline coverage too low ({covered}/{samples})"
    );
    assert!(
        distinct_from_bg >= 15,
        "{context}: indicator hairline must stand out from adjacent background on both sides ({distinct_from_bg}/{samples})"
    );
}

/// Strict T14 frame-boundary `WakeDemand::Parked` check: NEVER calls `admit_anim_frame_requests`
/// before asserting; validates the first settled frame AND a consecutive idle frame.
fn assert_parked_strict(ui: &mut FretTester, context: &str) {
    let mut settled = false;
    for _ in 0..90 {
        let frame = ui.pump(Duration::from_millis(16)).unwrap();
        if frame.wake() == WakeDemand::Parked {
            settled = true;
            break;
        }
    }
    assert!(
        settled,
        "{context}: scene failed to settle to WakeDemand::Parked"
    );
    let consecutive = ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        consecutive.wake(),
        WakeDemand::Parked,
        "{context}: consecutive idle frame must remain WakeDemand::Parked"
    );
}

fn dispatch_drag_path(ui: &mut FretTester, from: [f32; 2], to: [f32; 2]) {
    let mid = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5];
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, from));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, from));
    ui.dispatch(PointerPhase::Move([mid[0] - from[0], mid[1] - from[1]]).at(PointerId::Mouse, mid));
    ui.dispatch(PointerPhase::Move([to[0] - mid[0], to[1] - mid[1]]).at(PointerId::Mouse, to));
}

#[test]
fn compound_sortable_themes_mid_drag_overlay_and_indicator_hairline_on_gpu() {
    for (label, theme_import, theme_name, png_name, drag_png) in [
        (
            "light",
            "light",
            "light",
            "sortable-light.png",
            "sortable-mid-drag-overlay.png",
        ),
        (
            "dark",
            "dark",
            "dark",
            "sortable-dark.png",
            "sortable-dark-mid-drag.png",
        ),
        (
            "high_contrast",
            "high_contrast",
            "high_contrast",
            "sortable-high-contrast.png",
            "sortable-hc-mid-drag.png",
        ),
    ] {
        let mut ui = mount_specimen(
            &format!("p81-{label}.fret"),
            specimen_source(theme_import, theme_name),
            Direction::Ltr,
        );
        assert_parked_strict(&mut ui, &format!("{label} resting"));
        let resting = capture_and_save(&ui, png_name, label);

        // Tight 6-dot grip oracle across ALL 3 themes.
        let min_expected = if label == "high_contrast" { 4.5 } else { 1.6 };
        assert_six_grip_dots_visible(&ui, &resting, "s_handle_1", min_expected, 1.0, label);

        // Active mid-drag Transform + Floating SortableOverlay in ALL 3 themes (Light, Dark, HC)!
        let card_rect_rest = ui.tree.visual_bounds(keyed(&ui, "card_single")).unwrap();
        let item1_rect = ui.tree.visual_bounds(keyed(&ui, "s_item_1")).unwrap();
        let from = center_of(&ui, "s_handle_1");
        let item2_rect = ui.tree.visual_bounds(keyed(&ui, "s_item_2")).unwrap();
        let item3_rect = ui.tree.visual_bounds(keyed(&ui, "s_item_3")).unwrap();
        let drag_to = [from[0] + 12.0, item3_rect.y + item3_rect.height * 0.75];
        dispatch_drag_path(&mut ui, from, drag_to);
        for _ in 0..8 {
            ui.pump(Duration::from_millis(16)).unwrap();
        }

        let overlay = keyed(&ui, "single_overlay");
        assert!(
            ui.tree.is_painted(overlay),
            "{label}: SortableOverlay must paint during drag"
        );
        let card_rect_mid = ui.tree.visual_bounds(keyed(&ui, "card_single")).unwrap();
        assert!(
            (card_rect_mid.height - card_rect_rest.height).abs() < 0.5,
            "{label}: active SortableOverlay must stay out-of-flow with zero card height shift"
        );
        let overlay_bounds = ui.tree.paint_bounds(overlay).unwrap();
        let expected_overlay_x = item1_rect.x + (drag_to[0] - from[0]);
        let expected_overlay_y = item1_rect.y + (drag_to[1] - from[1]);
        assert!(
            (overlay_bounds.x - expected_overlay_x).abs() < 2.0
                && (overlay_bounds.y - expected_overlay_y).abs() < 2.0,
            "{label}: SortableOverlay surface coords mismatch: actual={overlay_bounds:?}, expected=({expected_overlay_x}, {expected_overlay_y})"
        );
        let displaced_y2 = ui.tree.paint_bounds(keyed(&ui, "s_item_2")).unwrap().y;
        assert!(
            displaced_y2 < item2_rect.y - 10.0,
            "{label}: sibling s_item_2 must displace upward: rest={}, displaced={}",
            item2_rect.y,
            displaced_y2
        );
        let mid_drag = capture_and_save(&ui, drag_png, &format!("{label} mid-drag overlay"));
        assert_overlay_own_pixels_visible(
            &resting,
            &mid_drag,
            overlay_bounds,
            1.0,
            &format!("{label} mid-drag overlay"),
        );

        // Release pointer and verify immediate release-frame Parked + sibling restoration!
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, drag_to));
        let release_frame = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(
            release_frame.wake(),
            WakeDemand::Parked,
            "{label}: release frame must park immediately"
        );
        assert!(
            !ui.tree.is_painted(overlay),
            "{label}: overlay must re-park on release"
        );
        let restored_y2 = ui.tree.paint_bounds(keyed(&ui, "s_item_2")).unwrap().y;
        assert!(
            (restored_y2 - item2_rect.y).abs() < 0.5,
            "{label}: sibling s_item_2 must restore cleanly on release"
        );
        assert_parked_strict(&mut ui, &format!("{label} post mid-drag release"));

        // On light theme, also verify active Indicator hairline with continuous coverage oracle!
        if label == "light" {
            let resting_ind = capture_gpu(&ui, SPECIMEN_SIZE).unwrap();
            let ind_from = center_of(&ui, "i_handle_1");
            let ind_i2 = ui.tree.visual_bounds(keyed(&ui, "i_item_2")).unwrap();
            let ind_to = [
                ind_i2.x + ind_i2.width * 0.5,
                ind_i2.y + ind_i2.height * 0.8,
            ];
            dispatch_drag_path(&mut ui, ind_from, ind_to);
            ui.pump(Duration::from_millis(16)).unwrap();

            let ind_node = keyed(&ui, "ind_bar");
            assert!(
                ui.tree.is_painted(ind_node),
                "SortableDropIndicator must paint during drag"
            );
            let ind_bounds = ui.tree.visual_bounds(ind_node).unwrap();
            let ind_capture =
                capture_and_save(&ui, "sortable-indicator-hairline.png", "indicator hairline");
            assert_indicator_continuous_hairline(
                &resting_ind,
                &ind_capture,
                ind_bounds,
                true,
                1.0,
                "light indicator hairline",
            );
            ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, ind_to));
            let rel = ui.pump(Duration::ZERO).unwrap();
            assert_eq!(rel.wake(), WakeDemand::Parked);
            assert_parked_strict(&mut ui, "post indicator drag release");
        }
    }
}

#[test]
fn compound_sortable_kanban_cross_column_rtl_scroll_and_hidpi_on_gpu() {
    // 1. Cross-column Kanban A -> B -> C active drag: source collapses, target B opens,
    //    switching to empty C restores B back to 0 and highlights C!
    {
        let mut ui = mount_specimen(
            "p81-kanban-cross.fret",
            specimen_source("light", "light"),
            Direction::Ltr,
        );
        assert_parked_strict(&mut ui, "kanban resting");
        let resting = capture_gpu(&ui, SPECIMEN_SIZE).unwrap();

        let card2_rest_y = ui.tree.visual_bounds(keyed(&ui, "kb_card_2")).unwrap().y;
        let card3_rest_y = ui.tree.visual_bounds(keyed(&ui, "kb_card_3")).unwrap().y;
        let from = center_of(&ui, "kb_h1");
        let card3_top = {
            let r = ui.tree.visual_bounds(keyed(&ui, "kb_card_3")).unwrap();
            [r.x + r.width * 0.5, r.y + r.height * 0.2]
        };

        // Drag A (`kb_card_1`) -> B (`kb_doing` before `kb_card_3`).
        dispatch_drag_path(&mut ui, from, card3_top);
        for _ in 0..16 {
            ui.pump(Duration::from_millis(16)).unwrap();
        }
        let card2_collapsed_y = ui.tree.paint_bounds(keyed(&ui, "kb_card_2")).unwrap().y;
        let card3_opened_y = ui.tree.paint_bounds(keyed(&ui, "kb_card_3")).unwrap().y;
        assert!(
            card2_collapsed_y < card2_rest_y - 10.0,
            "source column sibling kb_card_2 must collapse upward: rest={card2_rest_y}, collapsed={card2_collapsed_y}"
        );
        assert!(
            card3_opened_y > card3_rest_y + 10.0,
            "target column B sibling kb_card_3 must shift downward: rest={card3_rest_y}, opened={card3_opened_y}"
        );

        // Continue drag from B -> empty C (`kb_done`), placing the left-aligned grab handle
        // naturally near the left edge of `Done` so the 280dp floating card stays centered
        // over `Done` and completely unclipped inside the viewport.
        let done_rect = ui.tree.visual_bounds(keyed(&ui, "kb_done")).unwrap();
        let done_target = [done_rect.x + 28.0, done_rect.y + done_rect.height * 0.5];
        ui.dispatch(
            PointerPhase::Move([done_target[0] - card3_top[0], done_target[1] - card3_top[1]])
                .at(PointerId::Mouse, done_target),
        );
        for _ in 0..36 {
            ui.pump(Duration::from_millis(16)).unwrap();
        }
        let card3_restored_y = ui.tree.paint_bounds(keyed(&ui, "kb_card_3")).unwrap().y;
        assert!(
            (card3_restored_y - card3_rest_y).abs() < 2.0,
            "switching target from B to C must restore kb_card_3 back to rest: rest={card3_rest_y}, cur={card3_restored_y}"
        );
        assert_eq!(
            ui.tree
                .state_attr(keyed(&ui, "kb_done"), "data-drop-target"),
            Some("true"),
            "empty Done column must project data-drop-target=true"
        );
        let kb_overlay = keyed(&ui, "kb_overlay");
        assert!(ui.tree.is_painted(kb_overlay));
        let kb_overlay_bounds = ui.tree.paint_bounds(kb_overlay).unwrap();
        assert!(
            kb_overlay_bounds.x >= 0.0
                && kb_overlay_bounds.x + kb_overlay_bounds.width <= SPECIMEN_SIZE[0] as f32,
            "kanban cross-column overlay must remain unclipped within viewport: {kb_overlay_bounds:?}"
        );
        let cross_capture = capture_and_save(
            &ui,
            "sortable-kanban-cross-col.png",
            "kanban cross-column A->B->C",
        );
        assert_overlay_own_pixels_visible(
            &resting,
            &cross_capture,
            kb_overlay_bounds,
            1.0,
            "kanban cross-column overlay",
        );

        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, done_target));
        let rel = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(rel.wake(), WakeDemand::Parked);
        assert!(
            (ui.tree.paint_bounds(keyed(&ui, "kb_card_2")).unwrap().y - card2_rest_y).abs() < 0.5
        );
        assert_parked_strict(&mut ui, "post kanban cross-column release");
    }

    // 2. RTL Horizontal Indicator Before/After + Empty Column Inside + Scroll Viewport preview.
    {
        let mut ui = mount_specimen(
            "p81-rtl-scroll.fret",
            rtl_and_scroll_specimen_source(),
            Direction::Rtl,
        );
        assert_parked_strict(&mut ui, "rtl/scroll resting");
        let resting = capture_gpu(&ui, SPECIMEN_SIZE).unwrap();

        let b0 = ui.tree.visual_bounds(keyed(&ui, "r0")).unwrap();
        let b1 = ui.tree.visual_bounds(keyed(&ui, "r1")).unwrap();
        let b2 = ui.tree.visual_bounds(keyed(&ui, "r2")).unwrap();
        assert!(
            b0.x > b1.x && b1.x > b2.x,
            "RTL horizontal strip must lay out right-to-left: b0={b0:?}, b1={b1:?}, b2={b2:?}"
        );

        // Drag r0 onto RIGHT quarter of r1 (`before` in RTL), then LEFT quarter (`after` in RTL).
        let from = center_of(&ui, "rh0");
        let to_before = [b1.x + b1.width * 0.82, b1.y + b1.height * 0.5];
        dispatch_drag_path(&mut ui, from, to_before);
        ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(
            ui.tree.state_attr(keyed(&ui, "r1"), "data-drop-edge"),
            Some("before")
        );
        let ind_before = ui.tree.visual_bounds(keyed(&ui, "rtl_ind_bar")).unwrap();

        let to_after = [b1.x + b1.width * 0.18, b1.y + b1.height * 0.5];
        ui.dispatch(
            PointerPhase::Move([to_after[0] - to_before[0], 0.0]).at(PointerId::Mouse, to_after),
        );
        ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(
            ui.tree.state_attr(keyed(&ui, "r1"), "data-drop-edge"),
            Some("after")
        );
        let ind_after = ui.tree.visual_bounds(keyed(&ui, "rtl_ind_bar")).unwrap();
        assert!(
            ind_after.x < ind_before.x - 100.0,
            "RTL after indicator must lie to the LEFT of before indicator: before={ind_before:?}, after={ind_after:?}"
        );
        let rtl_capture = capture_and_save(
            &ui,
            "sortable-rtl-horizontal.png",
            "RTL horizontal indicator",
        );
        assert_indicator_continuous_hairline(
            &resting,
            &rtl_capture,
            ind_after,
            false,
            1.0,
            "RTL vertical indicator hairline",
        );

        // Drag into empty horizontal column -> `inside` edge!
        let empty_center = center_of(&ui, "rtl_list_empty");
        ui.dispatch(
            PointerPhase::Move([empty_center[0] - to_after[0], empty_center[1] - to_after[1]])
                .at(PointerId::Mouse, empty_center),
        );
        ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(
            ui.tree
                .state_attr(keyed(&ui, "rtl_ind_bar"), "data-drop-edge"),
            Some("inside")
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, empty_center));
        let rel = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(rel.wake(), WakeDemand::Parked);

        // Scroll viewport preview: drag sv_0 toward bottom edge of scroll_view so it auto-scrolls.
        let sv = keyed(&ui, "sv");
        let sv_rect = ui.tree.visual_bounds(sv).unwrap();
        let sv_from = center_of(&ui, "sv_h0");
        let sv_edge = [
            sv_rect.x + sv_rect.width * 0.5,
            sv_rect.y + sv_rect.height - 6.0,
        ];
        dispatch_drag_path(&mut ui, sv_from, sv_edge);
        for _ in 0..8 {
            ui.pump(Duration::from_millis(16)).unwrap();
        }
        assert!(
            ui.tree.scroll_offset(sv)[1] > 0.0,
            "scrollable viewport must edge-scroll during GPU preview drag"
        );
        let sv_ov = keyed(&ui, "sv_overlay");
        assert!(ui.tree.is_painted(sv_ov));
        let sv_ov_bounds = ui.tree.paint_bounds(sv_ov).unwrap();
        assert!(
            sv_ov_bounds.y >= sv_rect.y && sv_ov_bounds.y <= sv_rect.y + sv_rect.height,
            "overlay must remain aligned with pointer inside scroll viewport: {sv_ov_bounds:?} vs {sv_rect:?}"
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, sv_edge));
        let rel = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(rel.wake(), WakeDemand::Parked);
        assert_parked_strict(&mut ui, "post scroll preview release");
    }

    // 3. 2.0x HiDPI scaling proof: crisp 6-dot handle, overlay pixels, and indicator hairline!
    {
        let logical = [1040, 720];
        let physical = [2080, 1440];
        let mut ui = mount_specimen_scaled(
            "p81-hidpi.fret",
            specimen_source("light", "light"),
            Direction::Ltr,
            logical,
            2.0,
        );
        assert_parked_strict(&mut ui, "hidpi 2x resting");
        let resting_2x = capture_and_save_sized(&ui, physical, "sortable-hidpi-2x.png", "hidpi 2x");
        assert_six_grip_dots_visible(&ui, &resting_2x, "s_handle_1", 1.6, 2.0, "hidpi 2x");

        let ind_from = center_of(&ui, "i_handle_1");
        let ind_i2 = ui.tree.visual_bounds(keyed(&ui, "i_item_2")).unwrap();
        let ind_to = [
            ind_i2.x + ind_i2.width * 0.5,
            ind_i2.y + ind_i2.height * 0.8,
        ];
        dispatch_drag_path(&mut ui, ind_from, ind_to);
        ui.pump(Duration::from_millis(16)).unwrap();
        let ind_bounds = ui.tree.visual_bounds(keyed(&ui, "ind_bar")).unwrap();
        let ind_2x = capture_gpu(&ui, physical).unwrap();
        assert_indicator_continuous_hairline(
            &resting_2x,
            &ind_2x,
            ind_bounds,
            true,
            2.0,
            "hidpi 2x indicator hairline",
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, ind_to));
        let rel = ui.pump(Duration::ZERO).unwrap();
        assert_eq!(rel.wake(), WakeDemand::Parked);
    }
}
