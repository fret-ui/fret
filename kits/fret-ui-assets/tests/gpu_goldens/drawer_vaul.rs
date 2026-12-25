use std::{path::PathBuf, time::Duration};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, UiAction, UiTree,
    WakeDemand,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::Rect;
use fret_test::{FretTester, golden::Capture};

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, contrast_ratio, pixel_luminance, register_fonts, set_fixture_locale,
    },
    fixtures::{RegistryFixture, mounted_path},
};

const FILMSTRIP_SIZE: [u32; 2] = [800, 560];
const SNAP_HANDLE_SIZE: [u32; 2] = [760, 520];
const NON_MODAL_NESTED_SIZE: [u32; 2] = [800, 560];

fn filmstrip_specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Badge,
    Button,
    Card,
    DrawerClose,
    DrawerContent,
    DrawerDescription,
    DrawerFooter,
    DrawerHandle,
    DrawerHeader,
    DrawerRoot,
    DrawerTitle,
    DrawerTrigger,
    {theme_import},
}} from "@fret_ui/app"

export component Main() {{
    state outer_open: Bool = false
    state inner_open: Bool = false

    col(
        w: 800dp,
        h: 560dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        row(w: 100%, distribute: .space_between, align_y: .center) {{
            text("Vaul Drawer Studio", font_size: $AppTokens.font.size_lg, font_weight: 600, selectable: false)
            Badge(label: "Plan 77")
        }}
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr], gap: 16dp) {{
            Card(w: 100%, h: 100%, title: "Background Surface", show_footer: false) {{
                text(
                    "Opening the drawer scales and rounds this root surface while painting a dark backing bezel.",
                    color: $AppTokens.text.secondary,
                    selectable: false,
                )
                DrawerRoot(
                    key: "outer_root",
                    open <=> outer_open,
                    should_scale_background: true,
                ) {{
                    DrawerTrigger(key: "open_outer_btn", label: "Open Vaul Drawer", variant: .Solid)
                    DrawerContent(key: "outer_content") {{
                        fill handle {{
                            DrawerHandle(key: "outer_handle")
                        }}
                        DrawerHeader {{
                            DrawerTitle(title: "Workspace Actions")
                            DrawerDescription(
                                description: "Apple Sheet deceleration, backdrop scale, and nested drawer retreat.",
                            )
                        }}
                        col(w: 100%, gap: $AppTokens.space.sm) {{
                            text("Primary controls stay sharp at 1.0x while the app retreats behind.", selectable: false)
                            DrawerRoot(key: "inner_root", open <=> inner_open) {{
                                DrawerTrigger(key: "open_inner_btn", label: "Open Nested Sheet", variant: .Outline)
                                DrawerContent(key: "inner_content") {{
                                    fill handle {{
                                        DrawerHandle(key: "inner_handle")
                                    }}
                                    DrawerHeader {{
                                        DrawerTitle(title: "Nested Confirmation")
                                        DrawerDescription(
                                            description: "Dragging this nested drawer pulls the outer drawer smoothly forward.",
                                        )
                                    }}
                                    DrawerFooter {{
                                        DrawerClose(key: "close_inner_btn", label: "Close Nested", variant: .Solid)
                                    }}
                                }}
                            }}
                        }}
                        DrawerFooter {{
                            DrawerClose(key: "close_outer_btn", label: "Done", variant: .Outline)
                        }}
                    }}
                }}
            }}
            Card(w: 100%, h: 100%, title: "Contrast Anchor", show_footer: false) {{
                text(
                    "Top-left and top-right corners verify dark backing fill and 8dp rounded clipping on GPU.",
                    color: $AppTokens.text.secondary,
                    selectable: false,
                )
            }}
        }}
    }}
}}
"#
    )
}

fn snap_handle_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    Card,
    DrawerClose,
    DrawerContent,
    DrawerDescription,
    DrawerFooter,
    DrawerHandle,
    DrawerHeader,
    DrawerRoot,
    DrawerTitle,
    DrawerTrigger,
    Slider,
    light,
} from "@fret_ui/app"

action footer_clicked() = "p77.footer_clicked"

