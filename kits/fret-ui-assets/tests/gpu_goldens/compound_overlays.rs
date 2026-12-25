use std::{path::PathBuf, time::Duration};

use fret_core::{
    FocusMode, InputEvent, KeyCode, KeyStroke, NodeId, PointerButton, PointerId, UiAction, UiTree,
    WakeDemand,
    input::PointerPhase,
    layout::{AlignItems, Direction, ViewportMetrics},
    semantics::{HasPopup, SemanticsRole},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::Rect;
use fret_test::FretTester;

use crate::{
    capture_gpu,
    craft_harness::{APP_FONTS, rects_overlap, register_fonts, set_fixture_locale},
    fixtures::{RegistryFixture, mounted_path},
};

const SPECIMEN_SIZE: [u32; 2] = [920, 560];
const SHORT_VIEWPORT_SIZE: [u32; 2] = [480, 320];

fn specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AlertDialogAction,
    AlertDialogCancel,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogFooter,
    AlertDialogHeader,
    AlertDialogMedia,
    AlertDialogRoot,
    AlertDialogTitle,
    AlertDialogTrigger,
    AppTokens,
    Badge,
    Button,
    Card,
    DialogClose,
    DialogContent,
    DialogDescription,
    DialogFooter,
    DialogHeader,
    DialogRoot,
    DialogTitle,
    DialogTrigger,
    DrawerClose,
    DrawerContent,
    DrawerDescription,
    DrawerFooter,
    DrawerHandle,
    DrawerHeader,
    DrawerRoot,
    DrawerTitle,
    DrawerTrigger,
    Input,
    SettingsRow,
    SheetClose,
    SheetContent,
    SheetDescription,
    SheetFooter,
    SheetHeader,
    SheetRoot,
    SheetTitle,
    SheetTrigger,
    Switch,
    {theme_import},
}} from "@fret_ui/app"
import {{ Icon, Icons }} from "@fret_ui/icons"

action alert_confirmed() = "p74.alert_confirmed"
action alert_default_confirmed() = "p74.alert_default_confirmed"

