use std::{path::PathBuf, time::Duration};

use fret_core::{
    FocusMode, InputEvent, KeyCode, KeyStroke, NodeId, NodeKind, PointerButton, PointerId, UiTree,
    WakeDemand,
    behaviors::{PlacementSide, PlacementTarget},
    input::PointerPhase,
    layout::{Direction, Display, ViewportMetrics},
    semantics::{HasPopup, SemanticsRole},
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

const SPECIMEN_SIZE: [u32; 2] = [920, 560];
const COMPACT_VIEWPORT_SIZE: [u32; 2] = [480, 320];

fn anatomy_specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Avatar,
    Button,
    Card,
    HoverCardContent,
    HoverCardDescription,
    HoverCardHeader,
    HoverCardRoot,
    HoverCardTitle,
    HoverCardTrigger,
    Input,
    Kbd,
    PopoverClose,
    PopoverContent,
    PopoverDescription,
    PopoverFooter,
    PopoverHeader,
    PopoverRoot,
    PopoverTitle,
    PopoverTrigger,
    TooltipContent,
    TooltipRoot,
    TooltipTrigger,
    {theme_import},
}} from "@fret_ui/app"

export component Main() {{
    state popover_open: Bool = false
    state hover_card_open: Bool = false
    state tooltip_open: Bool = false
    state dim_width: String = "100%"
    state dim_height: String = "25px"

    col(
        w: 920dp,
        h: 560dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr, 1fr], gap: 16dp) {{
            Card(w: 100%, h: 100%, title: "Compound Popover", show_footer: false) {{
                text(
                    "PopoverRoot + attached Button trigger & close",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                PopoverRoot(
                    key: "cmp_popover_root",
                    open <=> popover_open,
                    side: .Bottom,
                    align: .Start,
                    placement_gap: 6,
                ) {{
                    PopoverTrigger(key: "cmp_popover_trigger", attached: true) {{
                        Button(
                            key: "open_popover_btn",
                            label: "Open popover",
                            variant: .Outline,
                        )
                    }}
                    PopoverContent(key: "cmp_popover_content") {{
                        PopoverHeader(key: "cmp_popover_header") {{
                            PopoverTitle(
                                key: "cmp_popover_title",
                                title: "Dimensions",
                            )
                            PopoverDescription(
                                key: "cmp_popover_desc",
                                description: "Set the dimensions for the layer.",
                            )
                        }}
                        col(w: 100%, gap: $AppTokens.space.sm) {{
                            Input(
                                key: "cmp_popover_width",
                                label: "Width",
                                value <=> dim_width,
                            )
                            Input(
                                key: "cmp_popover_height",
                                label: "Height",
                                value <=> dim_height,
                            )
                        }}
                        PopoverFooter(key: "cmp_popover_footer") {{
                            PopoverClose(attached: true) {{
                                Button(
                                    key: "cmp_popover_close",
                                    label: "Done",
                                    variant: .Outline,
                                )
                            }}
                            Button(
                                key: "cmp_popover_apply",
                                label: "Apply",
                                variant: .Solid,
                            )
                        }}
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, title: "Compound HoverCard", show_footer: false) {{
                text(
                    "HoverCardRoot + Avatar + Header/Title/Description",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                row(w: 100%, align_x: .center) {{
                    HoverCardRoot(
                        key: "cmp_hc_root",
                        open <=> hover_card_open,
                        delay: 60ms,
                        side: .Bottom,
                        align: .Center,
                        placement_gap: 6,
                    ) {{
                        HoverCardTrigger(key: "cmp_hc_trigger", attached: true) {{
                            Button(
                                key: "open_hc_btn",
                                label: "@fret_ui",
                                variant: .Ghost,
                            )
                        }}
                        HoverCardContent(key: "cmp_hc_content") {{
                            row(w: 100%, gap: $AppTokens.space.md, align_y: .start) {{
                                Avatar(
                                    key: "cmp_hc_avatar",
                                    label: "Fret UI",
                                    initials: "FR",
                                )
                                col(w: 1fr, gap: $AppTokens.space.xs) {{
                                    HoverCardHeader(key: "cmp_hc_header") {{
                                        HoverCardTitle(
                                            key: "cmp_hc_title",
                                            title: "@fret_ui",
                                        )
                                        HoverCardDescription(
                                            key: "cmp_hc_desc",
                                            description: "Retained Rust GPU UI engine with accessible compound primitives.",
                                        )
                                    }}
                                    text(
                                        "Joined December 2026",
                                        font_size: $AppTokens.font.size_xs,
                                        color: $AppTokens.text.muted,
                                        selectable: false,
                                    )
                                }}
                            }}
                        }}
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, title: "Compound Tooltip", show_footer: false) {{
                text(
                    "TooltipRoot + Kbd + inverted arrow",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                row(w: 100%, pad_top: 32dp, align_x: .center) {{
                    TooltipRoot(
                        key: "cmp_tooltip_root",
                        open <=> tooltip_open,
                        delay: 60ms,
                        side: .Top,
                        align: .Center,
                        placement_gap: 6,
                    ) {{
                        TooltipTrigger(key: "cmp_tooltip_trigger", attached: true) {{
                            Button(
                                key: "open_tooltip_btn",
                                label: "Save file",
                                variant: .Outline,
                            )
                        }}
                        TooltipContent(key: "cmp_tooltip_content", message: "Save changes") {{
                            Kbd(
                                key: "cmp_tooltip_kbd",
                                label: "S",
                                chord: "Control+S",
                            )
                        }}
                    }}
                }}
            }}
        }}
    }}
}}
"#
    )
}

fn anchor_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    PopoverAnchor,
    PopoverArrow,
    PopoverClose,
    PopoverContent,
    PopoverDescription,
    PopoverFooter,
    PopoverHeader,
    PopoverRoot,
    PopoverTitle,
    PopoverTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    state box_anchor_open: Bool = false
    state attached_anchor_open: Bool = false

    col(
        w: 920dp,
        h: 560dp,
        pad: 20dp,
        gap: 24dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        PopoverRoot(
            key: "box_anchor_popover_root",
            w: 100%,
            open <=> box_anchor_open,
            side: .Bottom,
            align: .Center,
            placement_gap: 8,
        ) {
            row(w: 100%, pad_end: 100dp, align_x: .space_between, align_y: .center) {
                PopoverTrigger(attached: true) {
                    Button(
                        key: "box_anchor_trigger_btn",
                        label: "Open on anchor",
                        variant: .Outline,
                    )
                }
                PopoverAnchor(key: "box_anchor_target") {
                    row(
                        w: 132dp,
                        h: 36dp,
                        pad_x: $AppTokens.space.md,
                        align_x: .center,
                        align_y: .center,
                        radius: $AppTokens.radius.md,
                        bg: $AppTokens.surface.elevated,
                        border: { width: 1px, color: $AppTokens.border.default },
                    ) {
                        text("Anchor target", selectable: false)
                    }
                }
            }
            PopoverContent(key: "box_anchor_content") {
                fill arrow {
                    PopoverArrow()
                }
                PopoverHeader {
                    PopoverTitle(key: "box_anchor_title", title: "Anchored panel")
                    PopoverDescription(
                        key: "box_anchor_desc",
                        description: "Positioned against PopoverAnchor rather than PopoverTrigger.",
                    )
                }
                PopoverFooter {
                    PopoverClose(attached: true) {
                        Button(
                            key: "box_anchor_close_btn",
                            label: "Close",
                            variant: .Outline,
                        )
                    }
                }
            }
        }

        PopoverRoot(
            key: "attached_anchor_popover_root",
            w: 100%,
            open <=> attached_anchor_open,
            side: .Bottom,
            align: .Center,
            placement_gap: 8,
        ) {
            row(w: 100%, pad_end: 100dp, align_x: .space_between, align_y: .center) {
                PopoverTrigger(attached: true) {
                    Button(
                        key: "attached_anchor_trigger_btn",
                        label: "Open attached anchor",
                        variant: .Outline,
                    )
                }
                PopoverAnchor(key: "attached_anchor_wrap", attached: true) {
                    row(
                        key: "attached_anchor_target",
                        w: 140dp,
                        h: 36dp,
                        pad_x: $AppTokens.space.md,
                        align_x: .center,
                        align_y: .center,
                        radius: $AppTokens.radius.md,
                        bg: $AppTokens.surface.elevated,
                        border: { width: 1px, color: $AppTokens.border.default },
                    ) {
                        text("Attached target", selectable: false)
                    }
                }
            }
            PopoverContent(key: "attached_anchor_content") {
                fill arrow {
                    PopoverArrow()
                }
                PopoverHeader {
                    PopoverTitle(key: "attached_anchor_title", title: "Attached anchor panel")
                    PopoverDescription(
                        key: "attached_anchor_desc",
                        description: "Display::Contents PopoverAnchor resolves its wrapped layout descendant.",
                    )
                }
                PopoverFooter {
                    PopoverClose(attached: true) {
                        Button(
                            key: "attached_anchor_close_btn",
                            label: "Dismiss",
                            variant: .Outline,
                        )
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn rtl_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    HoverCardContent,
    HoverCardDescription,
    HoverCardHeader,
    HoverCardRoot,
    HoverCardTitle,
    HoverCardTrigger,
    PopoverContent,
    PopoverDescription,
    PopoverHeader,
    PopoverRoot,
    PopoverTitle,
    PopoverTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    state pop_start_open: Bool = false
    state pop_end_open: Bool = false
    state pop_right_open: Bool = false
    state hc_left_open: Bool = false
    state hc_start_open: Bool = false

    col(
        w: 920dp,
        h: 560dp,
        pad_top: 40dp,
        pad_x: 20dp,
        gap: 20dp,
        align_x: .center,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        PopoverRoot(
            key: "rtl_pop_start_root",
            open <=> pop_start_open,
            side: .Bottom,
            align: .Start,
            placement_gap: 6,
        ) {
            PopoverTrigger(attached: true) {
                Button(
                    key: "rtl_pop_start_btn",
                    label: "Popover Start",
                    variant: .Outline,
                )
            }
            PopoverContent(key: "rtl_pop_start_content") {
                PopoverHeader {
                    PopoverTitle(title: "RTL Start")
                    PopoverDescription(description: "Aligns logical start edge to the physical right.")
                }
            }
        }

        PopoverRoot(
            key: "rtl_pop_end_root",
            open <=> pop_end_open,
            side: .Bottom,
            align: .End,
            placement_gap: 6,
        ) {
            PopoverTrigger(attached: true) {
                Button(
                    key: "rtl_pop_end_btn",
                    label: "Popover End",
                    variant: .Outline,
                )
            }
            PopoverContent(key: "rtl_pop_end_content") {
                PopoverHeader {
                    PopoverTitle(title: "RTL End")
                    PopoverDescription(description: "Aligns logical end edge to the physical left.")
                }
            }
        }

        PopoverRoot(
            key: "rtl_pop_right_root",
            open <=> pop_right_open,
            side: .Right,
            align: .Center,
            placement_gap: 8,
        ) {
            PopoverTrigger(attached: true) {
                Button(
                    key: "rtl_pop_right_btn",
                    label: "Popover Right",
                    variant: .Outline,
                )
            }
            PopoverContent(key: "rtl_pop_right_content") {
                PopoverHeader {
                    PopoverTitle(title: "Physical Right")
                    PopoverDescription(description: "Stays on the physical right side in RTL.")
                }
            }
        }

        HoverCardRoot(
            key: "rtl_hc_left_root",
            open <=> hc_left_open,
            delay: 40ms,
            side: .Left,
            align: .Center,
            placement_gap: 8,
        ) {
            HoverCardTrigger(attached: true) {
                Button(
                    key: "rtl_hc_left_btn",
                    label: "Hover Left",
                    variant: .Outline,
                )
            }
            HoverCardContent(key: "rtl_hc_left_content") {
                HoverCardHeader {
                    HoverCardTitle(title: "Physical Left")
                    HoverCardDescription(description: "Stays on the physical left side in RTL.")
                }
            }
        }

        HoverCardRoot(
            key: "rtl_hc_start_root",
            open <=> hc_start_open,
            delay: 40ms,
            side: .Bottom,
            align: .Start,
            placement_gap: 6,
        ) {
            HoverCardTrigger(attached: true) {
                Button(
                    key: "rtl_hc_start_btn",
                    label: "Hover Start",
                    variant: .Outline,
                )
            }
            HoverCardContent(key: "rtl_hc_start_content") {
                HoverCardHeader {
                    HoverCardTitle(title: "RTL Hover Start")
                    HoverCardDescription(description: "Mirrors logical start alignment in RTL.")
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn compact_2x_popover_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    Input,
    PopoverClose,
    PopoverContent,
    PopoverDescription,
    PopoverFooter,
    PopoverHeader,
    PopoverRoot,
    PopoverTitle,
    PopoverTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    state popover_open: Bool = false
    state width_val: String = "288px"
    state height_val: String = "480px"
    state padding_val: String = "16px"

    col(
        w: 100%,
        h: 100%,
        pad: 12dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        PopoverRoot(
            key: "compact_popover_root",
            open <=> popover_open,
            side: .Bottom,
            align: .Start,
            placement_gap: 4,
        ) {
            PopoverTrigger(attached: true) {
                Button(
                    key: "open_compact_popover_btn",
                    label: "Edit",
                    variant: .Outline,
                )
            }
            PopoverContent(key: "compact_popover_content") {
                PopoverHeader {
                    PopoverTitle(
                        key: "compact_popover_title",
                        title: "LayerDimensionsConfigurationWithoutBreakpointsToken",
                    )
                    PopoverDescription(
                        description: "Configure explicit pixel width, height, and padding rules for this anchored surface.",
                    )
                }
                col(w: 100%, gap: $AppTokens.space.sm) {
                    Input(
                        key: "compact_width_input",
                        label: "Width",
                        value <=> width_val,
                    )
                    Input(
                        key: "compact_height_input",
                        label: "Height",
                        value <=> height_val,
                    )
                    Input(
                        key: "compact_padding_input",
                        label: "Padding",
                        value <=> padding_val,
                    )
                }
                PopoverFooter {
                    PopoverClose(attached: true) {
                        Button(
                            key: "compact_popover_close",
                            label: "Done",
                            variant: .Solid,
                        )
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn hover_interaction_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Avatar,
    Button,
    HoverCardContent,
    HoverCardDescription,
    HoverCardHeader,
    HoverCardRoot,
    HoverCardTitle,
    HoverCardTrigger,
    Kbd,
    TooltipContent,
    TooltipProvider,
    TooltipRoot,
    TooltipTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    state hc_open: Bool = false

    col(
        w: 920dp,
        h: 560dp,
        pad_top: 88dp,
        pad_x: 32dp,
        gap: 56dp,
        align_x: .center,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        TooltipProvider(delay_ms: 80, skip_delay_ms: 240.0) {
            row(w: .fit, gap: 20dp, align_y: .center) {
                TooltipRoot(
                    key: "tip_first_root",
                    side: .Top,
                    align: .Center,
                    placement_gap: 6,
                ) {
                    TooltipTrigger(attached: true) {
                        Button(
                            key: "tip_first_btn",
                            label: "Save draft",
                            variant: .Outline,
                        )
                    }
                    TooltipContent(key: "tip_first_content") {
                        row(w: .fit, align_y: .center, gap: $AppTokens.space.sm) {
                            text("Save draft", selectable: false, hit: .none)
                            Kbd(label: "S", chord: "Control+S")
                        }
                    }
                }
                TooltipRoot(
                    key: "tip_second_root",
                    side: .Top,
                    align: .Center,
                    placement_gap: 6,
                ) {
                    TooltipTrigger(attached: true) {
                        Button(
                            key: "tip_second_btn",
                            label: "Publish",
                            variant: .Outline,
                        )
                    }
                    TooltipContent(key: "tip_second_content") {
                        row(w: .fit, align_y: .center, gap: $AppTokens.space.sm) {
                            text("Publish release", selectable: false, hit: .none)
                            Kbd(label: "P", chord: "Control+Shift+P")
                        }
                    }
                }
                TooltipRoot(
                    key: "tip_icon_root",
                    side: .Top,
                    align: .Center,
                    placement_gap: 6,
                ) {
                    TooltipTrigger(
                        key: "tip_icon_trigger",
                        label: "Help info",
                        size: .Icon,
                    )
                    TooltipContent(key: "tip_icon_content", message: "Icon trigger help")
                }
            }
        }

        HoverCardRoot(
            key: "corridor_hc_root",
            open <=> hc_open,
            delay: 80ms,
            side: .Bottom,
            align: .Center,
            placement_gap: 8,
        ) {
            HoverCardTrigger(attached: true) {
                Button(
                    key: "corridor_hc_btn",
                    label: "@fret_ui",
                    variant: .Outline,
                )
            }
            HoverCardContent(key: "corridor_hc_content") {
                row(w: 100%, gap: $AppTokens.space.md, align_y: .start) {
                    Avatar(label: "Fret UI", initials: "FR")
                    col(w: 1fr, gap: $AppTokens.space.xs) {
                        HoverCardHeader {
                            HoverCardTitle(
                                key: "corridor_hc_title",
                                title: "@fret_ui",
                            )
                            HoverCardDescription(
                                key: "corridor_hc_desc",
                                description: "Interactive hover card with safe pointer corridor.",
                            )
                        }
                        Button(
                            key: "corridor_hc_follow",
                            label: "Follow",
                            variant: .Secondary,
                            size: .Sm,
                        )
                    }
                }
            }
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
        MountOptions {
            environment: EnvironmentScope::Initial(env),
            ..MountOptions::default()
        },
    )
    .expect("mount compound popovers specimen");
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn capture_and_verify_panel(
    ui: &FretTester,
    size: [u32; 2],
    panel: Rect,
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
    assert_panel_non_blank(&capture, panel, context);
    if let (Some(name), Some(dir)) = (capture_name, std::env::var_os("FRET_P75_CAPTURE_DIR")) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
    capture
}

fn assert_panel_non_blank(capture: &Capture, panel: Rect, context: &str) {
    let [img_w, img_h] = capture.image.size();
    let x0 = ((panel.x + 2.0).floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = ((panel.y + 2.0).floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((panel.x + panel.width - 2.0).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((panel.y + panel.height - 2.0).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(
        x1 > x0 + 4 && y1 > y0 + 4,
        "{context}: panel rect {panel:?} collapsed to empty pixel span [{x0}..{x1}]x[{y0}..{y1}]"
    );
    let mut min_luma = f32::INFINITY;
    let mut max_luma = f32::NEG_INFINITY;
    let mut opaque = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = capture.image.pixel(x, y).unwrap();
            if pixel[3] == 255 {
                opaque += 1;
            }
            let luma = pixel_luminance(pixel);
            min_luma = min_luma.min(luma);
            max_luma = max_luma.max(luma);
        }
    }
    assert!(
        opaque > 0,
        "{context}: panel rect {panel:?} rendered zero opaque pixels"
    );
    let ratio = contrast_ratio(max_luma, min_luma);
    assert!(
        ratio >= 2.0,
        "{context}: panel rect {panel:?} looks blank/flat (min_luma={min_luma:.4}, max_luma={max_luma:.4}, ratio={ratio:.2})"
    );
}

fn assert_protruding_arrow_painted(
    capture: &Capture,
    panel: Rect,
    arrow: Rect,
    edge: PlacementSide,
    min_channel_delta: u8,
    min_contrast: f32,
    context: &str,
) {
    let [img_w, img_h] = capture.image.size();
    let max_x = img_w as i32;
    let max_y = img_h as i32;
    // Sample strictly outside the panel edge (1px clear of the seam) so panel borders/fills
    // can never masquerade as a painted protruding arrow triangle.
    let (protruding, backdrop_samples) = match edge {
        PlacementSide::Above => {
            let y0 = arrow.y;
            let y1 = (panel.y - 1.0).min(arrow.y + arrow.height);
            let mid_y = (y0 + y1) * 0.5;
            (
                Rect::new(arrow.x, y0, arrow.width, (y1 - y0).max(0.0)),
                [
                    [arrow.x - 12.0, mid_y],
                    [arrow.x + arrow.width + 12.0, mid_y],
                ],
            )
        }
        PlacementSide::Below => {
            let y0 = (panel.y + panel.height + 1.0).max(arrow.y);
            let y1 = arrow.y + arrow.height;
            let mid_y = (y0 + y1) * 0.5;
            (
                Rect::new(arrow.x, y0, arrow.width, (y1 - y0).max(0.0)),
                [
                    [arrow.x - 12.0, mid_y],
                    [arrow.x + arrow.width + 12.0, mid_y],
                ],
            )
        }
        PlacementSide::Left => {
            let x0 = arrow.x;
            let x1 = (panel.x - 1.0).min(arrow.x + arrow.width);
            let mid_x = (x0 + x1) * 0.5;
            (
                Rect::new(x0, arrow.y, (x1 - x0).max(0.0), arrow.height),
                [
                    [mid_x, arrow.y - 12.0],
                    [mid_x, arrow.y + arrow.height + 12.0],
                ],
            )
        }
        PlacementSide::Right => {
            let x0 = (panel.x + panel.width + 1.0).max(arrow.x);
            let x1 = arrow.x + arrow.width;
            let mid_x = (x0 + x1) * 0.5;
            (
                Rect::new(x0, arrow.y, (x1 - x0).max(0.0), arrow.height),
                [
                    [mid_x, arrow.y - 12.0],
                    [mid_x, arrow.y + arrow.height + 12.0],
                ],
            )
        }
    };
    let x0 = (protruding.x.floor() as i32).clamp(0, max_x) as u32;
    let y0 = (protruding.y.floor() as i32).clamp(0, max_y) as u32;
    let x1 = ((protruding.x + protruding.width).ceil() as i32).clamp(0, max_x) as u32;
    let y1 = ((protruding.y + protruding.height).ceil() as i32).clamp(0, max_y) as u32;
    assert!(
        x1 > x0 + 1 && y1 > y0 + 1,
        "{context}: protruding arrow sub-rect {protruding:?} outside {panel:?} (arrow {arrow:?}, edge {edge:?}) collapsed to [{x0}..{x1}]x[{y0}..{y1}]"
    );

    let bg = backdrop_samples
        .into_iter()
        .find_map(|[bx, by]| {
            let px = (bx.round() as i32).clamp(0, max_x - 1) as u32;
            let py = (by.round() as i32).clamp(0, max_y - 1) as u32;
            capture.image.pixel(px, py)
        })
        .expect("backdrop sample outside arrow must lie within capture bounds");
    let bg_luma = pixel_luminance(bg);

    let mut painted_pixels = 0usize;
    let mut max_delta = 0u8;
    let mut max_contrast = 1.0f32;
    let mut peak_pixel = bg;
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = capture.image.pixel(x, y).unwrap();
            let delta = pixel[0]
                .abs_diff(bg[0])
                .max(pixel[1].abs_diff(bg[1]))
                .max(pixel[2].abs_diff(bg[2]));
            if pixel[3] == 255 && delta >= 12 {
                painted_pixels += 1;
            }
            if delta > max_delta {
                max_delta = delta;
                peak_pixel = pixel;
            }
            let luma = pixel_luminance(pixel);
            let ratio = contrast_ratio(luma.max(bg_luma), luma.min(bg_luma));
            max_contrast = max_contrast.max(ratio);
        }
    }
    assert!(
        painted_pixels >= 6 && max_delta >= min_channel_delta && max_contrast >= min_contrast,
        "{context}: protruding arrow {protruding:?} failed contrast against backdrop {bg:?} (peak={peak_pixel:?}, painted_pixels={painted_pixels}, max_delta={max_delta} < {min_channel_delta}, max_contrast={max_contrast:.2} < {min_contrast:.2})"
    );
}

fn find_descendant_kind(
    tree: &UiTree,
    root: NodeId,
    predicate: impl Fn(&NodeKind) -> bool + Copy,
) -> Option<NodeId> {
    for &child in tree.children(root) {
        if tree.kind(child).is_some_and(predicate) {
            return Some(child);
        }
        if let Some(found) = find_descendant_kind(tree, child, predicate) {
            return Some(found);
        }
    }
    None
}

fn assert_parked(ui: &mut FretTester, context: &str) {
    let _ = ui.pump_until_settled().unwrap();
    ui.tree.admit_anim_frame_requests(ui.root());
    let idle = ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        idle.wake,
        WakeDemand::Parked,
        "{context}: settled scene must park; wake sources: {:?}",
        ui.tree
            .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
    );
    for _ in 0..4 {
        let frame = ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(
            frame.wake,
            WakeDemand::Parked,
            "{context}: parked scene woke unexpectedly"
        );
        assert!(!frame.repainted, "{context}: parked scene must not repaint");
    }
}

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing key `{key}`"))
}

fn wrapped_button(ui: &FretTester, key: &str) -> NodeId {
    let outer = keyed(ui, key);
    ui.tree
        .find_by_key(outer, "button")
        .unwrap_or_else(|| panic!("wrapped Button `{key}` must contain inner PressButton trigger"))
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    let id = keyed(ui, key);
    let rect = ui.tree.visual_bounds(id).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn move_pointer(ui: &mut FretTester, from: [f32; 2], to: [f32; 2]) {
    ui.dispatch(PointerPhase::Move([to[0] - from[0], to[1] - from[1]]).at(PointerId::Mouse, to));
}

fn click_key(ui: &mut FretTester, key: &str) {
    let pt = center_of(ui, key);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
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

fn rect_contains(outer: Rect, inner: Rect, eps: f32) -> bool {
    inner.x >= outer.x - eps
        && inner.y >= outer.y - eps
        && inner.x + inner.width <= outer.x + outer.width + eps
        && inner.y + inner.height <= outer.y + outer.height + eps
}

fn find_scroll_view(tree: &UiTree, root: NodeId) -> Option<NodeId> {
    if tree
        .semantic_node(root)
        .is_some_and(|node| node.role == SemanticsRole::ScrollView)
    {
        return Some(root);
    }
    for &child in tree.children(root) {
        if let Some(found) = find_scroll_view(tree, child) {
            return Some(found);
        }
    }
    None
}

#[test]
fn compound_popovers_light_dark_high_contrast_capture_and_anatomy() {
    for (slug, theme_import, theme_name) in [
        ("light", "light", "light"),
        ("dark", "dark", "dark"),
        ("hc", "high_contrast", "high_contrast"),
    ] {
        let mut ui = mount_source_with_env(
            "p75-compound-anatomy.fret",
            anatomy_specimen_source(theme_import, theme_name),
            SPECIMEN_SIZE,
            Direction::Ltr,
            1.0,
        );

        // 1. Compound Popover (attached Button trigger + 288dp panel + form rows + attached close).
        let popover_trigger_wrap = keyed(&ui, "cmp_popover_trigger");
        let open_popover_btn = wrapped_button(&ui, "open_popover_btn");
        let popover_content = keyed(&ui, "cmp_popover_content");
        let popover_title = keyed(&ui, "cmp_popover_title");
        let popover_desc = keyed(&ui, "cmp_popover_desc");

        assert_eq!(
            ui.tree.effective_layout_display(popover_trigger_wrap),
            Some(Display::Contents),
            "{slug}: PopoverTrigger(attached: true) must use Display::Contents"
        );
        assert_eq!(ui.tree.focus_mode(popover_trigger_wrap), FocusMode::None);
        let popover_trigger_sem = ui.tree.semantic_node(open_popover_btn).unwrap();
        assert_eq!(popover_trigger_sem.role, SemanticsRole::Button);
        assert_eq!(popover_trigger_sem.has_popup, Some(HasPopup::Dialog));
        assert!(
            popover_trigger_sem.controls.contains(&popover_content),
            "{slug}: wrapped Popover trigger must control cmp_popover_content, got {:?}",
            popover_trigger_sem.controls
        );

        click_key(&mut ui, "open_popover_btn");
        let popover_open_path = mounted_path(&ui, "popover_open");
        assert_eq!(
            ui.store.get(popover_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: clicking wrapped PopoverTrigger button must open Popover"
        );
        assert!(
            ui.tree.layer_surface(popover_content).is_some(),
            "{slug}: PopoverContent must be presented on a live layer"
        );
        let popover_sem = ui.tree.semantic_node(popover_content).unwrap();
        assert_eq!(popover_sem.role, SemanticsRole::Dialog);
        assert_eq!(
            popover_sem.labelled_by,
            Some(popover_title),
            "{slug}: PopoverContent must project automatic labelled_by from PopoverTitle"
        );
        assert_eq!(
            popover_sem.described_by,
            Some(popover_desc),
            "{slug}: PopoverContent must project automatic described_by from PopoverDescription"
        );

        let popover_trigger_rect = ui
            .tree
            .visual_bounds(keyed(&ui, "open_popover_btn"))
            .unwrap();
        let popover_rect = ui.tree.visual_bounds(popover_content).unwrap();
        let popover_placed = ui.tree.layer_placement(popover_content).unwrap();
        assert!(
            matches!(popover_placed.target, PlacementTarget::Anchor(_)),
            "{slug}: PopoverContent must be anchored (not ViewportCenter), got {:?}",
            popover_placed.target
        );
        assert!(
            (286.0..=290.0).contains(&popover_rect.width),
            "{slug}: PopoverContent width must be ~288dp (w-72), got {popover_rect:?}"
        );
        assert!(
            !rects_overlap(popover_rect, popover_trigger_rect, 0.0)
                && popover_rect.y >= popover_trigger_rect.y + popover_trigger_rect.height - 0.5,
            "{slug}: PopoverContent {popover_rect:?} must sit strictly below trigger {popover_trigger_rect:?}"
        );
        let _ = capture_and_verify_panel(
            &ui,
            SPECIMEN_SIZE,
            popover_rect,
            Some(&format!("popover-{slug}.png")),
            &format!("{slug} PopoverContent"),
        );

        click_key(&mut ui, "cmp_popover_close");
        assert_eq!(
            ui.store.get(popover_open_path),
            Some(&UiValue::Bool(false)),
            "{slug}: clicking wrapped PopoverClose button must close Popover"
        );
        assert!(ui.tree.layer_surface(popover_content).is_none());

        // 2. Compound HoverCard (attached Button trigger + 256dp panel + Avatar + Header/Title/Description).
        let hc_trigger_wrap = keyed(&ui, "cmp_hc_trigger");
        let open_hc_btn = wrapped_button(&ui, "open_hc_btn");
        let hc_content = keyed(&ui, "cmp_hc_content");
        let hc_title = keyed(&ui, "cmp_hc_title");
        let hc_desc = keyed(&ui, "cmp_hc_desc");
        let hc_avatar = keyed(&ui, "cmp_hc_avatar");

        assert_eq!(
            ui.tree.effective_layout_display(hc_trigger_wrap),
            Some(Display::Contents)
        );
        assert_eq!(ui.tree.focus_mode(hc_trigger_wrap), FocusMode::None);
        let hc_trigger_sem = ui.tree.semantic_node(open_hc_btn).unwrap();
        assert_eq!(hc_trigger_sem.role, SemanticsRole::Button);
        assert_eq!(hc_trigger_sem.has_popup, Some(HasPopup::Dialog));
        assert!(hc_trigger_sem.controls.contains(&hc_content));

        let hc_pt = center_of(&ui, "open_hc_btn");
        move_pointer(&mut ui, [8.0, 8.0], hc_pt);
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(70)).unwrap();
        ui.pump_until_settled().unwrap();

        let hc_open_path = mounted_path(&ui, "hover_card_open");
        assert_eq!(
            ui.store.get(hc_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: hovering wrapped HoverCardTrigger must open HoverCard"
        );
        assert!(ui.tree.layer_surface(hc_content).is_some());
        let hc_sem = ui.tree.semantic_node(hc_content).unwrap();
        assert_eq!(hc_sem.role, SemanticsRole::Dialog);
        assert_eq!(
            hc_sem.labelled_by,
            Some(hc_title),
            "{slug}: HoverCardContent must project automatic labelled_by from HoverCardTitle"
        );
        assert_eq!(
            hc_sem.described_by,
            Some(hc_desc),
            "{slug}: HoverCardContent must project automatic described_by from HoverCardDescription"
        );

        let hc_trigger_rect = ui.tree.visual_bounds(keyed(&ui, "open_hc_btn")).unwrap();
        let hc_rect = ui.tree.visual_bounds(hc_content).unwrap();
        let hc_placed = ui.tree.layer_placement(hc_content).unwrap();
        assert!(
            matches!(hc_placed.target, PlacementTarget::Anchor(_)),
            "{slug}: HoverCardContent must be anchored (not ViewportCenter), got {:?}",
            hc_placed.target
        );
        assert!(
            (254.0..=258.0).contains(&hc_rect.width),
            "{slug}: HoverCardContent width must be ~256dp (w-64), got {hc_rect:?}"
        );
        assert!(
            !rects_overlap(hc_rect, hc_trigger_rect, 0.0)
                && hc_rect.y >= hc_trigger_rect.y + hc_trigger_rect.height - 0.5,
            "{slug}: HoverCardContent {hc_rect:?} must sit strictly below trigger {hc_trigger_rect:?}"
        );
        assert!(ui.tree.is_painted(hc_avatar));
        assert!(
            rect_contains(hc_rect, ui.tree.visual_bounds(hc_avatar).unwrap(), 0.5),
            "{slug}: HoverCard Avatar must render inside HoverCardContent"
        );
        let _ = capture_and_verify_panel(
            &ui,
            SPECIMEN_SIZE,
            hc_rect,
            Some(&format!("hover-card-{slug}.png")),
            &format!("{slug} HoverCardContent"),
        );

        move_pointer(&mut ui, hc_pt, [8.0, 8.0]);
        ui.pump(Duration::ZERO).unwrap();
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.store.get(hc_open_path), Some(&UiValue::Bool(false)));
        assert!(ui.tree.layer_surface(hc_content).is_none());

        // 3. Compound Tooltip (attached Button trigger + rich Kbd content + arrow + described_by).
        let tooltip_trigger_wrap = keyed(&ui, "cmp_tooltip_trigger");
        let open_tooltip_btn = wrapped_button(&ui, "open_tooltip_btn");
        let tooltip_content = keyed(&ui, "cmp_tooltip_content");
        let tooltip_kbd = keyed(&ui, "cmp_tooltip_kbd");

        assert_eq!(
            ui.tree.effective_layout_display(tooltip_trigger_wrap),
            Some(Display::Contents)
        );
        assert_eq!(ui.tree.focus_mode(tooltip_trigger_wrap), FocusMode::None);
        assert_eq!(
            ui.tree
                .semantic_node(open_tooltip_btn)
                .unwrap()
                .described_by,
            None,
            "{slug}: closed Tooltip must not project described_by onto wrapped Button"
        );

        let tip_pt = center_of(&ui, "open_tooltip_btn");
        move_pointer(&mut ui, [8.0, 8.0], tip_pt);
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(70)).unwrap();
        ui.pump_until_settled().unwrap();

        let tooltip_open_path = mounted_path(&ui, "tooltip_open");
        assert_eq!(
            ui.store.get(tooltip_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: hovering wrapped TooltipTrigger must open Tooltip"
        );
        assert!(ui.tree.layer_surface(tooltip_content).is_some());
        assert_eq!(
            ui.tree.semantic_node(tooltip_content).unwrap().role,
            SemanticsRole::Tooltip
        );
        assert_eq!(
            ui.tree
                .semantic_node(open_tooltip_btn)
                .unwrap()
                .described_by,
            Some(tooltip_content),
            "{slug}: open TooltipContent must project described_by onto wrapped Button trigger"
        );

        let tooltip_trigger_rect = ui
            .tree
            .visual_bounds(keyed(&ui, "open_tooltip_btn"))
            .unwrap();
        let tooltip_rect = ui.tree.visual_bounds(tooltip_content).unwrap();
        let tooltip_placed = ui.tree.layer_placement(tooltip_content).unwrap();
        assert!(
            matches!(tooltip_placed.target, PlacementTarget::Anchor(_)),
            "{slug}: TooltipContent must be anchored (not ViewportCenter), got {:?}",
            tooltip_placed.target
        );
        assert!(
            tooltip_rect.width > 40.0 && tooltip_rect.width <= 272.0,
            "{slug}: TooltipContent must fit tightly (<= 272dp), got {tooltip_rect:?}"
        );
        assert!(
            !rects_overlap(tooltip_rect, tooltip_trigger_rect, 0.0)
                && tooltip_rect.y + tooltip_rect.height <= tooltip_trigger_rect.y + 0.5,
            "{slug}: TooltipContent {tooltip_rect:?} must sit strictly above trigger {tooltip_trigger_rect:?}"
        );
        let tooltip_arrow_layout = tooltip_placed
            .arrow
            .expect("TooltipContent must resolve arrow geometry");
        assert_eq!(
            tooltip_arrow_layout.edge,
            PlacementSide::Below,
            "{slug}: top-anchored TooltipArrow must sit on the bottom edge"
        );
        let tooltip_arrow = ui
            .tree
            .find_by_key(tooltip_content, "popup_arrow")
            .expect("TooltipContent must mount popup_arrow");
        assert!(ui.tree.is_painted(tooltip_arrow));
        let tooltip_arrow_rect = ui.tree.visual_bounds(tooltip_arrow).unwrap();
        assert!(ui.tree.is_painted(tooltip_kbd));
        let kbd_rect = ui.tree.visual_bounds(tooltip_kbd).unwrap();
        assert!(
            rect_contains(tooltip_rect, kbd_rect, 0.5),
            "{slug}: Kbd inside TooltipContent must remain within panel bounds"
        );
        let tip_capture = capture_and_verify_panel(
            &ui,
            SPECIMEN_SIZE,
            tooltip_rect,
            Some(&format!("tooltip-{slug}.png")),
            &format!("{slug} TooltipContent"),
        );
        // Ratchet 1: protruding arrow triangle strictly below TooltipContent must paint cleanly
        // against the surrounding card backdrop.
        assert_protruding_arrow_painted(
            &tip_capture,
            tooltip_rect,
            tooltip_arrow_rect,
            tooltip_arrow_layout.edge,
            120,
            4.5,
            &format!("{slug} TooltipContent protruding arrow"),
        );
        // Ratchet 2: verify the inverted message text left of the Kbd badge (inset from rounded
        // panel edges/borders) actually renders readable contrast pixels.
        let text_subrect = Rect::new(
            tooltip_rect.x + 4.0,
            tooltip_rect.y + 2.0,
            (kbd_rect.x - tooltip_rect.x - 6.0).max(0.0),
            (tooltip_rect.height - 4.0).max(0.0),
        );
        assert_panel_non_blank(
            &tip_capture,
            text_subrect,
            &format!("{slug} TooltipContent inverted message text"),
        );
        // Ratchet 3: verify Kbd's inner glyph core (inset by 2dp on all sides to exclude borders
        // and rounded corners) renders legible "Ctrl+S" ink on the translucent inverted chip.
        let kbd_inner = Rect::new(
            kbd_rect.x + 2.0,
            kbd_rect.y + 2.0,
            (kbd_rect.width - 4.0).max(0.0),
            (kbd_rect.height - 4.0).max(0.0),
        );
        assert_panel_non_blank(
            &tip_capture,
            kbd_inner,
            &format!("{slug} TooltipContent inverted Kbd glyph core"),
        );

        move_pointer(&mut ui, tip_pt, [8.0, 8.0]);
        ui.pump(Duration::ZERO).unwrap();
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.store.get(tooltip_open_path), Some(&UiValue::Bool(false)));
        assert!(ui.tree.layer_surface(tooltip_content).is_none());
        assert_eq!(
            ui.tree
                .semantic_node(open_tooltip_btn)
                .unwrap()
                .described_by,
            None,
            "{slug}: closed Tooltip must clear described_by on wrapped Button"
        );

        assert_parked(&mut ui, &format!("{slug} compound popovers specimen"));
    }
}

#[test]
fn compound_popover_anchor_positions_against_anchor_not_trigger() {
    let mut ui = mount_source_with_env(
        "p75-popover-anchor.fret",
        anchor_specimen_source(),
        SPECIMEN_SIZE,
        Direction::Ltr,
        1.0,
    );

    let attached_wrap = keyed(&ui, "attached_anchor_wrap");
    assert_eq!(
        ui.tree.effective_layout_display(attached_wrap),
        Some(Display::Contents),
        "PopoverAnchor(attached: true) must use Display::Contents"
    );

    for (label, open_state, trigger_key, anchor_key, content_key, close_key, capture_name) in [
        (
            "box PopoverAnchor",
            "box_anchor_open",
            "box_anchor_trigger_btn",
            "box_anchor_target",
            "box_anchor_content",
            "box_anchor_close_btn",
            "popover-anchor.png",
        ),
        (
            "attached Display::Contents PopoverAnchor",
            "attached_anchor_open",
            "attached_anchor_trigger_btn",
            "attached_anchor_target",
            "attached_anchor_content",
            "attached_anchor_close_btn",
            "popover-anchor-attached.png",
        ),
    ] {
        let content = keyed(&ui, content_key);
        let trigger_rect = ui.tree.visual_bounds(keyed(&ui, trigger_key)).unwrap();
        let anchor_rect = ui.tree.visual_bounds(keyed(&ui, anchor_key)).unwrap();
        assert!(
            anchor_rect.x > trigger_rect.x + trigger_rect.width + 350.0,
            "{label}: fixture must separate anchor {anchor_rect:?} far right of trigger {trigger_rect:?}"
        );

        click_key(&mut ui, trigger_key);
        let open_path = mounted_path(&ui, open_state);
        assert_eq!(
            ui.store.get(open_path),
            Some(&UiValue::Bool(true)),
            "{label}: clicking PopoverTrigger must open Popover"
        );
        assert!(ui.tree.layer_surface(content).is_some());

        let panel_rect = ui.tree.visual_bounds(content).unwrap();
        let panel_cx = panel_rect.x + panel_rect.width * 0.5;
        let anchor_cx = anchor_rect.x + anchor_rect.width * 0.5;
        let trigger_cx = trigger_rect.x + trigger_rect.width * 0.5;
        assert!(
            (panel_cx - anchor_cx).abs() <= 2.0,
            "{label}: PopoverContent {panel_rect:?} (cx={panel_cx}) must align horizontally with anchor {anchor_rect:?} (cx={anchor_cx})"
        );
        assert!(
            (panel_cx - trigger_cx).abs() > 350.0,
            "{label}: PopoverContent {panel_rect:?} must NOT align with trigger {trigger_rect:?}"
        );
        assert!(
            panel_rect.y >= anchor_rect.y + anchor_rect.height - 0.5
                && !rects_overlap(panel_rect, anchor_rect, 0.0)
                && !rects_overlap(panel_rect, trigger_rect, 0.0),
            "{label}: PopoverContent {panel_rect:?} must sit below anchor {anchor_rect:?} without overlapping trigger {trigger_rect:?}"
        );

        let placed = ui.tree.layer_placement(content).unwrap();
        let arrow_layout = placed
            .arrow
            .expect("PopoverContent with PopoverArrow must resolve arrow layout");
        assert_eq!(
            arrow_layout.edge,
            PlacementSide::Above,
            "{label}: bottom-anchored PopoverArrow must sit on the top edge"
        );
        let arrow_node = ui
            .tree
            .find_by_key(content, "popup_arrow")
            .expect("PopoverArrow must mount popup_arrow inside PopoverContent");
        assert!(ui.tree.is_painted(arrow_node));
        let arrow_rect = ui.tree.visual_bounds(arrow_node).unwrap();
        let arrow_cx = arrow_rect.x + arrow_rect.width * 0.5;
        let arrow_cy = arrow_rect.y + arrow_rect.height * 0.5;
        assert!(
            (arrow_cy - panel_rect.y).abs() <= 1.5,
            "{label}: PopoverArrow center y={arrow_cy} must lie on top panel edge {}",
            panel_rect.y
        );
        assert!(
            (arrow_cx - anchor_cx).abs() <= 2.5,
            "{label}: PopoverArrow center x={arrow_cx} must point at anchor center {anchor_cx}"
        );

        let capture =
            capture_and_verify_panel(&ui, SPECIMEN_SIZE, panel_rect, Some(capture_name), label);
        assert_protruding_arrow_painted(
            &capture,
            panel_rect,
            arrow_rect,
            arrow_layout.edge,
            20,
            1.2,
            &format!("{label} protruding PopoverArrow"),
        );

        click_key(&mut ui, close_key);
        assert_eq!(
            ui.store.get(open_path),
            Some(&UiValue::Bool(false)),
            "{label}: clicking wrapped PopoverClose button must close Popover"
        );
        assert!(ui.tree.layer_surface(content).is_none());
    }

    assert_parked(&mut ui, "PopoverAnchor specimen");
}

#[test]
fn compound_popovers_rtl_and_two_x_text_scale_scroll_reachability() {
    // 1. RTL anchored alignment (align: .Start / .End mirroring + physical side: .Right / .Left).
    let mut rtl_ui = mount_source_with_env(
        "p75-popovers-rtl.fret",
        rtl_specimen_source(),
        SPECIMEN_SIZE,
        Direction::Rtl,
        1.0,
    );

    // 1a. PopoverRoot(side: .Bottom, align: .Start) in RTL aligns panel RIGHT edge to trigger RIGHT edge.
    let pop_start_content = keyed(&rtl_ui, "rtl_pop_start_content");
    click_key(&mut rtl_ui, "rtl_pop_start_btn");
    assert!(rtl_ui.tree.layer_surface(pop_start_content).is_some());
    assert_eq!(
        rtl_ui.tree.resolved_layout_direction(pop_start_content),
        Direction::Rtl
    );
    let start_trigger = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_pop_start_btn"))
        .unwrap();
    let start_panel = rtl_ui.tree.visual_bounds(pop_start_content).unwrap();
    assert!(
        ((start_panel.x + start_panel.width) - (start_trigger.x + start_trigger.width)).abs()
            <= 2.0
            && start_panel.x < start_trigger.x - 100.0,
        "RTL Popover(align: .Start) {start_panel:?} must mirror to align right edge with trigger {start_trigger:?}"
    );
    let _ = capture_and_verify_panel(
        &rtl_ui,
        SPECIMEN_SIZE,
        start_panel,
        Some("popover-rtl-start.png"),
        "RTL Popover(align: .Start)",
    );
    press_key(&mut rtl_ui, KeyCode::Escape);
    assert!(rtl_ui.tree.layer_surface(pop_start_content).is_none());

    // 1b. PopoverRoot(side: .Bottom, align: .End) in RTL aligns panel LEFT edge to trigger LEFT edge.
    let pop_end_content = keyed(&rtl_ui, "rtl_pop_end_content");
    click_key(&mut rtl_ui, "rtl_pop_end_btn");
    assert!(rtl_ui.tree.layer_surface(pop_end_content).is_some());
    let end_trigger = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_pop_end_btn"))
        .unwrap();
    let end_panel = rtl_ui.tree.visual_bounds(pop_end_content).unwrap();
    assert!(
        (end_panel.x - end_trigger.x).abs() <= 2.0
            && end_panel.x + end_panel.width > end_trigger.x + end_trigger.width + 100.0,
        "RTL Popover(align: .End) {end_panel:?} must mirror to align left edge with trigger {end_trigger:?}"
    );
    press_key(&mut rtl_ui, KeyCode::Escape);
    assert!(rtl_ui.tree.layer_surface(pop_end_content).is_none());

    // 1c. PopoverRoot(side: .Right) in RTL stays on the physical right side of its trigger.
    let pop_right_content = keyed(&rtl_ui, "rtl_pop_right_content");
    click_key(&mut rtl_ui, "rtl_pop_right_btn");
    assert!(rtl_ui.tree.layer_surface(pop_right_content).is_some());
    let right_trigger = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_pop_right_btn"))
        .unwrap();
    let right_panel = rtl_ui.tree.visual_bounds(pop_right_content).unwrap();
    let right_placed = rtl_ui.tree.layer_placement(pop_right_content).unwrap();
    assert_eq!(right_placed.side, PlacementSide::Right);
    assert!(
        right_panel.x >= right_trigger.x + right_trigger.width - 0.5,
        "RTL Popover(side: .Right) {right_panel:?} must remain to the right of {right_trigger:?}"
    );
    let _ = capture_and_verify_panel(
        &rtl_ui,
        SPECIMEN_SIZE,
        right_panel,
        Some("popover-rtl-side-right.png"),
        "RTL Popover(side: .Right)",
    );
    press_key(&mut rtl_ui, KeyCode::Escape);
    assert!(rtl_ui.tree.layer_surface(pop_right_content).is_none());

    // 1d. HoverCardRoot(side: .Left) in RTL stays on the physical left side of its trigger.
    let hc_left_content = keyed(&rtl_ui, "rtl_hc_left_content");
    let hc_left_pt = center_of(&rtl_ui, "rtl_hc_left_btn");
    move_pointer(&mut rtl_ui, [8.0, 8.0], hc_left_pt);
    rtl_ui.pump(Duration::ZERO).unwrap();
    rtl_ui.pump(Duration::from_millis(60)).unwrap();
    rtl_ui.pump_until_settled().unwrap();
    assert!(rtl_ui.tree.layer_surface(hc_left_content).is_some());
    let hc_left_trigger = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_hc_left_btn"))
        .unwrap();
    let hc_left_panel = rtl_ui.tree.visual_bounds(hc_left_content).unwrap();
    let hc_left_placed = rtl_ui.tree.layer_placement(hc_left_content).unwrap();
    assert_eq!(hc_left_placed.side, PlacementSide::Left);
    assert!(
        hc_left_panel.x + hc_left_panel.width <= hc_left_trigger.x + 0.5,
        "RTL HoverCard(side: .Left) {hc_left_panel:?} must remain to the left of {hc_left_trigger:?}"
    );
    move_pointer(&mut rtl_ui, hc_left_pt, [8.0, 8.0]);
    rtl_ui.pump(Duration::ZERO).unwrap();
    rtl_ui.pump_until_settled().unwrap();
    assert!(rtl_ui.tree.layer_surface(hc_left_content).is_none());

    // 1e. HoverCardRoot(side: .Bottom, align: .Start) in RTL mirrors right-edge alignment.
    let hc_start_content = keyed(&rtl_ui, "rtl_hc_start_content");
    let hc_start_pt = center_of(&rtl_ui, "rtl_hc_start_btn");
    move_pointer(&mut rtl_ui, [8.0, 8.0], hc_start_pt);
    rtl_ui.pump(Duration::ZERO).unwrap();
    rtl_ui.pump(Duration::from_millis(60)).unwrap();
    rtl_ui.pump_until_settled().unwrap();
    assert!(rtl_ui.tree.layer_surface(hc_start_content).is_some());
    let hc_start_trigger = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_hc_start_btn"))
        .unwrap();
    let hc_start_panel = rtl_ui.tree.visual_bounds(hc_start_content).unwrap();
    assert!(
        ((hc_start_panel.x + hc_start_panel.width) - (hc_start_trigger.x + hc_start_trigger.width))
            .abs()
            <= 2.0
            && hc_start_panel.x < hc_start_trigger.x - 80.0,
        "RTL HoverCard(align: .Start) {hc_start_panel:?} must mirror right edge to {hc_start_trigger:?}"
    );
    let _ = capture_and_verify_panel(
        &rtl_ui,
        SPECIMEN_SIZE,
        hc_start_panel,
        None,
        "RTL HoverCard(align: .Start)",
    );
    move_pointer(&mut rtl_ui, hc_start_pt, [8.0, 8.0]);
    rtl_ui.pump(Duration::ZERO).unwrap();
    rtl_ui.pump_until_settled().unwrap();
    assert!(rtl_ui.tree.layer_surface(hc_start_content).is_none());
    assert_parked(&mut rtl_ui, "RTL popovers & hover cards");

    // 2. Compact 480x320 viewport at 2.0x text scale: bounded scroll_view keeps PopoverFooter/Close reachable.
    let mut ui = mount_source_with_env(
        "p75-compact-2x-popover.fret",
        compact_2x_popover_source(),
        COMPACT_VIEWPORT_SIZE,
        Direction::Ltr,
        2.0,
    );
    let viewport = Rect::new(
        0.0,
        0.0,
        COMPACT_VIEWPORT_SIZE[0] as f32,
        COMPACT_VIEWPORT_SIZE[1] as f32,
    );
    let content = keyed(&ui, "compact_popover_content");
    let close_btn = keyed(&ui, "compact_popover_close");

    click_key(&mut ui, "open_compact_popover_btn");
    let open_path = mounted_path(&ui, "popover_open");
    assert_eq!(ui.store.get(open_path), Some(&UiValue::Bool(true)));
    assert!(ui.tree.layer_surface(content).is_some());

    let panel_rect = ui.tree.visual_bounds(content).unwrap();
    assert!(
        rect_contains(viewport, panel_rect, 0.5),
        "480x320 2.0x PopoverContent {panel_rect:?} must remain clamped inside {viewport:?}"
    );
    let title_node = keyed(&ui, "compact_popover_title");
    let title_rect = ui.tree.visual_bounds(title_node).unwrap();
    assert!(
        title_rect.x >= panel_rect.x + 14.0
            && title_rect.x + title_rect.width <= panel_rect.x + panel_rect.width - 14.0
            && title_rect.height > 50.0,
        "2.0x PopoverTitle long unbreakable token {title_rect:?} must wrap cleanly inside panel inner width {panel_rect:?}"
    );
    let scroll = find_scroll_view(&ui.tree, content)
        .expect("PopoverContent must own an inner bounded ScrollView");
    let max_y = ui.tree.scroll_limit(scroll)[1];
    assert!(
        max_y > 0.0,
        "480x320 2.0x PopoverContent inner scroll_view must have positive vertical scroll range, got {:?}",
        ui.tree.scroll_limit(scroll)
    );

    let _ = ui.tree.set_scroll_offset(scroll, [0.0, max_y]);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(
        ui.tree.scroll_offset(scroll)[1] >= max_y - 1.0,
        "PopoverContent scroll_view must reach bottom offset {max_y}, got {:?}",
        ui.tree.scroll_offset(scroll)
    );
    let scroll_rect = ui.tree.visual_bounds(scroll).unwrap();
    let close_rect = ui.tree.visual_bounds(close_btn).unwrap();
    assert!(
        rect_contains(viewport, close_rect, 1.0) && rect_contains(scroll_rect, close_rect, 1.0),
        "scrolled PopoverFooter close button {close_rect:?} must be reachable inside scroll viewport {scroll_rect:?} and {viewport:?}"
    );
    let _ = capture_and_verify_panel(
        &ui,
        COMPACT_VIEWPORT_SIZE,
        panel_rect,
        Some("popover-2x-compact.png"),
        "480x320 2.0x scrolled PopoverContent",
    );

    click_key(&mut ui, "compact_popover_close");
    assert_eq!(
        ui.store.get(open_path),
        Some(&UiValue::Bool(false)),
        "clicking scrolled PopoverClose button must close Popover"
    );
    assert!(ui.tree.layer_surface(content).is_none());
    assert_parked(&mut ui, "compact 2.0x Popover");
}

#[test]
fn compound_hover_card_and_tooltip_hover_interaction_and_corridor() {
    let mut ui = mount_source_with_env(
        "p75-hover-corridor.fret",
        hover_interaction_source(),
        SPECIMEN_SIZE,
        Direction::Ltr,
        1.0,
    );

    // 0. Icon-sized standalone TooltipTrigger renders only an Icon inside its square bounds.
    let icon_trigger = keyed(&ui, "tip_icon_trigger");
    let icon_trigger_rect = ui.tree.visual_bounds(icon_trigger).unwrap();
    assert!(
        (icon_trigger_rect.width - icon_trigger_rect.height).abs() <= 1.0
            && (34.0..=38.0).contains(&icon_trigger_rect.width),
        "TooltipTrigger(size: .Icon) must render square ~36dp bounds, got {icon_trigger_rect:?}"
    );
    assert_eq!(
        ui.tree
            .semantic_node(icon_trigger)
            .unwrap()
            .label
            .as_deref(),
        Some("Help info"),
        "TooltipTrigger(size: .Icon) must preserve accessible label"
    );
    assert!(
        find_descendant_kind(&ui.tree, icon_trigger, |kind| matches!(
            kind,
            NodeKind::Text(_)
        ))
        .is_none(),
        "TooltipTrigger(size: .Icon) must not render TooltipCaption text"
    );
    let icon_leaf = find_descendant_kind(&ui.tree, icon_trigger, |kind| {
        matches!(kind, NodeKind::Icon(_))
    })
    .expect("TooltipTrigger(size: .Icon) must mount an Icon leaf");
    assert!(ui.tree.is_painted(icon_leaf));
    let icon_leaf_rect = ui.tree.visual_bounds(icon_leaf).unwrap();
    assert!(
        rect_contains(icon_trigger_rect, icon_leaf_rect, 0.5)
            && (icon_leaf_rect.width - 16.0).abs() <= 1.0
            && (icon_leaf_rect.height - 16.0).abs() <= 1.0,
        "TooltipTrigger(size: .Icon) 16dp icon {icon_leaf_rect:?} must fit strictly within square trigger {icon_trigger_rect:?}"
    );
    let _ = capture_and_verify_panel(
        &ui,
        SPECIMEN_SIZE,
        icon_trigger_rect,
        None,
        "TooltipTrigger(size: .Icon)",
    );

    // 1. Tooltip delay + instant warm-group handoff across two TooltipRoots sharing TooltipProvider.
    let tip1_btn = wrapped_button(&ui, "tip_first_btn");
    let tip2_btn = wrapped_button(&ui, "tip_second_btn");
    let tip1_content = keyed(&ui, "tip_first_content");
    let tip2_content = keyed(&ui, "tip_second_content");
    assert!(ui.tree.layer_surface(tip1_content).is_none());
    assert!(ui.tree.layer_surface(tip2_content).is_none());

    let tip1_pt = center_of(&ui, "tip_first_btn");
    move_pointer(&mut ui, [8.0, 8.0], tip1_pt);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(60)).unwrap();
    assert!(
        ui.tree.layer_surface(tip1_content).is_none(),
        "Tooltip must not open before TooltipProvider delay_ms (80ms)"
    );
    ui.pump(Duration::from_millis(30)).unwrap();
    assert!(
        ui.tree.layer_surface(tip1_content).is_some(),
        "Tooltip must open once hover dwell exceeds TooltipProvider delay_ms"
    );
    assert_eq!(
        ui.tree.semantic_node(tip1_btn).unwrap().described_by,
        Some(tip1_content)
    );

    // Instant handoff to sibling TooltipRoot under the same TooltipProvider (no 80ms wait).
    let tip2_pt = center_of(&ui, "tip_second_btn");
    move_pointer(&mut ui, tip1_pt, tip2_pt);
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.layer_surface(tip1_content).is_none(),
        "first Tooltip must close immediately on warm-group handoff"
    );
    assert!(
        ui.tree.layer_surface(tip2_content).is_some(),
        "second Tooltip sharing TooltipProvider must open instantaneously"
    );
    assert_eq!(
        ui.tree.state_attr(tip2_content, "data-instant"),
        Some("group"),
        "instant TooltipProvider handoff must project data-instant=\"group\""
    );
    assert_eq!(ui.tree.semantic_node(tip1_btn).unwrap().described_by, None);
    assert_eq!(
        ui.tree.semantic_node(tip2_btn).unwrap().described_by,
        Some(tip2_content)
    );
    let tip2_rect = ui.tree.visual_bounds(tip2_content).unwrap();
    let _ = capture_and_verify_panel(
        &ui,
        SPECIMEN_SIZE,
        tip2_rect,
        None,
        "TooltipProvider handoff TooltipContent",
    );

    // Leave tooltip trigger cleanly.
    move_pointer(&mut ui, tip2_pt, [8.0, 8.0]);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
    assert!(ui.tree.layer_surface(tip2_content).is_none());

    // 2. HoverCard hover delay -> safe corridor across gap -> staying open inside content -> Escape -> Parked.
    let hc_content = keyed(&ui, "corridor_hc_content");
    let hc_open_path = mounted_path(&ui, "hc_open");
    assert!(ui.tree.layer_surface(hc_content).is_none());

    let hc_trigger_pt = center_of(&ui, "corridor_hc_btn");
    move_pointer(&mut ui, [8.0, 8.0], hc_trigger_pt);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(60)).unwrap();
    assert!(
        ui.tree.layer_surface(hc_content).is_none(),
        "HoverCard must not open before delay (80ms)"
    );
    ui.pump(Duration::from_millis(30)).unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.store.get(hc_open_path), Some(&UiValue::Bool(true)));
    assert!(
        ui.tree.layer_surface(hc_content).is_some(),
        "HoverCard must open after hover dwell exceeds delay"
    );

    let trigger_rect = ui
        .tree
        .visual_bounds(keyed(&ui, "corridor_hc_btn"))
        .unwrap();
    let content_rect = ui.tree.visual_bounds(hc_content).unwrap();
    assert!(
        content_rect.y > trigger_rect.y + trigger_rect.height + 1.0,
        "HoverCard fixture must leave a physical corridor gap between {trigger_rect:?} and {content_rect:?}"
    );
    let gap_pt = [
        trigger_rect.x + trigger_rect.width * 0.5,
        (trigger_rect.y + trigger_rect.height + content_rect.y) * 0.5,
    ];
    move_pointer(&mut ui, hc_trigger_pt, gap_pt);
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(
        ui.tree.layer_surface(hc_content).is_some(),
        "safe corridor must keep HoverCardContent open while crossing the gap from trigger to panel"
    );

    let content_pt = center_of(&ui, "corridor_hc_content");
    move_pointer(&mut ui, gap_pt, content_pt);
    ui.pump(Duration::from_millis(16)).unwrap();
    ui.pump(Duration::from_millis(250)).unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(
        ui.store.get(hc_open_path),
        Some(&UiValue::Bool(true)),
        "moving pointer into HoverCardContent must keep it open stably"
    );
    assert!(ui.tree.layer_surface(hc_content).is_some());
    let _ = capture_and_verify_panel(
        &ui,
        SPECIMEN_SIZE,
        content_rect,
        None,
        "HoverCard corridor active panel",
    );

    press_key(&mut ui, KeyCode::Escape);
    assert_eq!(
        ui.store.get(hc_open_path),
        Some(&UiValue::Bool(false)),
        "pressing Escape must dismiss open HoverCard"
    );
    assert!(
        ui.tree.layer_surface(hc_content).is_none(),
        "Escape dismissal must unmount HoverCardContent layer"
    );

    assert_parked(&mut ui, "HoverCard & Tooltip hover interaction");
}