export component Main() {
    state open: Bool = true
    state snap: Number? = 0.5
    state gain: Number = 40.0

    col(
        w: 760dp,
        h: 520dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        Card(w: 100%, h: 1fr, title: "Controlled Snap + Handle-Only", show_footer: false) {
            DrawerRoot(
                key: "snap_root",
                open <=> open,
                snap_points: [0.5, 1.0],
                active_snap_point <=> snap,
                handle_only: true,
            ) {
                DrawerTrigger(key: "snap_trigger", label: "Open Snap Drawer")
                DrawerContent(key: "snap_content") {
                    fill handle {
                        DrawerHandle(key: "snap_handle")
                    }
                    DrawerHeader {
                        DrawerTitle(title: "Audio Mixer")
                        DrawerDescription(description: "Scroll inside half-height snap or drag the handle to expand.")
                    }
                    Slider(
                        key: "inner_slider",
                        label: "Master Gain",
                        value <=> gain,
                        min: 0,
                        max: 100,
                        step: 5,
                    )
                    col(w: 100%, gap: 8dp) {
                        for idx in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] key idx {
                            row(
                                w: 100%,
                                h: 36dp,
                                pad_x: 12dp,
                                align_y: .center,
                                bg: $AppTokens.surface.elevated,
                                radius: $AppTokens.radius.sm,
                            ) {
                                text("Channel bus strip", selectable: false)
                            }
                        }
                    }
                    DrawerFooter {
                        Button(key: "footer_confirm_btn", label: "Confirm bottom action", variant: .Solid) {
                            on activate => emit footer_clicked()
                        }
                        DrawerClose(key: "snap_close_btn", label: "Close", variant: .Outline)
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn non_modal_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    Card,
    DrawerClose,
    DrawerContent,
    DrawerDescription,
    DrawerFooter,
    DrawerHandle,
    DrawerHeader,
    DrawerRoot,
    DrawerTitle,
    DrawerTrigger,
    light,
} from "@fret_ui/app"

action bg_clicked() = "p77.bg_clicked"

export component Main() {
    state tray_open: Bool = true

    col(
        w: 800dp,
        h: 560dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        row(w: 100%, distribute: .space_between, align_y: .center) {
            Button(key: "bg_action_btn", label: "Background Action", variant: .Solid) {
                on activate => emit bg_clicked()
            }
            DrawerRoot(
                key: "non_modal_root",
                open <=> tray_open,
                modal: false,
                side: .Bottom,
            ) {
                DrawerTrigger(key: "tray_trigger", label: "Toggle Tray")
                DrawerContent(key: "tray_content") {
                    fill handle {
                        DrawerHandle(key: "tray_handle")
                    }
                    DrawerHeader {
                        DrawerTitle(title: "Non-Modal Inspector Tray")
                        DrawerDescription(description: "Background buttons and scrolling remain live while open.")
                    }
                    DrawerFooter {
                        DrawerClose(key: "tray_close_btn", label: "Dismiss", variant: .Outline)
                    }
                }
            }
        }
        scroll_view(key: "bg_scroll", w: 100%, h: 160dp, axis: .y, overscroll: .contain) {
            col(w: 100%, gap: 8dp) {
                for idx in [1, 2, 3, 4, 5, 6, 7, 8] key idx {
                    Card(w: 100%, title: "Background Feed Row", show_footer: false) {
                        text("Scrollable while non-modal drawer is open.", selectable: false)
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn mount_specimen(
    file_name: &str,
    source: &str,
    size: [u32; 2],
    reduced_motion: bool,
    high_contrast: bool,
) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace(file_name, source.to_owned());
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, Direction::Ltr);
    let mut env = SurfaceEnvironment::new(
        ViewportMetrics::new([size[0] as f32, size[1] as f32]),
        1.0,
        1.0,
    );
    env.reduced_motion = Some(reduced_motion);
    env.high_contrast = high_contrast;
    let mut tester = FretTester::mount_with_options(
        pack.load(file_name),
        "Main",
        (size[0] as f32, size[1] as f32),
        fret_base::CONTROL_TAGS,
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(env),
            ..MountOptions::default()
        },
    )
    .expect("mount drawer vaul specimen");
    tester.tree.set_reduced_motion(reduced_motion);
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    pump_frame(&mut tester, Duration::ZERO);
    pump_frame(&mut tester, Duration::from_millis(16));
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn pump_frame(ui: &mut FretTester, dt: Duration) {
    let root = ui.root();
    ui.tree.admit_anim_frame_requests(root);
    ui.pump(dt).unwrap();
}

fn wake_demand(ui: &FretTester) -> WakeDemand {
    let now_ns = ui.tree.frame_monotonic_ns();
    let tree_wake = ui.tree.surface_wake_demand(ui.root(), now_ns).demand;
    let timer_wake = ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), now_ns)
        .demand;
    tree_wake.combine(timer_wake)
}

fn node_by_key(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing node `{key}`"))
}

fn bounds_center(tree: &UiTree, id: NodeId) -> [f32; 2] {
    let rect = tree
        .visual_bounds(id)
        .or_else(|| tree.bounds(id))
        .unwrap_or_else(|| panic!("missing bounds for {id:?}"));
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn click_point(ui: &mut FretTester, point: [f32; 2]) -> Vec<UiAction> {
    let _ = ui.take_output();
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    pump_frame(ui, Duration::from_millis(16));
    pump_frame(ui, Duration::from_millis(16));
    ui.take_output().actions
}

fn sample_luminance(capture: &Capture, x: u32, y: u32) -> f32 {
    pixel_luminance(
        capture
            .image
            .pixel(x, y)
            .unwrap_or_else(|| panic!("pixel ({x}, {y}) out of bounds")),
    )
}

fn capture_and_verify(
    ui: &FretTester,
    size: [u32; 2],
    capture_name: Option<&str>,
    context: &str,
) -> Capture {
    let capture = capture_gpu(ui, size).unwrap();
    assert!(
        capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0,
        "{context}: expected non-empty GPU capture, got {:?}",
        capture.stats
    );
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0),
        "{context}: contains missing glyph"
    );
    if let (Some(name), Some(dir)) = (capture_name, std::env::var_os("FRET_P77_CAPTURE_DIR")) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
    capture
}

fn trigger_names(store: &DataStore, actions: &[UiAction]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|action| match action {
            UiAction::Trigger { action, .. } => {
                store.action_interner().resolve(*action).map(str::to_string)
            }
            _ => None,
        })
        .collect()
}

fn assert_region_non_blank(capture: &Capture, region: Rect, context: &str) {
    let [img_w, img_h] = capture.image.size();
    let x0 = ((region.x + 2.0).floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = ((region.y + 2.0).floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((region.x + region.width - 2.0).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((region.y + region.height - 2.0).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(
        x1 > x0 + 4 && y1 > y0 + 4,
        "{context}: empty pixel region {region:?}"
    );
    let mut min_lum = 1.0_f32;
    let mut max_lum = 0.0_f32;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let lum = sample_luminance(capture, x, y);
            min_lum = min_lum.min(lum);
            max_lum = max_lum.max(lum);
        }
    }
    assert!(
        max_lum - min_lum > 0.05,
        "{context}: region {region:?} appears visually blank (lum {min_lum:.3}..{max_lum:.3})"
    );
}

#[test]
fn drawer_vaul_filmstrip_backdrop_scale_and_nested_retreat_gpu() {
    let source = filmstrip_specimen_source("light", "light");
    let mut ui = mount_specimen(
        "filmstrip_light.fret",
        &source,
        FILMSTRIP_SIZE,
        false,
        false,
    );

    // Trigger open for outer drawer (should_scale_background: true).
    let open_btn = node_by_key(&ui, "open_outer_btn");
    let btn_pt = bounds_center(&ui.tree, open_btn);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, btn_pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, btn_pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, btn_pt));
    pump_frame(&mut ui, Duration::ZERO);

    // Frame 1: 0ms open
    let outer_node = node_by_key(&ui, "outer_content");
    let _ = capture_and_verify(
        &ui,
        FILMSTRIP_SIZE,
        Some("p77_frame1_0ms_open.png"),
        "0ms open",
    );
    let y_0 = ui.tree.paint_bounds(outer_node).unwrap().y;
    let scale_0 = ui
        .tree
        .surface_layers(ui.root())
        .find(|layer| layer.root == outer_node)
        .unwrap()
        .backdrop_scale;

    // Frame 2: 32ms
    pump_frame(&mut ui, Duration::from_millis(16));
    pump_frame(&mut ui, Duration::from_millis(16));
    let _ = capture_and_verify(&ui, FILMSTRIP_SIZE, Some("p77_frame2_32ms.png"), "32ms");
    let y_32 = ui.tree.paint_bounds(outer_node).unwrap().y;
    let scale_32 = ui
        .tree
        .surface_layers(ui.root())
        .find(|layer| layer.root == outer_node)
        .unwrap()
        .backdrop_scale;

    // Frame 3: 64ms
    pump_frame(&mut ui, Duration::from_millis(16));
    pump_frame(&mut ui, Duration::from_millis(16));
    let _ = capture_and_verify(&ui, FILMSTRIP_SIZE, Some("p77_frame3_64ms.png"), "64ms");
    let y_64 = ui.tree.paint_bounds(outer_node).unwrap().y;
    let scale_64 = ui
        .tree
        .surface_layers(ui.root())
        .find(|layer| layer.root == outer_node)
        .unwrap()
        .backdrop_scale;

    // Frame 4: 128ms
    for _ in 0..4 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    let _ = capture_and_verify(&ui, FILMSTRIP_SIZE, Some("p77_frame4_128ms.png"), "128ms");
    let y_128 = ui.tree.paint_bounds(outer_node).unwrap().y;
    let scale_128 = ui
        .tree
        .surface_layers(ui.root())
        .find(|layer| layer.root == outer_node)
        .unwrap()
        .backdrop_scale;

    // Settle outer drawer and verify backdrop bezel pixels (dark top corner vs light interior).
    for _ in 0..60 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    let y_settled = ui.tree.paint_bounds(outer_node).unwrap().y;
    let scale_settled = ui
        .tree
        .surface_layers(ui.root())
        .find(|layer| layer.root == outer_node)
        .unwrap()
        .backdrop_scale;
    // Quantify Apple Sheet cubic-bezier(0.32, 0.72, 0, 1) front-loaded deceleration across the filmstrip!
    let total_travel = (y_0 - y_settled).max(1.0);
    let p_32 = (y_0 - y_32) / total_travel;
    let p_64 = (y_0 - y_64) / total_travel;
    let p_128 = (y_0 - y_128) / total_travel;
    assert!(
        y_0 > y_32 && y_32 > y_64 && y_64 > y_128 && y_128 >= y_settled - 0.5,
        "Apple Sheet entrance must advance monotonically upward: y=[{y_0:.1}, {y_32:.1}, {y_64:.1}, {y_128:.1}, {y_settled:.1}]"
    );
    assert!(
        p_32 > 0.12 && p_64 > 0.35 && p_128 > 0.72 && p_128 < 0.995,
        "expected front-loaded Apple Sheet deceleration curve (32ms={p_32:.3}, 64ms={p_64:.3}, 128ms={p_128:.3})"
    );
    assert!(
        scale_0 >= scale_32
            && scale_32 > scale_64
            && scale_64 > scale_128
            && scale_128 > scale_settled,
        "backdrop scale must converge monotonically across filmstrip: [{scale_0:.4}, {scale_32:.4}, {scale_64:.4}, {scale_128:.4}, {scale_settled:.4}]"
    );

    let settled_capture = capture_and_verify(
        &ui,
        FILMSTRIP_SIZE,
        Some("p77_frame6_settled.png"),
        "settled backdrop scale",
    );
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);
    let corner_lum = sample_luminance(&settled_capture, 2, 2);
    let surface_lum = sample_luminance(&settled_capture, 44, 34);
    let outer_content_settled = node_by_key(&ui, "outer_content");
    let outer_handle_settled = node_by_key(&ui, "outer_handle");
    let outer_rect = ui.tree.visual_bounds(outer_content_settled).unwrap();
    let handle_rect = ui.tree.visual_bounds(outer_handle_settled).unwrap();
    let panel_fill_lum = sample_luminance(
        &settled_capture,
        (outer_rect.x + 24.0) as u32,
        (outer_rect.y + 18.0) as u32,
    );
    let handle_center_lum = sample_luminance(
        &settled_capture,
        (handle_rect.x + handle_rect.width * 0.5) as u32,
        (handle_rect.y + handle_rect.height * 0.5) as u32,
    );
    let light_handle_cr = contrast_ratio(handle_center_lum, panel_fill_lum);
    assert!(
        corner_lum < 0.08,
        "expected dark backing bezel at scaled corner (2,2), got lum {corner_lum:.3}"
    );
    assert!(
        surface_lum > 0.35 && surface_lum < 0.85,
        "expected dimmed scaled backdrop surface at (44,34), got lum {surface_lum:.3}"
    );
    assert!(
        panel_fill_lum > 0.90,
        "expected crisp light drawer interior fill, got lum {panel_fill_lum:.3}"
    );
    assert!(
        light_handle_cr >= 3.0,
        "Light drawer handle pill must meet >= 3:1 contrast against panel: cr={light_handle_cr:.2} (handle={handle_center_lum:.3}, panel={panel_fill_lum:.3})"
    );

    // Open nested drawer and settle retreat.
    let open_inner = node_by_key(&ui, "open_inner_btn");
    let open_inner_pt = bounds_center(&ui.tree, open_inner);
    click_point(&mut ui, open_inner_pt);
    for _ in 0..60 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    let outer_content = node_by_key(&ui, "outer_content");
    let inner_handle = node_by_key(&ui, "inner_handle");
    assert_eq!(
        ui.tree.state_attr(outer_content, "data-nested-depth"),
        Some("1")
    );
    let outer_layout = ui.tree.visual_bounds(outer_content).unwrap();
    let outer_retreated = ui.tree.paint_bounds(outer_content).unwrap();
    assert!(
        outer_retreated.y < outer_layout.y - 6.0
            && outer_retreated.width < outer_layout.width - 8.0,
        "outer drawer must visibly retreat behind nested drawer: layout={outer_layout:?} paint={outer_retreated:?}"
    );

    // Frame 5: mid-drag nested drawer halfway down -> outer drawer pulls forward continuously.
    let handle_pt = bounds_center(&ui.tree, inner_handle);
    let drag_pt = [handle_pt[0], handle_pt[1] + 70.0];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, handle_pt));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(PointerPhase::Move([0.0, 70.0]).at(PointerId::Mouse, drag_pt));
    pump_frame(&mut ui, Duration::from_millis(16));
    assert_eq!(
        ui.tree.state_attr(outer_content, "data-nested-swiping"),
        Some("true")
    );
    let outer_mid_drag = ui.tree.paint_bounds(outer_content).unwrap();
    assert!(
        outer_mid_drag.y > outer_retreated.y && outer_mid_drag.width > outer_retreated.width,
        "dragging nested drawer down must pull retreating outer drawer forward"
    );
    let mid_drag_capture = capture_and_verify(
        &ui,
        FILMSTRIP_SIZE,
        Some("p77_frame5_mid_drag_retreat.png"),
        "mid-drag nested retreat",
    );
    assert!(
        sample_luminance(&mid_drag_capture, 2, 2) < 0.08,
        "outer scaling drawer must keep root backdrop scaled while inner drawer is dragged"
    );
    // Visual Catch #1: During drag, the full-width handle hit strip flanking the pill must stay
    // transparent (matching the drawer panel fill), while ONLY the centered pill glyph darkens!
    let inner_handle_drag_rect = ui.tree.visual_bounds(inner_handle).unwrap();
    let inner_content_drag_rect = ui
        .tree
        .visual_bounds(node_by_key(&ui, "inner_content"))
        .unwrap();
    let flank_lum = sample_luminance(
        &mid_drag_capture,
        (inner_handle_drag_rect.x + 24.0) as u32,
        (inner_handle_drag_rect.y + inner_handle_drag_rect.height * 0.5) as u32,
    );
    let inner_panel_lum = sample_luminance(
        &mid_drag_capture,
        (inner_content_drag_rect.x + 12.0) as u32,
        (inner_content_drag_rect.y + 12.0) as u32,
    );
    let inner_pill_drag_lum = sample_luminance(
        &mid_drag_capture,
        (inner_handle_drag_rect.x + inner_handle_drag_rect.width * 0.5) as u32,
        (inner_handle_drag_rect.y + inner_handle_drag_rect.height * 0.5) as u32,
    );
    assert!(
        (flank_lum - inner_panel_lum).abs() < 0.03,
        "dragging DrawerHandle must keep outer hit strip transparent (no gray bar!): flank={flank_lum:.3} panel={inner_panel_lum:.3}"
    );
    assert!(
        contrast_ratio(inner_pill_drag_lum, inner_panel_lum) >= 4.5,
        "dragging DrawerHandle pill must stay crisp and darkened: pill={inner_pill_drag_lum:.3} panel={inner_panel_lum:.3}"
    );

    // Slowly return inner drawer to rest before release so LIFO Escape tests dismissal cleanly.
    for _ in 0..8 {
        pump_frame(&mut ui, Duration::from_millis(24));
    }
    ui.dispatch(PointerPhase::Move([0.0, -70.0]).at(PointerId::Mouse, handle_pt));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, handle_pt));
    for _ in 0..40 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(
        ui.tree.state_attr(outer_content, "data-nested-depth"),
        Some("1")
    );
    let esc = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
        repeat: false,
    };
    ui.dispatch(esc);
    for _ in 0..60 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(ui.tree.state_attr(outer_content, "data-nested-depth"), None);
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);

    // Reduced motion suppresses backdrop scaling completely.
    let mut reduced_ui = mount_specimen(
        "filmstrip_reduced.fret",
        &source,
        FILMSTRIP_SIZE,
        true,
        false,
    );
    let open_btn = node_by_key(&reduced_ui, "open_outer_btn");
    let open_btn_pt = bounds_center(&reduced_ui.tree, open_btn);
    click_point(&mut reduced_ui, open_btn_pt);
    let reduced_capture = capture_and_verify(
        &reduced_ui,
        FILMSTRIP_SIZE,
        None,
        "reduced motion backdrop no-op",
    );
    assert_eq!(wake_demand(&reduced_ui), WakeDemand::Parked);
    let reduced_corner = sample_luminance(&reduced_capture, 2, 2);
    assert!(
        reduced_corner > 0.25,
        "reduced_motion must suppress black backing scale bezel, got lum {reduced_corner:.3}"
    );
}

