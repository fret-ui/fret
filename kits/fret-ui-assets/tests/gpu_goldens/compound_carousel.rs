use std::{path::PathBuf, time::Duration};

use fret_core::{
    NodeId, NodeKind, PointerButton, PointerId, PseudoState, UiTree, WakeDemand,
    behaviors::MotionProperty,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::{DrawCmd, GlyphRunSource, Rect};
use fret_test::{FretTester, golden::Capture};

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, contrast_ratio, paint_commands, pixel_luminance, register_fonts,
        set_fixture_locale,
    },
    fixtures::{RegistryFixture, mounted_path},
};

const SPECIMEN_SIZE: [u32; 2] = [920, 640];
const DRAG_LOOP_SIZE: [u32; 2] = [820, 380];
const RTL_SIZE: [u32; 2] = [640, 360];
const VERTICAL_2X_SIZE: [u32; 2] = [560, 620];
const AUTOPLAY_SIZE: [u32; 2] = [520, 360];

fn anatomy_specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Badge,
    Card,
    CarouselContent,
    CarouselDot,
    CarouselDots,
    CarouselItem,
    CarouselNext,
    CarouselPrevious,
    CarouselRoot,
    CarouselStatus,
    CarouselThumb,
    {theme_import},
}} from "@fret_ui/app"

component SlideCard(title: String, subtitle: String, tag: String) {{
    col(
        w: 100%,
        pad: $AppTokens.space.md,
        gap: $AppTokens.space.xs,
        radius: $AppTokens.radius.md,
        bg: $AppTokens.surface.elevated,
        border: {{ width: 1px, color: $AppTokens.border.subtle }},
    ) {{
        row(w: 100%, distribute: .space_between, align_y: .center, gap: $AppTokens.space.sm) {{
            text(title, font_weight: 600, selectable: false)
            Badge(label: tag)
        }}
        text(subtitle, color: $AppTokens.text.secondary, selectable: false)
    }}
}}

component StripCard(title: String, subtitle: String) {{
    col(
        w: 100%,
        pad: $AppTokens.space.sm,
        gap: $AppTokens.space.xs,
        radius: $AppTokens.radius.md,
        bg: $AppTokens.surface.elevated,
        border: {{ width: 1px, color: $AppTokens.border.subtle }},
    ) {{
        text(title, font_weight: 600, selectable: false)
        text(subtitle, font_size: $AppTokens.font.size_xs, color: $AppTokens.text.secondary, selectable: false)
    }}
}}

