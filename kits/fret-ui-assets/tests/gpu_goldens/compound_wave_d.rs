use std::{path::PathBuf, time::Duration};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, NodeKind, PointerButton, PointerId,
    PseudoState, UiTree, WakeDemand,
    input::PointerPhase,
    layout::{Direction, Display, ViewportMetrics},
    semantics::SemanticsRole,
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
        APP_FONTS, contrast_ratio, pixel_luminance, rects_overlap, register_fonts,
        set_fixture_locale,
    },
    fixtures::{RegistryFixture, mounted_path},
};

const SPECIMEN_SIZE: [u32; 2] = [980, 700];
const COMPACT_VIEWPORT_SIZE: [u32; 2] = [640, 560];

fn anatomy_specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AccordionContent,
    AccordionRoot,
    AccordionSection,
    AccordionTrigger,
    AppTokens,
    Button,
    Card,
    CollapsibleContent,
    CollapsibleRoot,
    CollapsibleTrigger,
    FramePanel,
    RadioGroupIndicator,
    RadioGroupItem,
    RadioGroupLabel,
    RadioGroupRoot,
    TabsClose,
    TabsContent,
    TabsIndicator,
    TabsList,
    TabsRoot,
    TabsScrollArea,
    TabsTrigger,
    ToggleGroupItem,
    ToggleGroupRoot,
    ToggleGroupSeparator,
    {theme_import},
}} from "@fret_ui/app"