#[test]
fn drawer_vaul_half_height_snap_scroll_and_handle_only_gpu() {
    let source = snap_handle_specimen_source();
    let mut ui = mount_specimen("snap_handle.fret", &source, SNAP_HANDLE_SIZE, false, false);
    for _ in 0..10 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }

    let content = node_by_key(&ui, "snap_content");
    let handle = node_by_key(&ui, "snap_handle");
    let footer_btn = node_by_key(&ui, "footer_confirm_btn");
    let slider = node_by_key(&ui, "inner_slider");
    assert_eq!(ui.tree.state_attr(content, "data-snap-point"), Some("0.5"));
    assert_eq!(
        ui.tree.state_attr(content, "data-handle-only"),
        Some("true")
    );

    // Dragging inner Slider must NOT start drawer swipe when handle_only: true, AND must change gain!
    let gain_path = mounted_path(&ui, "gain");
    let gain_before = ui
        .store
        .get(gain_path)
        .and_then(|v| match v {
            UiValue::F64(n) => Some(*n),
            _ => None,
        })
        .expect("initial gain value");
    let slider_rect = ui.tree.visual_bounds(slider).unwrap();
    let slider_pt = [
        slider_rect.x + slider_rect.width * 0.4,
        slider_rect.y + slider_rect.height * 0.72,
    ];
    let slider_end = [slider_rect.x + slider_rect.width * 0.85, slider_pt[1]];
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, slider_pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, slider_pt));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(
        PointerPhase::Move([slider_end[0] - slider_pt[0], 0.0]).at(PointerId::Mouse, slider_end),
    );
    pump_frame(&mut ui, Duration::from_millis(16));
    assert_eq!(
        ui.tree.state_attr(content, "data-swiping"),
        None,
        "body/slider drag must not hijack drawer under handle_only: true"
    );
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, slider_end));
    pump_frame(&mut ui, Duration::from_millis(16));
    let gain_after = ui
        .store
        .get(gain_path)
        .and_then(|v| match v {
            UiValue::F64(n) => Some(*n),
            _ => None,
        })
        .expect("updated gain value");
    assert!(
        gain_after > gain_before + 15.0,
        "dragging inner Slider inside handle_only Drawer must actually update gain: before={gain_before} after={gain_after}"
    );

    // Locate clipped drawer_viewport scroll container and scroll all the way to DrawerFooter.
    let mut scroll_vp = None;
    let mut stack = vec![content];
    while let Some(node) = stack.pop() {
        if ui.tree.scroll_limit(node)[1] > 20.0 {
            scroll_vp = Some(node);
            break;
        }
        stack.extend(ui.tree.children(node).iter().copied());
    }
    let scroll_vp =
        scroll_vp.expect("clipped half-height scroll viewport must have positive scroll_limit_y");
    let vp_visual = ui.tree.visual_bounds(scroll_vp).unwrap();
    assert!(
        vp_visual.y >= 0.0 && vp_visual.y + vp_visual.height <= SNAP_HANDLE_SIZE[1] as f32 + 1.0,
        "half-height scroll_viewport visual bounds must stay inside visible viewport: {vp_visual:?}"
    );
    let max_scroll = ui.tree.scroll_limit(scroll_vp)[1];
    assert!(ui.tree.set_scroll_offset(scroll_vp, [0.0, max_scroll]));
    pump_frame(&mut ui, Duration::from_millis(16));

    let content_rect = ui.tree.bounds(content).unwrap();
    let content_visual = ui.tree.visual_bounds(content).unwrap();
    let footer_rect = ui.tree.visual_bounds(footer_btn).unwrap();
    assert!(
        footer_rect.y >= 0.0
            && footer_rect.y + footer_rect.height <= SNAP_HANDLE_SIZE[1] as f32 + 1.0,
        "DrawerFooter button must scroll fully into view at 0.5 snap point: footer={footer_rect:?} vp_visual={vp_visual:?} content_bounds={content_rect:?} content_visual={content_visual:?} max_scroll={max_scroll} scroll_off={:?} swipe_off={:?}",
        ui.tree.scroll_offset(scroll_vp),
        ui.tree.state_attr(content, "data-swipe-offset"),
    );
    let snap_capture = capture_and_verify(
        &ui,
        SNAP_HANDLE_SIZE,
        Some("p77_half_snap_footer.png"),
        "half-height snap scrolled to footer",
    );
    assert_region_non_blank(
        &snap_capture,
        footer_rect,
        "visible footer button at 0.5 snap",
    );
    // Sample solid dark interior pixel inside the Primary footer button to verify real fill pixels.
    let btn_interior_lum = sample_luminance(
        &snap_capture,
        (footer_rect.x + 8.0) as u32,
        (footer_rect.y + footer_rect.height * 0.5) as u32,
    );
    assert!(
        btn_interior_lum < 0.25,
        "expected solid dark interior fill on scrolled footer button, got lum {btn_interior_lum:.3}"
    );

    let footer_pt = bounds_center(&ui.tree, footer_btn);
    let actions = click_point(&mut ui, footer_pt);
    assert!(
        trigger_names(&ui.store, &actions)
            .iter()
            .any(|name| name == "p77.footer_clicked"),
        "clicking scrolled DrawerFooter at 0.5 snap must emit action, got {actions:?}"
    );

    // Drag DrawerHandle upward from 0.5 -> 1.0 and verify controlled active_snap_point writes back.
    let h_start = bounds_center(&ui.tree, handle);
    let h_end = [h_start[0], h_start[1] - 180.0];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, h_start));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(PointerPhase::Move([0.0, -180.0]).at(PointerId::Mouse, h_end));
    pump_frame(&mut ui, Duration::from_millis(16));
    assert_eq!(ui.tree.state_attr(content, "data-swiping"), Some("true"));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, h_end));
    for _ in 0..60 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(ui.tree.state_attr(content, "data-snap-point"), Some("1"));
    let snap_path = mounted_path(&ui, "snap");
    assert_eq!(ui.store.get(snap_path), Some(&UiValue::F64(1.0)));
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);
}

