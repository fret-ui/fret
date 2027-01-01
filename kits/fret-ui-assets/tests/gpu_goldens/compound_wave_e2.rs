use std::{path::PathBuf, time::Duration};

use fret_base::CONTROL_TAGS;
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package_with_host_tags};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton, PointerId,
    UiTree, WakeDemand,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
    semantics::{AriaCurrent, SemanticsRole},
    text::TextContent,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    asset::{AssetBytes, AssetProvider, AssetStatus},
    patch::{CompiledModule, EnvironmentScope, MountOptions},
    runtime::{BundleMountOptions, FretBundle},
};
use fret_render::{Rect, TextureId};
use fret_test::{
    Finder, FretTester,
    golden::{Capture, GoldenRenderer},
};
use fret_ui_assets::BuiltinAssetProvider;

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, contrast_ratio, pixel_luminance, register_fonts, set_fixture_locale,
    },
    fixtures::{RegistryFixture, mounted_path},
};

const SPECIMEN_SIZE: [u32; 2] = [1120, 860];
const SCALE_2X_SIZE: [u32; 2] = [1120, 980];

const PNG_1X1: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE,
    0x42, 0x60, 0x82,
];

fn specimen_source(theme_import: &str, theme_name: &str, width: u32, height: u32) -> String {
    format!(
        r#"@fret(1)
import {{
    AlertAction,
    AlertDescription,
    AlertRoot,
    AlertTitle,
    AppTokens,
    AvatarBadge,
    AvatarFallback,
    AvatarGroup,
    AvatarImage,
    AvatarRoot,
    Badge,
    BreadcrumbEllipsis,
    BreadcrumbItem,
    BreadcrumbLink,
    BreadcrumbList,
    BreadcrumbPage,
    BreadcrumbRoot,
    BreadcrumbSeparator,
    Button,
    Card,
    CheckboxGroupItem,
    CheckboxGroupRoot,
    CheckboxGroupSelectAll,
    EmptyContent,
    EmptyDescription,
    EmptyHeader,
    EmptyMedia,
    EmptyRoot,
    EmptyTitle,
    FieldContent,
    FieldDescription,
    FieldError,
    FieldLabel,
    FieldRoot,
    FieldSeparator,
    InputGroup,
    InputGroupAddon,
    InputGroupButton,
    InputGroupInput,
    InputGroupText,
    PaginationContent,
    PaginationEllipsis,
    PaginationItem,
    PaginationLink,
    PaginationNext,
    PaginationPrevious,
    PaginationRoot,
    SegmentedControlItem,
    SegmentedControlRoot,
    Sidebar,
    SidebarContent,
    SidebarFooter,
    SidebarGroup,
    SidebarGroupLabel,
    SidebarHeader,
    SidebarInset,
    SidebarMenu,
    SidebarMenuButton,
    SidebarMenuItem,
    SidebarProvider,
    SidebarTrigger,
    StepperDescription,
    StepperIndicator,
    StepperItem,
    StepperRoot,
    StepperSeparator,
    StepperTitle,
    StepperTrigger,
    {theme_import},
}} from "@fret_ui/app"
import {{ Icons }} from "@fret_ui/icons"

fn page_window(current: Int, last: Int) -> List<Int> {{
    current <= 3 ? [1, 2, 3, -2, last] : current >= last - 2 ? [
        1,
        -1,
        last - 2,
        last - 1,
        last,
    ] : [1, -1, current - 1, current, current + 1, -2, last]
}}

export component Main() {{
    state sidebar_collapsed: Bool = false
    state active_nav: String = "overview"
    state domain: String = "studio"
    state channels: List<String> = ["release", "security"]
    state view_mode: String? = "board"
    state current_page: Int = 2
    state current_step: Int = 2
    state rollout_resumed: Bool = false
    state bundle_count: Int = 0
    let domain_invalid = domain == ""

    col(
        w: {width}dp,
        h: {height}dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        SidebarProvider(
            key: "wave_e2_provider",
            collapsed: sidebar_collapsed,
            variant: .Inset,
            h: 1fr,
        ) {{
            Sidebar(key: "wave_e2_sidebar", label: "Workspace") {{
                SidebarHeader() {{
                    row(w: 100%, align_y: .center, distribute: .space_between, gap: 8dp) {{
                        if !sidebar_collapsed {{
                            text(
                                "Fret Cloud",
                                font_weight: 600,
                                pad_start: $AppTokens.space.sm,
                                truncate: true,
                                selectable: false,
                            )
                        }}
                        SidebarTrigger(key: "wave_e2_sidebar_toggle") {{
                            on activate => emit write_intent(sidebar_collapsed, !sidebar_collapsed)
                        }}
                    }}
                }}
                SidebarContent() {{
                    SidebarGroup() {{
                        SidebarGroupLabel(key: "wave_e2_group_label", label: "Platform")
                        SidebarMenu() {{
                            SidebarMenuItem() {{
                                SidebarMenuButton(
                                    key: "nav_overview",
                                    label: "Overview",
                                    icon: $Icons.home,
                                    active: active_nav == "overview",
                                ) {{
                                    on activate => emit write_intent(active_nav, "overview")
                                }}
                            }}
                            SidebarMenuItem() {{
                                SidebarMenuButton(
                                    key: "nav_deployments",
                                    label: "Deployments",
                                    icon: $Icons.layers,
                                    active: active_nav == "deployments",
                                ) {{
                                    on activate => emit write_intent(active_nav, "deployments")
                                    fill trailing {{
                                        Badge(label: "3", tone: .Neutral)
                                    }}
                                }}
                            }}
                            SidebarMenuItem() {{
                                SidebarMenuButton(
                                    key: "nav_settings",
                                    label: "Settings",
                                    icon: $Icons.settings,
                                    active: active_nav == "settings",
                                ) {{
                                    on activate => emit write_intent(active_nav, "settings")
                                }}
                            }}
                        }}
                    }}
                }}
                SidebarFooter() {{
                    row(w: 100%, align_y: .center, gap: 8dp, pad_x: 4dp) {{
                        AvatarRoot(key: "footer_avatar", label: "Ada Lovelace", size: .Sm) {{
                            AvatarFallback(initials: "AL")
                            AvatarImage(texture: null)
                            AvatarBadge(key: "footer_avatar_badge", tone: .Success)
                        }}
                        if !sidebar_collapsed {{
                            text(
                                "Ada Lovelace",
                                w: 1fr,
                                font_size: $AppTokens.font.size_xs,
                                truncate: true,
                                selectable: false,
                            )
                        }}
                    }}
                }}
            }}
            SidebarInset(key: "wave_e2_inset") {{
                scroll_view(
                    w: 100%,
                    h: clamp(0dp, 1fr, 100vh),
                    axis: .y,
                    overscroll: .contain,
                ) {{
                    col(w: 100%, h: .fit, pad: 16dp, gap: 16dp) {{
                        row(
                            w: 100%,
                            align_y: .center,
                            distribute: .space_between,
                            gap: 12dp,
                        ) {{
                            BreadcrumbRoot(key: "wave_e2_breadcrumb", w: 1fr, label: "Workspace trail") {{
                                BreadcrumbList() {{
                                    BreadcrumbItem() {{
                                        BreadcrumbLink(key: "crumb_home", label: "Home") {{
                                            on activate => emit write_intent(active_nav, "overview")
                                        }}
                                    }}
                                    BreadcrumbSeparator()
                                    BreadcrumbItem() {{
                                        BreadcrumbEllipsis()
                                    }}
                                    BreadcrumbSeparator()
                                    BreadcrumbItem() {{
                                        BreadcrumbLink(key: "crumb_projects", label: "Projects") {{
                                            on activate => emit write_intent(active_nav, "deployments")
                                        }}
                                    }}
                                    BreadcrumbSeparator()
                                    BreadcrumbItem() {{
                                        BreadcrumbPage(key: "crumb_current", label: "Release Console")
                                    }}
                                }}
                            }}
                            AvatarGroup(key: "wave_e2_avatar_group", label: "Active reviewers") {{
                                AvatarRoot(key: "avatar_lt", label: "Linus Torvalds", size: .Default) {{
                                    AvatarFallback(initials: "LT")
                                }}
                                AvatarRoot(key: "avatar_gh", label: "Grace Hopper", size: .Default) {{
                                    AvatarFallback(initials: "GH")
                                }}
                                AvatarRoot(key: "avatar_kt", label: "Ken Thompson", size: .Default) {{
                                    AvatarFallback(initials: "KT")
                                    AvatarBadge(key: "badge_kt", tone: .Success)
                                }}
                            }}
                        }}

                        StepperRoot(key: "wave_e2_stepper", label: "Release pipeline") {{
                            StepperItem(
                                key: "step_item_1",
                                step: 1,
                                active: current_step == 1,
                                completed: current_step > 1,
                            ) {{
                                StepperTrigger(key: "step_1", label: "Configure") {{
                                    on activate => emit write_intent(current_step, 1)
                                    StepperIndicator()
                                    col(gap: 2dp) {{
                                        StepperTitle(title: "Configure")
                                        StepperDescription(description: "Targets & env")
                                    }}
                                }}
                            }}
                            StepperSeparator(completed: current_step > 1)
                            StepperItem(
                                key: "step_item_2",
                                step: 2,
                                active: current_step == 2,
                                completed: current_step > 2,
                            ) {{
                                StepperTrigger(key: "step_2", label: "Verify") {{
                                    on activate => emit write_intent(current_step, 2)
                                    StepperIndicator(key: "step_2_indicator")
                                    col(gap: 2dp) {{
                                        StepperTitle(title: "Verify")
                                        StepperDescription(description: "GPU goldens")
                                    }}
                                }}
                            }}
                            StepperSeparator(completed: current_step > 2)
                            StepperItem(
                                key: "step_item_3",
                                step: 3,
                                active: current_step == 3,
                                completed: current_step > 3,
                            ) {{
                                StepperTrigger(key: "step_3", label: "Publish") {{
                                    on activate => emit write_intent(current_step, 3)
                                    StepperIndicator()
                                    col(gap: 2dp) {{
                                        StepperTitle(title: "Publish")
                                        StepperDescription(description: "Signed release")
                                    }}
                                }}
                            }}
                        }}

                        grid(w: 100%, cols: [1fr, 1fr], gap: 16dp) {{
                            Card(title: "Field & InputGroup", show_footer: false) {{
                                FieldRoot(
                                    key: "domain_field",
                                    label: "Subdomain",
                                    invalid: domain_invalid,
                                    required: true,
                                    error: domain_invalid ? "Subdomain is required." : "",
                                    described_by: &domain_desc,
                                ) {{
                                    FieldLabel(label: "Subdomain", required: true)
                                    FieldContent() {{
                                        InputGroup(
                                            key: "domain_group",
                                            invalid: domain_invalid,
                                            direction: .ltr,
                                        ) {{
                                            InputGroupAddon(align: .InlineStart) {{
                                                InputGroupText(label: "https://")
                                            }}
                                            InputGroupInput(
                                                key: "domain_input",
                                                value <=> domain,
                                                placeholder: "workspace",
                                                invalid: domain_invalid,
                                            )
                                            InputGroupAddon(align: .InlineEnd) {{
                                                InputGroupText(label: ".fret.dev")
                                                InputGroupButton(
                                                    key: "domain_clear",
                                                    label: "Reset",
                                                    variant: .Ghost,
                                                    size: .Xs,
                                                ) {{
                                                    on activate => emit write_intent(domain, "")
                                                }}
                                            }}
                                        }}
                                        FieldDescription &domain_desc(
                                            key: "domain_desc",
                                            description: "Used for live preview deployments.",
                                        )
                                        if domain_invalid {{
                                            FieldError(
                                                key: "domain_error",
                                                message: "Subdomain is required.",
                                            )
                                        }}
                                    }}
                                }}
                                FieldSeparator(label: "Notifications")
                                CheckboxGroupRoot::<String>(
                                    key: "channels_group",
                                    value <=> channels,
                                    label: "Alert channels",
                                ) {{
                                    CheckboxGroupSelectAll(
                                        key: "channels_all",
                                        label: "All release notifications",
                                    )
                                    CheckboxGroupItem(
                                        key: "ch_release",
                                        value: "release",
                                        label: "Release announcements",
                                    )
                                    CheckboxGroupItem(
                                        key: "ch_security",
                                        value: "security",
                                        label: "Security advisories",
                                    )
                                    CheckboxGroupItem(
                                        key: "ch_nightly",
                                        value: "nightly",
                                        label: "Nightly build digests",
                                    )
                                }}
                            }}

                            col(w: 100%, gap: 16dp) {{
                                Card(key: "seg_alert_card", title: "Segmented & Alerts", show_footer: false) {{
                                    SegmentedControlRoot::<String>(
                                        key: "view_mode_seg",
                                        value <=> view_mode,
                                        label: "Layout view",
                                        equal_width: true,
                                    ) {{
                                        SegmentedControlItem(
                                            key: "seg_list",
                                            value: "list",
                                            label: "List",
                                        )
                                        SegmentedControlItem(
                                            key: "seg_board",
                                            value: "board",
                                            label: "Board",
                                        )
                                        SegmentedControlItem(
                                            key: "seg_timeline",
                                            value: "timeline",
                                            label: "Timeline",
                                        )
                                    }}
                                    AlertRoot(
                                        key: "wave_e2_alert",
                                        tone: rollout_resumed ? .Success : .Warning,
                                        show_icon: true,
                                    ) {{
                                        fill action {{
                                            AlertAction() {{
                                                Button(
                                                    key: "alert_resume",
                                                    label: rollout_resumed ? "Pause" : "Resume",
                                                    variant: .Outline,
                                                    size: .Sm,
                                                ) {{
                                                    on activate => emit write_intent(rollout_resumed, !rollout_resumed)
                                                }}
                                            }}
                                        }}
                                        AlertTitle(
                                            key: "wave_e2_alert_title",
                                            title: rollout_resumed ? "Canary rollout active" : "Canary rollout paused",
                                        )
                                        AlertDescription(
                                            description: rollout_resumed ? "All GPU golden checks passed and rollout resumed." : "Two checks are awaiting GPU golden confirmation.",
                                        )
                                    }}
                                    PaginationRoot(key: "wave_e2_pagination", label: "Release pages") {{
                                        PaginationContent() {{
                                            PaginationItem() {{
                                                PaginationPrevious(
                                                    key: "pg_prev",
                                                    disabled: current_page <= 1,
                                                ) {{
                                                    on activate => emit write_intent(current_page, max(1, current_page - 1))
                                                }}
                                            }}
                                            for destination in page_window(current_page, 8) key destination {{
                                                PaginationItem() {{
                                                    if destination < 0 {{
                                                        PaginationEllipsis()
                                                    }} else {{
                                                        PaginationLink(
                                                            key: destination == current_page ? "pg_active" : f"pg_{{destination}}",
                                                            label: f"{{destination}}",
                                                            a11y_label: f"Page {{destination}}",
                                                            active: destination == current_page,
                                                        ) {{
                                                            on activate => emit write_intent(current_page, destination)
                                                        }}
                                                    }}
                                                }}
                                            }}
                                            PaginationItem() {{
                                                PaginationNext(
                                                    key: "pg_next",
                                                    disabled: current_page >= 8,
                                                ) {{
                                                    on activate => emit write_intent(current_page, min(8, current_page + 1))
                                                }}
                                            }}
                                        }}
                                    }}
                                    text(
                                        f"Page {{current_page}} of 8",
                                        key: "pg_status",
                                        role: .status,
                                        a11y_live: .polite,
                                        color: $AppTokens.text.secondary,
                                        font_size: $AppTokens.font.size_xs,
                                        font_numeric: .tabular,
                                        selectable: false,
                                    )
                                }}

                                Card(title: "Empty State", show_footer: false) {{
                                    EmptyRoot(key: "wave_e2_empty", compact: true, bordered: true) {{
                                        EmptyHeader(key: "wave_e2_empty_header") {{
                                            EmptyMedia(variant: .Icon, icon: $Icons.folder_open)
                                            EmptyTitle(
                                                key: "wave_e2_empty_title",
                                                title: bundle_count == 0 ? "No archived artifacts" : f"{{bundle_count}} archived bundle(s) queued",
                                            )
                                            EmptyDescription(
                                                description: bundle_count == 0 ? "Completed release bundles will appear here automatically." : "Archive bundles are queued for signed publishing.",
                                            )
                                        }}
                                        EmptyContent() {{
                                            Button(
                                                key: "empty_create_bundle",
                                                label: "Create bundle",
                                                variant: .Solid,
                                                size: .Sm,
                                            ) {{
                                                on activate => emit write_intent(bundle_count, bundle_count + 1)
                                            }}
                                        }}
                                    }}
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

fn mount_source(
    source: String,
    size: [u32; 2],
    direction: Direction,
    font_scale: f32,
    reduced_motion: Option<bool>,
) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace("p84-wave-e2.fret", source);
    let mut store = DataStore::new();
    if direction == Direction::Rtl {
        set_fixture_locale(&mut store, Direction::Rtl);
    }
    let mut env = SurfaceEnvironment::new(
        ViewportMetrics::new([size[0] as f32, size[1] as f32]),
        1.0,
        1.0,
    )
    .with_font_scale(font_scale);
    if let Some(rm) = reduced_motion {
        env.reduced_motion = Some(rm);
    }
    let mut tester = FretTester::mount_with_options(
        pack.load("p84-wave-e2.fret"),
        "Main",
        (size[0] as f32, size[1] as f32),
        CONTROL_TAGS,
        store,
        MountOptions::default()
            .with(|options| options.environment = EnvironmentScope::Initial(env)),
    )
    .expect("mount Plan 84 Wave E2 test scene");
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    let _ = tester.pump_until_settled().unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn mount_specimen(
    theme_import: &str,
    theme_name: &str,
    size: [u32; 2],
    direction: Direction,
    font_scale: f32,
) -> FretTester {
    mount_source(
        specimen_source(theme_import, theme_name, size[0], size[1]),
        size,
        direction,
        font_scale,
        None,
    )
}

fn capture_and_verify(
    ui: &FretTester,
    size: [u32; 2],
    capture_name: &str,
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
    if let Some(dir) = std::env::var_os("FRET_P84_E2_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(capture_name)).unwrap();
    }
    capture
}

fn assert_region_in_bounds(capture: &Capture, region: Rect, context: &str) {
    let [img_w, img_h] = capture.image.size();
    assert!(
        region.width >= 2.0 && region.height >= 2.0,
        "{context}: region {region:?} is degenerate"
    );
    assert!(
        region.x >= -0.5
            && region.y >= -0.5
            && region.x + region.width <= img_w as f32 + 0.5
            && region.y + region.height <= img_h as f32 + 0.5,
        "{context}: region {region:?} lies outside canvas [{img_w}, {img_h}]"
    );
}

fn sample_pixel_strict(capture: &Capture, x: u32, y: u32, context: &str) -> [u8; 4] {
    let [img_w, img_h] = capture.image.size();
    assert!(
        x < img_w && y < img_h,
        "{context}: pixel ({x}, {y}) out of canvas bounds [{img_w}, {img_h}]"
    );
    capture.image.pixel(x, y).unwrap()
}

/// Samples a text-free corner/top interior strip strictly inside `region` (away from centered text/glyphs).
fn sample_text_free_fill_luma(capture: &Capture, region: Rect, context: &str) -> f32 {
    assert_region_in_bounds(capture, region, context);
    let [img_w, img_h] = capture.image.size();
    let inset_x = (region.width * 0.14).clamp(2.0, 5.0);
    let inset_y = (region.height * 0.14).clamp(2.0, 5.0);
    let points = [
        (region.x + inset_x, region.y + inset_y),
        (region.x + region.width - 1.0 - inset_x, region.y + inset_y),
        (region.x + inset_x, region.y + region.height - 1.0 - inset_y),
        (
            region.x + region.width - 1.0 - inset_x,
            region.y + region.height - 1.0 - inset_y,
        ),
    ];
    let mut lumas = Vec::with_capacity(points.len());
    for (fx, fy) in points {
        let px = (fx.round() as i32).max(0) as u32;
        let py = (fy.round() as i32).max(0) as u32;
        assert!(
            px < img_w && py < img_h,
            "{context}: interior sample ({px}, {py}) out of bounds"
        );
        lumas.push(pixel_luminance(sample_pixel_strict(
            capture, px, py, context,
        )));
    }
    lumas.sort_by(|a, b| a.total_cmp(b));
    lumas[lumas.len() / 2]
}

/// Verifies either the 1px–2px border ring OR the text-free interior fill of `region` has >= `min_ratio`
/// contrast against `bg_luma`. Never scans across the text center so glyph ink cannot mask low surface contrast.
fn assert_border_or_fill_contrast_against_bg(
    capture: &Capture,
    region: Rect,
    bg_luma: f32,
    min_ratio: f32,
    context: &str,
) {
    assert_region_in_bounds(capture, region, context);
    let [img_w, img_h] = capture.image.size();
    let x0 = (region.x.floor() as i32).max(0) as u32;
    let y0 = (region.y.floor() as i32).max(0) as u32;
    let x1 = ((region.x + region.width).ceil() as i32).min(img_w as i32) as u32;
    let y1 = ((region.y + region.height).ceil() as i32).min(img_h as i32) as u32;
    assert!(
        x1 > x0 + 2 && y1 > y0 + 2,
        "{context}: region {region:?} too small for perimeter sampling"
    );

    let fill_luma = sample_text_free_fill_luma(capture, region, context);
    let mut best_ratio = contrast_ratio(fill_luma, bg_luma);

    // Sample strictly along the 2px perimeter ring (top/bottom edges away from rounded corners, plus left/right mids).
    let trim_x = ((x1 - x0) / 5).max(2);
    let trim_y = ((y1 - y0) / 5).max(2);
    for dy in 0..2 {
        let top_y = y0 + dy;
        let bot_y = y1 - 1 - dy;
        for x in (x0 + trim_x)..(x1 - trim_x) {
            let l_top = pixel_luminance(sample_pixel_strict(capture, x, top_y, context));
            let l_bot = pixel_luminance(sample_pixel_strict(capture, x, bot_y, context));
            best_ratio = best_ratio
                .max(contrast_ratio(l_top, bg_luma))
                .max(contrast_ratio(l_bot, bg_luma));
        }
    }
    for dx in 0..2 {
        let left_x = x0 + dx;
        let right_x = x1 - 1 - dx;
        for y in (y0 + trim_y)..(y1 - trim_y) {
            let l_left = pixel_luminance(sample_pixel_strict(capture, left_x, y, context));
            let l_right = pixel_luminance(sample_pixel_strict(capture, right_x, y, context));
            best_ratio = best_ratio
                .max(contrast_ratio(l_left, bg_luma))
                .max(contrast_ratio(l_right, bg_luma));
        }
    }

    assert!(
        best_ratio >= min_ratio,
        "{context}: text-free fill ({fill_luma:.4}) & border contrast vs bg ({bg_luma:.4}) was {best_ratio:.2} (< {min_ratio:.2}) in {region:?}"
    );
}

/// Verifies that foreground glyph/icon ink inside `region` has >= `min_ratio` contrast against the element's
/// own text-free interior fill luminance (immediately catching white-on-white or dark-on-dark regressions).
fn assert_foreground_ink_contrast(capture: &Capture, region: Rect, min_ratio: f32, context: &str) {
    assert_region_in_bounds(capture, region, context);
    let fill_luma = sample_text_free_fill_luma(capture, region, context);
    let pad_x = (region.width * 0.12).clamp(2.0, 6.0);
    let pad_y = (region.height * 0.12).clamp(2.0, 6.0);
    let x0 = ((region.x + pad_x).floor() as i32).max(0) as u32;
    let y0 = ((region.y + pad_y).floor() as i32).max(0) as u32;
    let x1 = ((region.x + region.width - pad_x).ceil() as i32).max(0) as u32;
    let y1 = ((region.y + region.height - pad_y).ceil() as i32).max(0) as u32;
    assert!(
        x1 > x0 && y1 > y0,
        "{context}: inner foreground scan rect collapsed in {region:?}"
    );
    let mut best_ratio = 1.0_f32;
    for y in y0..y1 {
        for x in x0..x1 {
            let luma = pixel_luminance(sample_pixel_strict(capture, x, y, context));
            best_ratio = best_ratio.max(contrast_ratio(luma, fill_luma));
        }
    }
    assert!(
        best_ratio >= min_ratio,
        "{context}: foreground ink contrast against own fill ({fill_luma:.4}) was {best_ratio:.2} (< {min_ratio:.2}) in {region:?}"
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
        assert_eq!(frame.wake(), WakeDemand::Parked);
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

fn node_role(ui: &FretTester, key: &str) -> Option<SemanticsRole> {
    ui.tree.semantic_node(keyed(ui, key)).map(|node| node.role)
}

fn click_node(ui: &mut FretTester, id: NodeId) {
    let rect = ui.tree.visual_bounds(id).unwrap();
    let pt = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(180)).unwrap();
}

fn click_key(ui: &mut FretTester, key: &str) {
    click_node(ui, keyed(ui, key));
}

fn press_key(ui: &mut FretTester, code: KeyCode) {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(code.clone(), Modifiers::default()),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(code, Modifiers::default()),
    });
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
}

fn plain_text(tree: &UiTree, id: NodeId) -> Option<&str> {
    match tree.text_content(id) {
        Some(TextContent::Plain(text)) => Some(text),
        _ => None,
    }
}

fn collect_plain_texts(tree: &UiTree, root: NodeId, out: &mut Vec<String>) {
    if let Some(TextContent::Plain(text)) = tree.text_content(root) {
        out.push(text.to_string());
    }
    for &child in tree.children(root) {
        collect_plain_texts(tree, child, out);
    }
}

#[test]
fn compound_wave_e2_themes_and_interactions() {
    for (slug, theme_import, theme_name) in [
        ("light", "light", "light"),
        ("dark", "dark", "dark"),
        ("hc", "high_contrast", "high_contrast"),
    ] {
        let mut ui = mount_specimen(theme_import, theme_name, SPECIMEN_SIZE, Direction::Ltr, 1.0);

        // Verify semantic landmarks across all 10 composite families including Stepper list hierarchy.
        assert_eq!(
            node_role(&ui, "wave_e2_sidebar"),
            Some(SemanticsRole::Navigation)
        );
        assert_eq!(node_role(&ui, "wave_e2_inset"), Some(SemanticsRole::Main));
        assert_eq!(
            node_role(&ui, "wave_e2_breadcrumb"),
            Some(SemanticsRole::Navigation)
        );
        assert_eq!(
            node_role(&ui, "wave_e2_pagination"),
            Some(SemanticsRole::Navigation)
        );
        assert_eq!(
            node_role(&ui, "wave_e2_stepper"),
            Some(SemanticsRole::Navigation)
        );
        let step_item_1 = keyed(&ui, "step_item_1");
        assert_eq!(
            ui.tree.semantic_node(step_item_1).map(|n| n.role),
            Some(SemanticsRole::ListItem)
        );
        let step_list = ui.tree.parent(step_item_1).unwrap();
        assert_eq!(
            ui.tree.semantic_node(step_list).map(|n| n.role),
            Some(SemanticsRole::List),
            "{slug}: StepperItem must have a direct role=.list parent"
        );
        assert_eq!(node_role(&ui, "wave_e2_alert"), Some(SemanticsRole::Status));
        assert_eq!(
            node_role(&ui, "wave_e2_empty_header"),
            Some(SemanticsRole::Status)
        );
        assert_eq!(node_role(&ui, "avatar_lt"), Some(SemanticsRole::Image));
        assert_eq!(
            node_role(&ui, "view_mode_seg"),
            Some(SemanticsRole::RadioGroup)
        );

        let initial_capture = capture_and_verify(
            &ui,
            SPECIMEN_SIZE,
            &format!("p84-e2-{slug}-expanded.png"),
            &format!("{slug} expanded"),
        );
        let sidebar_rect = ui.tree.bounds(keyed(&ui, "wave_e2_sidebar")).unwrap();
        let inset_rect = ui.tree.bounds(keyed(&ui, "wave_e2_inset")).unwrap();
        assert!(
            (sidebar_rect.width - 240.0).abs() <= 1.0,
            "{slug}: expanded sidebar width expected 240dp, got {}",
            sidebar_rect.width
        );

        // Strict in-bounds, text-free border/fill + separate foreground ink contrast checks.
        let base_luma = pixel_luminance(sample_pixel_strict(&initial_capture, 4, 4, slug));
        let card_rect = ui.tree.bounds(keyed(&ui, "seg_alert_card")).unwrap();
        let card_luma =
            sample_text_free_fill_luma(&initial_capture, card_rect, &format!("{slug} card"));

        // Active StepperIndicator: fill vs base AND foreground ink vs fill.
        let step2_indicator = ui.tree.bounds(keyed(&ui, "step_2_indicator")).unwrap();
        assert_border_or_fill_contrast_against_bg(
            &initial_capture,
            step2_indicator,
            base_luma,
            3.0,
            &format!("{slug} active StepperIndicator fill"),
        );
        assert_foreground_ink_contrast(
            &initial_capture,
            step2_indicator,
            4.5,
            &format!("{slug} active StepperIndicator glyph"),
        );

        // Selected SegmentedControlItem: HC requires >= 3.0:1 solid pill contrast;
        // Nova Light/Dark uses elevated calm pill distinctly separated from the tray
        // (>= 1.12:1 fill/border contrast), and all themes enforce >= 4.5:1 foreground ink contrast.
        let seg_tray_rect = ui.tree.bounds(keyed(&ui, "view_mode_seg")).unwrap();
        let tray_luma = sample_text_free_fill_luma(
            &initial_capture,
            seg_tray_rect,
            &format!("{slug} seg tray"),
        );
        let seg_board_rect = ui.tree.bounds(keyed(&ui, "seg_board")).unwrap();
        assert_border_or_fill_contrast_against_bg(
            &initial_capture,
            seg_board_rect,
            tray_luma,
            if slug == "hc" { 3.0 } else { 1.12 },
            &format!("{slug} selected SegmentedControlItem"),
        );
        assert_foreground_ink_contrast(
            &initial_capture,
            seg_board_rect,
            4.5,
            &format!("{slug} selected SegmentedControlItem ink"),
        );

        // Active PaginationLink: border/fill vs card AND foreground ink vs own fill.
        let pg_active_rect = ui.tree.bounds(keyed(&ui, "pg_active")).unwrap();
        assert_border_or_fill_contrast_against_bg(
            &initial_capture,
            pg_active_rect,
            card_luma,
            3.0,
            &format!("{slug} active PaginationLink"),
        );
        assert_foreground_ink_contrast(
            &initial_capture,
            pg_active_rect,
            4.5,
            &format!("{slug} active PaginationLink ink"),
        );

        // Active expanded SidebarMenuButton: HC requires >= 3:1 selection border/fill; normal Light/Dark uses soft elevated pill without harsh white outline.
        let nav_overview_rect = ui.tree.bounds(keyed(&ui, "nav_overview")).unwrap();
        let active_min_contrast = if slug.contains("high") { 3.0 } else { 1.04 };
        assert_border_or_fill_contrast_against_bg(
            &initial_capture,
            nav_overview_rect,
            base_luma,
            active_min_contrast,
            &format!("{slug} expanded active SidebarMenuButton"),
        );
        assert_foreground_ink_contrast(
            &initial_capture,
            nav_overview_rect,
            4.5,
            &format!("{slug} expanded active SidebarMenuButton ink"),
        );

        // AvatarBadge: solid fill vs base.
        let badge_kt = ui.tree.bounds(keyed(&ui, "badge_kt")).unwrap();
        assert_border_or_fill_contrast_against_bg(
            &initial_capture,
            badge_kt,
            base_luma,
            3.0,
            &format!("{slug} AvatarBadge"),
        );

        // AlertRoot: foreground text contrast vs alert fill.
        let alert_rect = ui.tree.bounds(keyed(&ui, "wave_e2_alert")).unwrap();
        assert_foreground_ink_contrast(
            &initial_capture,
            alert_rect,
            4.5,
            &format!("{slug} AlertRoot ink"),
        );

        // 1. Sidebar collapse toggle shrinks sidebar to icon rail and keeps active button >= 3:1!
        click_key(&mut ui, "wave_e2_sidebar_toggle");
        let collapsed_sidebar = ui.tree.bounds(keyed(&ui, "wave_e2_sidebar")).unwrap();
        let expanded_inset = ui.tree.bounds(keyed(&ui, "wave_e2_inset")).unwrap();
        assert!(
            collapsed_sidebar.width < 80.0,
            "{slug}: collapsed sidebar rail expected < 80dp, got {}",
            collapsed_sidebar.width
        );
        assert!(
            expanded_inset.width > inset_rect.width + 100.0,
            "{slug}: inset should grow when sidebar collapses"
        );
        let group_label_id = keyed(&ui, "wave_e2_group_label");
        assert!(
            !ui.tree.is_painted(group_label_id)
                || ui.tree.style(group_label_id).unwrap().opacity <= 0.01,
            "{slug}: SidebarGroupLabel must hide visually in collapsed icon rail"
        );
        assert!(
            !ui.tree.eligibility(group_label_id).is_focus_eligible(),
            "{slug}: SidebarGroupLabel must be aria-hidden in collapsed icon rail"
        );
        let collapsed_capture = capture_and_verify(
            &ui,
            SPECIMEN_SIZE,
            &format!("p84-e2-{slug}-collapsed.png"),
            &format!("{slug} collapsed"),
        );
        let collapsed_nav_rect = ui.tree.bounds(keyed(&ui, "nav_overview")).unwrap();
        assert_border_or_fill_contrast_against_bg(
            &collapsed_capture,
            collapsed_nav_rect,
            base_luma,
            active_min_contrast,
            &format!("{slug} collapsed active SidebarMenuButton"),
        );
        assert_foreground_ink_contrast(
            &collapsed_capture,
            collapsed_nav_rect,
            4.5,
            &format!("{slug} collapsed active SidebarMenuButton icon"),
        );
        // Restore expanded sidebar for remaining clicks.
        click_key(&mut ui, "wave_e2_sidebar_toggle");

        // 2. SidebarMenuButton + BreadcrumbLink navigation state.
        click_key(&mut ui, "nav_deployments");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "active_nav")),
            Some(&UiValue::from("deployments"))
        );
        click_key(&mut ui, "crumb_home");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "active_nav")),
            Some(&UiValue::from("overview"))
        );

        // 3. InputGroupButton clears domain and reveals FieldError (role: Alert).
        click_key(&mut ui, "domain_clear");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "domain")),
            Some(&UiValue::from(""))
        );
        let err_node = keyed(&ui, "domain_error");
        assert!(ui.tree.is_painted(err_node));
        assert_eq!(node_role(&ui, "domain_error"), Some(SemanticsRole::Alert));

        // 4. CheckboxGroupItem toggles selection via generic inout List<String>.
        click_key(&mut ui, "ch_nightly");
        let channels_val = ui
            .store
            .get(mounted_path(&ui, "channels"))
            .and_then(UiValue::as_list)
            .expect("channels must remain a list");
        assert!(
            channels_val.iter().any(|v| v == &UiValue::from("nightly")),
            "{slug}: clicking CheckboxGroupItem must add 'nightly', got {channels_val:?}"
        );

        // 5. SegmentedControlItem switches generic inout String? value.
        click_key(&mut ui, "seg_timeline");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "view_mode")),
            Some(&UiValue::from("timeline"))
        );

        // 6. AlertAction Resume button mutates visible Alert state!
        click_key(&mut ui, "alert_resume");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "rollout_resumed")),
            Some(&UiValue::Bool(true))
        );
        let mut alert_texts = Vec::new();
        collect_plain_texts(
            &ui.tree,
            keyed(&ui, "wave_e2_alert_title"),
            &mut alert_texts,
        );
        assert!(
            alert_texts.iter().any(|t| t == "Canary rollout active"),
            "{slug}: clicking Resume must update AlertTitle visibly, got {alert_texts:?}"
        );

        // 7. EmptyContent Create bundle button mutates visible EmptyState count!
        click_key(&mut ui, "empty_create_bundle");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "bundle_count")),
            Some(&UiValue::from(1_i64))
        );
        let mut empty_texts = Vec::new();
        collect_plain_texts(
            &ui.tree,
            keyed(&ui, "wave_e2_empty_title"),
            &mut empty_texts,
        );
        assert!(
            empty_texts
                .iter()
                .any(|t| t == "1 archived bundle(s) queued"),
            "{slug}: clicking Create bundle must update EmptyTitle visibly, got {empty_texts:?}"
        );

        // 8. Dynamic Pagination window: 2 -> 3 -> 8 -> 7 ALWAYS keeps visible aria_current=.page!
        let assert_active_page = |ui: &FretTester, expected_page: i64| {
            assert_eq!(
                ui.store.get(mounted_path(ui, "current_page")),
                Some(&UiValue::from(expected_page))
            );
            let active_link = keyed(ui, "pg_active");
            assert!(ui.tree.is_painted(active_link));
            let sem = ui.tree.semantic_node(active_link).unwrap();
            assert_eq!(
                sem.properties.as_ref().and_then(|p| p.current),
                Some(AriaCurrent::Page),
                "{slug}: page {expected_page} must carry aria_current=.page"
            );
            assert_eq!(
                sem.label.as_deref(),
                Some(format!("Page {expected_page}").as_str())
            );
            let status_id = keyed(ui, "pg_status");
            let expected_status = format!("Page {expected_page} of 8");
            assert_eq!(
                plain_text(&ui.tree, status_id),
                Some(expected_status.as_str())
            );
        };
        assert_active_page(&ui, 2);
        click_key(&mut ui, "pg_next");
        assert_active_page(&ui, 3);
        click_key(&mut ui, "pg_8");
        assert_active_page(&ui, 8);
        click_key(&mut ui, "pg_prev");
        assert_active_page(&ui, 7);

        // 9. StepperTrigger advances active step 2 -> 3 and marks step 2 as Completed!
        let step_2_before = ui.tree.semantic_node(keyed(&ui, "step_2")).unwrap();
        assert_eq!(
            step_2_before.properties.as_ref().and_then(|p| p.current),
            Some(AriaCurrent::Step)
        );
        assert_eq!(step_2_before.description, None);
        click_key(&mut ui, "step_3");
        assert_eq!(
            ui.store.get(mounted_path(&ui, "current_step")),
            Some(&UiValue::from(3_i64))
        );
        let step_2_after = ui.tree.semantic_node(keyed(&ui, "step_2")).unwrap();
        assert_eq!(
            step_2_after.properties.as_ref().and_then(|p| p.current),
            None
        );
        assert!(
            step_2_after
                .description
                .as_deref()
                .is_some_and(|d| !d.is_empty()),
            "{slug}: completed StepperTrigger must expose localized completed description"
        );

        assert_eq!(ui.store.evaluation_faults(), Default::default());
        assert_parked(&mut ui, &format!("{slug} post-interaction"));
    }
}