export component Main() {{
    state dialog_open: Bool = false
    state alert_open: Bool = false
    state alert_default_open: Bool = false
    state sheet_open: Bool = false
    state drawer_open: Bool = false
    state profile_name: String = "Ada Lovelace"
    state profile_handle: String = "@ada"
    state live_grid: Bool = true
    state gpu_timing: Bool = false

    col(
        w: 920dp,
        h: 560dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr], rows: [1fr, 1fr], gap: 16dp) {{
            Card(w: 100%, h: 100%, title: "Compound Dialog", show_footer: false) {{
                text(
                    "DialogRoot + attached Button trigger & close",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                DialogRoot(key: "cmp_dialog_root", open <=> dialog_open) {{
                    DialogTrigger(attached: true) {{
                        Button(
                            key: "open_dialog_btn",
                            label: "Edit profile",
                            variant: .Outline,
                        )
                    }}
                    DialogContent(key: "cmp_dialog_content") {{
                        DialogHeader(key: "cmp_dialog_header") {{
                            DialogTitle(
                                key: "cmp_dialog_title",
                                title: "Edit workspace profile",
                            )
                            DialogDescription(
                                key: "cmp_dialog_desc",
                                description: "Update your display name and handle. Changes apply immediately across active projects.",
                            )
                        }}
                        col(w: 100%, gap: $AppTokens.space.sm) {{
                            Input(
                                key: "cmp_dialog_name",
                                label: "Display name",
                                value <=> profile_name,
                            )
                            Input(
                                key: "cmp_dialog_handle",
                                label: "Handle",
                                value <=> profile_handle,
                            )
                        }}
                        DialogFooter {{
                            DialogClose(attached: true) {{
                                Button(
                                    key: "cmp_dialog_cancel",
                                    label: "Cancel",
                                    variant: .Outline,
                                )
                            }}
                            Button(
                                key: "cmp_dialog_save",
                                label: "Save changes",
                                variant: .Solid,
                            )
                        }}
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, title: "Compound AlertDialog (.Sm & .Default)", show_footer: false) {{
                text(
                    "AlertDialogMedia + safe initial focus + size variants",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                flow(w: 100%, dir: .row, wrap: true, gap: $AppTokens.space.sm) {{
                    AlertDialogRoot(key: "cmp_alert_root", open <=> alert_open) {{
                        AlertDialogTrigger(
                            key: "open_alert_btn",
                            label: "Delete workspace",
                            variant: .DestructiveSolid,
                        )
                        AlertDialogContent(key: "cmp_alert_content", size: .Sm) {{
                            AlertDialogHeader(key: "cmp_alert_header") {{
                                AlertDialogMedia(key: "cmp_alert_media") {{
                                    Icon(
                                        glyph: $Icons.trash,
                                        size: 32dp,
                                        color: $AppTokens.status.danger,
                                        a11y: .decorative,
                                    )
                                }}
                                AlertDialogTitle(
                                    key: "cmp_alert_title",
                                    title: "Delete workspace?",
                                )
                                AlertDialogDescription(
                                    key: "cmp_alert_desc",
                                    description: "This permanently deletes all assets and cannot be undone.",
                                )
                            }}
                            AlertDialogFooter(key: "cmp_alert_footer") {{
                                AlertDialogCancel(
                                    key: "cmp_alert_cancel",
                                    label: "Cancel",
                                )
                                AlertDialogAction(
                                    key: "cmp_alert_confirm",
                                    label: "Delete",
                                    destructive: true,
                                ) {{
                                    on activate => emit alert_confirmed()
                                }}
                            }}
                        }}
                    }}

                    AlertDialogRoot(
                        key: "cmp_alert_default_root",
                        open <=> alert_default_open,
                    ) {{
                        AlertDialogTrigger(
                            key: "open_alert_default_btn",
                            label: "Archive project",
                            variant: .Outline,
                        )
                        AlertDialogContent(key: "cmp_alert_default_content") {{
                            AlertDialogHeader(key: "cmp_alert_default_header") {{
                                AlertDialogTitle(
                                    key: "cmp_alert_default_title",
                                    title: "Archive active project?",
                                )
                                AlertDialogDescription(
                                    key: "cmp_alert_default_desc",
                                    description: "Archiving moves this project to read-only storage. Collaborators can still inspect snapshots and restore it later.",
                                )
                            }}
                            AlertDialogFooter(key: "cmp_alert_default_footer") {{
                                AlertDialogCancel(
                                    key: "cmp_alert_default_cancel",
                                    label: "Cancel",
                                )
                                AlertDialogAction(
                                    key: "cmp_alert_default_confirm",
                                    label: "Archive",
                                ) {{
                                    on activate => emit alert_default_confirmed()
                                }}
                            }}
                        }}
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, title: "Compound Sheet (.End)", show_footer: false) {{
                text(
                    "SheetRoot side inherited by SheetContent",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                SheetRoot(key: "cmp_sheet_root", open <=> sheet_open, side: .End) {{
                    SheetTrigger(
                        key: "open_sheet_btn",
                        label: "Open inspector",
                        variant: .Outline,
                    )
                    SheetContent(key: "cmp_sheet_content") {{
                        SheetHeader(key: "cmp_sheet_header") {{
                            SheetTitle(
                                key: "cmp_sheet_title",
                                title: "Inspector settings",
                            )
                            SheetDescription(
                                key: "cmp_sheet_desc",
                                description: "Configure surface rendering and live inspection controls.",
                            )
                        }}
                        col(w: 100%, h: 1fr, gap: $AppTokens.space.md) {{
                            SettingsRow(
                                label: "Surface guides",
                                description: "Overlay spacing bounds on live nodes.",
                                divider: true,
                            ) {{
                                Switch(label: "Grid", checked <=> live_grid)
                            }}
                            SettingsRow(
                                label: "Frame metrics",
                                description: "Track draw calls and glyph batches.",
                            ) {{
                                Switch(label: "Timing", checked <=> gpu_timing)
                            }}
                        }}
                        SheetFooter {{
                            SheetClose(
                                key: "cmp_sheet_close",
                                label: "Done",
                                variant: .Solid,
                            )
                        }}
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, title: "Compound Drawer (.Bottom)", show_footer: false) {{
                text(
                    "DrawerRoot(swipe: true) + fill handle DrawerHandle",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                DrawerRoot(
                    key: "cmp_drawer_root",
                    open <=> drawer_open,
                    side: .Bottom,
                    swipe: true,
                ) {{
                    DrawerTrigger(
                        key: "open_drawer_btn",
                        label: "Open activity drawer",
                        variant: .Secondary,
                    )
                    DrawerContent(key: "cmp_drawer_content") {{
                        fill handle {{
                            DrawerHandle(key: "cmp_drawer_handle")
                        }}
                        DrawerHeader(key: "cmp_drawer_header") {{
                            DrawerTitle(
                                key: "cmp_drawer_title",
                                title: "Recent render jobs",
                            )
                            DrawerDescription(
                                key: "cmp_drawer_desc",
                                description: "Drag the handle down or press Escape to dismiss.",
                            )
                        }}
                        col(w: 100%, h: .fit, gap: $AppTokens.space.sm) {{
                            row(
                                w: 100%,
                                pad_x: $AppTokens.space.md,
                                pad_y: $AppTokens.space.sm,
                                radius: $AppTokens.radius.md,
                                bg: $AppTokens.surface.elevated,
                                border: {{ width: 1px, color: $AppTokens.border.subtle }},
                                align_y: .center,
                                gap: $AppTokens.space.sm,
                            ) {{
                                col(w: 1fr, gap: $AppTokens.space.xs) {{
                                    text("overlay-specimen-dark.png", font_weight: 500, selectable: false)
                                    text(
                                        "14 draw calls, 0 missing glyphs",
                                        font_size: $AppTokens.font.size_xs,
                                        color: $AppTokens.text.secondary,
                                        selectable: false,
                                    )
                                }}
                                Badge(label: "Ready", tone: .Success)
                            }}
                            row(
                                w: 100%,
                                pad_x: $AppTokens.space.md,
                                pad_y: $AppTokens.space.sm,
                                radius: $AppTokens.radius.md,
                                bg: $AppTokens.surface.elevated,
                                border: {{ width: 1px, color: $AppTokens.border.subtle }},
                                align_y: .center,
                                gap: $AppTokens.space.sm,
                            ) {{
                                col(w: 1fr, gap: $AppTokens.space.xs) {{
                                    text("overlay-specimen-rtl.png", font_weight: 500, selectable: false)
                                    text(
                                        "Logical edge alignment verified",
                                        font_size: $AppTokens.font.size_xs,
                                        color: $AppTokens.text.secondary,
                                        selectable: false,
                                    )
                                }}
                                Badge(label: "Queued", tone: .Info)
                            }}
                        }}
                        DrawerFooter {{
                            DrawerClose(
                                key: "cmp_drawer_close",
                                label: "Close",
                                variant: .Outline,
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

fn drawer_drag_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Badge,
    DrawerClose,
    DrawerContent,
    DrawerDescription,
    DrawerFooter,
    DrawerHandle,
    DrawerHeader,
    DrawerRoot,
    DrawerTitle,
    DrawerTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    state drawer_open: Bool = false

    col(
        w: 920dp,
        h: 560dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        DrawerRoot(
            key: "drag_drawer_root",
            open <=> drawer_open,
            side: .Bottom,
            swipe: true,
            snap_points: [0.5, 1.0],
            default_snap_point: 1.0,
        ) {
            DrawerTrigger(
                key: "open_drag_drawer_btn",
                label: "Open snap drawer",
                variant: .Outline,
            )
            DrawerContent(key: "drag_drawer_content") {
                fill handle {
                    DrawerHandle(key: "drag_handle")
                }
                DrawerHeader(key: "drag_drawer_header") {
                    DrawerTitle(
                        key: "drag_drawer_title",
                        title: "Render queue",
                    )
                    DrawerDescription(
                        key: "drag_drawer_desc",
                        description: "Drag the handle to snap between half and full height, or drag past threshold to dismiss.",
                    )
                }
                col(w: 100%, h: .fit, gap: $AppTokens.space.sm) {
                    row(
                        w: 100%,
                        pad: $AppTokens.space.md,
                        radius: $AppTokens.radius.md,
                        bg: $AppTokens.surface.elevated,
                        align_y: .center,
                        gap: $AppTokens.space.sm,
                    ) {
                        text("Batch 01 - Golden captures", w: 1fr, selectable: false)
                        Badge(label: "Ready", tone: .Success)
                    }
                    row(
                        w: 100%,
                        pad: $AppTokens.space.md,
                        radius: $AppTokens.radius.md,
                        bg: $AppTokens.surface.elevated,
                        align_y: .center,
                        gap: $AppTokens.space.sm,
                    ) {
                        text("Batch 02 - RTL parity", w: 1fr, selectable: false)
                        Badge(label: "Queued", tone: .Info)
                    }
                }
                DrawerFooter {
                    DrawerClose(
                        key: "drag_drawer_close",
                        label: "Close",
                        variant: .Outline,
                    )
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn short_viewport_2x_source() -> String {
    r#"@fret(1)
import {
    AlertDialogAction,
    AlertDialogCancel,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogFooter,
    AlertDialogHeader,
    AlertDialogRoot,
    AlertDialogTitle,
    AlertDialogTrigger,
    AppTokens,
    Button,
    DialogClose,
    DialogContent,
    DialogDescription,
    DialogFooter,
    DialogHeader,
    DialogRoot,
    DialogTitle,
    DialogTrigger,
    Input,
    dark,
} from "@fret_ui/app"

export component Main() {
    state dialog_open: Bool = false
    state alert_open: Bool = false
    state profile_name: String = "Ada Lovelace"
    state profile_handle: String = "@ada"

    flow(
        w: 100%,
        h: 100%,
        dir: .row,
        wrap: true,
        pad: 12dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        DialogRoot(key: "short_dialog_root", open <=> dialog_open) {
            DialogTrigger(attached: true) {
                Button(
                    key: "open_short_dialog_btn",
                    label: "Edit",
                    variant: .Outline,
                )
            }
            DialogContent(key: "cmp_dialog_content") {
                DialogHeader(key: "cmp_dialog_header") {
                    DialogTitle(
                        key: "cmp_dialog_title",
                        title: "Edit workspace profile",
                    )
                    DialogDescription(
                        key: "cmp_dialog_desc",
                        description: "Update your display name, handle, and contact summary. Changes apply immediately across every shared project and release snapshot in this workspace.",
                    )
                }
                col(w: 100%, gap: $AppTokens.space.sm) {
                    Input(
                        key: "short_dialog_name",
                        label: "Display name",
                        value <=> profile_name,
                    )
                    Input(
                        key: "short_dialog_handle",
                        label: "Handle",
                        value <=> profile_handle,
                    )
                }
                DialogFooter {
                    DialogClose(attached: true) {
                        Button(
                            key: "cmp_dialog_cancel",
                            label: "Cancel",
                            variant: .Outline,
                        )
                    }
                    Button(
                        key: "cmp_dialog_save",
                        label: "Save",
                        variant: .Solid,
                    )
                }
            }
        }

        AlertDialogRoot(key: "short_alert_root", open <=> alert_open) {
            AlertDialogTrigger(
                key: "open_short_alert_btn",
                label: "Delete",
                variant: .DestructiveSolid,
            )
            AlertDialogContent(key: "short_alert_content") {
                AlertDialogHeader(key: "short_alert_header") {
                    AlertDialogTitle(
                        key: "short_alert_title",
                        title: "Delete workspace permanently?",
                    )
                    AlertDialogDescription(
                        key: "short_alert_desc",
                        description: "Deleting this workspace removes all scenes, token overrides, saved golden captures, and pending collaborator reviews. Export any required archives before confirming because this action cannot be undone.",
                    )
                }
                AlertDialogFooter {
                    AlertDialogCancel(
                        key: "short_alert_cancel",
                        label: "Cancel",
                    )
                    AlertDialogAction(
                        key: "short_alert_confirm",
                        label: "Delete",
                        destructive: true,
                    )
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn mount_specimen(theme_import: &str, theme_name: &str) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "p74-compound.fret",
        specimen_source(theme_import, theme_name),
    );
    let store = DataStore::new();
    let mut tester = FretTester::mount_with_store(
        pack.load("p74-compound.fret"),
        "Main",
        (SPECIMEN_SIZE[0] as f32, SPECIMEN_SIZE[1] as f32),
        fret_base::CONTROL_TAGS,
        store,
    )
    .expect("mount compound overlays specimen");
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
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
    .expect("mount compound overlays specimen with environment");
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn mount_specimen_with_env(
    theme_import: &str,
    theme_name: &str,
    direction: Direction,
    font_scale: f32,
) -> FretTester {
    mount_source_with_env(
        "p74-compound.fret",
        specimen_source(theme_import, theme_name),
        SPECIMEN_SIZE,
        direction,
        font_scale,
    )
}

fn save_if_requested(ui: &FretTester, name: &str) {
    let capture = capture_gpu(ui, SPECIMEN_SIZE).unwrap();
    assert!(
        capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0,
        "{name}: expected non-empty GPU capture, got {:?}",
        capture.stats
    );
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0),
        "{name} contains missing glyph"
    );
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P74_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
}

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing key `{key}`"))
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    let id = keyed(ui, key);
    let rect = ui.tree.visual_bounds(id).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn click_key(ui: &mut FretTester, key: &str) {
    let pt = center_of(ui, key);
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

fn drag_vertical_key(ui: &mut FretTester, key: &str, total_dy: f32, steps: usize, step_ms: u64) {
    assert!(steps > 0);
    let start = center_of(ui, key);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, start));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    let step_dy = total_dy / steps as f32;
    let mut point = start;
    for _ in 0..steps {
        ui.pump(Duration::from_millis(step_ms)).unwrap();
        point[1] += step_dy;
        ui.dispatch(PointerPhase::Move([0.0, step_dy]).at(PointerId::Mouse, point));
    }
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
}

#[test]
fn compound_overlays_visual_and_runtime_parity() {
    for (slug, theme_import, theme_name) in [
        ("dark", "dark", "dark"),
        ("light", "light", "light"),
        ("hc", "high_contrast", "high_contrast"),
    ] {
        let mut ui = mount_specimen(theme_import, theme_name);

        // 1. Compound Dialog (attached wrapped Button trigger & wrapped Button close).
        let dialog_content = keyed(&ui, "cmp_dialog_content");
        let dialog_title = keyed(&ui, "cmp_dialog_title");
        let dialog_desc = keyed(&ui, "cmp_dialog_desc");
        let dialog_trigger_wrap = ui
            .tree
            .find_by_key(keyed(&ui, "cmp_dialog_root"), "dialog_trigger")
            .unwrap();
        let open_dialog_wrap = keyed(&ui, "open_dialog_btn");
        let open_dialog_btn = ui
            .tree
            .find_by_key(open_dialog_wrap, "button")
            .expect("wrapped Button must contain inner PressButton trigger");

        assert_eq!(ui.tree.focus_mode(dialog_trigger_wrap), FocusMode::None);
        let trigger_sem = ui.tree.semantic_node(open_dialog_btn).unwrap();
        assert_eq!(
            trigger_sem.role,
            SemanticsRole::Button,
            "{slug}: wrapped Dialog trigger must remain a Button"
        );
        assert_eq!(
            trigger_sem.has_popup,
            Some(HasPopup::Dialog),
            "{slug}: wrapped Dialog trigger must project HasPopup::Dialog"
        );
        assert!(
            trigger_sem.controls.contains(&dialog_content),
            "{slug}: wrapped Dialog trigger controls must include cmp_dialog_content, got {:?}",
            trigger_sem.controls
        );

        click_key(&mut ui, "open_dialog_btn");
        let dialog_open_path = mounted_path(&ui, "dialog_open");
        assert_eq!(
            ui.store.get(dialog_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: clicking wrapped DialogTrigger button must open Dialog"
        );
        assert!(
            ui.tree.layer_surface(dialog_content).is_some(),
            "{slug}: DialogContent must be presented on a live layer"
        );
        let dialog_sem = ui.tree.semantic_node(dialog_content).unwrap();
        assert_eq!(dialog_sem.role, SemanticsRole::Dialog);
        assert_eq!(dialog_sem.labelled_by, Some(dialog_title));
        assert_eq!(dialog_sem.described_by, Some(dialog_desc));

        let dialog_close_x = ui
            .tree
            .find_by_key(dialog_content, "dialog_close")
            .expect("DialogContent must render top-end close button");
        let title_bounds = ui.tree.visual_bounds(dialog_title).unwrap();
        let close_x_bounds = ui.tree.visual_bounds(dialog_close_x).unwrap();
        assert!(
            !rects_overlap(title_bounds, close_x_bounds, 0.0),
            "{slug}: DialogTitle {title_bounds:?} must not overlap dialog_close {close_x_bounds:?}"
        );
        save_if_requested(&ui, &format!("p74-compound-{slug}-dialog-open.png"));

        click_key(&mut ui, "cmp_dialog_cancel");
        assert_eq!(
            ui.store.get(dialog_open_path),
            Some(&UiValue::Bool(false)),
            "{slug}: clicking wrapped DialogClose button must close Dialog"
        );
        assert!(
            ui.tree.layer_surface(dialog_content).is_none(),
            "{slug}: DialogContent layer must close after DialogClose activation"
        );
        assert_eq!(
            ui.tree.focused(),
            Some(open_dialog_btn),
            "{slug}: closing Dialog must restore focus to wrapped trigger button"
        );

        // 2a. Compound AlertDialog (.Sm + 64dp AlertDialogMedia + equal same-row footer).
        let alert_content = keyed(&ui, "cmp_alert_content");
        let alert_media = keyed(&ui, "cmp_alert_media");
        let alert_title = keyed(&ui, "cmp_alert_title");
        let alert_desc = keyed(&ui, "cmp_alert_desc");
        let alert_cancel = keyed(&ui, "cmp_alert_cancel");
        let alert_confirm = keyed(&ui, "cmp_alert_confirm");

        click_key(&mut ui, "open_alert_btn");
        let alert_open_path = mounted_path(&ui, "alert_open");
        assert_eq!(
            ui.store.get(alert_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: AlertDialog(.Sm) must open on trigger click"
        );
        assert!(ui.tree.layer_surface(alert_content).is_some());
        let alert_sem = ui.tree.semantic_node(alert_content).unwrap();
        assert_eq!(alert_sem.role, SemanticsRole::AlertDialog);
        assert_eq!(alert_sem.labelled_by, Some(alert_title));
        assert_eq!(alert_sem.described_by, Some(alert_desc));
        assert_eq!(
            ui.tree.focused(),
            Some(alert_cancel),
            "{slug}: AlertDialog(.Sm) must place initial focus on safe_action cancel button"
        );

        let alert_bounds = ui.tree.visual_bounds(alert_content).unwrap();
        assert!(
            (318.0..=322.0).contains(&alert_bounds.width),
            "{slug}: AlertDialog(.Sm) width must be ~320dp, got {alert_bounds:?}"
        );
        assert!(ui.tree.is_painted(alert_media));
        let media_bounds = ui.tree.visual_bounds(alert_media).unwrap();
        assert!(
            (62.0..=66.0).contains(&media_bounds.width)
                && (62.0..=66.0).contains(&media_bounds.height)
                && rect_contains(alert_bounds, media_bounds, 0.5),
            "{slug}: AlertDialogMedia {media_bounds:?} must be 64dp inside {alert_bounds:?}"
        );
        let cancel_rect = ui.tree.visual_bounds(alert_cancel).unwrap();
        let confirm_rect = ui.tree.visual_bounds(alert_confirm).unwrap();
        assert!(
            (cancel_rect.width - confirm_rect.width).abs() <= 1.5,
            "{slug}: AlertDialog(.Sm) 2-column footer widths must match: cancel={cancel_rect:?} confirm={confirm_rect:?}"
        );
        assert!(
            (cancel_rect.y - confirm_rect.y).abs() <= 1.5,
            "{slug}: AlertDialog(.Sm) footer buttons must share the same row: cancel={cancel_rect:?} confirm={confirm_rect:?}"
        );
        assert!(
            confirm_rect.x >= cancel_rect.x + cancel_rect.width - 0.5,
            "{slug}: AlertDialog(.Sm) footer buttons must be horizontally separated, not stacked: cancel={cancel_rect:?} confirm={confirm_rect:?}"
        );
        save_if_requested(&ui, &format!("p74-compound-{slug}-alert-sm-open.png"));

        let _ = ui.take_output();
        click_key(&mut ui, "cmp_alert_confirm");
        let output = ui.take_output();
        assert_eq!(
            ui.store.get(alert_open_path),
            Some(&UiValue::Bool(false)),
            "{slug}: clicking AlertDialogAction must close AlertDialog(.Sm)"
        );
        assert!(ui.tree.layer_surface(alert_content).is_none());
        assert!(
            output.actions.iter().any(|action| matches!(
                action,
                UiAction::Trigger { action, .. }
                    if ui.store.action_interner().resolve(*action) == Some("p74.alert_confirmed")
            )),
            "{slug}: AlertDialogAction must emit p74.alert_confirmed, got {:?}",
            output.actions
        );

        // 2b. Compound AlertDialog (.Default ~512dp, start-aligned header, right-aligned footer).
        let alert_def_content = keyed(&ui, "cmp_alert_default_content");
        let alert_def_header = keyed(&ui, "cmp_alert_default_header");
        let alert_def_title = keyed(&ui, "cmp_alert_default_title");
        let alert_def_desc = keyed(&ui, "cmp_alert_default_desc");
        let alert_def_footer = keyed(&ui, "cmp_alert_default_footer");
        let alert_def_cancel = keyed(&ui, "cmp_alert_default_cancel");
        let alert_def_confirm = keyed(&ui, "cmp_alert_default_confirm");

        click_key(&mut ui, "open_alert_default_btn");
        let alert_def_open_path = mounted_path(&ui, "alert_default_open");
        assert_eq!(
            ui.store.get(alert_def_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: AlertDialog(.Default) must open on trigger click"
        );
        assert!(ui.tree.layer_surface(alert_def_content).is_some());
        let alert_def_sem = ui.tree.semantic_node(alert_def_content).unwrap();
        assert_eq!(alert_def_sem.role, SemanticsRole::AlertDialog);
        assert_eq!(alert_def_sem.labelled_by, Some(alert_def_title));
        assert_eq!(alert_def_sem.described_by, Some(alert_def_desc));
        assert_eq!(
            ui.tree.focused(),
            Some(alert_def_cancel),
            "{slug}: AlertDialog(.Default) must place initial focus on safe_action cancel button"
        );

        let alert_def_bounds = ui.tree.visual_bounds(alert_def_content).unwrap();
        assert!(
            alert_def_bounds.width > 480.0 && alert_def_bounds.width <= 514.0,
            "{slug}: AlertDialog(.Default) width must be ~512dp, got {alert_def_bounds:?}"
        );
        assert_eq!(
            ui.tree.style(alert_def_header).unwrap().align_items,
            AlignItems::START,
            "{slug}: AlertDialog(.Default) header must be start-aligned"
        );
        let def_header_rect = ui.tree.visual_bounds(alert_def_header).unwrap();
        let def_title_rect = ui.tree.visual_bounds(alert_def_title).unwrap();
        assert!(
            (def_title_rect.x - def_header_rect.x).abs() <= 1.5,
            "{slug}: AlertDialog(.Default) title {def_title_rect:?} must align to header start {def_header_rect:?}"
        );
        let def_footer_rect = ui.tree.visual_bounds(alert_def_footer).unwrap();
        let def_cancel_rect = ui.tree.visual_bounds(alert_def_cancel).unwrap();
        let def_confirm_rect = ui.tree.visual_bounds(alert_def_confirm).unwrap();
        assert!(
            (def_cancel_rect.y - def_confirm_rect.y).abs() <= 1.5
                && def_confirm_rect.x >= def_cancel_rect.x + def_cancel_rect.width - 0.5,
            "{slug}: AlertDialog(.Default) footer actions must sit horizontally on one row: cancel={def_cancel_rect:?} confirm={def_confirm_rect:?}"
        );
        assert!(
            ((def_footer_rect.x + def_footer_rect.width)
                - (def_confirm_rect.x + def_confirm_rect.width))
                .abs()
                <= 2.0
                && def_cancel_rect.x > def_footer_rect.x + 20.0,
            "{slug}: AlertDialog(.Default) flow footer must be right-aligned within {def_footer_rect:?}, got cancel={def_cancel_rect:?} confirm={def_confirm_rect:?}"
        );
        if slug == "dark" {
            save_if_requested(&ui, "p74-compound-dark-alert-default-open.png");
        }

        let _ = ui.take_output();
        click_key(&mut ui, "cmp_alert_default_confirm");
        let def_output = ui.take_output();
        assert_eq!(
            ui.store.get(alert_def_open_path),
            Some(&UiValue::Bool(false)),
            "{slug}: clicking AlertDialog(.Default) action must close it"
        );
        assert!(ui.tree.layer_surface(alert_def_content).is_none());
        assert!(
            def_output.actions.iter().any(|action| matches!(
                action,
                UiAction::Trigger { action, .. }
                    if ui.store.action_interner().resolve(*action)
                        == Some("p74.alert_default_confirmed")
            )),
            "{slug}: AlertDialog(.Default) action must emit p74.alert_default_confirmed, got {:?}",
            def_output.actions
        );

        // 3. Compound Sheet (side: .End inherited from SheetRoot).
        let sheet_content = keyed(&ui, "cmp_sheet_content");
        let sheet_title = keyed(&ui, "cmp_sheet_title");
        let sheet_desc = keyed(&ui, "cmp_sheet_desc");

        click_key(&mut ui, "open_sheet_btn");
        let sheet_open_path = mounted_path(&ui, "sheet_open");
        assert_eq!(
            ui.store.get(sheet_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: Sheet must open on trigger click"
        );
        assert!(ui.tree.layer_surface(sheet_content).is_some());
        let sheet_sem = ui.tree.semantic_node(sheet_content).unwrap();
        assert_eq!(sheet_sem.role, SemanticsRole::Dialog);
        assert_eq!(sheet_sem.labelled_by, Some(sheet_title));
        assert_eq!(sheet_sem.described_by, Some(sheet_desc));

        let sheet_bounds = ui.tree.visual_bounds(sheet_content).unwrap();
        assert!(
            (sheet_bounds.x + sheet_bounds.width - SPECIMEN_SIZE[0] as f32).abs() <= 1.5,
            "{slug}: Sheet(side: .End) must be flush against right edge, got {sheet_bounds:?}"
        );
        let sheet_close_x = ui
            .tree
            .find_by_key(sheet_content, "edge_close")
            .expect("SheetContent must render top-end close button");
        let sheet_title_bounds = ui.tree.visual_bounds(sheet_title).unwrap();
        let sheet_close_x_bounds = ui.tree.visual_bounds(sheet_close_x).unwrap();
        assert!(
            !rects_overlap(sheet_title_bounds, sheet_close_x_bounds, 0.0),
            "{slug}: SheetTitle {sheet_title_bounds:?} must not overlap edge_close {sheet_close_x_bounds:?}"
        );
        save_if_requested(&ui, &format!("p74-compound-{slug}-sheet-open.png"));

        click_key(&mut ui, "cmp_sheet_close");
        assert_eq!(
            ui.store.get(sheet_open_path),
            Some(&UiValue::Bool(false)),
            "{slug}: clicking SheetClose must close Sheet"
        );
        assert!(ui.tree.layer_surface(sheet_content).is_none());

        // 4. Compound Drawer (side: .Bottom, swipe: true, fill handle DrawerHandle, compact height).
        let drawer_content = keyed(&ui, "cmp_drawer_content");
        let drawer_handle = keyed(&ui, "cmp_drawer_handle");
        let drawer_title = keyed(&ui, "cmp_drawer_title");
        let drawer_desc = keyed(&ui, "cmp_drawer_desc");

        click_key(&mut ui, "open_drawer_btn");
        let drawer_open_path = mounted_path(&ui, "drawer_open");
        assert_eq!(
            ui.store.get(drawer_open_path),
            Some(&UiValue::Bool(true)),
            "{slug}: Drawer must open on trigger click"
        );
        assert!(ui.tree.layer_surface(drawer_content).is_some());
        let drawer_sem = ui.tree.semantic_node(drawer_content).unwrap();
        assert_eq!(drawer_sem.role, SemanticsRole::Dialog);
        assert_eq!(drawer_sem.labelled_by, Some(drawer_title));
        assert_eq!(drawer_sem.described_by, Some(drawer_desc));

        let drawer_bounds = ui.tree.visual_bounds(drawer_content).unwrap();
        assert!(
            (drawer_bounds.y + drawer_bounds.height - SPECIMEN_SIZE[1] as f32).abs() <= 1.5,
            "{slug}: Drawer(side: .Bottom) must be flush against bottom edge, got {drawer_bounds:?}"
        );
        assert!(
            drawer_bounds.height > 150.0 && drawer_bounds.height < 360.0,
            "{slug}: horizontal DrawerContent must shrink-wrap cleanly (< 360dp on 560dp viewport), got {drawer_bounds:?}"
        );
        assert!(
            ui.tree.is_painted(drawer_handle),
            "{slug}: explicit DrawerHandle in fill handle slot must be painted"
        );
        let handle_bounds = ui.tree.visual_bounds(drawer_handle).unwrap();
        assert!(
            handle_bounds.width > 0.0
                && handle_bounds.height > 0.0
                && rect_contains(drawer_bounds, handle_bounds, 0.5),
            "{slug}: DrawerHandle {handle_bounds:?} must render inside DrawerContent {drawer_bounds:?}"
        );
        save_if_requested(&ui, &format!("p74-compound-{slug}-drawer-open.png"));

        press_key(&mut ui, KeyCode::Escape);
        assert_eq!(
            ui.store.get(drawer_open_path),
            Some(&UiValue::Bool(false)),
            "{slug}: pressing Escape must dismiss Drawer"
        );
        assert!(ui.tree.layer_surface(drawer_content).is_none());

        if slug == "dark" {
            let _ = ui.pump_until_settled().unwrap();
            ui.tree.admit_anim_frame_requests(ui.root());
            let idle = ui.pump(Duration::from_millis(16)).unwrap();
            assert_eq!(
                idle.wake,
                WakeDemand::Parked,
                "settled compound overlays must park; wake sources: {:?}",
                ui.tree
                    .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
            );
            for _ in 0..4 {
                let frame = ui.pump(Duration::from_millis(16)).unwrap();
                assert_eq!(frame.wake, WakeDemand::Parked);
                assert!(
                    !frame.repainted,
                    "parked compound overlays must not repaint"
                );
            }
        }
    }
}

#[test]
fn compound_drawer_handle_drag_rebound_dismiss_and_snap_points() {
    let mut ui = mount_source_with_env(
        "p74-drawer-drag.fret",
        drawer_drag_source(),
        SPECIMEN_SIZE,
        Direction::Ltr,
        1.0,
    );
    let content = keyed(&ui, "drag_drawer_content");
    let handle = keyed(&ui, "drag_handle");

    click_key(&mut ui, "open_drag_drawer_btn");
    let drawer_open_path = mounted_path(&ui, "drawer_open");
    assert_eq!(ui.store.get(drawer_open_path), Some(&UiValue::Bool(true)));
    assert!(ui.tree.layer_surface(content).is_some());
    assert!(ui.tree.is_painted(handle));
    assert_eq!(ui.tree.state_attr(content, "data-snap-point"), Some("1"));

    let full_bounds = ui.tree.visual_bounds(content).unwrap();
    let extent = full_bounds.height;
    assert!(
        extent > 140.0 && extent < 360.0,
        "expected compact bottom drawer height, got {full_bounds:?}"
    );
    let viewport_h = SPECIMEN_SIZE[1] as f32;

    // 1. Small slow downward drag on explicit DrawerHandle (< half-snap & dismiss threshold) rebounds to 1.0.
    let small_drag = (extent * 0.14).clamp(20.0, 28.0);
    drag_vertical_key(&mut ui, "drag_handle", small_drag, 1, 80);
    assert_eq!(
        ui.store.get(drawer_open_path),
        Some(&UiValue::Bool(true)),
        "small handle drag must rebound and keep drawer open"
    );
    assert!(ui.tree.layer_surface(content).is_some());
    assert_eq!(
        ui.tree.state_attr(content, "data-snap-point"),
        Some("1"),
        "small handle drag must rebound cleanly back to snap point 1.0"
    );
    let rebounded = ui.tree.visual_bounds(content).unwrap();
    assert!(
        (rebounded.y - full_bounds.y).abs() <= 2.0,
        "drawer must rebound to full resting position: before={full_bounds:?} after={rebounded:?}"
    );

    // 2. Medium slow downward drag past midpoint snaps cleanly to 0.5 while keeping drawer open.
    let snap_drag = extent * 0.45;
    drag_vertical_key(&mut ui, "drag_handle", snap_drag, 5, 60);
    assert_eq!(
        ui.store.get(drawer_open_path),
        Some(&UiValue::Bool(true)),
        "drag to lower snap point must keep drawer open"
    );
    assert!(ui.tree.layer_surface(content).is_some());
    assert_eq!(
        ui.tree.state_attr(content, "data-snap-point"),
        Some("0.5"),
        "medium drag must settle onto snap point 0.5"
    );
    let snapped = ui.tree.visual_bounds(content).unwrap();
    let visible_h = viewport_h - snapped.y;
    assert!(
        (visible_h - extent * 0.5).abs() <= 2.5,
        "snapped 0.5 drawer visible height {visible_h} must match half extent {}",
        extent * 0.5
    );

    // 3. Large downward drag past dismiss threshold from snap point 0.5 dismisses and closes the layer.
    let dismiss_drag = (extent * 0.4).max(72.0);
    drag_vertical_key(&mut ui, "drag_handle", dismiss_drag, 3, 40);
    assert_eq!(
        ui.store.get(drawer_open_path),
        Some(&UiValue::Bool(false)),
        "large handle drag past threshold must dismiss drawer"
    );
    assert!(
        ui.tree.layer_surface(content).is_none(),
        "dismissed drawer layer must close cleanly"
    );
}

#[test]
fn compound_sheet_rtl_and_2x_scale_layout_parity() {
    // 1. RTL SheetRoot(side: .End) must dock flush against the left edge and mirror pad_end clearance.
    for (slug, theme_import, theme_name) in [("dark", "dark", "dark"), ("light", "light", "light")]
    {
        let mut ui = mount_specimen_with_env(theme_import, theme_name, Direction::Rtl, 1.0);
        let sheet_content = keyed(&ui, "cmp_sheet_content");
        let sheet_title = keyed(&ui, "cmp_sheet_title");

        click_key(&mut ui, "open_sheet_btn");
        let sheet_open_path = mounted_path(&ui, "sheet_open");
        assert_eq!(ui.store.get(sheet_open_path), Some(&UiValue::Bool(true)));
        assert!(ui.tree.layer_surface(sheet_content).is_some());

        let sheet_bounds = ui.tree.visual_bounds(sheet_content).unwrap();
        assert!(
            sheet_bounds.x.abs() <= 1.5,
            "RTL {slug}: Sheet(side: .End) must open flush against left edge, got {sheet_bounds:?}"
        );
        let edge_close = ui
            .tree
            .find_by_key(sheet_content, "edge_close")
            .expect("RTL SheetContent must render close button");
        let title_bounds = ui.tree.visual_bounds(sheet_title).unwrap();
        let close_bounds = ui.tree.visual_bounds(edge_close).unwrap();
        assert!(
            !rects_overlap(title_bounds, close_bounds, 0.0),
            "RTL {slug}: SheetTitle {title_bounds:?} must not overlap edge_close {close_bounds:?}"
        );
        if slug == "dark" {
            save_if_requested(&ui, "p74-compound-rtl-sheet-open.png");
        }
    }

    // 2. Dialog at 2.0x font scale must stay within viewport bounds with zero title/close overlap.
    let mut ui = mount_specimen_with_env("dark", "dark", Direction::Ltr, 2.0);
    let dialog_content = keyed(&ui, "cmp_dialog_content");
    let dialog_title = keyed(&ui, "cmp_dialog_title");

    click_key(&mut ui, "open_dialog_btn");
    let dialog_open_path = mounted_path(&ui, "dialog_open");
    assert_eq!(ui.store.get(dialog_open_path), Some(&UiValue::Bool(true)));
    assert!(ui.tree.layer_surface(dialog_content).is_some());

    let viewport = Rect::new(0.0, 0.0, SPECIMEN_SIZE[0] as f32, SPECIMEN_SIZE[1] as f32);
    let dialog_bounds = ui.tree.visual_bounds(dialog_content).unwrap();
    assert!(
        dialog_bounds.width > 0.0
            && dialog_bounds.height > 0.0
            && rect_contains(viewport, dialog_bounds, 0.5),
        "2.0x Dialog {dialog_bounds:?} must fit inside viewport {viewport:?}"
    );
    let dialog_close = ui
        .tree
        .find_by_key(dialog_content, "dialog_close")
        .expect("2.0x DialogContent must render close button");
    let title_bounds = ui.tree.visual_bounds(dialog_title).unwrap();
    let close_bounds = ui.tree.visual_bounds(dialog_close).unwrap();
    assert!(
        !rects_overlap(title_bounds, close_bounds, 0.0),
        "2.0x DialogTitle {title_bounds:?} must not overlap dialog_close {close_bounds:?}"
    );
    assert!(
        rect_contains(dialog_bounds, title_bounds, 0.5)
            && rect_contains(dialog_bounds, close_bounds, 0.5),
        "2.0x DialogTitle {title_bounds:?} and dialog_close {close_bounds:?} must remain inside {dialog_bounds:?}"
    );
    save_if_requested(&ui, "p74-compound-2x-dialog-open.png");
}

#[test]
fn compound_short_viewport_2x_scale_dialog_and_alert_footer_reachability() {
    let mut ui = mount_source_with_env(
        "p74-short-2x.fret",
        short_viewport_2x_source(),
        SHORT_VIEWPORT_SIZE,
        Direction::Ltr,
        2.0,
    );
    let viewport = Rect::new(
        0.0,
        0.0,
        SHORT_VIEWPORT_SIZE[0] as f32,
        SHORT_VIEWPORT_SIZE[1] as f32,
    );

    // 1. Short-viewport (480x320) 2.0x Dialog scrolls to reveal and activate DialogFooter action.
    let dialog_content = keyed(&ui, "cmp_dialog_content");
    let dialog_cancel = keyed(&ui, "cmp_dialog_cancel");
    click_key(&mut ui, "open_short_dialog_btn");
    let dialog_open_path = mounted_path(&ui, "dialog_open");
    assert_eq!(ui.store.get(dialog_open_path), Some(&UiValue::Bool(true)));
    assert!(ui.tree.layer_surface(dialog_content).is_some());

    let dialog_bounds = ui.tree.visual_bounds(dialog_content).unwrap();
    assert!(
        rect_contains(viewport, dialog_bounds, 0.5),
        "480x320 2.0x Dialog {dialog_bounds:?} must remain clamped inside {viewport:?}"
    );
    let dialog_scroll = find_scroll_view(&ui.tree, dialog_content)
        .expect("DialogContent must own an inner ScrollView");
    let dialog_max_y = ui.tree.scroll_limit(dialog_scroll)[1];
    assert!(
        dialog_max_y > 0.0,
        "480x320 2.0x Dialog inner scroll_view must have positive vertical scroll range, got {:?}",
        ui.tree.scroll_limit(dialog_scroll)
    );
    let _ = ui
        .tree
        .set_scroll_offset(dialog_scroll, [0.0, dialog_max_y]);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(
        ui.tree.scroll_offset(dialog_scroll)[1] >= dialog_max_y - 1.0,
        "Dialog scroll_view must reach bottom offset {dialog_max_y}, got {:?}",
        ui.tree.scroll_offset(dialog_scroll)
    );
    let dialog_scroll_rect = ui.tree.visual_bounds(dialog_scroll).unwrap();
    let cancel_rect = ui.tree.visual_bounds(dialog_cancel).unwrap();
    assert!(
        rect_contains(viewport, cancel_rect, 1.0)
            && rect_contains(dialog_scroll_rect, cancel_rect, 1.0),
        "scrolled DialogFooter cancel button {cancel_rect:?} must be visible inside scroll viewport {dialog_scroll_rect:?} and {viewport:?}"
    );
    click_key(&mut ui, "cmp_dialog_cancel");
    assert_eq!(
        ui.store.get(dialog_open_path),
        Some(&UiValue::Bool(false)),
        "clicking scrolled DialogFooter cancel button must close Dialog"
    );
    assert!(ui.tree.layer_surface(dialog_content).is_none());

    // 2. Short-viewport (480x320) 2.0x AlertDialog scrolls to reveal and activate AlertDialogFooter.
    let alert_content = keyed(&ui, "short_alert_content");
    let alert_cancel = keyed(&ui, "short_alert_cancel");
    click_key(&mut ui, "open_short_alert_btn");
    let alert_open_path = mounted_path(&ui, "alert_open");
    assert_eq!(ui.store.get(alert_open_path), Some(&UiValue::Bool(true)));
    assert!(ui.tree.layer_surface(alert_content).is_some());

    let alert_bounds = ui.tree.visual_bounds(alert_content).unwrap();
    assert!(
        rect_contains(viewport, alert_bounds, 0.5),
        "480x320 2.0x AlertDialog {alert_bounds:?} must remain clamped inside {viewport:?}"
    );
    let alert_scroll = find_scroll_view(&ui.tree, alert_content)
        .expect("AlertDialogContent must own an inner ScrollView");
    let alert_max_y = ui.tree.scroll_limit(alert_scroll)[1];
    assert!(
        alert_max_y > 0.0,
        "480x320 2.0x AlertDialog inner scroll_view must have positive vertical scroll range, got {:?}",
        ui.tree.scroll_limit(alert_scroll)
    );
    let _ = ui.tree.set_scroll_offset(alert_scroll, [0.0, alert_max_y]);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(
        ui.tree.scroll_offset(alert_scroll)[1] >= alert_max_y - 1.0,
        "AlertDialog scroll_view must reach bottom offset {alert_max_y}, got {:?}",
        ui.tree.scroll_offset(alert_scroll)
    );
    let alert_scroll_rect = ui.tree.visual_bounds(alert_scroll).unwrap();
    let alert_cancel_rect = ui.tree.visual_bounds(alert_cancel).unwrap();
    assert!(
        rect_contains(viewport, alert_cancel_rect, 1.0)
            && rect_contains(alert_scroll_rect, alert_cancel_rect, 1.0),
        "scrolled AlertDialogFooter cancel button {alert_cancel_rect:?} must be visible inside scroll viewport {alert_scroll_rect:?} and {viewport:?}"
    );
    click_key(&mut ui, "short_alert_cancel");
    assert_eq!(
        ui.store.get(alert_open_path),
        Some(&UiValue::Bool(false)),
        "clicking scrolled AlertDialogFooter cancel button must close AlertDialog"
    );
    assert!(ui.tree.layer_surface(alert_content).is_none());
}