#[test]
fn drawer_vaul_non_modal_click_through_and_wheel_gpu() {
    let source = non_modal_specimen_source();
    let mut ui = mount_specimen(
        "non_modal.fret",
        &source,
        NON_MODAL_NESTED_SIZE,
        false,
        false,
    );
    for _ in 0..45 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }

    let bg_btn = node_by_key(&ui, "bg_action_btn");
    let bg_scroll = node_by_key(&ui, "bg_scroll");
    let tray_content = node_by_key(&ui, "tray_content");
    assert_eq!(
        ui.tree.state_attr(tray_content, "data-presented"),
        Some("true")
    );

    // Clicking background button activates it WITHOUT closing non-modal drawer.
    let bg_btn_pt = bounds_center(&ui.tree, bg_btn);
    let actions = click_point(&mut ui, bg_btn_pt);
    assert!(
        trigger_names(&ui.store, &actions)
            .iter()
            .any(|name| name == "p77.bg_clicked"),
        "non-modal drawer must allow background button click-through"
    );
    assert_eq!(
        ui.tree.state_attr(tray_content, "data-presented"),
        Some("true"),
        "non-modal drawer must stay open after background click"
    );

    // Wheel scrolling background scroll_view works while non-modal drawer is open.
    let scroll_pt = bounds_center(&ui.tree, bg_scroll);
    ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: scroll_pt,
        delta: [0.0, 96.0],
        modifiers: Modifiers::default(),
    });
    pump_frame(&mut ui, Duration::from_millis(16));
    assert!(
        ui.tree.scroll_offset(bg_scroll)[1] > 0.0,
        "non-modal drawer must not occlude background wheel scrolling"
    );
    for _ in 0..16 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }

    let _ = capture_and_verify(
        &ui,
        NON_MODAL_NESTED_SIZE,
        Some("p77_non_modal.png"),
        "non-modal drawer open with background interaction",
    );
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);
}