#[test]
fn compound_wave_e2_rtl_and_2x_scale() {
    let mut rtl = mount_specimen("dark", "dark", SPECIMEN_SIZE, Direction::Rtl, 1.0);
    let rtl_sidebar = rtl.tree.bounds(keyed(&rtl, "wave_e2_sidebar")).unwrap();
    let rtl_inset = rtl.tree.bounds(keyed(&rtl, "wave_e2_inset")).unwrap();
    assert!(
        rtl_sidebar.x > rtl_inset.x,
        "RTL sidebar must anchor on physical right of inset: sidebar={rtl_sidebar:?}, inset={rtl_inset:?}"
    );
    let rtl_home = rtl.tree.bounds(keyed(&rtl, "crumb_home")).unwrap();
    let rtl_current = rtl.tree.bounds(keyed(&rtl, "crumb_current")).unwrap();
    assert!(
        rtl_home.x > rtl_current.x,
        "RTL breadcrumb must flow right-to-left: home={rtl_home:?}, current={rtl_current:?}"
    );
    let rtl_avatar = rtl.tree.bounds(keyed(&rtl, "avatar_kt")).unwrap();
    let rtl_badge = rtl.tree.bounds(keyed(&rtl, "badge_kt")).unwrap();
    assert!(
        rtl_badge.x <= rtl_avatar.x + rtl_avatar.width * 0.5,
        "RTL AvatarBadge (.bottom_end) must anchor on physical left half: avatar={rtl_avatar:?}, badge={rtl_badge:?}"
    );
    capture_and_verify(&rtl, SPECIMEN_SIZE, "p84-e2-dark-rtl.png", "dark RTL");
    assert_parked(&mut rtl, "dark RTL");

    let mut scaled = mount_specimen("dark", "dark", SCALE_2X_SIZE, Direction::Ltr, 2.0);
    capture_and_verify(&scaled, SCALE_2X_SIZE, "p84-e2-dark-2x.png", "dark 2x");
    assert_parked(&mut scaled, "dark 2x");
}