export component Main() {{
    state loop_page: Int = 1
    state drag_page: Int = 1
    state vert_page: Int = 1
    state page: Int = 1

    col(
        w: 920dp,
        h: 640dp,
        pad: 12dp,
        gap: 10dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr], rows: [1fr, 1fr], gap: 10dp) {{
            Card(w: 100%, h: 100%, pad: 12dp, title: "Centered Loop & Peeking", show_footer: false) {{
                CarouselRoot(
                    key: "loop_car",
                    page <=> loop_page,
                    align: .center,
                    wrap: true,
                    gap: 12dp,
                    label: "Centered looping carousel",
                ) {{
                    CarouselContent(key: "loop_vp") {{
                        CarouselItem(key: "loop_slide_1", w: 72%, label: "Retained GPU") {{
                            SlideCard(
                                title: "Retained GPU",
                                subtitle: "Single DrawList ABI across CPU and wgpu.",
                                tag: "Core",
                            )
                        }}
                        CarouselItem(key: "loop_slide_2", w: 72%, label: "Spring Drag") {{
                            SlideCard(
                                title: "Spring Drag",
                                subtitle: "Interruptible 1:1 pointer tracking.",
                                tag: "Motion",
                            )
                        }}
                        CarouselItem(key: "loop_slide_3", w: 72%, label: "Seamless Loop") {{
                            SlideCard(
                                title: "Seamless Loop",
                                subtitle: "Boundary wrapping with zero idle heap.",
                                tag: "Loop",
                            )
                        }}
                        CarouselItem(key: "loop_slide_4", w: 72%, label: "Peeking Cards") {{
                            SlideCard(
                                title: "Peeking Cards",
                                subtitle: "Centered alignment with edge peek.",
                                tag: "Peek",
                            )
                        }}
                    }}
                    row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {{
                        row(gap: 8dp, align_y: .center) {{
                            CarouselPrevious(key: "loop_prev")
                            CarouselNext(key: "loop_next")
                            CarouselStatus(key: "loop_status")
                        }}
                        CarouselDots() {{
                            CarouselDot(key: "loop_dot_1", label: "Retained GPU")
                            CarouselDot(key: "loop_dot_2", label: "Spring Drag")
                            CarouselDot(key: "loop_dot_3", label: "Seamless Loop")
                            CarouselDot(key: "loop_dot_4", label: "Peeking Cards")
                        }}
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, pad: 12dp, title: "Drag-Free Strip", show_footer: false) {{
                CarouselRoot(
                    key: "drag_car",
                    page <=> drag_page,
                    drag_free: true,
                    contain_scroll: true,
                    gap: 8dp,
                    label: "Drag-free strip",
                ) {{
                    CarouselContent(key: "drag_vp") {{
                        CarouselItem(key: "drag_slide_1", w: 44%, label: "Momentum") {{
                            StripCard(title: "Momentum", subtitle: "Free coast physics")
                        }}
                        CarouselItem(key: "drag_slide_2", w: 44%, label: "Containment") {{
                            StripCard(title: "Containment", subtitle: "Clamped edge scroll")
                        }}
                        CarouselItem(key: "drag_slide_3", w: 44%, label: "Rubber Band") {{
                            StripCard(title: "Rubber Band", subtitle: "Damped overscroll")
                        }}
                        CarouselItem(key: "drag_slide_4", w: 44%, label: "Snap Guard") {{
                            StripCard(title: "Snap Guard", subtitle: "Zero steady allocs")
                        }}
                    }}
                    row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {{
                        row(gap: 8dp, align_y: .center) {{
                            CarouselPrevious(key: "drag_prev")
                            CarouselNext(key: "drag_next")
                        }}
                        CarouselStatus(key: "drag_status")
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, pad: 12dp, title: "Vertical Carousel", show_footer: false) {{
                CarouselRoot(
                    key: "vert_car",
                    page <=> vert_page,
                    orientation: .vertical,
                    gap: 10dp,
                    label: "Vertical carousel",
                ) {{
                    CarouselContent(key: "vert_vp", h: clamp(160dp, 11rem, .unbounded)) {{
                        CarouselItem(key: "vert_slide_1", label: "Release 01") {{
                            SlideCard(
                                title: "Vertical Track",
                                subtitle: "Translated Y motion with clipped viewport.",
                                tag: "Y-Axis",
                            )
                        }}
                        CarouselItem(key: "vert_slide_2", label: "Release 02") {{
                            SlideCard(
                                title: "Scaled Viewport",
                                subtitle: "Height follows clamp(160dp, 11rem, unbounded).",
                                tag: "2x Ready",
                            )
                        }}
                        CarouselItem(key: "vert_slide_3", label: "Release 03") {{
                            SlideCard(
                                title: "Keyboard Nav",
                                subtitle: "Arrow up and down step cleanly between cards.",
                                tag: "A11y",
                            )
                        }}
                        CarouselItem(key: "vert_slide_4", label: "Release 04") {{
                            SlideCard(
                                title: "Idle Parking",
                                subtitle: "Zero repaints after spring settlement.",
                                tag: "Parked",
                            )
                        }}
                    }}
                    row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {{
                        row(gap: 8dp, align_y: .center) {{
                            CarouselPrevious(key: "vert_prev")
                            CarouselNext(key: "vert_next")
                        }}
                        CarouselStatus(key: "vert_status")
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, pad: 12dp, title: "Main + Synchronized Thumbnails", show_footer: false) {{
                col(w: 100%, gap: 8dp) {{
                    CarouselRoot(
                        key: "sync_main",
                        page <=> page,
                        gap: 10dp,
                        label: "Primary preview",
                    ) {{
                        CarouselContent(key: "sync_main_vp") {{
                            CarouselItem(key: "sync_slide_1", label: "Gallery 1") {{
                                SlideCard(
                                    title: "Frame 01 - Overview",
                                    subtitle: "Primary canvas bound to shared page state.",
                                    tag: "01",
                                )
                            }}
                            CarouselItem(key: "sync_slide_2", label: "Gallery 2") {{
                                SlideCard(
                                    title: "Frame 02 - Geometry",
                                    subtitle: "Untransformed layout bounds feed snap offsets.",
                                    tag: "02",
                                )
                            }}
                            CarouselItem(key: "sync_slide_3", label: "Gallery 3") {{
                                SlideCard(
                                    title: "Frame 03 - Sync Target",
                                    subtitle: "Thumbnail activation updates both carousels.",
                                    tag: "03",
                                )
                            }}
                            CarouselItem(key: "sync_slide_4", label: "Gallery 4") {{
                                SlideCard(
                                    title: "Frame 04 - Final",
                                    subtitle: "Settled scenes return to WakeDemand::Parked.",
                                    tag: "04",
                                )
                            }}
                        }}
                        row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {{
                            row(gap: 8dp, align_y: .center) {{
                                CarouselPrevious(key: "sync_prev")
                                CarouselNext(key: "sync_next")
                            }}
                            CarouselStatus(key: "sync_status")
                        }}
                    }}
                    CarouselRoot(
                        key: "sync_thumbs",
                        page <=> page,
                        contain_scroll: true,
                        drag_free: true,
                        gap: 8dp,
                        label: "Preview thumbnails",
                    ) {{
                        CarouselContent(key: "sync_thumbs_vp") {{
                            CarouselThumb(key: "sync_thumb_1", label: "Thumb 1") {{
                                col(
                                    w: 100%,
                                    pad: $AppTokens.space.xs,
                                    radius: $AppTokens.radius.sm,
                                    bg: $AppTokens.surface.elevated,
                                    align_x: .center,
                                ) {{
                                    text("01 Core", font_size: $AppTokens.font.size_xs, font_weight: 600, selectable: false)
                                }}
                            }}
                            CarouselThumb(key: "sync_thumb_2", label: "Thumb 2") {{
                                col(
                                    w: 100%,
                                    pad: $AppTokens.space.xs,
                                    radius: $AppTokens.radius.sm,
                                    bg: $AppTokens.surface.elevated,
                                    align_x: .center,
                                ) {{
                                    text("02 Geom", font_size: $AppTokens.font.size_xs, font_weight: 600, selectable: false)
                                }}
                            }}
                            CarouselThumb(key: "sync_thumb_3", label: "Thumb 3") {{
                                col(
                                    w: 100%,
                                    pad: $AppTokens.space.xs,
                                    radius: $AppTokens.radius.sm,
                                    bg: $AppTokens.surface.elevated,
                                    align_x: .center,
                                ) {{
                                    text("03 Sync", font_size: $AppTokens.font.size_xs, font_weight: 600, selectable: false)
                                }}
                            }}
                            CarouselThumb(key: "sync_thumb_4", label: "Thumb 4") {{
                                col(
                                    w: 100%,
                                    pad: $AppTokens.space.xs,
                                    radius: $AppTokens.radius.sm,
                                    bg: $AppTokens.surface.elevated,
                                    align_x: .center,
                                ) {{
                                    text("04 Park", font_size: $AppTokens.font.size_xs, font_weight: 600, selectable: false)
                                }}
                            }}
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

fn drag_and_loop_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    CarouselContent,
    CarouselItem,
    CarouselNext,
    CarouselPrevious,
    CarouselRoot,
    CarouselStatus,
    dark,
} from "@fret_ui/app"

component ColorSlide(title: String, subtitle: String, badge: String, swatch: Color) {
    col(
        w: 100%,
        h: 160dp,
        pad: 16dp,
        gap: 8dp,
        distribute: .space_between,
        bg: swatch,
        color: #FFFFFF,
    ) {
        row(w: 100%, distribute: .space_between, align_y: .center) {
            text(title, font_size: $AppTokens.font.size_lg, font_weight: 600, color: #FFFFFF, selectable: false)
            frame(pad_x: 8dp, pad_y: 2dp, radius: $AppTokens.radius.sm, bg: #00000059) {
                text(badge, font_size: $AppTokens.font.size_xs, font_weight: 600, color: #FFFFFF, selectable: false)
            }
        }
        row(w: 100%, align_x: .center) {
            text(title, font_size: $AppTokens.font.size_xl, font_weight: 700, color: #FFFFFF, selectable: false)
        }
        row(w: 100%, distribute: .space_between, align_y: .center) {
            text(subtitle, color: #FFFFFF, selectable: false)
            text(badge, font_weight: 600, color: #FFFFFF, selectable: false)
        }
    }
}

export component Main() {
    state nonloop_page: Int = 1
    state loop_page: Int = 1

    col(
        w: 820dp,
        h: 380dp,
        pad: 24dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        row(w: 100%, gap: 24dp, align_y: .start) {
            col(w: 360dp, gap: 8dp) {
                text("Non-Looping Rubber Band", font_weight: 600, selectable: false)
                CarouselRoot(
                    key: "nonloop_car",
                    w: 360dp,
                    page <=> nonloop_page,
                    wrap: false,
                    gap: 0dp,
                    label: "Non-looping carousel",
                ) {
                    CarouselContent(key: "nonloop_vp") {
                        CarouselItem(key: "nonloop_slide_1", label: "Non-loop 1") {
                            ColorSlide(
                                title: "Slide 1 - Blue",
                                subtitle: "Start edge boundary",
                                badge: "01 / BLUE",
                                swatch: #1D4ED8,
                            )
                        }
                        CarouselItem(key: "nonloop_slide_2", label: "Non-loop 2") {
                            ColorSlide(
                                title: "Slide 2 - Green",
                                subtitle: "Interior slide",
                                badge: "02 / GREEN",
                                swatch: #15803D,
                            )
                        }
                        CarouselItem(key: "nonloop_slide_3", label: "Non-loop 3") {
                            ColorSlide(
                                title: "Slide 3 - Amber",
                                subtitle: "Interior slide",
                                badge: "03 / AMBER",
                                swatch: #B45309,
                            )
                        }
                        CarouselItem(key: "nonloop_slide_4", label: "Non-loop 4") {
                            ColorSlide(
                                title: "Slide 4 - Purple",
                                subtitle: "End edge boundary",
                                badge: "04 / PURPLE",
                                swatch: #7E22CE,
                            )
                        }
                    }
                    row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {
                        row(gap: 8dp, align_y: .center) {
                            CarouselPrevious(key: "nonloop_prev")
                            CarouselNext(key: "nonloop_next")
                        }
                        CarouselStatus(key: "nonloop_status")
                    }
                }
            }

            col(w: 360dp, gap: 8dp) {
                text("Seamless Loop Wrap", font_weight: 600, selectable: false)
                CarouselRoot(
                    key: "seam_loop_car",
                    w: 360dp,
                    page <=> loop_page,
                    wrap: true,
                    gap: 0dp,
                    label: "Seamless looping carousel",
                ) {
                    CarouselContent(key: "seam_loop_vp") {
                        CarouselItem(key: "seam_slide_1", label: "Loop 1") {
                            ColorSlide(
                                title: "Slide 1 - Alpha",
                                subtitle: "Initial visible slide",
                                badge: "01 / ALPHA",
                                swatch: #1D4ED8,
                            )
                        }
                        CarouselItem(key: "seam_slide_2", label: "Loop 2") {
                            ColorSlide(
                                title: "Slide 2 - Beta",
                                subtitle: "Second loop slide",
                                badge: "02 / BETA",
                                swatch: #15803D,
                            )
                        }
                        CarouselItem(key: "seam_slide_3", label: "Loop 3") {
                            ColorSlide(
                                title: "Slide 3 - Gamma",
                                subtitle: "Third loop slide",
                                badge: "03 / GAMMA",
                                swatch: #B45309,
                            )
                        }
                        CarouselItem(key: "seam_slide_4", label: "Loop 4") {
                            ColorSlide(
                                title: "Slide 4 - Delta",
                                subtitle: "Seamless wrap target",
                                badge: "04 / DELTA",
                                swatch: #7E22CE,
                            )
                        }
                    }
                    row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {
                        row(gap: 8dp, align_y: .center) {
                            CarouselPrevious(key: "seam_prev")
                            CarouselNext(key: "seam_next")
                        }
                        CarouselStatus(key: "seam_status")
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
    Badge,
    Card,
    CarouselContent,
    CarouselDot,
    CarouselDots,
    CarouselItem,
    CarouselNext,
    CarouselPrevious,
    CarouselRoot,
    CarouselStatus,
    dark,
} from "@fret_ui/app"

component RtlCard(title: String, subtitle: String, tag: String) {
    col(
        w: 100%,
        pad: $AppTokens.space.lg,
        gap: $AppTokens.space.xs,
        radius: $AppTokens.radius.md,
        bg: $AppTokens.surface.elevated,
        border: { width: 1px, color: $AppTokens.border.subtle },
    ) {
        row(w: 100%, distribute: .space_between, align_y: .center, gap: $AppTokens.space.sm) {
            text(title, font_weight: 600, selectable: false)
            Badge(label: tag)
        }
        text(subtitle, color: $AppTokens.text.secondary, selectable: false)
    }
}

export component Main() {
    state rtl_page: Int = 1

    col(
        w: 640dp,
        h: 360dp,
        pad: 24dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        Card(w: 100%, title: "RTL Horizontal Carousel", show_footer: false) {
            CarouselRoot(
                key: "rtl_car",
                page <=> rtl_page,
                align: .start,
                gap: 12dp,
                label: "RTL horizontal carousel",
            ) {
                CarouselContent(key: "rtl_vp") {
                    CarouselItem(key: "rtl_slide_1", w: 72%, label: "RTL Slide 1") {
                        RtlCard(
                            title: "Slide 01 - Right Start",
                            subtitle: "Logical start anchors flush against the physical right edge.",
                            tag: "01",
                        )
                    }
                    CarouselItem(key: "rtl_slide_2", w: 72%, label: "RTL Slide 2") {
                        RtlCard(
                            title: "Slide 02 - Next Track",
                            subtitle: "Advancing translates the horizontal track positively rightward.",
                            tag: "02",
                        )
                    }
                    CarouselItem(key: "rtl_slide_3", w: 72%, label: "RTL Slide 3") {
                        RtlCard(
                            title: "Slide 03 - RTL Drag",
                            subtitle: "Dragging rightward advances to the next logical slide.",
                            tag: "03",
                        )
                    }
                    CarouselItem(key: "rtl_slide_4", w: 72%, label: "RTL Slide 4") {
                        RtlCard(
                            title: "Slide 04 - End Edge",
                            subtitle: "Final logical card aligned cleanly in RTL space.",
                            tag: "04",
                        )
                    }
                }
                row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {
                    row(gap: 8dp, align_y: .center) {
                        CarouselPrevious(key: "rtl_prev")
                        CarouselNext(key: "rtl_next")
                        CarouselStatus(key: "rtl_status")
                    }
                    CarouselDots() {
                        CarouselDot(key: "rtl_dot_1", label: "RTL Slide 1")
                        CarouselDot(key: "rtl_dot_2", label: "RTL Slide 2")
                        CarouselDot(key: "rtl_dot_3", label: "RTL Slide 3")
                        CarouselDot(key: "rtl_dot_4", label: "RTL Slide 4")
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn vertical_2x_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Badge,
    Card,
    CarouselContent,
    CarouselItem,
    CarouselNext,
    CarouselPrevious,
    CarouselRoot,
    CarouselStatus,
    dark,
} from "@fret_ui/app"

component ScaledCard(title: String, subtitle: String, tag: String) {
    col(
        w: 100%,
        pad: $AppTokens.space.md,
        gap: $AppTokens.space.xs,
        radius: $AppTokens.radius.md,
        bg: $AppTokens.surface.elevated,
        border: { width: 1px, color: $AppTokens.border.subtle },
    ) {
        row(w: 100%, distribute: .space_between, align_y: .center, gap: $AppTokens.space.sm) {
            text(title, font_weight: 600, selectable: false)
            Badge(label: tag)
        }
        text(subtitle, color: $AppTokens.text.secondary, selectable: false)
    }
}

export component Main() {
    state vert_page: Int = 1

    col(
        w: 560dp,
        h: 620dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        Card(w: 100%, title: "Vertical 2x Text Scale", show_footer: false) {
            CarouselRoot(
                key: "v2x_car",
                page <=> vert_page,
                orientation: .vertical,
                gap: 12dp,
                label: "Vertical 2x carousel",
            ) {
                CarouselContent(key: "v2x_vp", h: clamp(160dp, 11rem, .unbounded)) {
                    CarouselItem(key: "v2x_slide_1", label: "Release 1") {
                        ScaledCard(
                            title: "Retained GPU",
                            subtitle: "Viewport grows via 11rem so doubled typography stays clear.",
                            tag: "2.0x",
                        )
                    }
                    CarouselItem(key: "v2x_slide_2", label: "Release 2") {
                        ScaledCard(
                            title: "Spring Physics",
                            subtitle: "Vertical slide text stays contained without clipping.",
                            tag: "Clean",
                        )
                    }
                    CarouselItem(key: "v2x_slide_3", label: "Release 3") {
                        ScaledCard(
                            title: "Idle Parking",
                            subtitle: "Settled vertical tracks stop requesting frames.",
                            tag: "Parked",
                        )
                    }
                }
                row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {
                    row(gap: 8dp, align_y: .center) {
                        CarouselPrevious(key: "v2x_prev")
                        CarouselNext(key: "v2x_next")
                    }
                    CarouselStatus(key: "v2x_status")
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn autoplay_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    Card,
    CarouselAutoplayToggle,
    CarouselContent,
    CarouselItem,
    CarouselNext,
    CarouselPrevious,
    CarouselRoot,
    CarouselStatus,
    dark,
} from "@fret_ui/app"

component AutoSlide(title: String, subtitle: String, swatch: Color) {
    col(
        w: 100%,
        h: 140dp,
        pad: 16dp,
        gap: 8dp,
        distribute: .center,
        bg: swatch,
        color: #FFFFFF,
    ) {
        text(title, font_size: $AppTokens.font.size_lg, font_weight: 600, color: #FFFFFF, selectable: false)
        text(subtitle, color: #FFFFFF, selectable: false)
    }
}

export component Main() {
    state auto_page: Int = 1

    col(
        w: 520dp,
        h: 360dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        Card(w: 100%, title: "Autoplay & Stop On Last", show_footer: false) {
            CarouselRoot(
                key: "auto_car",
                page <=> auto_page,
                wrap: true,
                autoplay: 120.0,
                stop_on_last: true,
                gap: 0dp,
                label: "Autoplay showcase",
            ) {
                CarouselContent(key: "auto_vp") {
                    CarouselItem(key: "auto_slide_1", label: "Auto Slide 1") {
                        AutoSlide(
                            title: "Slide 1 - Opening",
                            subtitle: "Autoplay advances every 120ms when idle.",
                            swatch: #1D4ED8,
                        )
                    }
                    CarouselItem(key: "auto_slide_2", label: "Auto Slide 2") {
                        AutoSlide(
                            title: "Slide 2 - Hover Pause",
                            subtitle: "Hovering pauses rotation without toggling persistent state.",
                            swatch: #15803D,
                        )
                    }
                    CarouselItem(key: "auto_slide_3", label: "Auto Slide 3") {
                        AutoSlide(
                            title: "Slide 3 - Stop On Last",
                            subtitle: "Reaching the final slide parks until toggle resumes wrap.",
                            swatch: #7E22CE,
                        )
                    }
                }
                row(w: 100%, distribute: .space_between, align_y: .center, gap: 8dp) {
                    row(gap: 8dp, align_y: .center) {
                        CarouselPrevious(key: "auto_prev")
                        CarouselNext(key: "auto_next")
                        CarouselStatus(key: "auto_status")
                    }
                    CarouselAutoplayToggle(key: "auto_toggle")
                }
            }
        }
        row(w: 100%, align_x: .start) {
            Button(key: "outside_btn", label: "Outside focus target", variant: .Outline)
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
    .expect("mount compound carousel specimen");
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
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
    if let (Some(name), Some(dir)) = (capture_name, std::env::var_os("FRET_P76_CAPTURE_DIR")) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
    capture
}

fn assert_region_non_blank(capture: &Capture, region: Rect, context: &str) {
    let [img_w, img_h] = capture.image.size();
    let x0 = ((region.x + 2.0).floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = ((region.y + 2.0).floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((region.x + region.width - 2.0).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((region.y + region.height - 2.0).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(
        x1 > x0 + 4 && y1 > y0 + 4,
        "{context}: rect {region:?} collapsed to empty pixel span [{x0}..{x1}]x[{y0}..{y1}]"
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
        "{context}: rect {region:?} rendered zero opaque pixels"
    );
    let ratio = contrast_ratio(max_luma, min_luma);
    assert!(
        ratio >= 2.0,
        "{context}: rect {region:?} looks blank/flat (min_luma={min_luma:.4}, max_luma={max_luma:.4}, ratio={ratio:.2})"
    );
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

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing key `{key}`"))
}

fn center_of_node(ui: &FretTester, node: NodeId) -> [f32; 2] {
    let rect = ui.tree.visual_bounds(node).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    center_of_node(ui, keyed(ui, key))
}

fn part_nodes(ui: &FretTester, car_key: &str, part_name: &str) -> Vec<NodeId> {
    let car = keyed(ui, car_key);
    let id = ui
        .base
        .control(car)
        .unwrap_or_else(|| panic!("missing carousel control `{car_key}`"));
    ui.base
        .state(id)
        .unwrap()
        .parts()
        .iter()
        .filter(|part| part.owner().part().0 == part_name)
        .map(|part| part.node())
        .collect()
}

fn track_node(ui: &FretTester, car_key: &str) -> NodeId {
    *part_nodes(ui, car_key, "carousel_track")
        .first()
        .unwrap_or_else(|| panic!("missing carousel_track part on `{car_key}`"))
}

fn carousel_page(ui: &FretTester, car_key: &str) -> i64 {
    let car = keyed(ui, car_key);
    let id = ui
        .base
        .control(car)
        .unwrap_or_else(|| panic!("missing carousel control `{car_key}`"));
    ui.base
        .state(id)
        .unwrap()
        .accepted_value()
        .as_i64()
        .unwrap_or_else(|| panic!("carousel `{car_key}` accepted page is not an integer"))
}

fn track_translate_x(ui: &mut FretTester, car_key: &str) -> f32 {
    let track = track_node(ui, car_key);
    ui.tree
        .motion_sample(track, MotionProperty::TranslateX)
        .map_or(0.0, |sample| sample[0])
}

fn track_translate_y(ui: &mut FretTester, car_key: &str) -> f32 {
    let track = track_node(ui, car_key);
    ui.tree
        .motion_sample(track, MotionProperty::TranslateY)
        .map_or(0.0, |sample| sample[0])
}

fn assert_in_view_slides_non_blank(
    ui: &FretTester,
    capture: &Capture,
    car_key: &str,
    context: &str,
) {
    let vp_node = *part_nodes(ui, car_key, "viewport")
        .first()
        .unwrap_or_else(|| panic!("{context}: missing viewport on `{car_key}`"));
    let vp_rect = ui.tree.content_bounds(vp_node).unwrap();
    let slides = part_nodes(ui, car_key, "slide");
    assert!(
        !slides.is_empty(),
        "{context}: `{car_key}` must register slides"
    );
    let mut checked = 0usize;
    let mut active_checked = 0usize;
    for (idx, &slide) in slides.iter().enumerate() {
        let active = ui.tree.state_attr(slide, "data-active") == Some("true");
        let in_view = ui.tree.state_attr(slide, "data-in-view") == Some("true");
        if !active && !in_view {
            continue;
        }
        assert!(
            ui.tree.is_painted(slide),
            "{context}: `{car_key}` slide {} must be painted",
            idx + 1
        );
        let slide_rect = ui.tree.visual_bounds(slide).unwrap();
        let visible = slide_rect.intersection(vp_rect).unwrap_or_else(|| {
            panic!(
                "{context}: `{car_key}` slide {} ({slide_rect:?}) does not intersect viewport {vp_rect:?}",
                idx + 1
            )
        });
        assert_region_non_blank(
            capture,
            visible,
            &format!("{context} `{car_key}` slide {}", idx + 1),
        );
        checked += 1;
        if active {
            active_checked += 1;
        }
    }
    assert!(
        checked > 0 && active_checked > 0,
        "{context}: `{car_key}` expected active & in-view slides, got checked={checked}, active={active_checked}"
    );
}

fn move_pointer(ui: &mut FretTester, from: [f32; 2], to: [f32; 2]) {
    ui.dispatch(PointerPhase::Move([to[0] - from[0], to[1] - from[1]]).at(PointerId::Mouse, to));
}

fn click_node_immediate(ui: &mut FretTester, node: NodeId) -> [f32; 2] {
    let pt = center_of_node(ui, node);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    pt
}

fn click_key_and_settle(ui: &mut FretTester, key: &str) {
    let node = keyed(ui, key);
    let _ = click_node_immediate(ui, node);
    ui.pump_until_settled().unwrap();
}

fn drag_horizontal_steps(
    ui: &mut FretTester,
    start: [f32; 2],
    total_dx: f32,
    steps: usize,
    step_ms: u64,
    release: bool,
) -> [f32; 2] {
    assert!(steps > 0);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, start));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    let step_dx = total_dx / steps as f32;
    let mut point = start;
    for _ in 0..steps {
        ui.pump(Duration::from_millis(step_ms)).unwrap();
        point[0] += step_dx;
        ui.dispatch(PointerPhase::Move([step_dx, 0.0]).at(PointerId::Mouse, point));
    }
    if release {
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    }
    ui.pump(Duration::ZERO).unwrap();
    point
}

fn rect_contains(outer: Rect, inner: Rect, eps: f32) -> bool {
    inner.x >= outer.x - eps
        && inner.y >= outer.y - eps
        && inner.x + inner.width <= outer.x + outer.width + eps
        && inner.y + inner.height <= outer.y + outer.height + eps
}

fn find_descendant_icon(tree: &UiTree, root: NodeId) -> Option<NodeId> {
    for &child in tree.children(root) {
        if matches!(tree.kind(child), Some(NodeKind::Icon(_))) {
            return Some(child);
        }
        if let Some(found) = find_descendant_icon(tree, child) {
            return Some(found);
        }
    }
    None
}

fn collect_painted_text_nodes(tree: &UiTree, root: NodeId, out: &mut Vec<NodeId>) {
    for &child in tree.children(root) {
        if matches!(
            tree.kind(child),
            Some(NodeKind::Text(_) | NodeKind::RichText(_))
        ) && tree.is_painted(child)
        {
            out.push(child);
        }
        collect_painted_text_nodes(tree, child, out);
    }
}

#[test]
fn compound_carousel_light_dark_hc_capture_and_anatomy() {
    for (slug, theme_import, theme_name) in [
        ("light", "light", "light"),
        ("dark", "dark", "dark"),
        ("hc", "high_contrast", "high_contrast"),
    ] {
        let mut ui = mount_source_with_env(
            "p76-carousel-anatomy.fret",
            anatomy_specimen_source(theme_import, theme_name),
            SPECIMEN_SIZE,
            Direction::Ltr,
            1.0,
        );
        assert_parked(&mut ui, &format!("{slug} initial carousel specimen"));

        // Verify initial anatomy across all 4 cards (5 CarouselRoot instances).
        let loop_car = keyed(&ui, "loop_car");
        let loop_vp = keyed(&ui, "loop_vp");
        assert_eq!(ui.tree.state_attr(loop_car, "data-loop"), Some("true"));
        assert_eq!(ui.tree.state_attr(loop_car, "data-align"), Some("center"));
        assert_eq!(ui.tree.state_attr(loop_car, "data-can-prev"), Some("true"));
        assert_eq!(ui.tree.state_attr(loop_car, "data-can-next"), Some("true"));
        assert_eq!(ui.tree.state_attr(loop_car, "data-settling"), Some("false"));
        assert_eq!(
            ui.tree
                .text_content(keyed(&ui, "loop_status"))
                .unwrap()
                .as_str(),
            "1 / 4"
        );
        assert!(
            ui.tree
                .pseudo_state(keyed(&ui, "loop_dot_1"))
                .contains(PseudoState::SELECTED)
        );
        let loop_s1_rect = ui.tree.visual_bounds(keyed(&ui, "loop_slide_1")).unwrap();
        let loop_s4_rect = ui.tree.visual_bounds(keyed(&ui, "loop_slide_4")).unwrap();
        assert_eq!(
            ui.tree
                .state_attr(keyed(&ui, "loop_slide_4"), "data-in-view"),
            Some("true"),
            "{slug}: centered loop must wrap slide 4 into the left peek edge"
        );
        assert!(
            loop_s4_rect.x + loop_s4_rect.width < loop_s1_rect.x,
            "{slug}: wrapped slide 4 {loop_s4_rect:?} must peek left of slide 1 {loop_s1_rect:?}"
        );

        let vert_car = keyed(&ui, "vert_car");
        let vert_vp = keyed(&ui, "vert_vp");
        assert_eq!(
            ui.tree.state_attr(vert_car, "data-orientation"),
            Some("vertical")
        );
        let vert_vp_rect = ui.tree.content_bounds(vert_vp).unwrap();
        assert!(
            vert_vp_rect.height >= 160.0,
            "{slug}: vertical CarouselContent must respect clamp(160dp, 11rem, .unbounded), got {vert_vp_rect:?}"
        );

        let initial_capture = capture_and_verify(
            &ui,
            SPECIMEN_SIZE,
            Some(&format!("carousel-{slug}.png")),
            &format!("{slug} initial 2x2 carousel specimen"),
        );
        for car_key in [
            "loop_car",
            "drag_car",
            "vert_car",
            "sync_main",
            "sync_thumbs",
        ] {
            assert_in_view_slides_non_blank(
                &ui,
                &initial_capture,
                car_key,
                &format!("{slug} initial capture"),
            );
        }

        // Clicking CarouselNext smoothly animates track translation and settles to exact page 2.
        let before_x = track_translate_x(&mut ui, "loop_car");
        let loop_next = keyed(&ui, "loop_next");
        let _ = click_node_immediate(&mut ui, loop_next);
        let loop_page_path = mounted_path(&ui, "loop_page");
        assert_eq!(ui.store.get(loop_page_path), Some(&UiValue::I64(2)));
        assert_eq!(carousel_page(&ui, "loop_car"), 2);
        assert_eq!(
            ui.tree.state_attr(loop_car, "data-settling"),
            Some("true"),
            "{slug}: clicking CarouselNext must start smooth spring travel"
        );

        let _ = ui.pump(Duration::from_millis(16)).unwrap();
        let mid_frame = ui.pump(Duration::from_millis(16)).unwrap();
        let mid_x = track_translate_x(&mut ui, "loop_car");
        assert!(
            mid_x < before_x - 5.0,
            "{slug}: track must translate smoothly leftward mid-flight: before={before_x}, mid={mid_x}"
        );
        assert_eq!(mid_frame.wake(), WakeDemand::ContinuousFrame);
        assert_eq!(ui.tree.state_attr(loop_car, "data-settling"), Some("true"));

        assert_parked(&mut ui, &format!("{slug} CarouselNext settled to page 2"));
        let final_x = track_translate_x(&mut ui, "loop_car");
        assert!(
            final_x < mid_x - 20.0,
            "{slug}: track must finish traveling past mid-flight sample: mid={mid_x}, final={final_x}"
        );
        assert_eq!(ui.tree.state_attr(loop_car, "data-settling"), Some("false"));
        assert_eq!(
            ui.tree
                .text_content(keyed(&ui, "loop_status"))
                .unwrap()
                .as_str(),
            "2 / 4"
        );
        assert!(
            ui.tree
                .pseudo_state(keyed(&ui, "loop_dot_2"))
                .contains(PseudoState::SELECTED)
        );
        let vp_rect = ui.tree.content_bounds(loop_vp).unwrap();
        let s2_rect = ui.tree.visual_bounds(keyed(&ui, "loop_slide_2")).unwrap();
        let vp_cx = vp_rect.x + vp_rect.width * 0.5;
        let s2_cx = s2_rect.x + s2_rect.width * 0.5;
        assert!(
            (s2_cx - vp_cx).abs() <= 2.0,
            "{slug}: centered slide 2 {s2_rect:?} (cx={s2_cx}) must settle on viewport center {vp_cx}"
        );

        // Clicking thumb #3 updates shared `page == 3` on BOTH main and thumbnail carousels.
        let thumb_buttons = part_nodes(&ui, "sync_thumbs", "carousel_thumb");
        assert_eq!(thumb_buttons.len(), 4);
        assert_eq!(
            ui.tree.semantic_node(thumb_buttons[2]).unwrap().role,
            SemanticsRole::Button
        );
        let _ = click_node_immediate(&mut ui, thumb_buttons[2]);
        assert_parked(&mut ui, &format!("{slug} synchronized thumb #3 settled"));

        let shared_page_path = mounted_path(&ui, "page");
        assert_eq!(
            ui.store.get(shared_page_path),
            Some(&UiValue::I64(3)),
            "{slug}: clicking thumb #3 must update shared state `page` to 3"
        );
        assert_eq!(carousel_page(&ui, "sync_main"), 3);
        assert_eq!(carousel_page(&ui, "sync_thumbs"), 3);
        assert_eq!(
            ui.tree
                .text_content(keyed(&ui, "sync_status"))
                .unwrap()
                .as_str(),
            "3 / 4"
        );
        assert!(
            ui.tree
                .pseudo_state(thumb_buttons[2])
                .contains(PseudoState::SELECTED),
            "{slug}: thumb #3 must reflect PseudoState::SELECTED"
        );
        assert_eq!(
            ui.tree
                .state_attr(keyed(&ui, "sync_slide_3"), "data-active"),
            Some("true")
        );
        assert_eq!(
            ui.tree
                .state_attr(keyed(&ui, "sync_slide_3"), "data-in-view"),
            Some("true")
        );
        let settled_capture = capture_and_verify(
            &ui,
            SPECIMEN_SIZE,
            None,
            &format!("{slug} post-navigation carousel specimen"),
        );
        assert_in_view_slides_non_blank(
            &ui,
            &settled_capture,
            "loop_car",
            &format!("{slug} page 2 loop"),
        );
        assert_in_view_slides_non_blank(
            &ui,
            &settled_capture,
            "sync_main",
            &format!("{slug} synced main page 3"),
        );
        assert_in_view_slides_non_blank(
            &ui,
            &settled_capture,
            "sync_thumbs",
            &format!("{slug} synced thumbs page 3"),
        );
    }
}

#[test]
fn compound_carousel_pointer_drag_rubber_band_and_seamless_loop_pixels() {
    let mut ui = mount_source_with_env(
        "p76-carousel-drag-loop.fret",
        drag_and_loop_source(),
        DRAG_LOOP_SIZE,
        Direction::Ltr,
        1.0,
    );
    assert_parked(&mut ui, "initial drag & loop specimen");

    // 1. Non-looping carousel on page 1: drag past start edge -> damped rubber-band < drag_delta
    //    and strictly inside band_limit, then rebound back to page 1 + WakeDemand::Parked.
    let nonloop_car = keyed(&ui, "nonloop_car");
    let nonloop_vp = keyed(&ui, "nonloop_vp");
    let nonloop_vp_rect = ui.tree.content_bounds(nonloop_vp).unwrap();
    let band_limit = (nonloop_vp_rect.width * 0.35).clamp(48.0, 160.0);
    let drag_delta = 180.0_f32;
    let drag_start = [
        nonloop_vp_rect.x + 80.0,
        nonloop_vp_rect.y + nonloop_vp_rect.height * 0.5,
    ];

    let drag_end = drag_horizontal_steps(&mut ui, drag_start, drag_delta, 6, 16, false);
    assert_eq!(
        ui.tree.state_attr(nonloop_car, "data-dragging"),
        Some("true")
    );
    let overscroll = track_translate_x(&mut ui, "nonloop_car");
    assert!(
        overscroll > 10.0 && overscroll < drag_delta && overscroll < band_limit,
        "rubber-band displacement {overscroll} must be positive, damped (< {drag_delta}), and strictly inside band_limit ({band_limit})"
    );

    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, drag_end));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree.state_attr(nonloop_car, "data-dragging"),
        Some("false")
    );
    assert_eq!(
        ui.tree.state_attr(nonloop_car, "data-settling"),
        Some("true")
    );
    assert_parked(&mut ui, "non-looping rubber-band rebound");
    assert_eq!(carousel_page(&ui, "nonloop_car"), 1);
    assert_eq!(
        ui.tree.state_attr(nonloop_car, "data-settling"),
        Some("false")
    );
    let rebounded_x = track_translate_x(&mut ui, "nonloop_car");
    assert!(
        rebounded_x.abs() <= 0.5,
        "non-looping track must rebound to 0.0, got {rebounded_x}"
    );

    // 2. Looping carousel on page 1: click CarouselPrevious to wrap seamlessly to page 4.
    let loop_car = keyed(&ui, "seam_loop_car");
    let loop_vp = keyed(&ui, "seam_loop_vp");
    let loop_vp_rect = ui.tree.content_bounds(loop_vp).unwrap();
    assert_eq!(ui.tree.state_attr(loop_car, "data-loop"), Some("true"));
    assert_eq!(carousel_page(&ui, "seam_loop_car"), 1);

    let seam_prev = keyed(&ui, "seam_prev");
    let _ = click_node_immediate(&mut ui, seam_prev);
    assert_eq!(carousel_page(&ui, "seam_loop_car"), 4);
    assert_eq!(ui.tree.state_attr(loop_car, "data-settling"), Some("true"));

    // Advance 5 frames (~80ms, ~43% travel) so slide 4 (purple) and slide 1 (blue) share the
    // viewport across the wrap seam with zero blank gap.
    for _ in 0..5 {
        let _ = ui.pump(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(ui.tree.state_attr(loop_car, "data-settling"), Some("true"));
    let s4_mid = ui.tree.visual_bounds(keyed(&ui, "seam_slide_4")).unwrap();
    let s1_mid = ui.tree.visual_bounds(keyed(&ui, "seam_slide_1")).unwrap();
    let s4_vis = s4_mid
        .intersection(loop_vp_rect)
        .expect("slide 4 must enter viewport from left during wrap");
    let s1_vis = s1_mid
        .intersection(loop_vp_rect)
        .expect("slide 1 must still occupy right portion of viewport mid-flight");
    assert!(
        s4_vis.width > 80.0 && s1_vis.width > 80.0,
        "expected balanced mid-flight wrap split: s4_vis={s4_vis:?}, s1_vis={s1_vis:?}"
    );
    assert!(
        ((s4_mid.x + s4_mid.width) - s1_mid.x).abs() <= 1.0,
        "wrapped slide 4 {s4_mid:?} must sit flush against slide 1 {s1_mid:?} with zero seam gap"
    );

    let mid_capture = capture_and_verify(
        &ui,
        DRAG_LOOP_SIZE,
        Some("carousel-loop-wrap.png"),
        "loop wrap mid-flight RTX 4090 capture",
    );
    assert_region_non_blank(&mid_capture, s4_vis, "mid-flight wrapped slide 4");
    assert_region_non_blank(&mid_capture, s1_vis, "mid-flight outgoing slide 1");

    // Verify zero blank dark-backdrop column across the full viewport span along mid-height
    // both before (frame 5, SlideLooper) and after (frame 6, ScrollLooper) crossing the modular
    // wrap seam.
    let backdrop = mid_capture.image.pixel(4, 4).unwrap();
    let mid_y = (loop_vp_rect.y + loop_vp_rect.height * 0.5).round() as u32;
    let x0 = (loop_vp_rect.x + 2.0).ceil() as u32;
    let x1 = (loop_vp_rect.x + loop_vp_rect.width - 2.0).floor() as u32;
    for x in x0..x1 {
        let px = mid_capture.image.pixel(x, mid_y).unwrap();
        let delta = px[0]
            .abs_diff(backdrop[0])
            .max(px[1].abs_diff(backdrop[1]))
            .max(px[2].abs_diff(backdrop[2]));
        assert!(
            px[3] == 255 && delta >= 60,
            "blank gap pixel at ({x}, {mid_y}): pixel={px:?}, backdrop={backdrop:?}, delta={delta}"
        );
    }

    let _ = ui.pump(Duration::from_millis(16)).unwrap();
    let post_seam_capture = capture_and_verify(
        &ui,
        DRAG_LOOP_SIZE,
        None,
        "loop wrap post-seam RTX 4090 capture",
    );
    for x in x0..x1 {
        let px = post_seam_capture.image.pixel(x, mid_y).unwrap();
        let delta = px[0]
            .abs_diff(backdrop[0])
            .max(px[1].abs_diff(backdrop[1]))
            .max(px[2].abs_diff(backdrop[2]));
        assert!(
            px[3] == 255 && delta >= 60,
            "post-seam blank gap pixel at ({x}, {mid_y}): pixel={px:?}, backdrop={backdrop:?}, delta={delta}"
        );
    }

    // Settle completely on page 4 and verify RTX 4090 pixels + WakeDemand::Parked.
    assert_parked(&mut ui, "seamless loop wrap settled on page 4");
    assert_eq!(ui.tree.state_attr(loop_car, "data-settling"), Some("false"));
    assert_eq!(carousel_page(&ui, "seam_loop_car"), 4);
    assert_eq!(
        ui.tree
            .state_attr(keyed(&ui, "seam_slide_4"), "data-active"),
        Some("true")
    );
    assert_eq!(
        ui.tree
            .state_attr(keyed(&ui, "seam_slide_4"), "data-in-view"),
        Some("true")
    );
    let s4_settled = ui.tree.visual_bounds(keyed(&ui, "seam_slide_4")).unwrap();
    assert!(
        (s4_settled.x - loop_vp_rect.x).abs() <= 1.0
            && (s4_settled.width - loop_vp_rect.width).abs() <= 1.0,
        "settled slide 4 {s4_settled:?} must fill loop viewport {loop_vp_rect:?}"
    );
    let settled_capture = capture_and_verify(
        &ui,
        DRAG_LOOP_SIZE,
        None,
        "loop wrap settled page 4 RTX 4090 capture",
    );
    assert_region_non_blank(&settled_capture, loop_vp_rect, "settled slide 4 viewport");
    let mut purple_pixels = 0usize;
    for x in x0..x1 {
        let px = settled_capture.image.pixel(x, mid_y).unwrap();
        let delta = px[0]
            .abs_diff(backdrop[0])
            .max(px[1].abs_diff(backdrop[1]))
            .max(px[2].abs_diff(backdrop[2]));
        assert!(
            px[3] == 255 && delta >= 60,
            "settled slide 4 blank pixel at ({x}, {mid_y}): pixel={px:?}, backdrop={backdrop:?}"
        );
        if px[0] > 90 && px[2] > 160 && px[1] < 80 {
            purple_pixels += 1;
        }
    }
    assert!(
        purple_pixels > 100,
        "expected settled slide 4 purple fill across viewport, counted {purple_pixels}"
    );
}

#[test]
fn compound_carousel_rtl_and_two_x_text_scale_no_clipping() {
    // 1. RTL horizontal carousel: slide 1 anchored on physical right edge, mirrored arrows,
    //    and RTL next/drag translation direction.
    let mut rtl_ui = mount_source_with_env(
        "p76-carousel-rtl.fret",
        rtl_specimen_source(),
        RTL_SIZE,
        Direction::Rtl,
        1.0,
    );
    assert_parked(&mut rtl_ui, "initial RTL carousel");

    let rtl_car = keyed(&rtl_ui, "rtl_car");
    let rtl_vp = keyed(&rtl_ui, "rtl_vp");
    let rtl_prev = keyed(&rtl_ui, "rtl_prev");
    let rtl_next = keyed(&rtl_ui, "rtl_next");
    let rtl_status = keyed(&rtl_ui, "rtl_status");

    assert_eq!(
        rtl_ui.tree.resolved_layout_direction(rtl_car),
        Direction::Rtl
    );
    assert_eq!(
        rtl_ui.tree.resolved_layout_direction(rtl_prev),
        Direction::Rtl
    );
    assert_eq!(
        rtl_ui.tree.resolved_layout_direction(rtl_next),
        Direction::Rtl
    );
    assert_eq!(
        rtl_ui.tree.resolved_layout_direction(rtl_status),
        Direction::Ltr,
        "CarouselStatus must remain LTR so numeric fraction stays readable in RTL"
    );

    let vp_rect = rtl_ui.tree.content_bounds(rtl_vp).unwrap();
    let s1_rect = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_slide_1"))
        .unwrap();
    let s2_rect = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_slide_2"))
        .unwrap();
    assert!(
        ((s1_rect.x + s1_rect.width) - (vp_rect.x + vp_rect.width)).abs() <= 2.0,
        "RTL slide 1 {s1_rect:?} must start flush against right edge of viewport {vp_rect:?}"
    );
    assert!(
        s2_rect.x + s2_rect.width < s1_rect.x,
        "RTL slide 2 {s2_rect:?} must peek to the physical left of slide 1 {s1_rect:?}"
    );

    let prev_rect = rtl_ui.tree.visual_bounds(rtl_prev).unwrap();
    let next_rect = rtl_ui.tree.visual_bounds(rtl_next).unwrap();
    assert!(
        prev_rect.x > next_rect.x,
        "RTL controls row must place CarouselPrevious ({prev_rect:?}) to the right of CarouselNext ({next_rect:?})"
    );
    for (name, node) in [("CarouselPrevious", rtl_prev), ("CarouselNext", rtl_next)] {
        let icon = find_descendant_icon(&rtl_ui.tree, node)
            .unwrap_or_else(|| panic!("{name} must contain a chevron icon"));
        assert!(
            rtl_ui.tree.style(icon).unwrap().mirror_rtl,
            "RTL horizontal {name} icon must enable mirror_rtl"
        );
        assert_eq!(rtl_ui.tree.resolved_layout_direction(icon), Direction::Rtl);
    }
    let mirrored_icons = paint_commands(&rtl_ui)
        .filter(|(cmd, world)| {
            matches!(
                cmd,
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Icon { .. },
                    ..
                }
            ) && world.to_cols_array()[0] < 0.0
        })
        .count();
    assert!(
        mirrored_icons >= 2,
        "expected >= 2 horizontally mirrored chevron icons in RTL DrawList, got {mirrored_icons}"
    );

    let rtl_capture = capture_and_verify(
        &rtl_ui,
        RTL_SIZE,
        Some("carousel-rtl.png"),
        "RTL horizontal carousel capture",
    );
    assert_in_view_slides_non_blank(&rtl_ui, &rtl_capture, "rtl_car", "RTL initial capture");

    // Click CarouselNext -> in RTL, track translates positively rightward to align slide 2 on
    // the right edge.
    click_key_and_settle(&mut rtl_ui, "rtl_next");
    assert_eq!(carousel_page(&rtl_ui, "rtl_car"), 2);
    assert_eq!(
        rtl_ui.tree.text_content(rtl_status).unwrap().as_str(),
        "2 / 4"
    );
    let tx_p2 = track_translate_x(&mut rtl_ui, "rtl_car");
    assert!(
        tx_p2 > 100.0,
        "RTL CarouselNext must translate track positively rightward, got {tx_p2}"
    );
    let s2_after = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_slide_2"))
        .unwrap();
    assert!(
        ((s2_after.x + s2_after.width) - (vp_rect.x + vp_rect.width)).abs() <= 2.0,
        "RTL page 2 slide {s2_after:?} must align flush with right edge of {vp_rect:?}"
    );

    // Drag rightward (+120dp) per RTL drag sign -> advances forward to page 3!
    let drag_start = [
        vp_rect.x + vp_rect.width * 0.4,
        vp_rect.y + vp_rect.height * 0.5,
    ];
    let _ = drag_horizontal_steps(&mut rtl_ui, drag_start, 120.0, 6, 16, true);
    assert_parked(&mut rtl_ui, "RTL rightward drag to page 3");
    assert_eq!(carousel_page(&rtl_ui, "rtl_car"), 3);
    let tx_p3 = track_translate_x(&mut rtl_ui, "rtl_car");
    assert!(
        tx_p3 > tx_p2 + 100.0,
        "RTL rightward drag must advance track further right: p2={tx_p2}, p3={tx_p3}"
    );
    let s3_after = rtl_ui
        .tree
        .visual_bounds(keyed(&rtl_ui, "rtl_slide_3"))
        .unwrap();
    assert!(
        ((s3_after.x + s3_after.width) - (vp_rect.x + vp_rect.width)).abs() <= 2.0,
        "RTL page 3 slide {s3_after:?} must align flush with right edge of {vp_rect:?}"
    );

    // 2. 2.0x text scale on vertical CarouselContent(h: clamp(160dp, 11rem, .unbounded)):
    //    all text inside active vertical cards must fit inside viewport without clipping.
    let mut vert_ui = mount_source_with_env(
        "p76-carousel-2x-vertical.fret",
        vertical_2x_source(),
        VERTICAL_2X_SIZE,
        Direction::Ltr,
        2.0,
    );
    assert_parked(&mut vert_ui, "initial 2.0x vertical carousel");

    let v2x_vp = keyed(&vert_ui, "v2x_vp");
    let v2x_vp_rect = vert_ui.tree.content_bounds(v2x_vp).unwrap();
    assert!(
        v2x_vp_rect.height >= 340.0,
        "2.0x vertical viewport must expand with 11rem (~352dp), got {v2x_vp_rect:?}"
    );

    let assert_slide_text_unclipped = |ui: &FretTester, slide_key: &str, label: &str| {
        let slide = keyed(ui, slide_key);
        let slide_rect = ui.tree.visual_bounds(slide).unwrap();
        let mut texts = Vec::new();
        collect_painted_text_nodes(&ui.tree, slide, &mut texts);
        assert!(
            texts.len() >= 2,
            "{label}: expected title + subtitle text nodes inside `{slide_key}`, found {}",
            texts.len()
        );
        for node in texts {
            let rect = ui.tree.visual_bounds(node).unwrap();
            assert!(
                rect.width > 0.0 && rect.height > 0.0,
                "{label}: text node {node:?} has collapsed bounds {rect:?}"
            );
            assert!(
                rect_contains(v2x_vp_rect, rect, 0.5) && rect_contains(slide_rect, rect, 0.5),
                "{label}: 2.0x text {rect:?} clipped outside slide {slide_rect:?} or viewport {v2x_vp_rect:?}"
            );
        }
    };

    assert_slide_text_unclipped(&vert_ui, "v2x_slide_1", "2.0x vertical page 1");
    let v2x_capture = capture_and_verify(
        &vert_ui,
        VERTICAL_2X_SIZE,
        Some("carousel-2x-vertical.png"),
        "2.0x vertical carousel capture",
    );
    assert_in_view_slides_non_blank(&vert_ui, &v2x_capture, "v2x_car", "2.0x vertical page 1");

    click_key_and_settle(&mut vert_ui, "v2x_next");
    assert_parked(&mut vert_ui, "2.0x vertical carousel page 2");
    assert_eq!(carousel_page(&vert_ui, "v2x_car"), 2);
    let ty = track_translate_y(&mut vert_ui, "v2x_car");
    assert!(
        ty < -300.0,
        "2.0x vertical CarouselNext must translate Y upward by ~viewport+gap, got {ty}"
    );
    assert_slide_text_unclipped(&vert_ui, "v2x_slide_2", "2.0x vertical page 2");
    let v2x_p2_capture = capture_and_verify(
        &vert_ui,
        VERTICAL_2X_SIZE,
        None,
        "2.0x vertical carousel page 2 capture",
    );
    assert_in_view_slides_non_blank(&vert_ui, &v2x_p2_capture, "v2x_car", "2.0x vertical page 2");
}

#[test]
fn compound_carousel_autoplay_pause_on_hover_and_toggle_resume() {
    let mut ui = mount_source_with_env(
        "p76-carousel-autoplay.fret",
        autoplay_source(),
        AUTOPLAY_SIZE,
        Direction::Ltr,
        1.0,
    );
    let auto_car = keyed(&ui, "auto_car");
    let auto_toggle = keyed(&ui, "auto_toggle");
    let outside_wrap = keyed(&ui, "outside_btn");
    let outside_focus = ui
        .tree
        .find_by_key(outside_wrap, "button")
        .unwrap_or(outside_wrap);
    let auto_page_path = mounted_path(&ui, "auto_page");

    assert_eq!(ui.tree.state_attr(auto_car, "data-loop"), Some("true"));
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("running")
    );
    assert_eq!(carousel_page(&ui, "auto_car"), 1);
    assert!(
        !ui.tree
            .pseudo_state(auto_toggle)
            .contains(PseudoState::CHECKED)
    );

    // 1. Advance frames until autoplay advances from page 1 to page 2, then let spring settle.
    for _ in 0..20 {
        if carousel_page(&ui, "auto_car") == 2 {
            break;
        }
        let _ = ui.pump(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(
        carousel_page(&ui, "auto_car"),
        2,
        "autoplay (120ms) must advance from page 1 to page 2"
    );
    assert_eq!(ui.store.get(auto_page_path), Some(&UiValue::I64(2)));
    ui.pump_until_settled().unwrap();
    assert_eq!(carousel_page(&ui, "auto_car"), 2);
    assert_eq!(ui.tree.state_attr(auto_car, "data-settling"), Some("false"));

    // 2. Hover over the carousel viewport -> temporarily pauses autoplay without toggling CHECKED.
    let vp_pt = center_of(&ui, "auto_vp");
    move_pointer(&mut ui, [4.0, 4.0], vp_pt);
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree
            .pseudo_state(auto_car)
            .contains(PseudoState::HOVERED),
        "moving pointer into viewport must set HOVERED on carousel root"
    );
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("paused"),
        "hovering carousel must pause active autoplay"
    );
    assert!(
        !ui.tree
            .pseudo_state(auto_toggle)
            .contains(PseudoState::CHECKED),
        "temporary hover pause must not flip persistent toggle CHECKED state"
    );

    for _ in 0..20 {
        let _ = ui.pump(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(
        carousel_page(&ui, "auto_car"),
        2,
        "hovered carousel must remain on page 2 well past 120ms autoplay interval"
    );
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("paused")
    );

    // 3. Move pointer outside -> autoplay resumes and advances to last page (3), where
    //    `stop_on_last: true` pauses and parks cleanly.
    let outside_pt = center_of_node(&ui, outside_wrap);
    move_pointer(&mut ui, vp_pt, outside_pt);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("running"),
        "leaving hover must resume autoplay"
    );

    for _ in 0..20 {
        if carousel_page(&ui, "auto_car") == 3 {
            break;
        }
        let _ = ui.pump(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(
        carousel_page(&ui, "auto_car"),
        3,
        "resumed autoplay must advance to final page 3"
    );
    assert_parked(&mut ui, "stop_on_last at page 3");
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("paused"),
        "stop_on_last must pause autoplay on reaching last page"
    );
    assert!(
        ui.tree
            .pseudo_state(auto_toggle)
            .contains(PseudoState::CHECKED),
        "stop_on_last must mark CarouselAutoplayToggle CHECKED (paused)"
    );
    assert!(
        !ui.tree
            .pseudo_state(auto_toggle)
            .contains(PseudoState::DISABLED),
        "looping carousel toggle must remain enabled at last page to allow wrap-resume"
    );
    assert_eq!(
        ui.tree.state_attr(auto_toggle, "data-autoplay"),
        Some("paused")
    );

    for _ in 0..15 {
        let _ = ui.pump(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(
        carousel_page(&ui, "auto_car"),
        3,
        "stop_on_last must keep carousel parked on page 3 past 240ms"
    );

    // 4. Click CarouselAutoplayToggle (then move focus & pointer outside) -> resumes autoplay
    //    and wraps cleanly from last page 3 back to page 1.
    let toggle_pt = click_node_immediate(&mut ui, auto_toggle);
    assert!(ui.tree.set_focus_in(ui.root(), outside_focus));
    move_pointer(&mut ui, toggle_pt, outside_pt);
    ui.pump(Duration::ZERO).unwrap();

    assert!(
        !ui.tree
            .pseudo_state(auto_car)
            .intersects(PseudoState::HOVERED | PseudoState::FOCUS_WITHIN),
        "pointer and focus must leave carousel so resumed autoplay runs immediately"
    );
    assert!(
        !ui.tree
            .pseudo_state(auto_toggle)
            .contains(PseudoState::CHECKED)
    );
    assert_eq!(
        ui.tree.state_attr(auto_toggle, "data-autoplay"),
        Some("playing")
    );
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("running")
    );
    let timer_wake = ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), ui.tree.frame_monotonic_ns())
        .demand();
    assert!(
        matches!(timer_wake, WakeDemand::OneShotDeadline { .. }),
        "resuming at last page with wrap: true must schedule wrap deadline, got {timer_wake:?}"
    );

    for _ in 0..20 {
        if carousel_page(&ui, "auto_car") == 1 {
            break;
        }
        let _ = ui.pump(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(
        carousel_page(&ui, "auto_car"),
        1,
        "toggling resume on last page of looping carousel must wrap to page 1"
    );
    assert_eq!(ui.store.get(auto_page_path), Some(&UiValue::I64(1)));
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.state_attr(auto_car, "data-settling"), Some("false"));

    let wrapped_capture = capture_and_verify(
        &ui,
        AUTOPLAY_SIZE,
        Some("carousel-autoplay.png"),
        "autoplay wrap-resume page 1 capture",
    );
    assert_in_view_slides_non_blank(
        &ui,
        &wrapped_capture,
        "auto_car",
        "autoplay wrap-resume page 1",
    );

    // Pause explicitly and verify clean settlement to WakeDemand::Parked.
    let toggle_pt = click_node_immediate(&mut ui, auto_toggle);
    assert!(ui.tree.set_focus_in(ui.root(), outside_focus));
    move_pointer(&mut ui, toggle_pt, outside_pt);
    assert_parked(&mut ui, "autoplay explicitly paused and settled");
    assert!(
        ui.tree
            .pseudo_state(auto_toggle)
            .contains(PseudoState::CHECKED)
    );
    assert_eq!(
        ui.tree.state_attr(auto_car, "data-autoplay"),
        Some("paused")
    );
}
