use std::{path::PathBuf, time::Duration};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton, PointerId,
    UiTree, WakeDemand,
    behaviors::PlacementSide,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
    semantics::{HasPopup, SemanticsFlags, SemanticsRole},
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

const SPECIMEN_SIZE: [u32; 2] = [920, 560];
const COMPACT_VIEWPORT_SIZE: [u32; 2] = [480, 320];

fn anatomy_specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Button,
    Card,
    ContextMenuCheckboxItem,
    ContextMenuContent,
    ContextMenuGroup,
    ContextMenuItem,
    ContextMenuLabel,
    ContextMenuRadioGroup,
    ContextMenuRadioItem,
    ContextMenuRoot,
    ContextMenuSeparator,
    ContextMenuShortcut,
    ContextMenuSub,
    ContextMenuSubContent,
    ContextMenuSubTrigger,
    ContextMenuTrigger,
    DropdownMenuArrow,
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuGroup,
    DropdownMenuItem,
    DropdownMenuLabel,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuRoot,
    DropdownMenuSeparator,
    DropdownMenuShortcut,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
    {theme_import},
}} from "@fret_ui/app"

import {{ Icons }} from "@fret_ui/icons"

export component Main() {{
    state dropdown_open: Bool = false
    state context_open: Bool = false
    state show_status: Bool = true
    state show_activity: Bool = false
    state position: String = "bottom"
    state bookmarks: Bool = true
    state person: String = "pedro"

    col(
        w: 920dp,
        h: 560dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr], gap: 16dp) {{
            Card(w: 100%, h: 100%, title: "DropdownMenu", show_footer: false) {{
                DropdownMenuRoot(
                    key: "dd_root",
                    open <=> dropdown_open,
                    side: .Bottom,
                    align: .Start,
                    show_arrow: true,
                ) {{
                    DropdownMenuTrigger(key: "dd_trig", attached: true) {{
                        Button(key: "dd_btn", label: "Open menu", variant: .Outline)
                    }}
                    DropdownMenuContent(key: "dd_content") {{
                        fill arrow {{
                            DropdownMenuArrow()
                        }}
                        DropdownMenuLabel(key: "dd_label", label: "My Account")
                        DropdownMenuGroup() {{
                            DropdownMenuItem(key: "dd_profile", label: "Profile", icon: $Icons.edit) {{
                                DropdownMenuShortcut(key: "dd_shortcut", chord: "Shift+Ctrl+P")
                            }}
                            DropdownMenuItem(key: "dd_settings", label: "Settings", icon: $Icons.settings, shortcut: "Ctrl+S")
                        }}
                        DropdownMenuSeparator()
                        DropdownMenuCheckboxItem(key: "dd_status", label: "Status Bar", checked <=> show_status)
                        DropdownMenuCheckboxItem(key: "dd_activity", label: "Activity Bar", checked <=> show_activity, disabled: true)
                        DropdownMenuSeparator()
                        DropdownMenuRadioGroup(value: position) {{
                            DropdownMenuRadioItem(key: "dd_top", value: "top", label: "Top") {{
                                on select => set position = "top"
                            }}
                            DropdownMenuRadioItem(key: "dd_bottom", value: "bottom", label: "Bottom") {{
                                on select => set position = "bottom"
                            }}
                        }}
                        DropdownMenuSeparator()
                        DropdownMenuSub(key: "dd_sub") {{
                            DropdownMenuSubTrigger(key: "dd_sub_trig", label: "Invite users", inset: true)
                            DropdownMenuSubContent(key: "dd_sub_content") {{
                                DropdownMenuItem(key: "dd_sub_email", label: "Email")
                                DropdownMenuItem(key: "dd_sub_msg", label: "Message")
                            }}
                        }}
                        DropdownMenuSeparator()
                        DropdownMenuItem(
                            key: "dd_logout",
                            label: "Log out",
                            variant: .Destructive,
                            shortcut: "Shift+Ctrl+Q",
                        )
                    }}
                }}
            }}

            Card(w: 100%, h: 100%, title: "ContextMenu", show_footer: false) {{
                ContextMenuRoot(key: "ctx_root", open <=> context_open) {{
                    ContextMenuTrigger(key: "ctx_trig", attached: true) {{
                        col(
                            key: "ctx_box",
                            w: 100%,
                            h: 220dp,
                            align_x: .center,
                            align_y: .center,
                            radius: $AppTokens.radius.md,
                            border: {{ width: 1px, style: .dashed, color: $AppTokens.border.default }},
                            bg: $AppTokens.surface.elevated,
                        ) {{
                            text("Right click here", color: $AppTokens.text.secondary, selectable: false)
                        }}
                    }}
                    ContextMenuContent(key: "ctx_content") {{
                        ContextMenuGroup() {{
                            ContextMenuItem(key: "ctx_back", label: "Back", inset: true) {{
                                ContextMenuShortcut(chord: "Ctrl+[")
                            }}
                            ContextMenuItem(key: "ctx_reload", label: "Reload", inset: true, shortcut: "Ctrl+R")
                        }}
                        ContextMenuSub(key: "ctx_sub") {{
                            ContextMenuSubTrigger(key: "ctx_sub_trig", label: "More Tools", inset: true)
                            ContextMenuSubContent(key: "ctx_sub_content") {{
                                ContextMenuItem(key: "ctx_save", label: "Save Page...")
                                ContextMenuItem(key: "ctx_dev", label: "Developer Tools")
                            }}
                        }}
                        ContextMenuSeparator()
                        ContextMenuCheckboxItem(key: "ctx_bm", label: "Show Bookmarks", checked <=> bookmarks)
                        ContextMenuSeparator()
                        ContextMenuLabel(label: "People", inset: true)
                        ContextMenuRadioGroup(value: person) {{
                            ContextMenuRadioItem(key: "ctx_pedro", value: "pedro", label: "Pedro Duarte") {{
                                on select => set person = "pedro"
                            }}
                            ContextMenuRadioItem(key: "ctx_colm", value: "colm", label: "Colm Tuite") {{
                                on select => set person = "colm"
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

fn rtl_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuShortcut,
    DropdownMenuSub,
    DropdownMenuSubContent,
    DropdownMenuSubTrigger,
    DropdownMenuTrigger,
    dark,
} from "@fret_ui/app"

export component Main() {
    state open: Bool = false
    col(
        w: 920dp,
        h: 560dp,
        pad: 40dp,
        align_x: .start,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        DropdownMenuRoot(key: "rtl_root", open <=> open, side: .Bottom, align: .Start) {
            DropdownMenuTrigger(key: "rtl_trig", attached: true) {
                Button(key: "rtl_btn", label: "Open RTL menu", variant: .Outline)
            }
            DropdownMenuContent(key: "rtl_content") {
                DropdownMenuItem(key: "rtl_item", label: "Workspace", inset: true) {
                    DropdownMenuShortcut(key: "rtl_kbd", chord: "Ctrl+K")
                }
                DropdownMenuSub(key: "rtl_sub") {
                    DropdownMenuSubTrigger(key: "rtl_sub_trig", label: "Share", inset: true)
                    DropdownMenuSubContent(key: "rtl_sub_content") {
                        DropdownMenuItem(key: "rtl_sub_item", label: "Copy Link")
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn compact_2x_specimen_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Button,
    DropdownMenuCheckboxItem,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuLabel,
    DropdownMenuRoot,
    DropdownMenuSeparator,
    DropdownMenuTrigger,
    dark,
} from "@fret_ui/app"

action deleted()

export component Main() {
    state open: Bool = false
    state opt_a: Bool = true
    state delete_hits: Int = 0
    col(
        w: 480dp,
        h: 320dp,
        pad: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        DropdownMenuRoot(key: "compact_root", open <=> open, side: .Bottom, align: .Start) {
            DropdownMenuTrigger(attached: true) {
                Button(key: "compact_btn", label: "Actions", variant: .Outline)
            }
            DropdownMenuContent(key: "compact_content") {
                DropdownMenuLabel(label: "Workspace")
                DropdownMenuItem(key: "c1", label: "New File")
                DropdownMenuItem(key: "c2", label: "Open Recent")
                DropdownMenuItem(key: "c3", label: "Save Workspace")
                DropdownMenuItem(key: "c4", label: "Export Bundle")
                DropdownMenuCheckboxItem(key: "c5", label: "Auto Save", checked <=> opt_a)
                DropdownMenuSeparator()
                DropdownMenuItem(key: "c6", label: "Preferences")
                DropdownMenuItem(key: "c7", label: "Keyboard Shortcuts")
                DropdownMenuItem(key: "c8", label: "Extensions")
                DropdownMenuSeparator()
                DropdownMenuItem(key: "c_delete", label: "Delete Workspace", variant: .Destructive) {
                    on select => {
                        set delete_hits = delete_hits + 1
                        emit deleted()
                    }
                }
            }
        }
    }
}
"#
    .to_owned()
}

fn standalone_variants_specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuRoot,
    DropdownMenuTrigger,
    {theme_import},
}} from "@fret_ui/app"

export component Main() {{
    state solid_open: Bool = false
    state destructive_open: Bool = false
    col(
        w: 640dp,
        h: 320dp,
        pad: 24dp,
        gap: 20dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        row(gap: 24dp, align_y: .center) {{
            DropdownMenuRoot(key: "solid_root", open <=> solid_open, side: .Bottom, align: .Start) {{
                DropdownMenuTrigger(key: "solid_trig", label: "Publish", variant: .Solid)
                DropdownMenuContent(key: "solid_content") {{
                    DropdownMenuItem(key: "solid_item", label: "Release Now")
                }}
            }}
            DropdownMenuRoot(key: "dest_root", open <=> destructive_open, side: .Bottom, align: .Start) {{
                DropdownMenuTrigger(key: "dest_trig", label: "Danger", variant: .DestructiveSolid)
                DropdownMenuContent(key: "dest_content") {{
                    DropdownMenuItem(key: "dest_item", label: "Purge", variant: .Destructive)
                }}
            }}
        }}
    }}
}}
"#
    )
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
    .expect("mount compound menus specimen");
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

fn wrapped_button(ui: &FretTester, key: &str) -> NodeId {
    let outer = keyed(ui, key);
    ui.tree
        .find_by_key(outer, "button")
        .unwrap_or_else(|| panic!("wrapped Button `{key}` must contain inner PressButton trigger"))
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    let rect = ui.tree.visual_bounds(keyed(ui, key)).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn click_key(ui: &mut FretTester, key: &str) {
    let pt = center_of(ui, key);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
}

fn right_click_point(ui: &mut FretTester, pt: [f32; 2]) {
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Down(PointerButton::Secondary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Secondary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
}

fn move_pointer(ui: &mut FretTester, from: [f32; 2], to: [f32; 2]) {
    let delta = [to[0] - from[0], to[1] - from[1]];
    ui.dispatch(PointerPhase::Move(delta).at(PointerId::Mouse, to));
    ui.pump(Duration::ZERO).unwrap();
}

fn press_key(ui: &mut FretTester, key: KeyCode) {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    ui.pump_until_settled().unwrap();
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
    let [img_w, img_h] = capture.image.size();
    let x0 = ((panel.x + 2.0).floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = ((panel.y + 2.0).floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((panel.x + panel.width - 2.0).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((panel.y + panel.height - 2.0).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(
        x1 > x0 + 4 && y1 > y0 + 4,
        "{context}: empty panel rect {panel:?}"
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
    assert!(
        contrast_ratio(max_luma, min_luma) >= 2.0,
        "{context}: panel rect {panel:?} looks flat/blank"
    );
    if let (Some(name), Some(dir)) = (capture_name, std::env::var_os("FRET_P78_CAPTURE_DIR")) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
    capture
}

fn assert_parked(ui: &mut FretTester, context: &str) {
    let _ = ui.pump_until_settled().unwrap();
    ui.tree.admit_anim_frame_requests(ui.root());
    let idle = ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        idle.wake,
        WakeDemand::Parked,
        "{context}: settled menu scene must park WakeDemand; wake sources: {:?}",
        ui.tree
            .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
    );
    for _ in 0..4 {
        let frame = ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(
            frame.wake,
            WakeDemand::Parked,
            "{context}: parked menu scene woke unexpectedly"
        );
        assert!(
            !frame.repainted,
            "{context}: parked menu scene must not repaint"
        );
    }
}

fn sample_region_max_contrast(capture: &Capture, rect: Rect, bg_luma: f32) -> f32 {
    let [img_w, img_h] = capture.image.size();
    let x0 = (rect.x.floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = (rect.y.floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((rect.x + rect.width).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((rect.y + rect.height).ceil() as i32).clamp(0, img_h as i32) as u32;
    assert!(x1 > x0 && y1 > y0, "empty sample rect {rect:?}");
    let mut best = 1.0_f32;
    for y in y0..y1 {
        for x in x0..x1 {
            let luma = pixel_luminance(capture.image.pixel(x, y).unwrap());
            best = best.max(contrast_ratio(luma, bg_luma));
        }
    }
    best
}

fn sample_blank_fill_luma(capture: &Capture, rect: Rect) -> f32 {
    let [img_w, img_h] = capture.image.size();
    // Sample a narrow top-interior strip (free of centered text/icons and 1px outer border).
    let x0 = ((rect.x + 4.0).floor() as i32).clamp(0, img_w as i32) as u32;
    let x1 = ((rect.x + rect.width - 4.0).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y = ((rect.y + 3.0).floor() as i32).clamp(0, img_h as i32 - 1) as u32;
    assert!(x1 > x0, "empty blank-fill strip for {rect:?}");
    let mut lumas: Vec<f32> = (x0..x1)
        .map(|x| pixel_luminance(capture.image.pixel(x, y).unwrap()))
        .collect();
    lumas.sort_by(f32::total_cmp);
    lumas[lumas.len() / 2]
}

fn region_has_destructive_hue(capture: &Capture, rect: Rect, bg_luma: f32) -> bool {
    let [img_w, img_h] = capture.image.size();
    let x0 = (rect.x.floor() as i32).clamp(0, img_w as i32) as u32;
    let y0 = (rect.y.floor() as i32).clamp(0, img_h as i32) as u32;
    let x1 = ((rect.x + rect.width).ceil() as i32).clamp(0, img_w as i32) as u32;
    let y1 = ((rect.y + rect.height).ceil() as i32).clamp(0, img_h as i32) as u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = capture.image.pixel(x, y).unwrap();
            let luma = pixel_luminance(pixel);
            if contrast_ratio(luma, bg_luma) >= 2.0
                && pixel[0] as i32 - pixel[1] as i32 >= 25
                && pixel[0] as i32 - pixel[2] as i32 >= 25
            {
                return true;
            }
        }
    }
    false
}

#[test]
fn compound_menus_light_dark_high_contrast_anatomy_and_captures() {
    for (theme_import, theme_name, dd_png, ctx_png) in [
        ("light", "light", "menus-light.png", None),
        (
            "dark",
            "dark",
            "menus-dark.png",
            Some("context-menu-dark.png"),
        ),
        ("high_contrast", "high_contrast", "menus-hc.png", None),
    ] {
        let mut ui = mount_source_with_env(
            &format!("p78-{theme_name}.fret"),
            anatomy_specimen_source(theme_import, theme_name),
            SPECIMEN_SIZE,
            Direction::Ltr,
            1.0,
        );
        let dd_btn = wrapped_button(&ui, "dd_btn");
        let dd_content = keyed(&ui, "dd_content");
        let dd_sem = ui.tree.semantic_node(dd_btn).unwrap();
        assert_eq!(dd_sem.role, SemanticsRole::Button);
        assert_eq!(dd_sem.has_popup, Some(HasPopup::Menu));

        click_key(&mut ui, "dd_btn");
        assert!(ui.tree.layer_surface(dd_content).is_some());
        // Verify WakeDemand parks cleanly WHILE the menu is OPEN too.
        assert_parked(&mut ui, &format!("{theme_name} open DropdownMenu"));
        assert!(
            ui.tree
                .semantic_node(keyed(&ui, "dd_status"))
                .unwrap()
                .flags
                .contains(SemanticsFlags::CHECKED)
        );
        assert!(
            ui.tree
                .semantic_node(keyed(&ui, "dd_bottom"))
                .unwrap()
                .flags
                .contains(SemanticsFlags::CHECKED)
        );
        let dd_rect = ui.tree.visual_bounds(dd_content).unwrap();
        let status_rect = ui.tree.visual_bounds(keyed(&ui, "dd_status")).unwrap();
        let top_radio_rect = ui.tree.visual_bounds(keyed(&ui, "dd_top")).unwrap();
        let radio_rect = ui.tree.visual_bounds(keyed(&ui, "dd_bottom")).unwrap();
        let logout_rect = ui.tree.visual_bounds(keyed(&ui, "dd_logout")).unwrap();
        let capture = capture_and_verify_panel(
            &ui,
            SPECIMEN_SIZE,
            dd_rect,
            Some(dd_png),
            &format!("{theme_name} DropdownMenu"),
        );
        // Sample indicator, blank interior fill, label text, and destructive hue regions separately!
        let status_fill = sample_blank_fill_luma(&capture, status_rect);
        let status_indicator = Rect {
            x: status_rect.x + 8.0,
            y: status_rect.y + 4.0,
            width: 22.0,
            height: status_rect.height - 8.0,
        };
        let status_label = Rect {
            x: status_rect.x + 34.0,
            y: status_rect.y + 4.0,
            width: 90.0,
            height: status_rect.height - 8.0,
        };
        assert!(
            sample_region_max_contrast(&capture, status_indicator, status_fill) >= 3.0,
            "{theme_name}: checked checkbox indicator region contrast too low"
        );
        assert!(
            sample_region_max_contrast(&capture, status_label, status_fill) >= 4.5,
            "{theme_name}: checkbox label text contrast too low"
        );

        let radio_fill = sample_blank_fill_luma(&capture, radio_rect);
        let radio_indicator = Rect {
            x: radio_rect.x + 8.0,
            y: radio_rect.y + 4.0,
            width: 22.0,
            height: radio_rect.height - 8.0,
        };
        let radio_label = Rect {
            x: radio_rect.x + 34.0,
            y: radio_rect.y + 4.0,
            width: 70.0,
            height: radio_rect.height - 8.0,
        };
        assert!(
            sample_region_max_contrast(&capture, radio_indicator, radio_fill) >= 3.0,
            "{theme_name}: checked radio dot indicator region contrast too low"
        );
        assert!(
            sample_region_max_contrast(&capture, radio_label, radio_fill) >= 4.5,
            "{theme_name}: checked radio label text contrast too low"
        );

        let unchecked_fill = sample_blank_fill_luma(&capture, top_radio_rect);
        let unchecked_indicator = Rect {
            x: top_radio_rect.x + 8.0,
            y: top_radio_rect.y + 4.0,
            width: 22.0,
            height: top_radio_rect.height - 8.0,
        };
        assert!(
            sample_region_max_contrast(&capture, unchecked_indicator, unchecked_fill) < 1.3,
            "{theme_name}: unchecked radio indicator region must remain blank"
        );

        let logout_fill = sample_blank_fill_luma(&capture, logout_rect);
        let logout_label = Rect {
            x: logout_rect.x + 8.0,
            y: logout_rect.y + 4.0,
            width: 85.0,
            height: logout_rect.height - 8.0,
        };
        assert!(
            sample_region_max_contrast(&capture, logout_label, logout_fill) >= 4.5,
            "{theme_name}: destructive label ink contrast too low"
        );
        assert!(
            region_has_destructive_hue(&capture, logout_label, logout_fill),
            "{theme_name}: destructive label text must render with red destructive hue"
        );

        press_key(&mut ui, KeyCode::Escape);
        assert!(ui.tree.layer_surface(dd_content).is_none());

        if let Some(ctx_name) = ctx_png {
            let ctx_box_pt = center_of(&ui, "ctx_box");
            right_click_point(&mut ui, ctx_box_pt);
            let ctx_content = keyed(&ui, "ctx_content");
            assert!(ui.tree.layer_surface(ctx_content).is_some());
            assert_parked(&mut ui, "dark open ContextMenu");
            let ctx_rect = ui.tree.visual_bounds(ctx_content).unwrap();
            let _ = capture_and_verify_panel(
                &ui,
                SPECIMEN_SIZE,
                ctx_rect,
                Some(ctx_name),
                "dark ContextMenu",
            );
            press_key(&mut ui, KeyCode::Escape);
            assert!(ui.tree.layer_surface(ctx_content).is_none());
        }
        assert_parked(&mut ui, theme_name);
    }
}

#[test]
fn compound_menus_standalone_solid_and_destructive_trigger_open_contrast_across_themes() {
    let size = [640, 320];
    for (theme_import, theme_name) in [
        ("light", "light"),
        ("dark", "dark"),
        ("high_contrast", "high_contrast"),
    ] {
        let mut ui = mount_source_with_env(
            &format!("p78-solid-{theme_name}.fret"),
            standalone_variants_specimen_source(theme_import, theme_name),
            size,
            Direction::Ltr,
            1.0,
        );
        for (trig_key, content_key, variant_name, save_open_png) in [
            (
                "solid_trig",
                "solid_content",
                "Solid",
                Some(format!("menus-solid-open-{theme_name}.png")),
            ),
            ("dest_trig", "dest_content", "DestructiveSolid", None),
        ] {
            let trig_rect = ui.tree.visual_bounds(keyed(&ui, trig_key)).unwrap();
            let label_rect = Rect {
                x: trig_rect.x + 8.0,
                y: trig_rect.y + 4.0,
                width: (trig_rect.width - 34.0).max(12.0),
                height: trig_rect.height - 8.0,
            };
            let chevron_rect = Rect {
                x: trig_rect.x + trig_rect.width - 30.0,
                y: trig_rect.y + 4.0,
                width: 24.0,
                height: trig_rect.height - 8.0,
            };

            let closed = capture_gpu(&ui, size).unwrap();
            let closed_fill = sample_blank_fill_luma(&closed, trig_rect);
            let closed_text_c = sample_region_max_contrast(&closed, label_rect, closed_fill);
            let closed_chev_c = sample_region_max_contrast(&closed, chevron_rect, closed_fill);
            assert!(
                closed_text_c >= 4.5,
                "{theme_name} {variant_name} closed trigger label contrast {closed_text_c:.2} < 4.5"
            );
            assert!(
                closed_chev_c >= 3.0,
                "{theme_name} {variant_name} closed trigger chevron contrast {closed_chev_c:.2} < 3.0"
            );

            click_key(&mut ui, trig_key);
            assert!(ui.tree.layer_surface(keyed(&ui, content_key)).is_some());
            // Move pointer away so we measure pure `.open` state without hover.
            let trig_center = center_of(&ui, trig_key);
            move_pointer(&mut ui, trig_center, [4.0, 4.0]);
            ui.pump_until_settled().unwrap();

            let open = capture_gpu(&ui, size).unwrap();
            if let (Some(name), Some(dir)) = (
                save_open_png.as_deref(),
                std::env::var_os("FRET_P78_CAPTURE_DIR"),
            ) {
                let dir = PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                open.image.save_png(&dir.join(name)).unwrap();
            }
            let open_fill = sample_blank_fill_luma(&open, trig_rect);
            let open_text_c = sample_region_max_contrast(&open, label_rect, open_fill);
            let open_chev_c = sample_region_max_contrast(&open, chevron_rect, open_fill);
            assert!(
                open_text_c >= 4.5,
                "{theme_name} {variant_name} OPEN trigger label contrast {open_text_c:.2} < 4.5 (white-on-white regression!)"
            );
            assert!(
                open_chev_c >= 3.0,
                "{theme_name} {variant_name} OPEN trigger chevron contrast {open_chev_c:.2} < 3.0"
            );

            press_key(&mut ui, KeyCode::Escape);
            assert!(ui.tree.layer_surface(keyed(&ui, content_key)).is_none());
        }
        assert_parked(&mut ui, &format!("{theme_name} standalone variants"));
    }
}

#[test]
fn compound_menus_submenu_safe_corridor_and_nested_panel_capture() {
    for (theme_import, theme_name, save_png) in [
        ("light", "light", false),
        ("dark", "dark", true),
        ("high_contrast", "high_contrast", false),
    ] {
        let mut ui = mount_source_with_env(
            &format!("p78-corridor-{theme_name}.fret"),
            anatomy_specimen_source(theme_import, theme_name),
            SPECIMEN_SIZE,
            Direction::Ltr,
            1.0,
        );
        click_key(&mut ui, "dd_btn");
        let dd_content = keyed(&ui, "dd_content");
        let sub_trig = keyed(&ui, "dd_sub_trig");
        let sub_content = keyed(&ui, "dd_sub_content");
        assert!(ui.tree.layer_surface(dd_content).is_some());

        // Capture ordinary hover over `dd_profile` to compare against expanded submenu trigger.
        let profile_pt = center_of(&ui, "dd_profile");
        move_pointer(&mut ui, [8.0, 8.0], profile_pt);
        ui.pump_until_settled().unwrap();
        let hover_capture = capture_gpu(&ui, SPECIMEN_SIZE).unwrap();
        let profile_rect = ui.tree.visual_bounds(keyed(&ui, "dd_profile")).unwrap();
        let hover_fill = sample_blank_fill_luma(&hover_capture, profile_rect);

        let trig_pt = center_of(&ui, "dd_sub_trig");
        move_pointer(&mut ui, profile_pt, trig_pt);
        ui.pump(Duration::from_millis(180)).unwrap();
        ui.pump_until_settled().unwrap();
        assert!(
            ui.tree.layer_surface(sub_content).is_some(),
            "{theme_name}: hovering DropdownMenuSubTrigger must open nested DropdownMenuSubContent"
        );

        let sub_rect = ui.tree.visual_bounds(sub_content).unwrap();
        let logout_rect = ui.tree.visual_bounds(keyed(&ui, "dd_logout")).unwrap();
        let diag = [
            logout_rect.x + logout_rect.width - 8.0,
            logout_rect.y + logout_rect.height * 0.4,
        ];
        move_pointer(&mut ui, trig_pt, diag);
        ui.pump(Duration::from_millis(16)).unwrap();
        assert!(
            ui.tree.layer_surface(sub_content).is_some(),
            "{theme_name}: safe corridor must preserve open submenu across diagonal movement"
        );

        let sub_pt = center_of(&ui, "dd_sub_content");
        move_pointer(&mut ui, diag, sub_pt);
        ui.pump(Duration::from_millis(200)).unwrap();
        ui.pump_until_settled().unwrap();
        assert!(ui.tree.layer_surface(sub_content).is_some());

        let open_capture = capture_and_verify_panel(
            &ui,
            SPECIMEN_SIZE,
            sub_rect,
            save_png.then_some("menus-submenu-corridor.png"),
            &format!("{theme_name} nested DropdownMenuSubContent corridor"),
        );

        // Verify expanded submenu trigger is visually distinct from ordinary hover (fill or border cue).
        let sub_trig_rect = ui.tree.visual_bounds(sub_trig).unwrap();
        let expanded_fill = sample_blank_fill_luma(&open_capture, sub_trig_rect);
        let top_border_x = (sub_trig_rect.x + sub_trig_rect.width * 0.5) as u32;
        let top_border_y = sub_trig_rect.y.round() as u32;
        let hover_border_y = profile_rect.y.round() as u32;
        let expanded_border_luma = pixel_luminance(
            open_capture
                .image
                .pixel(top_border_x, top_border_y)
                .unwrap(),
        );
        let hover_border_luma = pixel_luminance(
            hover_capture
                .image
                .pixel(top_border_x, hover_border_y)
                .unwrap(),
        );
        assert!(
            (expanded_fill - hover_fill).abs() > 0.015
                || (expanded_border_luma - hover_border_luma).abs() > 0.03,
            "{theme_name}: expanded submenu trigger (fill={expanded_fill:.3}, border={expanded_border_luma:.3}) must be distinct from ordinary hover (fill={hover_fill:.3}, border={hover_border_luma:.3})"
        );

        // Negative control: moving outside the safe corridor onto `dd_profile` and waiting > 160ms closes submenu!
        move_pointer(
            &mut ui,
            sub_pt,
            [profile_rect.x + 12.0, profile_rect.y + 10.0],
        );
        ui.pump(Duration::from_millis(220)).unwrap();
        ui.pump_until_settled().unwrap();
        assert!(
            ui.tree.layer_surface(sub_content).is_none(),
            "{theme_name}: moving outside safe corridor > 160ms must close submenu"
        );

        // Reopen submenu via hover, then press Escape with stationary pointer -> closes and stays closed!
        move_pointer(
            &mut ui,
            [profile_rect.x + 12.0, profile_rect.y + 10.0],
            trig_pt,
        );
        ui.pump(Duration::from_millis(180)).unwrap();
        ui.pump_until_settled().unwrap();
        assert!(ui.tree.layer_surface(sub_content).is_some());
        press_key(&mut ui, KeyCode::Escape);
        assert!(ui.tree.layer_surface(sub_content).is_none());
        assert!(ui.tree.layer_surface(dd_content).is_some());
        assert_eq!(ui.tree.focused(), Some(sub_trig));
        ui.pump(Duration::from_millis(250)).unwrap();
        ui.pump_until_settled().unwrap();
        assert!(
            ui.tree.layer_surface(sub_content).is_none(),
            "{theme_name}: Escape with stationary pointer on subtrigger must keep submenu closed"
        );
        press_key(&mut ui, KeyCode::Escape);
        assert!(ui.tree.layer_surface(dd_content).is_none());
        assert_parked(&mut ui, &format!("{theme_name} submenu corridor"));
    }
}

#[test]
fn compound_menus_rtl_alignment_and_ltr_shortcuts() {
    let mut ui = mount_source_with_env(
        "p78-rtl.fret",
        rtl_specimen_source(),
        SPECIMEN_SIZE,
        Direction::Rtl,
        1.0,
    );
    click_key(&mut ui, "rtl_btn");
    let trig_rect = ui.tree.visual_bounds(keyed(&ui, "rtl_btn")).unwrap();
    let panel = keyed(&ui, "rtl_content");
    let panel_rect = ui.tree.visual_bounds(panel).unwrap();
    assert!(
        ((panel_rect.x + panel_rect.width) - (trig_rect.x + trig_rect.width)).abs() <= 1.5,
        "RTL menu must align right edges: trig={trig_rect:?} panel={panel_rect:?}"
    );
    assert_eq!(
        ui.tree.resolved_layout_direction(keyed(&ui, "rtl_kbd")),
        Direction::Ltr
    );

    let sub_trig = keyed(&ui, "rtl_sub_trig");
    assert!(ui.tree.set_focus_in(ui.root(), sub_trig));
    press_key(&mut ui, KeyCode::Arrow(NavDirection::Left));
    let sub_content = keyed(&ui, "rtl_sub_content");
    assert!(ui.tree.layer_surface(sub_content).is_some());
    assert_eq!(
        ui.tree.layer_placement(sub_content).unwrap().side,
        PlacementSide::Left
    );
    let sub_trig_rect = ui.tree.visual_bounds(sub_trig).unwrap();
    let sub_rect = ui.tree.visual_bounds(sub_content).unwrap();
    assert!(
        sub_rect.x < panel_rect.x && sub_rect.x + sub_rect.width <= sub_trig_rect.x + 2.0,
        "RTL submenu must open to the left of parent panel: parent={panel_rect:?} sub_trig={sub_trig_rect:?} sub={sub_rect:?}"
    );
    let _ = capture_and_verify_panel(
        &ui,
        SPECIMEN_SIZE,
        sub_rect,
        Some("menus-rtl.png"),
        "RTL DropdownMenu + SubContent",
    );

    press_key(&mut ui, KeyCode::Escape);
    press_key(&mut ui, KeyCode::Escape);
    assert_parked(&mut ui, "RTL DropdownMenu");
}

#[test]
fn compound_menus_2x_text_scale_compact_viewport_scroll() {
    let mut ui = mount_source_with_env(
        "p78-2x.fret",
        compact_2x_specimen_source(),
        COMPACT_VIEWPORT_SIZE,
        Direction::Ltr,
        2.0,
    );
    let open_path = mounted_path(&ui, "open");
    click_key(&mut ui, "compact_btn");
    assert_eq!(ui.store.get(open_path), Some(&UiValue::Bool(true)));
    let content = keyed(&ui, "compact_content");
    let panel_rect = ui.tree.visual_bounds(content).unwrap();
    assert!(
        panel_rect.x >= 0.0
            && panel_rect.y >= 0.0
            && panel_rect.x + panel_rect.width <= COMPACT_VIEWPORT_SIZE[0] as f32 + 1.0
            && panel_rect.y + panel_rect.height <= COMPACT_VIEWPORT_SIZE[1] as f32 + 1.0,
        "2.0x compact DropdownMenuContent {panel_rect:?} must clamp inside {COMPACT_VIEWPORT_SIZE:?}"
    );
    let scroll = find_scroll_view(&ui.tree, content)
        .expect("DropdownMenuContent must own an inner bounded ScrollView");
    let max_y = ui.tree.scroll_limit(scroll)[1];
    assert!(
        max_y > 0.0,
        "2.0x compact DropdownMenuContent must have positive vertical scroll range"
    );
    // Drive real mouse wheel input over the ScrollView until reaching the final item.
    let scroll_rect = ui.tree.visual_bounds(scroll).unwrap();
    let wheel_pt = [
        scroll_rect.x + scroll_rect.width * 0.5,
        scroll_rect.y + scroll_rect.height * 0.5,
    ];
    move_pointer(&mut ui, [4.0, 4.0], wheel_pt);
    for _ in 0..16 {
        if ui.tree.scroll_offset(scroll)[1] >= max_y - 1.0 {
            break;
        }
        let _ = ui.dispatch(InputEvent::Wheel {
            id: PointerId::Mouse,
            point: wheel_pt,
            delta: [0.0, 120.0],
            modifiers: Modifiers::default(),
        });
        ui.pump(Duration::from_millis(16)).unwrap();
    }
    ui.pump_until_settled().unwrap();
    assert!(
        ui.tree.scroll_offset(scroll)[1] > 0.0,
        "real wheel input must scroll 2.0x compact DropdownMenuContent"
    );
    let delete_node = keyed(&ui, "c_delete");
    let delete_rect = ui.tree.visual_bounds(delete_node).unwrap();
    assert!(
        delete_rect.y >= scroll_rect.y - 1.0
            && delete_rect.y + delete_rect.height <= scroll_rect.y + scroll_rect.height + 2.0,
        "final destructive item {delete_rect:?} must scroll into viewport {scroll_rect:?}"
    );
    let _ = capture_and_verify_panel(
        &ui,
        COMPACT_VIEWPORT_SIZE,
        panel_rect,
        Some("menus-2x-compact.png"),
        "480x320 2.0x scrolled DropdownMenuContent",
    );
    // Activate the scrolled final item via real mouse click and verify it commits & closes!
    let delete_hits_path = mounted_path(&ui, "delete_hits");
    click_key(&mut ui, "c_delete");
    assert_eq!(ui.store.get(delete_hits_path), Some(&UiValue::I64(1)));
    assert_eq!(ui.store.get(open_path), Some(&UiValue::Bool(false)));
    assert_parked(&mut ui, "compact 2.0x DropdownMenu");
}