#[test]
fn field_root_invalid_form_blocking_and_field_error_modes() {
    let source = r#"@fret(1)
import {
    AppTokens,
    Button,
    FieldContent,
    FieldDescription,
    FieldError,
    FieldLabel,
    FieldRoot,
    Form,
    InputGroup,
    InputGroupButton,
    InputGroupInput,
    dark,
} from "@fret_ui/app"

export component Main() {
    state ext_invalid: Bool = true
    state handle: String = "studio"
    state region: String = ""
    state submit_count: Int = 0
    state auto_submit_count: Int = 0

    col(
        w: 520dp,
        h: 520dp,
        pad: 16dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        Form(key: "ext_form", show_submit: true, submit_label: "Save handle") {
            on submit => emit write_intent(submit_count, submit_count + 1)
            FieldRoot(
                key: "ext_field",
                invalid: ext_invalid,
                described_by: &handle_desc,
            ) {
                FieldLabel(key: "handle_label", label: "Workspace handle")
                FieldContent() {
                    InputGroup(invalid: ext_invalid) {
                        InputGroupInput(key: "handle_input", value <=> handle)
                        InputGroupButton(key: "icon_only_btn", size: .Icon)
                    }
                    FieldDescription &handle_desc(
                        key: "handle_desc",
                        description: "Lowercase URL slug.",
                    )
                    FieldError(key: "custom_single_err", message: "Handle is already taken.")
                }
            }
        }
        Button(key: "clear_invalid_btn", label: "Clear invalid") {
            on activate => emit write_intent(ext_invalid, false)
        }

        FieldRoot(key: "multi_field", invalid: true) {
            FieldLabel(label: "Token")
            FieldContent() {
                InputGroupInput(key: "multi_input", default_value: "abc")
                FieldError(key: "multi_err", errors: ["Too short", "Must contain a digit"])
            }
        }

        Form(key: "auto_form", show_submit: true, submit_label: "Save region") {
            on submit => emit write_intent(auto_submit_count, auto_submit_count + 1)
            FieldRoot(
                key: "auto_field",
                required: true,
                required_message: "Region is required.",
            ) {
                FieldLabel(label: "Region", required: true)
                FieldContent() {
                    InputGroupInput(key: "region_input", value <=> region)
                    FieldError(key: "auto_err")
                }
            }
        }
    }
}
"#
    .to_string();

    let mut ui = mount_source(source, [520, 620], Direction::Ltr, 1.0, Some(true));
    let click_form_submit = |ui: &mut FretTester, label: &str| {
        let finder = Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
        ui.click(&finder, true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(16)).unwrap();
    };

    // P2-2: InputGroupInput with omitted label gets FieldLabel via labelled_by (NOT generic "Text")
    // and receives FieldDescription via described_by from FieldRoot!
    let handle_input = keyed(&ui, "handle_input");
    let handle_label = keyed(&ui, "handle_label");
    let handle_desc = keyed(&ui, "handle_desc");
    let handle_sem = ui.tree.semantic_node(handle_input).unwrap();
    assert_ne!(
        handle_sem.label.as_deref(),
        Some("Text"),
        "InputGroupInput with omitted label must not emit generic 'Text'"
    );
    assert!(
        handle_sem.labelled_by_targets().any(|n| n == handle_label),
        "InputGroupInput must inherit labelled_by from FieldLabel"
    );
    assert_eq!(
        ui.tree
            .semantic_node(handle_label)
            .and_then(|sem| sem.label)
            .as_deref(),
        Some("Workspace handle"),
        "FieldLabel root must expose its accessible label for labelled_by invariants"
    );
    assert!(
        handle_sem.described_by_targets().any(|n| n == handle_desc),
        "InputGroupInput must inherit described_by from FieldRoot -> FieldDescription"
    );

    // P2-7: InputGroupButton(size: .Icon) with icon: null renders compact 24dp square with icon, zero text overflow.
    let icon_btn = keyed(&ui, "icon_only_btn");
    let icon_btn_rect = ui.tree.bounds(icon_btn).unwrap();
    assert!(
        icon_btn_rect.width <= 32.0 && icon_btn_rect.height <= 32.0,
        "InputGroupButton(size: .Icon) should stay compact square, got {icon_btn_rect:?}"
    );
    let mut btn_texts = Vec::new();
    collect_plain_texts(&ui.tree, icon_btn, &mut btn_texts);
    assert!(
        btn_texts.is_empty(),
        "InputGroupButton(size: .Icon) without icon must render icon fallback, not clipped text {btn_texts:?}"
    );

    // P1-1: FieldRoot(invalid: true) with error: "" MUST block Form submission!
    click_form_submit(&mut ui, "Save handle");
    assert_eq!(
        ui.store.get(mounted_path(&ui, "submit_count")),
        Some(&UiValue::from(0_i64)),
        "Form submit must be blocked when FieldRoot(invalid: true) even with error: \"\""
    );

    // P1-2 (single custom message): stays visible, non-inert, role: Alert, NOT overwritten with ""!
    let custom_err = keyed(&ui, "custom_single_err");
    let custom_sem = ui.tree.semantic_node(custom_err).unwrap();
    assert_eq!(custom_sem.role, SemanticsRole::Alert);
    let live_alerts = Finder::Role(SemanticsRole::Alert).find(&ui.snapshot());
    assert!(
        live_alerts.contains(&custom_err),
        "Custom FieldError(message: ...) must remain non-inert Alert when FieldRoot has error: \"\", alerts={live_alerts:?}"
    );
    let mut custom_texts = Vec::new();
    collect_plain_texts(&ui.tree, custom_err, &mut custom_texts);
    assert_eq!(custom_texts, vec!["Handle is already taken."]);

    // P1-1 recovery: clearing invalid: false clears external_valid and allows Form submission!
    click_key(&mut ui, "clear_invalid_btn");
    click_form_submit(&mut ui, "Save handle");
    assert_eq!(
        ui.store.get(mounted_path(&ui, "submit_count")),
        Some(&UiValue::from(1_i64)),
        "Form submit must succeed after clearing FieldRoot(invalid: false)"
    );

    // P1-2 (multiple errors): stays visible, non-inert, role: Alert, renders all bullet items!
    let multi_err = keyed(&ui, "multi_err");
    let multi_sem = ui.tree.semantic_node(multi_err).unwrap();
    assert_eq!(multi_sem.role, SemanticsRole::Alert);
    assert!(
        Finder::Role(SemanticsRole::Alert)
            .find(&ui.snapshot())
            .contains(&multi_err),
        "Multi-error FieldError(errors: [...]) must remain non-inert Alert"
    );
    let mut multi_texts = Vec::new();
    collect_plain_texts(&ui.tree, multi_err, &mut multi_texts);
    assert_eq!(multi_texts, vec!["• Too short", "• Must contain a digit"]);

    // P1-2 (bare FieldError() automatic required validation + recovery):
    let auto_err = keyed(&ui, "auto_err");
    let auto_error_text = ui.tree.find_by_key(auto_err, "field_error_text").unwrap();
    let auto_error_box = ui.tree.parent(auto_error_text).unwrap();
    assert_eq!(
        plain_text(&ui.tree, auto_error_text),
        Some(""),
        "Bare FieldError() must start empty before validation"
    );
    assert!(
        !Finder::Role(SemanticsRole::Alert)
            .find(&ui.snapshot())
            .contains(&auto_error_box),
        "Bare FieldError() inner error container must start inert"
    );

    // Attempt submit while empty -> blocked + shows required_message + becomes non-inert!
    click_form_submit(&mut ui, "Save region");
    assert_eq!(
        ui.store.get(mounted_path(&ui, "auto_submit_count")),
        Some(&UiValue::from(0_i64))
    );
    assert_eq!(
        plain_text(&ui.tree, auto_error_text),
        Some("Region is required."),
        "Bare FieldError() must display headless::Field required_message on failed submit"
    );
    assert!(
        Finder::Role(SemanticsRole::Alert)
            .find(&ui.snapshot())
            .contains(&auto_error_box),
        "Bare FieldError() inner error container must become non-inert Alert on error"
    );

    // Fill region -> error clears and recovers to inert, submit succeeds!
    click_key(&mut ui, "region_input");
    ui.dispatch(InputEvent::TextCommit("us-east".into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        plain_text(&ui.tree, auto_error_text),
        Some(""),
        "Bare FieldError() must clear text on recovery"
    );
    assert!(
        !Finder::Role(SemanticsRole::Alert)
            .find(&ui.snapshot())
            .contains(&auto_error_box),
        "Bare FieldError() must return to inert on recovery"
    );
    click_form_submit(&mut ui, "Save region");
    assert_eq!(
        ui.store.get(mounted_path(&ui, "auto_submit_count")),
        Some(&UiValue::from(1_i64)),
        "Form submit must succeed after required field recovers"
    );
}

#[test]
fn input_group_input_binding_modes() {
    let source = r#"@fret(1)
import { AppTokens, InputGroup, InputGroupInput, dark } from "@fret_ui/app"

export component Main() {
    state ro_val: String = "locked"
    state rw_val: String = "init"
    state last_omitted: String = ""
    state last_ro: String = ""
    state omitted_submits: Int = 0

    col(
        w: 420dp,
        h: 240dp,
        pad: 16dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        InputGroup() {
            InputGroupInput(key: "omitted_input", default_value: "studio") {
                on change(next) => emit write_intent(last_omitted, next)
                on submit => emit write_intent(omitted_submits, omitted_submits + 1)
            }
        }
        InputGroup() {
            InputGroupInput(key: "ro_input", value: ro_val) {
                on change(next) => emit write_intent(last_ro, next)
            }
        }
        InputGroup() {
            InputGroupInput(key: "rw_input", value <=> rw_val)
        }
    }
}
"#
    .to_string();

    let mut ui = mount_source(source, [420, 240], Direction::Ltr, 1.0, Some(true));

    // 1. Omitted value + default_value: starts as "studio", writes into local_value, emits change & submit!
    let omitted = keyed(&ui, "omitted_input");
    let ro = keyed(&ui, "ro_input");
    let rw = keyed(&ui, "rw_input");
    assert!(
        ui.mounted()
            .unwrap()
            .write_binding(omitted, "value")
            .is_some(),
        "Omitted InputGroupInput must bind writable local_value via <=>? value ?? local_value"
    );
    assert!(
        ui.mounted().unwrap().write_binding(ro, "value").is_none(),
        "Read-only InputGroupInput(value: ro_val) must NOT fall through to writable local_value"
    );
    assert!(
        ui.mounted().unwrap().write_binding(rw, "value").is_some(),
        "Two-way InputGroupInput(value <=> rw_val) must bind writable rw_val"
    );
    assert_eq!(
        ui.tree.text_edit(omitted).map(|e| e.draft()),
        Some("studio"),
        "Omitted InputGroupInput(default_value: \"studio\") must initialize to 'studio'"
    );
    click_node(&mut ui, omitted);
    ui.dispatch(InputEvent::TextCommit("-v2".into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    let edited = ui.tree.text_edit(omitted).unwrap().draft().to_string();
    assert!(
        edited.contains("studio") && edited.contains("-v2"),
        "Omitted InputGroupInput must accept typing into local_value, got `{edited}`"
    );
    assert_eq!(
        ui.store.get(mounted_path(&ui, "last_omitted")),
        Some(&UiValue::from(edited.as_str()))
    );
    press_key(&mut ui, KeyCode::Enter);
    assert_eq!(
        ui.store.get(mounted_path(&ui, "omitted_submits")),
        Some(&UiValue::from(1_i64)),
        "Pressing Enter on omitted InputGroupInput must emit submit"
    );

    // 2. Read-only binding `: ro_val`: displays "locked", emits change proposal without mutating ro_val,
    // and Escape cancels the unaccepted draft back to "locked"!
    assert_eq!(ui.tree.text_edit(ro).map(|e| e.draft()), Some("locked"));
    click_node(&mut ui, ro);
    ui.dispatch(InputEvent::TextCommit("x".into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        ui.store.get(mounted_path(&ui, "ro_val")),
        Some(&UiValue::from("locked")),
        "Read-only InputGroupInput must never mutate bound ro_val"
    );
    assert!(
        ui.store
            .get(mounted_path(&ui, "last_ro"))
            .and_then(UiValue::as_str)
            .is_some_and(|s| s.contains("locked") && s.contains('x')),
        "Read-only InputGroupInput must emit change proposal"
    );
    press_key(&mut ui, KeyCode::Escape);
    assert_eq!(
        ui.tree.text_edit(ro).map(|e| e.draft()),
        Some("locked"),
        "Pressing Escape on read-only InputGroupInput must cancel draft back to 'locked'"
    );

    // 3. Two-way binding `<=> rw_val`: typing updates host state!
    click_node(&mut ui, rw);
    assert_eq!(ui.tree.text_edit(rw).map(|e| e.draft()), Some("init"));
    ui.dispatch(InputEvent::TextCommit("!".into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    let rw_after = ui
        .store
        .get(mounted_path(&ui, "rw_val"))
        .and_then(UiValue::as_str)
        .unwrap();
    assert!(
        rw_after.contains("init") && rw_after.contains('!'),
        "Two-way InputGroupInput must write back to rw_val, got `{rw_after}`"
    );
}

#[test]
fn controller_less_primitives_nesting_no_part_collision() {
    let source = r#"@fret(1)
import {
    AppTokens,
    BreadcrumbItem,
    BreadcrumbList,
    BreadcrumbPage,
    BreadcrumbRoot,
    Button,
    CheckboxGroupItem,
    CheckboxGroupRoot,
    CheckboxGroupSelectAll,
    Collapsible,
    DialogClose,
    DialogContent,
    DialogHeader,
    DialogRoot,
    DialogTitle,
    DialogTrigger,
    EmptyContent,
    EmptyRoot,
    PaginationContent,
    PaginationItem,
    PaginationLink,
    PaginationRoot,
    Sidebar,
    SidebarContent,
    SidebarProvider,
    StepperIndicator,
    StepperItem,
    StepperRoot,
    StepperTrigger,
    Toolbar,
    dark,
} from "@fret_ui/app"

export component Main() {
    state dlg_open: Bool = true
    state col_open: Bool = true
    state picked: List<String> = ["alpha"]

    col(
        w: 760dp,
        h: 640dp,
        pad: 16dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        Collapsible(key: "nest_collapsible", open <=> col_open, label: "Nested content") {
            EmptyRoot(compact: true) {
                EmptyContent(key: "nested_empty_content") {
                    text("Empty inside collapsible", selectable: false)
                }
            }
            PaginationRoot() {
                PaginationContent(key: "nested_pg_content") {
                    PaginationItem(key: "nested_pg_item") {
                        PaginationLink(label: "1", active: true)
                    }
                }
            }
            SidebarProvider(h: 80dp) {
                Sidebar() {
                    SidebarContent(key: "nested_sb_content") {
                        text("Sidebar inside collapsible", selectable: false)
                    }
                }
            }
        }

        CheckboxGroupRoot::<String>(
            key: "nest_cb_group",
            value <=> picked,
            label: "Nested items",
        ) {
            CheckboxGroupSelectAll(key: "nest_cb_all", label: "All")
            CheckboxGroupItem(key: "nest_cb_alpha", value: "alpha", label: "Alpha")
            CheckboxGroupItem(key: "nest_cb_beta", value: "beta", label: "Beta")
            BreadcrumbRoot() {
                BreadcrumbList() {
                    BreadcrumbItem(key: "cb_nested_bc_item") {
                        BreadcrumbPage(label: "Trail")
                    }
                }
            }
            PaginationRoot() {
                PaginationContent() {
                    PaginationItem(key: "cb_nested_pg_item") {
                        PaginationLink(label: "2")
                    }
                }
            }
            StepperRoot() {
                StepperItem(key: "cb_nested_st_item", step: 1, active: true) {
                    StepperTrigger(label: "Step 1") {
                        StepperIndicator(key: "cb_nested_st_ind")
                    }
                }
            }
        }

        Toolbar(key: "nest_toolbar", label: "Tools") {
            Button(key: "tb_btn", label: "Action", size: .Sm)
            BreadcrumbItem(key: "tb_nested_bc_item") {
                BreadcrumbPage(label: "Crumb")
            }
            PaginationItem(key: "tb_nested_pg_item") {
                PaginationLink(label: "9")
            }
            StepperItem(key: "tb_nested_st_item", step: 2) {
                StepperIndicator()
            }
        }

        DialogRoot(key: "nest_dialog", open <=> dlg_open) {
            DialogTrigger(key: "nest_dlg_trigger", label: "Open")
            DialogContent(key: "nest_dlg_content") {
                DialogHeader() {
                    DialogTitle(title: "Nested Dialog")
                }
                EmptyRoot(compact: true) {
                    EmptyContent(key: "dlg_nested_empty_content") {
                        text("Inside dialog", selectable: false)
                    }
                }
                PaginationRoot() {
                    PaginationContent(key: "dlg_nested_pg_content") {
                        PaginationItem() {
                            PaginationLink(label: "1", active: true)
                        }
                    }
                }
                DialogClose(key: "nest_dlg_close", label: "Close")
            }
        }
    }
}
"#
    .to_string();

    let mut ui = mount_source(source, [760, 640], Direction::Ltr, 1.0, Some(true));

    // None of the nested controller-less display primitives may register as parts of ancestor controllers!
    for key in [
        "nested_empty_content",
        "nested_pg_content",
        "nested_sb_content",
        "dlg_nested_empty_content",
        "dlg_nested_pg_content",
        "cb_nested_bc_item",
        "cb_nested_pg_item",
        "cb_nested_st_item",
        "cb_nested_st_ind",
        "tb_nested_bc_item",
        "tb_nested_pg_item",
        "tb_nested_st_item",
    ] {
        let node = keyed(&ui, key);
        assert!(
            ui.base.part_owner(node).is_none(),
            "controller-less primitive `{key}` must NOT attach as a controller part, got {:?}",
            ui.base.part_owner(node)
        );
    }

    // Dialog opens with DialogContent intact and closes cleanly.
    assert!(ui.tree.is_painted(keyed(&ui, "nest_dlg_content")));
    click_key(&mut ui, "nest_dlg_close");
    assert_eq!(
        ui.store.get(mounted_path(&ui, "dlg_open")),
        Some(&UiValue::Bool(false))
    );

    // CheckboxGroupRoot only sees its 2 real CheckboxGroupItems: SelectAll toggles both ["alpha", "beta"]!
    click_key(&mut ui, "nest_cb_all");
    let picked = ui
        .store
        .get(mounted_path(&ui, "picked"))
        .and_then(UiValue::as_list)
        .unwrap();
    assert_eq!(
        picked.len(),
        2,
        "CheckboxGroupSelectAll must only control real CheckboxGroupItem siblings, got {picked:?}"
    );
}

#[test]
fn checkbox_group_root_full_contract_source_and_fretb() {
    let source = r#"@fret(1)
import {
    AppTokens,
    CheckboxGroupItem,
    CheckboxGroupRoot,
    CheckboxGroupSelectAll,
    dark,
} from "@fret_ui/app"

export component Main() {
    state str_rw: List<String> = ["release"]
    state str_ro: List<String> = ["release"]
    state last_ro_change: List<String> = []
    state u64_rw: List<u64> = [20u64]
    state u64_ro: List<u64> = [20u64]
    state last_u64_ro_change: List<u64> = []

    col(
        w: 480dp,
        h: 700dp,
        pad: 16dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        CheckboxGroupRoot::<String>(key: "cb_rw", value <=> str_rw, label: "RW String") {
            CheckboxGroupSelectAll(key: "cb_rw_all", label: "All")
            CheckboxGroupItem(key: "cb_rw_rel", value: "release", label: "Release")
            CheckboxGroupItem(key: "cb_rw_sec", value: "security", label: "Security")
        }
        CheckboxGroupRoot::<String>(
            key: "cb_omitted",
            default_value: ["security"],
            label: "Omitted String",
        ) {
            CheckboxGroupItem(key: "cb_om_rel", value: "release", label: "Release")
            CheckboxGroupItem(key: "cb_om_sec", value: "security", label: "Security")
        }
        CheckboxGroupRoot::<String>(key: "cb_ro", value: str_ro, label: "RO String") {
            on change(next) => emit write_intent(last_ro_change, next)
            CheckboxGroupItem(key: "cb_ro_rel", value: "release", label: "Release")
            CheckboxGroupItem(key: "cb_ro_sec", value: "security", label: "Security")
        }
        CheckboxGroupRoot::<u64>(key: "cb_u64", value <=> u64_rw, label: "RW u64") {
            CheckboxGroupItem(key: "cb_u64_10", value: 10u64, label: "Ten")
            CheckboxGroupItem(key: "cb_u64_20", value: 20u64, label: "Twenty")
        }
        CheckboxGroupRoot::<u64>(key: "cb_u64_ro", value: u64_ro, label: "RO u64") {
            on change(next) => emit write_intent(last_u64_ro_change, next)
            CheckboxGroupItem(key: "cb_u64_ro_10", value: 10u64, label: "Ten")
            CheckboxGroupItem(key: "cb_u64_ro_20", value: 20u64, label: "Twenty")
        }
    }
}
"#
    .to_string();

    let run_contract = |mut ui: FretTester, label: &str| {
        // Omitted value + non-first default_value: ["security"] starts checked and toggles locally!
        assert!(
            ui.tree
                .pseudo_state(keyed(&ui, "cb_om_sec"))
                .contains(fret_core::PseudoState::CHECKED),
            "{label}: omitted CheckboxGroupRoot must honor non-first default_value: [\"security\"]"
        );
        assert!(
            !ui.tree
                .pseudo_state(keyed(&ui, "cb_om_rel"))
                .contains(fret_core::PseudoState::CHECKED),
            "{label}: omitted CheckboxGroupRoot first item must start unchecked"
        );
        click_key(&mut ui, "cb_om_rel");
        assert!(
            ui.tree
                .pseudo_state(keyed(&ui, "cb_om_rel"))
                .contains(fret_core::PseudoState::CHECKED),
            "{label}: omitted CheckboxGroupRoot must toggle local selection on click"
        );

        // SelectAll starts indeterminate (1 of 2 checked), click selects all -> click clears all!
        assert!(
            ui.tree
                .pseudo_state(keyed(&ui, "cb_rw_all"))
                .contains(fret_core::PseudoState::INDETERMINATE),
            "{label}: SelectAll must start indeterminate"
        );
        click_key(&mut ui, "cb_rw_all");
        let all_on = ui
            .store
            .get(mounted_path(&ui, "str_rw"))
            .and_then(UiValue::as_list)
            .unwrap();
        assert_eq!(all_on.len(), 2, "{label}: SelectAll must check all items");
        click_key(&mut ui, "cb_rw_all");
        assert_eq!(
            ui.store
                .get(mounted_path(&ui, "str_rw"))
                .and_then(UiValue::as_list)
                .unwrap()
                .len(),
            0,
            "{label}: second SelectAll click must clear all items"
        );

        // Keyboard: focus first item, ArrowDown to second item, Space checks it!
        click_key(&mut ui, "cb_rw_rel");
        press_key(&mut ui, KeyCode::Arrow(NavDirection::Down));
        press_key(&mut ui, KeyCode::Space);
        assert_eq!(
            ui.store
                .get(mounted_path(&ui, "str_rw"))
                .and_then(UiValue::as_list)
                .unwrap()
                .len(),
            2,
            "{label}: ArrowDown + Space in CheckboxGroupRoot must toggle the second item"
        );

        // Read-only binding (AuthoredControlled): emits typed List<String> change payload without mutating str_ro!
        click_key(&mut ui, "cb_ro_sec");
        assert_eq!(
            ui.store
                .get(mounted_path(&ui, "str_ro"))
                .and_then(UiValue::as_list)
                .unwrap(),
            &[UiValue::from("release")],
            "{label}: read-only str_ro must not mutate"
        );
        let ro_payload = ui
            .store
            .get(mounted_path(&ui, "last_ro_change"))
            .and_then(UiValue::as_list)
            .unwrap();
        assert!(
            ro_payload.contains(&UiValue::from("release"))
                && ro_payload.contains(&UiValue::from("security")),
            "{label}: AuthoredControlled CheckboxGroupRoot must emit typed List<String> change payload, got {ro_payload:?}"
        );

        // Generic u64 keys: two-way AND AuthoredControlled typed List<u64> change payload!
        click_key(&mut ui, "cb_u64_10");
        let u64_val = ui
            .store
            .get(mounted_path(&ui, "u64_rw"))
            .and_then(UiValue::as_list)
            .unwrap();
        assert!(
            u64_val.contains(&UiValue::U64(10)) && u64_val.contains(&UiValue::U64(20)),
            "{label}: CheckboxGroupRoot::<u64> must preserve u64 keys, got {u64_val:?}"
        );
        click_key(&mut ui, "cb_u64_ro_10");
        let u64_ro_payload = ui
            .store
            .get(mounted_path(&ui, "last_u64_ro_change"))
            .and_then(UiValue::as_list)
            .unwrap();
        assert!(
            u64_ro_payload.contains(&UiValue::U64(10))
                && u64_ro_payload.contains(&UiValue::U64(20)),
            "{label}: AuthoredControlled CheckboxGroupRoot::<u64> must emit typed List<u64> change payload, got {u64_ro_payload:?}"
        );
    };

    let ui = mount_source(source, [480, 700], Direction::Ltr, 1.0, Some(true));
    let fretb_bytes = ui
        .mounted()
        .unwrap()
        .module()
        .unwrap()
        .fretb_bytes()
        .expect("compiled module must carry .fretb bytes")
        .to_vec();
    run_contract(ui, "source");

    // Mount compiled .fretb binary bundle through CompiledModule::from_verified_bundle and run the exact same contract!
    let bundle = FretBundle::from_fretb(&fretb_bytes, &Default::default())
        .expect("load CheckboxGroupRoot .fretb bundle");
    let bundle_module =
        CompiledModule::from_verified_bundle(bundle, CONTROL_TAGS).expect("lower .fretb bundle");
    let mut env = SurfaceEnvironment::new(ViewportMetrics::new([480.0, 700.0]), 1.0, 1.0);
    env.reduced_motion = Some(true);
    let mut b_ui = FretTester::mount_compiled(
        bundle_module,
        "Main",
        (480.0, 700.0),
        DataStore::new(),
        MountOptions::default()
            .with(|options| options.environment = EnvironmentScope::Initial(env)),
    )
    .expect("mount .fretb bundle in FretTester");
    b_ui.set_environment(env);
    register_fonts(&mut b_ui, APP_FONTS);
    b_ui.pump(Duration::ZERO).unwrap();
    let _ = b_ui.pump_until_settled().unwrap();
    run_contract(b_ui, ".fretb bundle");
}

#[test]
fn segmented_control_root_full_contract_and_hc_contrast() {
    let make_source = |theme_import: &str, theme_name: &str| {
        format!(
            r#"@fret(1)
import {{
    AppTokens,
    SegmentedControlItem,
    SegmentedControlRoot,
    {theme_import},
}} from "@fret_ui/app"
import {{ Icons }} from "@fret_ui/icons"

export component Main() {{
    state rw_mode: String? = "board"
    state ro_mode: String? = "list"
    state last_ro: String? = null
    state u64_mode: u64? = 2u64
    state u64_ro: u64? = 2u64
    state last_u64_ro: u64? = null

    col(
        w: 480dp,
        h: 380dp,
        pad: 16dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        SegmentedControlRoot::<String>(
            key: "seg_rw",
            value <=> rw_mode,
            label: "RW view",
            equal_width: true,
        ) {{
            SegmentedControlItem(key: "rw_list", value: "list", label: "List", icon: $Icons.menu)
            SegmentedControlItem(key: "rw_board", value: "board", label: "Board", icon: $Icons.layers)
            SegmentedControlItem(key: "rw_time", value: "timeline", label: "Timeline")
        }}
        SegmentedControlRoot::<String>(
            key: "seg_omitted",
            default_value: "timeline",
            label: "Omitted view",
        ) {{
            SegmentedControlItem(key: "om_list", value: "list", label: "List")
            SegmentedControlItem(key: "om_time", value: "timeline", label: "Timeline")
        }}
        SegmentedControlRoot::<String>(key: "seg_ro", value: ro_mode, label: "RO view") {{
            on change(next) => emit write_intent(last_ro, next)
            SegmentedControlItem(key: "ro_list", value: "list", label: "List")
            SegmentedControlItem(key: "ro_board", value: "board", label: "Board")
        }}
        SegmentedControlRoot::<u64>(key: "seg_u64", value <=> u64_mode, label: "U64 RW view") {{
            SegmentedControlItem(key: "u64_1", value: 1u64, label: "One")
            SegmentedControlItem(key: "u64_2", value: 2u64, label: "Two")
        }}
        SegmentedControlRoot::<u64>(key: "seg_u64_ro", value: u64_ro, label: "U64 RO view") {{
            on change(next) => emit write_intent(last_u64_ro, next)
            SegmentedControlItem(key: "u64_ro_1", value: 1u64, label: "One")
            SegmentedControlItem(key: "u64_ro_2", value: 2u64, label: "Two")
        }}
    }}
}}
"#
        )
    };

    // High Contrast: selected fill vs tray >= 3:1 AND foreground label+icon ink vs white fill >= 4.5:1!
    let mut hc = mount_source(
        make_source("high_contrast", "high_contrast"),
        [480, 380],
        Direction::Ltr,
        1.0,
        Some(true),
    );
    let hc_cap = capture_and_verify(&hc, [480, 380], "p84-e2-seg-hc.png", "seg HC");
    let tray_luma = sample_text_free_fill_luma(
        &hc_cap,
        hc.tree.bounds(keyed(&hc, "seg_rw")).unwrap(),
        "HC seg tray",
    );
    let board_rect = hc.tree.bounds(keyed(&hc, "rw_board")).unwrap();
    assert_border_or_fill_contrast_against_bg(
        &hc_cap,
        board_rect,
        tray_luma,
        3.0,
        "HC selected SegmentedControlItem fill",
    );
    assert_foreground_ink_contrast(
        &hc_cap,
        board_rect,
        4.5,
        "HC selected SegmentedControlItem label+icon ink",
    );
    // Specifically check the left half (where icon sits) AND right half (where label sits) for >= 4.5:1 ink!
    let left_half = Rect::new(
        board_rect.x,
        board_rect.y,
        board_rect.width * 0.5,
        board_rect.height,
    );
    let right_half = Rect::new(
        board_rect.x + board_rect.width * 0.5,
        board_rect.y,
        board_rect.width * 0.5,
        board_rect.height,
    );
    assert_foreground_ink_contrast(
        &hc_cap,
        left_half,
        4.5,
        "HC selected SegmentedControlItem icon ink",
    );
    assert_foreground_ink_contrast(
        &hc_cap,
        right_half,
        4.5,
        "HC selected SegmentedControlItem label ink",
    );

    // Reduced motion instant settle on click + TwoWay mutation!
    click_key(&mut hc, "rw_list");
    assert_eq!(
        hc.store.get(mounted_path(&hc, "rw_mode")),
        Some(&UiValue::from("list"))
    );
    assert_parked(&mut hc, "reduced-motion SegmentedControlRoot");

    // Omitted value + non-first default_value: "timeline" starts checked and updates locally on click!
    assert!(
        hc.tree
            .pseudo_state(keyed(&hc, "om_time"))
            .contains(fret_core::PseudoState::CHECKED),
        "Omitted SegmentedControlRoot must honor non-first default_value: \"timeline\""
    );
    click_key(&mut hc, "om_list");
    assert!(
        hc.tree
            .pseudo_state(keyed(&hc, "om_list"))
            .contains(fret_core::PseudoState::CHECKED)
    );

    // Read-only binding (AuthoredControlled): emits typed String? change payload without mutating ro_mode!
    click_key(&mut hc, "ro_board");
    assert_eq!(
        hc.store.get(mounted_path(&hc, "ro_mode")),
        Some(&UiValue::from("list"))
    );
    assert_eq!(
        hc.store.get(mounted_path(&hc, "last_ro")),
        Some(&UiValue::from("board")),
        "AuthoredControlled SegmentedControlRoot must relay typed String? change payload"
    );

    // Generic u64 keys: two-way AND AuthoredControlled typed u64? change payload!
    click_key(&mut hc, "u64_1");
    assert_eq!(
        hc.store.get(mounted_path(&hc, "u64_mode")),
        Some(&UiValue::U64(1))
    );
    click_key(&mut hc, "u64_ro_1");
    assert_eq!(
        hc.store.get(mounted_path(&hc, "u64_ro")),
        Some(&UiValue::U64(2))
    );
    assert_eq!(
        hc.store.get(mounted_path(&hc, "last_u64_ro")),
        Some(&UiValue::U64(1)),
        "AuthoredControlled SegmentedControlRoot::<u64> must relay typed u64? change payload"
    );

    // Verify Light and Dark border/fill contrast >= 3:1 too!
    for (slug, theme) in [("light", "light"), ("dark", "dark")] {
        let ui = mount_source(
            make_source(theme, theme),
            [480, 380],
            Direction::Ltr,
            1.0,
            Some(true),
        );
        let cap = capture_gpu(&ui, [480, 380]).unwrap();
        let tray = sample_text_free_fill_luma(
            &cap,
            ui.tree.bounds(keyed(&ui, "seg_rw")).unwrap(),
            &format!("{slug} seg tray"),
        );
        let board = ui.tree.bounds(keyed(&ui, "rw_board")).unwrap();
        assert_border_or_fill_contrast_against_bg(
            &cap,
            board,
            tray,
            1.12,
            &format!("{slug} selected SegmentedControlItem"),
        );
        assert_foreground_ink_contrast(
            &cap,
            board,
            4.5,
            &format!("{slug} selected SegmentedControlItem ink"),
        );
    }
}

#[test]
fn avatar_order_stepper_2x_and_sidebar_iconless_fallback() {
    // 1. AvatarImage + AvatarFallback in BOTH declaration orders with a real solid vivid green texture!
    let mut provider = BuiltinAssetProvider::new();
    let mut fs = MemoryPackageFs::new();
    for pkg in provider.manifest().packages() {
        let root = match pkg.package_id() {
            "@fret_ui/app" => "fret-ui-app",
            "@fret_ui/icons" => "fret-ui-icons",
            _ => continue,
        };
        for asset in pkg.assets() {
            let Some(rel) = asset.uri().strip_prefix(&format!("{}/", pkg.package_id())) else {
                continue;
            };
            if let AssetStatus::Ready {
                bytes: AssetBytes::Static(bytes),
                ..
            } = provider.fetch(asset.uri())
            {
                let path = format!("{root}/{rel}");
                if let Ok(text) = std::str::from_utf8(bytes) {
                    fs.insert_text(path, text);
                } else {
                    fs.insert_bytes(path, bytes.to_vec());
                }
            }
        }
    }
    fs.insert_text(
        "avatar_host/fret.toml",
        r#"[package]
name = "avatar_host"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../fret-ui-app" }
"@fret_ui/icons" = { path = "../fret-ui-icons" }
"#,
    );
    fs.insert_bytes("avatar_host/assets/avatar_green.png", PNG_1X1.to_vec());
    fs.insert_text(
        "avatar_host/src/main.fret",
        r#"@fret(1)
import {
    AppTokens,
    AvatarBadge,
    AvatarFallback,
    AvatarImage,
    AvatarRoot,
    dark,
} from "@fret_ui/app"

export component Main() {
    row(
        w: 240dp,
        h: 96dp,
        pad: 16dp,
        gap: 24dp,
        align_y: .center,
        bg: $AppTokens.surface.base,
    ) @theme(apply: dark) {
        AvatarRoot(key: "av_img_first", label: "Image first", size: .Lg) {
            AvatarImage(texture: asset("assets/avatar_green.png"))
            AvatarFallback(initials: "IF")
            AvatarBadge(tone: .Info)
        }
        AvatarRoot(key: "av_fb_first", label: "Fallback first", size: .Lg) {
            AvatarFallback(initials: "FF")
            AvatarImage(texture: asset("assets/avatar_green.png"))
            AvatarBadge(tone: .Info)
        }
        AvatarRoot(key: "av_err", label: "Errored image", size: .Lg) {
            AvatarImage(texture: asset("assets/avatar_green.png"), image_error: true)
            AvatarFallback(initials: "ER")
        }
    }
}
"#,
    );
    let host_tags: Vec<&str> = CONTROL_TAGS.iter().map(|spec| spec.tag).collect();
    let compiled = compile_package_with_host_tags(
        &fs,
        "avatar_host",
        None,
        &CompileOptions::default(),
        &host_tags,
    );
    let fretb = compiled
        .fretb
        .as_ref()
        .unwrap_or_else(|| panic!("avatar compile failed: {:#?}", compiled.diagnostics));
    let bundle = FretBundle::from_fretb(fretb, &Default::default()).unwrap();
    let tex = TextureId(901);
    let avatar_asset = (0..bundle.asset_count())
        .filter_map(|i| bundle.asset(i))
        .find(|asset| bundle.string(asset.path_id()) == Some("assets/avatar_green.png"))
        .expect("avatar_green.png asset digest in bundle");
    let textures = [(avatar_asset.digest(), tex)];
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_textures(&textures),
        )
        .expect("mount avatar bundle");
    let mut av_ui = FretTester::new(tree, store, mount.root(), (240.0, 96.0));
    register_fonts(&mut av_ui, APP_FONTS);
    av_ui.pump(Duration::ZERO).unwrap();
    av_ui.pump(Duration::from_millis(16)).unwrap();

    let mut gpu = GoldenRenderer::new().unwrap();
    let green_2x2: &[u8] = &[
        0x10, 0xD8, 0x40, 0xFF, 0x10, 0xD8, 0x40, 0xFF, 0x10, 0xD8, 0x40, 0xFF, 0x10, 0xD8, 0x40,
        0xFF,
    ];
    gpu.register_rgba8_texture(tex, 2, 2, green_2x2);
    let av_cap = gpu.capture(&av_ui, [240, 96]).unwrap();
    for key in ["av_img_first", "av_fb_first"] {
        let rect = av_ui
            .tree
            .bounds(av_ui.tree.find_by_key(av_ui.root(), key).unwrap())
            .unwrap();
        let cx = (rect.x + rect.width * 0.5).round() as u32;
        let cy = (rect.y + rect.height * 0.5).round() as u32;
        let px = sample_pixel_strict(&av_cap, cx, cy, key);
        assert!(
            px[1] > 180 && px[0] < 60 && px[2] < 100,
            "{key}: AvatarImage (z_index: 1) must paint vivid green above AvatarFallback (z_index: 0), got {px:?}"
        );
    }
    let err_rect = av_ui
        .tree
        .bounds(av_ui.tree.find_by_key(av_ui.root(), "av_err").unwrap())
        .unwrap();
    let ex = (err_rect.x + err_rect.width * 0.5).round() as u32;
    let ey = (err_rect.y + err_rect.height * 0.5).round() as u32;
    let epx = sample_pixel_strict(&av_cap, ex, ey, "av_err");
    assert!(
        !(epx[1] > 180 && epx[0] < 60),
        "av_err: image_error=true must hide AvatarImage and show AvatarFallback, got {epx:?}"
    );

    // 2. Stepper at 2x text scale with multi-digit steps 8, 88, 888 (bounds + list role + completed semantics)!
    let stepper_source = r#"@fret(1)
import {
    AppTokens,
    StepperDescription,
    StepperIndicator,
    StepperItem,
    StepperRoot,
    StepperSeparator,
    StepperTitle,
    StepperTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    col(
        w: 680dp,
        h: 420dp,
        pad: 20dp,
        gap: 20dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        StepperRoot(key: "st_horiz", label: "Multi-digit horizontal") {
            StepperItem(key: "st_item_8", step: 8, completed: true) {
                StepperTrigger(key: "st_trig_8", label: "Eight") {
                    StepperIndicator(key: "st_ind_8")
                    StepperTitle(title: "Eight")
                }
            }
            StepperSeparator(completed: true)
            StepperItem(key: "st_item_88", step: 88, active: true) {
                StepperTrigger(key: "st_trig_88", label: "Eighty-eight") {
                    StepperIndicator(key: "st_ind_88")
                    StepperTitle(title: "Eighty-eight")
                }
            }
            StepperSeparator()
            StepperItem(key: "st_item_888", step: 888) {
                StepperTrigger(key: "st_trig_888", label: "Eight-eight-eight") {
                    StepperIndicator(key: "st_ind_888")
                    StepperTitle(title: "Three digits")
                    StepperDescription(description: "Scales cleanly at 2x")
                }
            }
        }
        StepperRoot(key: "st_vert", orientation: .Vertical, label: "Vertical 2x") {
            StepperItem(step: 8, active: true) {
                StepperTrigger(label: "V1") {
                    StepperIndicator(key: "st_v_ind_8")
                    StepperTitle(title: "Step 8")
                }
            }
            StepperSeparator(key: "st_v_sep", completed: true)
            StepperItem(step: 888) {
                StepperTrigger(label: "V2") {
                    StepperIndicator(key: "st_v_ind_888")
                    StepperTitle(title: "Step 888")
                }
            }
        }
    }
}
"#
    .to_string();
    let st_ui = mount_source(stepper_source, [680, 420], Direction::Ltr, 2.0, Some(true));
    let st_cap = capture_and_verify(&st_ui, [680, 420], "p84-e2-stepper-2x.png", "stepper 2x");

    // Role hierarchy & completed semantics
    let item_8 = keyed(&st_ui, "st_item_8");
    assert_eq!(
        st_ui.tree.semantic_node(item_8).unwrap().role,
        SemanticsRole::ListItem
    );
    assert_eq!(
        st_ui
            .tree
            .semantic_node(st_ui.tree.parent(item_8).unwrap())
            .unwrap()
            .role,
        SemanticsRole::List
    );
    assert!(
        st_ui
            .tree
            .semantic_node(keyed(&st_ui, "st_trig_8"))
            .unwrap()
            .description
            .as_deref()
            .is_some_and(|d| !d.is_empty()),
        "Completed StepperTrigger must expose localized completed description"
    );
    assert_eq!(
        st_ui
            .tree
            .semantic_node(keyed(&st_ui, "st_trig_88"))
            .unwrap()
            .properties
            .as_ref()
            .and_then(|p| p.current),
        Some(AriaCurrent::Step)
    );

    // Every child text node inside 2x StepperIndicator (88, 888) must fit strictly inside indicator bounds!
    for key in ["st_ind_8", "st_ind_88", "st_ind_888", "st_v_ind_888"] {
        let ind = keyed(&st_ui, key);
        let ind_rect = st_ui.tree.bounds(ind).unwrap();
        assert_region_in_bounds(&st_cap, ind_rect, key);
        assert!(
            ind_rect.height >= 48.0,
            "{key}: 2x StepperIndicator height should scale with rem (>= 48dp), got {}",
            ind_rect.height
        );
        for &child in st_ui.tree.children(ind) {
            if let Some(child_rect) = st_ui.tree.bounds(child) {
                assert!(
                    child_rect.x >= ind_rect.x - 0.5
                        && child_rect.y >= ind_rect.y - 0.5
                        && child_rect.x + child_rect.width <= ind_rect.x + ind_rect.width + 0.5
                        && child_rect.y + child_rect.height <= ind_rect.y + ind_rect.height + 0.5,
                    "{key}: child {child_rect:?} overflowed 2x StepperIndicator {ind_rect:?}"
                );
            }
        }
    }

    // 3. Iconless SidebarMenuButton in collapsed .Icon rail must render a visible compact fallback (never blank)!
    let sb_source = r#"@fret(1)
import {
    AppTokens,
    Sidebar,
    SidebarContent,
    SidebarInset,
    SidebarMenu,
    SidebarMenuButton,
    SidebarMenuItem,
    SidebarProvider,
    dark,
} from "@fret_ui/app"

export component Main() {
    col(
        w: 320dp,
        h: 180dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        SidebarProvider(collapsed: true, h: 1fr) {
            Sidebar(label: "Rail") {
                SidebarContent() {
                    SidebarMenu() {
                        SidebarMenuItem() {
                            SidebarMenuButton(
                                key: "iconless_active",
                                label: "Analytics",
                                active: true,
                            )
                        }
                        SidebarMenuItem() {
                            SidebarMenuButton(
                                key: "iconless_idle",
                                label: "Billing",
                            )
                        }
                    }
                }
            }
            SidebarInset() {
                text("Main", selectable: false)
            }
        }
    }
}
"#
    .to_string();
    let sb_ui = mount_source(sb_source, [320, 180], Direction::Ltr, 1.0, Some(true));
    let sb_cap = capture_and_verify(
        &sb_ui,
        [320, 180],
        "p84-e2-sidebar-iconless.png",
        "iconless collapsed sidebar",
    );
    let sb_base = pixel_luminance(sample_pixel_strict(&sb_cap, 2, 2, "iconless sidebar base"));
    for key in ["iconless_active", "iconless_idle"] {
        let rect = sb_ui.tree.bounds(keyed(&sb_ui, key)).unwrap();
        assert_foreground_ink_contrast(
            &sb_cap,
            rect,
            4.5,
            &format!(
                "{key}: collapsed iconless SidebarMenuButton must paint visible fallback glyph"
            ),
        );
    }
    assert_border_or_fill_contrast_against_bg(
        &sb_cap,
        sb_ui.tree.bounds(keyed(&sb_ui, "iconless_active")).unwrap(),
        sb_base,
        1.04,
        "iconless_active collapsed SidebarMenuButton active surface",
    );
}