#[test]
fn drawer_vaul_registry_default_snap_and_event_relay_gpu() {
    // Verify T1 (omitting `active_snap_point` preserves uncontrolled `default_snap_point` + reset)
    // and T2 (`on active_snap_point_change(next)` event relay) through real `@fret_ui/app` DrawerRoot.
    let source = r#"@fret(1)
import {
    AppTokens,
    DrawerClose,
    DrawerContent,
    DrawerHandle,
    DrawerHeader,
    DrawerRoot,
    DrawerTitle,
    DrawerTrigger,
    light,
} from "@fret_ui/app"

action relay_snap(Number) = "p77.relay_snap"

export component Main() {
    state unctrl_open: Bool = true
    state oneway_open: Bool = false
    state fixed_snap: Number = 0.5

    col(
        w: 760dp,
        h: 520dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        DrawerRoot(
            key: "unctrl_root",
            open <=> unctrl_open,
            snap_points: [0.5, 1.0],
            default_snap_point: 0.5,
        ) {
            DrawerTrigger(key: "unctrl_trigger", label: "Open Uncontrolled")
            DrawerContent(key: "unctrl_content") {
                fill handle {
                    DrawerHandle(key: "unctrl_handle")
                }
                DrawerHeader {
                    DrawerTitle(title: "Uncontrolled Snap")
                }
                DrawerClose(key: "unctrl_close", label: "Close")
            }
        }
        DrawerRoot(
            key: "oneway_root",
            open <=> oneway_open,
            snap_points: [0.5, 1.0],
            active_snap_point: fixed_snap,
        ) {
            on active_snap_point_change(next) => emit relay_snap(next)
            DrawerTrigger(key: "oneway_trigger", label: "Open Event Relay")
            DrawerContent(key: "oneway_content") {
                fill handle {
                    DrawerHandle(key: "oneway_handle")
                }
                DrawerHeader {
                    DrawerTitle(title: "Event Relay Snap")
                }
                DrawerClose(key: "oneway_close", label: "Close")
            }
        }
    }
}
"#;
    let mut ui = mount_specimen("t1_t2_relay.fret", source, SNAP_HANDLE_SIZE, false, false);
    for _ in 0..10 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }

    // T1: Uncontrolled DrawerRoot starts at default_snap_point 0.5, drags to 1.0, closes, reopens to 0.5.
    let unctrl_content = node_by_key(&ui, "unctrl_content");
    let unctrl_handle = node_by_key(&ui, "unctrl_handle");
    assert_eq!(
        ui.tree.state_attr(unctrl_content, "data-snap-point"),
        Some("0.5")
    );
    let h0 = bounds_center(&ui.tree, unctrl_handle);
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, h0));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(PointerPhase::Move([0.0, -140.0]).at(PointerId::Mouse, [h0[0], h0[1] - 140.0]));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [h0[0], h0[1] - 140.0]),
    );
    for _ in 0..60 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(
        ui.tree.state_attr(unctrl_content, "data-snap-point"),
        Some("1")
    );

    let close_pt = bounds_center(&ui.tree, node_by_key(&ui, "unctrl_close"));
    click_point(&mut ui, close_pt);
    for _ in 0..40 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    let trigger_pt = bounds_center(&ui.tree, node_by_key(&ui, "unctrl_trigger"));
    click_point(&mut ui, trigger_pt);
    for _ in 0..40 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(
        ui.tree
            .state_attr(node_by_key(&ui, "unctrl_content"), "data-snap-point"),
        Some("0.5"),
        "omitting active_snap_point on DrawerRoot must stay uncontrolled and reset to default_snap_point on reopen"
    );

    // Dismiss uncontrolled drawer with Escape, then open one-way drawer to verify T2 event relay.
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
        repeat: false,
    });
    for _ in 0..40 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(
        ui.tree
            .state_attr(node_by_key(&ui, "unctrl_content"), "data-presented"),
        None,
        "Escape must close uncontrolled drawer before opening one-way drawer"
    );
    let oneway_trigger = bounds_center(&ui.tree, node_by_key(&ui, "oneway_trigger"));
    click_point(&mut ui, oneway_trigger);
    for _ in 0..40 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    let oneway_content = node_by_key(&ui, "oneway_content");
    assert_eq!(
        ui.tree.state_attr(oneway_content, "data-presented"),
        Some("true"),
        "one-way DrawerRoot must open on trigger click"
    );
    assert_eq!(
        ui.tree.state_attr(oneway_content, "data-snap-point"),
        Some("0.5")
    );
    let oneway_handle = node_by_key(&ui, "oneway_handle");
    let oh = bounds_center(&ui.tree, oneway_handle);
    let _ = ui.take_output();
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, oh));
    pump_frame(&mut ui, Duration::from_millis(16));
    ui.dispatch(PointerPhase::Move([0.0, -140.0]).at(PointerId::Mouse, [oh[0], oh[1] - 140.0]));
    pump_frame(&mut ui, Duration::from_millis(16));
    assert_eq!(
        ui.tree.state_attr(oneway_content, "data-swiping"),
        Some("true")
    );
    ui.dispatch(
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [oh[0], oh[1] - 140.0]),
    );
    pump_frame(&mut ui, Duration::from_millis(16));
    let actions = ui.take_output().actions;
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action: id, payload: Some(UiValue::F64(val)), .. }
                if ui.store.action_interner().resolve(*id) == Some("p77.relay_snap")
                    && (*val - 1.0).abs() < 1e-4
        )),
        "DrawerRoot must relay active_snap_point_change(1.0), got {actions:?}"
    );
    for _ in 0..60 {
        pump_frame(&mut ui, Duration::from_millis(16));
    }
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);
}