export component Main() {{
    state seg_tab: String? = "account"
    state line_tab: String? = "overview"
    state faq_open: String? = "shipping"
    state details_open: Bool = false
    state alignment: String? = "center"
    state plan_tier: String? = "pro"

    col(
        w: 980dp,
        h: 700dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr], gap: 16dp) {{
            Card(key: "card_tabs", w: 100%, h: 100%, title: "Compound Tabs", show_footer: false) {{
                col(w: 100%, gap: 14dp) {{
                    TabsRoot::<String>(
                        key: "seg_tabs_root",
                        selected <=> seg_tab,
                        variant: .Segmented,
                    ) {{
                        TabsScrollArea(key: "seg_tabs_scroll") {{
                            TabsList(key: "seg_tabs_list") {{
                                TabsTrigger(key: "seg_tab_account", value: "account", label: "Account")
                                TabsTrigger(
                                    key: "seg_tab_billing",
                                    value: "billing",
                                    label: "Billing",
                                    closable: true,
                                ) {{
                                    fill close {{
                                        TabsClose(key: "seg_close_billing", value: "billing", label: "Billing")
                                    }}
                                }}
                                TabsTrigger(
                                    key: "seg_tab_security",
                                    value: "security",
                                    label: "Security",
                                    disabled: true,
                                )
                            }}
                        }}
                        TabsContent(key: "seg_content_account", value: "account", label: "Account") {{
                            FramePanel(key: "nested_frame_panel") {{
                                text("Nested FramePanel inside TabsContent", selectable: false)
                            }}
                        }}
                        TabsContent(key: "seg_content_billing", value: "billing", label: "Billing") {{
                            text("Billing settings and invoices", selectable: false)
                        }}
                    }}

                    TabsRoot::<String>(
                        key: "line_tabs_root",
                        selected <=> line_tab,
                        variant: .Underline,
                        indicator_duration: 120ms,
                    ) {{
                        TabsList(key: "line_tabs_list") {{
                            fill indicator {{
                                TabsIndicator(key: "line_tabs_indicator")
                            }}
                            TabsTrigger(key: "line_tab_overview", value: "overview", label: "Overview")
                            TabsTrigger(key: "line_tab_metrics", value: "metrics", label: "Metrics")
                            TabsTrigger(key: "line_tab_logs", value: "logs", label: "Logs")
                        }}
                        TabsContent(key: "line_content_overview", value: "overview", label: "Overview") {{
                            text("Underline indicator glides between triggers.", selectable: false)
                        }}
                        TabsContent(key: "line_content_metrics", value: "metrics", label: "Metrics") {{
                            text("Zero per-frame allocations in steady state.", selectable: false)
                        }}
                        TabsContent(key: "line_content_logs", value: "logs", label: "Logs") {{
                            text("Diagnostics output stream.", selectable: false)
                        }}
                    }}
                }}
            }}

            Card(
                key: "card_disclosure",
                w: 100%,
                h: 100%,
                title: "Accordion & Collapsible",
                show_footer: false,
            ) {{
                col(w: 100%, gap: 14dp) {{
                    AccordionRoot::<String>(
                        key: "acc_root",
                        expanded <=> faq_open,
                        collapsible: true,
                        reveal_duration: 120ms,
                    ) {{
                        AccordionSection(key: "acc_sec_shipping", value: "shipping") {{
                            AccordionTrigger(key: "acc_trig_shipping", label: "How fast is delivery?")
                            AccordionContent(key: "acc_content_shipping") {{
                                text("Dispatched within 24 hours.", selectable: false)
                            }}
                        }}
                        AccordionSection(key: "acc_sec_returns", value: "returns", divider: false) {{
                            AccordionTrigger(key: "acc_trig_returns", label: "Return policy")
                            AccordionContent(key: "acc_content_returns") {{
                                text("30-day return window.", selectable: false)
                            }}
                        }}
                    }}

                    CollapsibleRoot(
                        key: "col_root",
                        open <=> details_open,
                        reveal_duration: 120ms,
                    ) {{
                        row(w: 100%, distribute: .space_between, align_y: .center) {{
                            text("Build artifacts", font_weight: 500, selectable: false)
                            CollapsibleTrigger(key: "col_trig_wrap", attached: true) {{
                                Button(
                                    key: "col_toggle_btn",
                                    label: details_open ? "Hide" : "Show",
                                    variant: .Outline,
                                    size: .Sm,
                                )
                            }}
                        }}
                        CollapsibleContent(key: "col_content") {{
                            text("fret-ui-app-v0.1.0.fretpak", selectable: false)
                        }}
                    }}
                }}
            }}

            Card(
                key: "card_toggle",
                w: 100%,
                h: 100%,
                title: "Compound ToggleGroup",
                show_footer: false,
            ) {{
                col(w: 100%, gap: 12dp) {{
                    ToggleGroupRoot::<String>(
                        key: "tg_outline_root",
                        selected <=> alignment,
                        variant: .Outline,
                        spacing: 0dp,
                        allow_empty: false,
                    ) {{
                        ToggleGroupItem(key: "tg_left", value: "left", label: "Left")
                        ToggleGroupItem(key: "tg_center", value: "center", label: "Center")
                        ToggleGroupSeparator(key: "tg_sep")
                        ToggleGroupItem(key: "tg_right", value: "right", label: "Right")
                    }}
                }}
            }}

            Card(
                key: "card_radio",
                w: 100%,
                h: 100%,
                title: "Compound RadioGroup",
                show_footer: false,
            ) {{
                RadioGroupRoot::<String>(
                    key: "rg_root",
                    selected <=> plan_tier,
                    orientation: .Vertical,
                ) {{
                    RadioGroupLabel(key: "rg_label", label: "Select billing tier")
                    RadioGroupItem(key: "rg_starter", value: "starter", label: "Starter")
                    RadioGroupItem(key: "rg_pro", value: "pro", label: "Pro") {{
                        fill indicator {{
                            RadioGroupIndicator(key: "rg_pro_indicator")
                        }}
                        text("Pro — GPU & multi-theme", selectable: false)
                    }}
                    RadioGroupItem(
                        key: "rg_enterprise",
                        value: "enterprise",
                        label: "Enterprise",
                        disabled: true,
                    )
                }}
            }}
        }}
    }}
}}
"#
    )
}

fn rtl_and_scale_source() -> String {
    r#"@fret(1)
import {
    AccordionContent,
    AccordionRoot,
    AccordionSection,
    AccordionTrigger,
    AppTokens,
    RadioGroupItem,
    RadioGroupLabel,
    RadioGroupRoot,
    TabsContent,
    TabsList,
    TabsRoot,
    TabsTrigger,
    ToggleGroupItem,
    ToggleGroupRoot,
    dark,
} from "@fret_ui/app"

export component Main() {
    state tab: String? = "first"
    state acc: String? = "one"
    state align: String? = "start"
    state choice: String? = "a"
    col(
        w: 100%,
        h: 100%,
        pad: 16dp,
        gap: 14dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        TabsRoot::<String>(key: "rtl_tabs", selected <=> tab, variant: .Segmented) {
            TabsList(key: "rtl_tabs_list") {
                TabsTrigger(key: "rtl_tab_first", value: "first", label: "First")
                TabsTrigger(key: "rtl_tab_second", value: "second", label: "Second")
            }
            TabsContent(key: "rtl_panel_first", value: "first", label: "First") {
                text("First tab panel content", selectable: false)
            }
            TabsContent(key: "rtl_panel_second", value: "second", label: "Second") {
                text("Second tab panel content", selectable: false)
            }
        }
        AccordionRoot::<String>(key: "rtl_acc", expanded <=> acc, reveal_duration: 0ms) {
            AccordionSection(value: "one", divider: false) {
                AccordionTrigger(key: "rtl_acc_trig", label: "Expanded details")
                AccordionContent(key: "rtl_acc_content") {
                    text("Longer wrapping description for scale verification.", selectable: false)
                }
            }
        }
        ToggleGroupRoot::<String>(key: "rtl_tg", selected <=> align, variant: .Outline) {
            ToggleGroupItem(key: "rtl_tg_start", value: "start", label: "Start")
            ToggleGroupItem(key: "rtl_tg_end", value: "end", label: "End")
        }
        RadioGroupRoot::<String>(key: "rtl_rg", selected <=> choice, orientation: .Horizontal) {
            RadioGroupLabel(label: "Mode")
            RadioGroupItem(key: "rtl_rg_a", value: "a", label: "Alpha")
            RadioGroupItem(key: "rtl_rg_b", value: "b", label: "Beta")
        }
    }
}
"#
    .to_owned()
}

fn mount_source_with_env(
    file_name: &str,
    source: String,
    size: [u32; 2],
    direction: Direction,
    font_scale: f32,
) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace(file_name, source);
    let mut store = DataStore::new();
    if direction == Direction::Rtl {
        set_fixture_locale(&mut store, Direction::Rtl);
    }
    let env = SurfaceEnvironment::new(
        ViewportMetrics::new([size[0] as f32, size[1] as f32]),
        1.0,
        1.0,
    )
    .with_font_scale(font_scale);
    let mut tester = FretTester::mount_with_options(
        pack.load(file_name),
        "Main",
        (size[0] as f32, size[1] as f32),
        fret_base::CONTROL_TAGS,
        store,
        MountOptions::default()
            .with(|options| options.environment = EnvironmentScope::Initial(env)),
    )
    .expect("mount compound Wave D specimen");
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing keyed node `{key}`"))
}

fn find_descendant_kind(
    tree: &UiTree,
    root: NodeId,
    predicate: impl Fn(&NodeKind) -> bool,
) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if tree.kind(node).is_some_and(&predicate) {
            return Some(node);
        }
        stack.extend(tree.children(node).iter().rev().copied());
    }
    None
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    let rect = ui
        .tree
        .visual_bounds(keyed(ui, key))
        .unwrap_or_else(|| panic!("missing bounds for `{key}`"));
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn click_key_raw(ui: &mut FretTester, key: &str) {
    let pt = center_of(ui, key);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
}

fn click_key(ui: &mut FretTester, key: &str) {
    click_key_raw(ui, key);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
}

fn press_key(ui: &mut FretTester, key: KeyCode) {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Default::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
}