#[test]
fn drawer_vaul_handle_contrast_across_light_dark_and_high_contrast_gpu() {
    for (label, theme_import, theme_name, high_contrast) in [
        ("light", "light", "light", false),
        ("dark", "dark", "dark", false),
        ("high_contrast", "high_contrast", "high_contrast", true),
    ] {
        let source = filmstrip_specimen_source(theme_import, theme_name);
        let mut ui = mount_specimen(
            &format!("handle_contrast_{label}.fret"),
            &source,
            FILMSTRIP_SIZE,
            false,
            high_contrast,
        );
        let open_pt = bounds_center(&ui.tree, node_by_key(&ui, "open_outer_btn"));
        click_point(&mut ui, open_pt);
        for _ in 0..60 {
            pump_frame(&mut ui, Duration::from_millis(16));
        }
        assert_eq!(wake_demand(&ui), WakeDemand::Parked);
        let capture = capture_and_verify(
            &ui,
            FILMSTRIP_SIZE,
            None,
            &format!("handle contrast {label}"),
        );
        let outer_rect = ui
            .tree
            .visual_bounds(node_by_key(&ui, "outer_content"))
            .unwrap();
        let handle_rect = ui
            .tree
            .visual_bounds(node_by_key(&ui, "outer_handle"))
            .unwrap();
        let panel_lum = sample_luminance(
            &capture,
            (outer_rect.x + 24.0) as u32,
            (outer_rect.y + 18.0) as u32,
        );
        let pill_lum = sample_luminance(
            &capture,
            (handle_rect.x + handle_rect.width * 0.5) as u32,
            (handle_rect.y + handle_rect.height * 0.5) as u32,
        );
        let cr = contrast_ratio(pill_lum, panel_lum);
        assert!(
            cr >= 3.0,
            "{label}: DrawerHandle pill must achieve >= 3:1 contrast against panel fill: cr={cr:.2} (pill={pill_lum:.3}, panel={panel_lum:.3})"
        );
        if high_contrast {
            let corner_lum = sample_luminance(&capture, 2, 2);
            let outer_scale = ui
                .tree
                .surface_layers(ui.root())
                .find(|layer| layer.root == node_by_key(&ui, "outer_content"))
                .unwrap()
                .backdrop_scale;
            assert_eq!(
                outer_scale, 1.0,
                "High Contrast must suppress backdrop scaling (corner_lum={corner_lum:.3})"
            );
        }
    }
}