fn assert_parked(ui: &mut FretTester, context: &str) {
    let _ = ui.pump_until_settled().unwrap();
    ui.tree.admit_anim_frame_requests(ui.root());
    let idle = ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        idle.wake(),
        WakeDemand::Parked,
        "{context}: settled scene must park; wake sources: {:?}",
        ui.tree
            .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
    );
    for _ in 0..4 {
        let frame = ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(
            frame.wake(),
            WakeDemand::Parked,
            "{context}: parked scene woke unexpectedly"
        );
        assert!(
            !frame.repainted(),
            "{context}: parked scene must not repaint"
        );
    }
}

fn mean_luma_in_rect(capture: &Capture, rect: Rect) -> f32 {
    let [img_w, img_h] = capture.image.size();
    let x0 = (rect.x.floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = (rect.y.floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((rect.x + rect.width).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((rect.y + rect.height).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(
        x1 > x0 && y1 > y0,
        "empty sample rect {rect:?} -> [{x0}..{x1}]x[{y0}..{y1}]"
    );
    let mut sum = 0.0_f64;
    let mut count = 0_u64;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += f64::from(pixel_luminance(capture.image.pixel(x, y).unwrap()));
            count += 1;
        }
    }
    (sum / count as f64) as f32
}

fn assert_radio_dot_vs_ring_contrast(capture: &Capture, rect: Rect, min_ratio: f32, context: &str) {
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let dot_luma = mean_luma_in_rect(capture, Rect::new(cx - 1.5, cy - 1.5, 3.0, 3.0));
    let mut ring_sum = 0.0_f32;
    let mut ring_count = 0_u32;
    for (dx, dy) in [(5.0, 0.0), (-5.0, 0.0), (0.0, 5.0), (0.0, -5.0)] {
        let px = (cx + dx).round().max(0.0) as u32;
        let py = (cy + dy).round().max(0.0) as u32;
        if let Some(pixel) = capture.image.pixel(px, py) {
            ring_sum += pixel_luminance(pixel);
            ring_count += 1;
        }
    }
    assert!(ring_count == 4, "{context}: ring sample out of bounds");
    let ring_luma = ring_sum / ring_count as f32;
    let ratio = contrast_ratio(dot_luma.max(ring_luma), dot_luma.min(ring_luma));
    assert!(
        ratio >= min_ratio,
        "{context}: radio_dot center luma {dot_luma:.4} vs ring interior luma {ring_luma:.4} => contrast {ratio:.2} < {min_ratio:.2}"
    );
}

fn assert_toggle_selected_separation(
    capture: &Capture,
    root_rect: Rect,
    selected_rect: Rect,
    unselected_rect: Rect,
    context: &str,
) {
    // Sample a clean interior strip near the top of each toggle button (avoiding centered text and border AA).
    let interior_band = |r: Rect| Rect::new(r.x + 6.0, r.y + 3.0, (r.width - 12.0).max(4.0), 3.0);
    let sel_fill = mean_luma_in_rect(capture, interior_band(selected_rect));
    let unsel_fill = mean_luma_in_rect(capture, interior_band(unselected_rect));
    let fill_ratio = contrast_ratio(sel_fill.max(unsel_fill), sel_fill.min(unsel_fill));
    assert!(
        (sel_fill - unsel_fill).abs() > 0.02 && fill_ratio >= 1.18,
        "{context}: ToggleGroup selected interior fill ({sel_fill:.4}) must visually separate from unselected fill ({unsel_fill:.4}), ratio={fill_ratio:.2}"
    );
    // Verify ALL FOUR outer rounded corners of ToggleGroupRoot have continuous border strokes
    // (never chopped off into diagonal gaps by `overflow: .clip` slicing a square child border).
    let [img_w, img_h] = capture.image.size();
    let outside_luma = pixel_luminance(
        capture
            .image
            .pixel(
                ((root_rect.x - 4.0).floor() as i32).clamp(0, img_w as i32 - 1) as u32,
                ((root_rect.y - 4.0).floor() as i32).clamp(0, img_h as i32 - 1) as u32,
            )
            .unwrap(),
    );
    // Sample a 4x4 patch around the 45-degree arc of each of the 4 rounded corners (r ~= 6dp -> inset ~= 1.75px).
    let corners = [
        ("top-left", root_rect.x + 1.0, root_rect.y + 1.0),
        (
            "top-right",
            root_rect.x + root_rect.width - 4.0,
            root_rect.y + 1.0,
        ),
        (
            "bottom-left",
            root_rect.x + 1.0,
            root_rect.y + root_rect.height - 4.0,
        ),
        (
            "bottom-right",
            root_rect.x + root_rect.width - 4.0,
            root_rect.y + root_rect.height - 4.0,
        ),
    ];
    for (corner_name, cx, cy) in corners {
        let mut best_corner_delta = 0.0_f32;
        for dy in 0..3 {
            for dx in 0..3 {
                let px = (cx.floor() as i32 + dx).clamp(0, img_w as i32 - 1) as u32;
                let py = (cy.floor() as i32 + dy).clamp(0, img_h as i32 - 1) as u32;
                let luma = pixel_luminance(capture.image.pixel(px, py).unwrap());
                best_corner_delta = best_corner_delta.max((luma - outside_luma).abs());
            }
        }
        assert!(
            best_corner_delta > 0.018,
            "{context}: {corner_name} rounded outer corner border appears clipped/missing (best_delta={best_corner_delta:.4}, outside_luma={outside_luma:.4}, root_rect={root_rect:?})"
        );
    }
}

fn assert_region_contrast(capture: &Capture, rect: Rect, min_ratio: f32, context: &str) {
    let [img_w, img_h] = capture.image.size();
    let x0 = (rect.x.floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = (rect.y.floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((rect.x + rect.width).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((rect.y + rect.height).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(
        x1 > x0 + 2 && y1 > y0 + 2,
        "{context}: rect {rect:?} collapsed to [{x0}..{x1}]x[{y0}..{y1}]"
    );
    let mut min_luma = f32::INFINITY;
    let mut max_luma = f32::NEG_INFINITY;
    for y in y0..y1 {
        for x in x0..x1 {
            let luma = pixel_luminance(capture.image.pixel(x, y).unwrap());
            min_luma = min_luma.min(luma);
            max_luma = max_luma.max(luma);
        }
    }
    let ratio = contrast_ratio(max_luma, min_luma);
    assert!(
        ratio >= min_ratio,
        "{context}: contrast ratio {ratio:.2} < {min_ratio:.2} (luma [{min_luma:.4}, {max_luma:.4}])"
    );
}

fn capture_and_save(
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
        "{context}: missing glyph encountered"
    );
    if let (Some(name), Some(dir)) = (capture_name, std::env::var_os("FRET_P82_CAPTURE_DIR")) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
    capture
}

#[test]
fn compound_wave_d_anatomy_themes_motion_and_contrast_on_gpu() {
    for (label, theme_import, theme_name, png_name) in [
        ("light", "light", "light", "wave-d-light.png"),
        ("dark", "dark", "dark", "wave-d-dark.png"),
        (
            "high_contrast",
            "high_contrast",
            "high_contrast",
            "wave-d-hc.png",
        ),
    ] {
        let mut ui = mount_source_with_env(
            &format!("p82-wave-d-{label}.fret"),
            anatomy_specimen_source(theme_import, theme_name),
            SPECIMEN_SIZE,
            Direction::Ltr,
            1.0,
        );
        assert_parked(&mut ui, &format!("{label} initial mount"));

        // Nested FramePanel inside TabsContent must stay painted and non-blank.
        let nested_fp = keyed(&ui, "nested_frame_panel");
        assert!(ui.tree.is_painted(nested_fp));
        let nested_fp_rect = ui.tree.visual_bounds(nested_fp).unwrap();

        // RadioGroupIndicator dot contrast on checked item ("pro").
        let rg_pro_ind = keyed(&ui, "rg_pro_indicator");
        assert!(
            ui.tree
                .pseudo_state(rg_pro_ind)
                .contains(PseudoState::CHECKED)
        );
        let rg_pro_rect = ui.tree.visual_bounds(rg_pro_ind).unwrap();

        // ToggleGroup active + outline contrast (selected vs unselected blank interior + 4 outer corners).
        let tg_root_rect = ui
            .tree
            .visual_bounds(keyed(&ui, "tg_outline_root"))
            .unwrap();
        let tg_left_rect = ui.tree.visual_bounds(keyed(&ui, "tg_left")).unwrap();
        let tg_center_rect = ui.tree.visual_bounds(keyed(&ui, "tg_center")).unwrap();

        let capture = capture_and_save(&ui, SPECIMEN_SIZE, Some(png_name), label);
        assert_region_contrast(
            &capture,
            nested_fp_rect,
            2.0,
            &format!("{label} nested FramePanel"),
        );
        assert_radio_dot_vs_ring_contrast(
            &capture,
            rg_pro_rect,
            4.5,
            &format!("{label} RadioGroupIndicator dot vs ring"),
        );
        assert_toggle_selected_separation(
            &capture,
            tg_root_rect,
            tg_center_rect,
            tg_left_rect,
            &format!("{label} ToggleGroup selected vs unselected"),
        );

        // High-contrast selected Segmented TabsClose icon contrast on white accent tab surface.
        if label == "high_contrast" {
            let billing_rect = ui
                .tree
                .visual_bounds(keyed(&ui, "seg_tab_billing"))
                .unwrap();
            let pt = [
                billing_rect.x + 12.0,
                billing_rect.y + billing_rect.height * 0.5,
            ];
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
            ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
            ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
            ui.pump(Duration::ZERO).unwrap();
            ui.pump_until_settled().unwrap();
            assert!(
                ui.tree
                    .pseudo_state(keyed(&ui, "seg_tab_billing"))
                    .contains(PseudoState::SELECTED),
                "HC billing tab must be selected before sampling TabsClose contrast"
            );
            let hc_selected = capture_and_save(
                &ui,
                SPECIMEN_SIZE,
                Some("wave-d-hc-selected-close.png"),
                "high_contrast selected TabsClose",
            );
            let close_rect = ui
                .tree
                .visual_bounds(keyed(&ui, "seg_close_billing"))
                .unwrap();
            assert_region_contrast(
                &hc_selected,
                close_rect,
                4.5,
                "high_contrast selected Segmented TabsClose icon",
            );
            assert_parked(&mut ui, "high_contrast selected TabsClose");
        }

        // Interactive verification on Dark theme (intermediate indicator glide + reduced-motion snap,
        // Accordion chevron PI rad rotation + collapse + reduced-motion snap, Collapsible wrapped
        // Button trigger, ToggleGroup switch, RadioGroup switch).
        if label == "dark" {
            // 1. Tabs underline indicator intermediate PaintFlip interpolation + final settle.
            let indicator = keyed(&ui, "line_tabs_indicator");
            let before_x = ui.tree.paint_bounds(indicator).unwrap().x;
            click_key_raw(&mut ui, "line_tab_metrics");
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::from_millis(48)).unwrap();
            let mid_x = ui.tree.paint_bounds(indicator).unwrap().x;
            ui.pump_until_settled().unwrap();
            let after_x = ui.tree.paint_bounds(indicator).unwrap().x;
            assert!(
                after_x > before_x + 40.0,
                "underline TabsIndicator must move right from {before_x} to {after_x}"
            );
            assert!(
                mid_x > before_x + 2.0 && mid_x < after_x - 2.0,
                "underline TabsIndicator must interpolate mid-flight (before={before_x}, mid={mid_x}, after={after_x})"
            );

            // 2. Accordion expand/collapse + chevron PI rad rotation.
            let returns_trig = keyed(&ui, "acc_trig_returns");
            let returns_glyph =
                find_descendant_kind(&ui.tree, returns_trig, |k| matches!(k, NodeKind::Icon(_)))
                    .expect("AccordionTrigger must contain chevron icon");
            assert_eq!(
                ui.tree.transform(returns_glyph).map_or(0.0, |t| t.rotation),
                0.0
            );
            click_key(&mut ui, "acc_trig_returns");
            ui.pump_until_settled().unwrap();
            assert!(ui.tree.is_painted(keyed(&ui, "acc_content_returns")));
            let expanded_rot = ui.tree.transform(returns_glyph).map_or(0.0, |t| t.rotation);
            assert!(
                (expanded_rot - std::f32::consts::PI).abs() < 0.05,
                "expanded AccordionTrigger chevron must rotate to PI rad (180deg), got {expanded_rot}"
            );

            // Collapsing returns rotation back to 0.0 rad.
            click_key(&mut ui, "acc_trig_returns");
            ui.pump_until_settled().unwrap();
            assert!(!ui.tree.is_painted(keyed(&ui, "acc_content_returns")));
            let collapsed_rot = ui.tree.transform(returns_glyph).map_or(0.0, |t| t.rotation);
            assert!(
                collapsed_rot.abs() < 0.05,
                "collapsed AccordionTrigger chevron must return to 0.0 rad, got {collapsed_rot}"
            );

            // 3. Collapsible wrapped Button (Display::Contents) opens CollapsibleContent.
            let wrap = keyed(&ui, "col_trig_wrap");
            assert_eq!(
                ui.tree.effective_layout_display(wrap),
                Some(Display::Contents)
            );
            assert_ne!(
                ui.tree.semantic_node(wrap).unwrap().role,
                SemanticsRole::Button
            );
            let details_path = mounted_path(&ui, "details_open");
            assert_eq!(ui.store.get(details_path), Some(&UiValue::Bool(false)));
            click_key(&mut ui, "col_toggle_btn");
            ui.pump_until_settled().unwrap();
            assert_eq!(ui.store.get(details_path), Some(&UiValue::Bool(true)));
            assert!(ui.tree.is_painted(keyed(&ui, "col_content")));

            // 4. ToggleGroup switch + RadioGroup switch.
            click_key(&mut ui, "tg_right");
            assert_eq!(
                ui.store.get(mounted_path(&ui, "alignment")),
                Some(&UiValue::Str("right".into()))
            );
            click_key(&mut ui, "rg_starter");
            assert_eq!(
                ui.store.get(mounted_path(&ui, "plan_tier")),
                Some(&UiValue::Str("starter".into()))
            );
            assert!(
                !ui.tree
                    .pseudo_state(rg_pro_ind)
                    .contains(PseudoState::CHECKED)
            );

            // 5. Reduced motion snaps Accordion chevron immediately to PI rad and TabsIndicator immediately to final tab.
            let mut reduced_env = SurfaceEnvironment::new(
                ViewportMetrics::new([SPECIMEN_SIZE[0] as f32, SPECIMEN_SIZE[1] as f32]),
                1.0,
                1.0,
            );
            reduced_env.reduced_motion = Some(true);
            ui.set_environment(reduced_env);
            ui.tree.set_reduced_motion(true);
            ui.pump(Duration::ZERO).unwrap();

            click_key_raw(&mut ui, "acc_trig_returns");
            ui.pump(Duration::ZERO).unwrap();
            let rm_acc_rot = ui.tree.transform(returns_glyph).map_or(0.0, |t| t.rotation);
            assert!(
                (rm_acc_rot - std::f32::consts::PI).abs() < 0.05,
                "reduced_motion AccordionTrigger chevron must jump immediately to PI rad, got {rm_acc_rot}"
            );

            let logs_x = ui
                .tree
                .visual_bounds(keyed(&ui, "line_tab_logs"))
                .unwrap()
                .x;
            click_key_raw(&mut ui, "line_tab_logs");
            ui.pump(Duration::ZERO).unwrap();
            let rm_ind_x = ui.tree.paint_bounds(indicator).unwrap().x;
            assert!(
                (rm_ind_x - logs_x).abs() < 4.0,
                "reduced_motion TabsIndicator must snap immediately to Logs tab (indicator={rm_ind_x}, logs={logs_x})"
            );

            let dark_interacted = capture_and_save(
                &ui,
                SPECIMEN_SIZE,
                Some("wave-d-dark-interacted.png"),
                "dark interacted",
            );
            assert_toggle_selected_separation(
                &dark_interacted,
                ui.tree
                    .visual_bounds(keyed(&ui, "tg_outline_root"))
                    .unwrap(),
                ui.tree.visual_bounds(keyed(&ui, "tg_right")).unwrap(),
                ui.tree.visual_bounds(keyed(&ui, "tg_left")).unwrap(),
                "dark interacted ToggleGroup Right-end selected outer corners",
            );
            assert_parked(&mut ui, "dark interacted");
        }
    }
}

#[test]
fn compound_wave_d_rtl_and_2x_text_scale_layout_and_parked() {
    // 1. RTL layout mirroring.
    let mut rtl_ui = mount_source_with_env(
        "p82-wave-d-rtl.fret",
        rtl_and_scale_source(),
        COMPACT_VIEWPORT_SIZE,
        Direction::Rtl,
        1.0,
    );
    let first_tab = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_tab_first"))
        .unwrap();
    let second_tab = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_tab_second"))
        .unwrap();
    assert!(
        first_tab.x > second_tab.x,
        "RTL TabsList must place first tab ({first_tab:?}) to the right of second tab ({second_tab:?})"
    );
    let tg_start = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_tg_start"))
        .unwrap();
    let tg_end = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_tg_end"))
        .unwrap();
    assert!(
        tg_start.x > tg_end.x,
        "RTL ToggleGroup must place Start ({tg_start:?}) to the right of End ({tg_end:?})"
    );
    let _ = capture_and_save(
        &rtl_ui,
        COMPACT_VIEWPORT_SIZE,
        Some("wave-d-rtl.png"),
        "RTL",
    );
    assert_parked(&mut rtl_ui, "RTL Wave D");

    // 2. 2.0x text scale: zero overlap and clean keyboard navigation.
    let mut scaled_ui = mount_source_with_env(
        "p82-wave-d-2x.fret",
        rtl_and_scale_source(),
        COMPACT_VIEWPORT_SIZE,
        Direction::Ltr,
        2.0,
    );
    let s_first = scaled_ui
        .tree
        .visual_bounds(keyed(&scaled_ui, "rtl_tab_first"))
        .unwrap();
    let s_second = scaled_ui
        .tree
        .visual_bounds(keyed(&scaled_ui, "rtl_tab_second"))
        .unwrap();
    assert!(
        !rects_overlap(s_first, s_second, 0.5),
        "2.0x TabsTrigger bounds must not overlap: {s_first:?} vs {s_second:?}"
    );
    let rg_a = scaled_ui
        .tree
        .visual_bounds(keyed(&scaled_ui, "rtl_rg_a"))
        .unwrap();
    let rg_b = scaled_ui
        .tree
        .visual_bounds(keyed(&scaled_ui, "rtl_rg_b"))
        .unwrap();
    assert!(
        !rects_overlap(rg_a, rg_b, 0.5),
        "2.0x RadioGroupItem bounds must not overlap: {rg_a:?} vs {rg_b:?}"
    );
    assert!(
        scaled_ui
            .tree
            .set_focus_in(scaled_ui.root(), keyed(&scaled_ui, "rtl_tab_first"))
    );
    press_key(&mut scaled_ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(
        scaled_ui.store.get(mounted_path(&scaled_ui, "tab")),
        Some(&UiValue::Str("second".into()))
    );
    let _ = capture_and_save(
        &scaled_ui,
        COMPACT_VIEWPORT_SIZE,
        Some("wave-d-2x.png"),
        "2.0x",
    );
    assert_parked(&mut scaled_ui, "2.0x Wave D");
}