#[test]
fn drawer_vaul_app_sheet_all_edges_and_rtl_half_snap_gpu() {
    for (label, dir, side) in [
        ("top", Direction::Ltr, ".Top"),
        ("bottom", Direction::Ltr, ".Bottom"),
        ("left", Direction::Ltr, ".Left"),
        ("right", Direction::Ltr, ".Right"),
        ("rtl_start", Direction::Rtl, ".Start"),
        ("rtl_end", Direction::Rtl, ".End"),
    ] {
        let dir_prop = if dir.is_rtl() { "direction: .rtl," } else { "" };
        let source = format!(
            r#"@fret(1)
import {{
    AppTokens,
    Button,
    SheetContent,
    SheetFooter,
    SheetHeader,
    SheetRoot,
    SheetTitle,
    light,
}} from "@fret_ui/app"

action sheet_last_clicked() = "p77.sheet_last"

export component Main() {{
    state open: Bool = true
    state snap: Number? = 0.5

    col(
        {dir_prop}
        w: 760dp,
        h: 520dp,
        pad: 20dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {{
        SheetRoot(
            key: "sheet_root",
            open <=> open,
            side: {side},
            swipe: true,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {{
            SheetContent(key: "sheet_content") {{
                SheetHeader {{
                    SheetTitle(title: "Edge Sheet {label}")
                }}
                col(w: 100%, gap: 8dp) {{
                    for idx in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] key idx {{
                        row(w: 100%, h: 40dp, bg: $AppTokens.surface.elevated) {{
                            text("Item row", selectable: false)
                        }}
                    }}
                }}
                SheetFooter {{
                    Button(key: "sheet_last_btn", label: "Confirm", variant: .Solid) {{
                        on activate => emit sheet_last_clicked()
                    }}
                }}
            }}
        }}
    }}
}}
"#
        );
        let mut pack = RegistryFixture::read("app");
        let file = format!("sheet_half_snap_{label}.fret");
        pack.replace(&file, source);
        let mut store = DataStore::new();
        set_fixture_locale(&mut store, dir);
        let env = SurfaceEnvironment::new(
            ViewportMetrics::new([SNAP_HANDLE_SIZE[0] as f32, SNAP_HANDLE_SIZE[1] as f32]),
            1.0,
            1.0,
        );
        let mut ui = FretTester::mount_with_options(
            pack.load(&file),
            "Main",
            (SNAP_HANDLE_SIZE[0] as f32, SNAP_HANDLE_SIZE[1] as f32),
            fret_base::CONTROL_TAGS,
            store,
            MountOptions {
                environment: EnvironmentScope::Initial(env),
                ..MountOptions::default()
            },
        )
        .expect("mount app sheet half-snap specimen");
        ui.set_environment(env);
        register_fonts(&mut ui, APP_FONTS);
        for _ in 0..45 {
            pump_frame(&mut ui, Duration::from_millis(16));
        }
        let content = node_by_key(&ui, "sheet_content");
        let last_btn = node_by_key(&ui, "sheet_last_btn");
        let mut scroll_vp = None;
        let mut stack = vec![content];
        while let Some(node) = stack.pop() {
            if ui.tree.scroll_limit(node)[1] > 10.0 {
                scroll_vp = Some(node);
                break;
            }
            stack.extend(ui.tree.children(node).iter().copied());
        }
        let scroll_vp =
            scroll_vp.unwrap_or_else(|| panic!("{label}: expected scrollable drawer_viewport"));
        let vp_visual = ui.tree.visual_bounds(scroll_vp).unwrap();
        assert!(
            vp_visual.x >= -1.0
                && vp_visual.y >= -1.0
                && vp_visual.x + vp_visual.width <= SNAP_HANDLE_SIZE[0] as f32 + 1.5
                && vp_visual.y + vp_visual.height <= SNAP_HANDLE_SIZE[1] as f32 + 1.5
                && vp_visual.width > 40.0
                && vp_visual.height > 40.0,
            "{label}: SheetContent half-snap scroll viewport must lie inside visible screen: {vp_visual:?}"
        );
        let max_scroll = ui.tree.scroll_limit(scroll_vp)[1];
        assert!(ui.tree.set_scroll_offset(scroll_vp, [0.0, max_scroll]));
        pump_frame(&mut ui, Duration::from_millis(16));
        let btn_rect = ui.tree.visual_bounds(last_btn).unwrap();
        assert!(
            btn_rect.x >= -1.0
                && btn_rect.y >= -1.0
                && btn_rect.x + btn_rect.width <= SNAP_HANDLE_SIZE[0] as f32 + 1.5
                && btn_rect.y + btn_rect.height <= SNAP_HANDLE_SIZE[1] as f32 + 1.5,
            "{label}: SheetFooter button must scroll into visible bounds at 0.5 snap: {btn_rect:?}"
        );
        let last_pt = bounds_center(&ui.tree, last_btn);
        let actions = click_point(&mut ui, last_pt);
        assert!(
            trigger_names(&ui.store, &actions)
                .iter()
                .any(|name| name == "p77.sheet_last"),
            "{label}: SheetFooter button must be clickable at 0.5 snap"
        );
    }
}
