use super::*;

fn app_gallery_source(theme: &str) -> String {
    format!(
        r#"@fret(1)

import {{ Gallery }} from "@fret_ui/app/gallery"
import {{ {theme} }} from "@fret_ui/app/themes"

export component Scene() {{
    Gallery(w: 100%, h: 100%) @theme(apply: {theme})
}}
"#
    )
}

fn collect_property_rows(ui: &FretTester) -> Vec<NodeId> {
    ui.mounted()
        .unwrap()
        .live_nodes()
        .filter(|&id| {
            matches!(ui.mounted().unwrap().part(id), Some("property" | "vector"))
                && ui.tree.is_painted(id)
        })
        .collect()
}

#[test]
fn studio_gallery_property_rows_never_overlap_across_viewports_themes_and_text_scales() {
    CraftMatrix::new(&[
        MatrixCase::new([672, 560]),
        MatrixCase::new([1220, 860]),
        MatrixCase::new([672, 560]).text_scale(2.0),
    ])
    .run(
        &[("Light", true), ("Dark", false), ("HighContrast", false)],
        |palette, _| {
            format!(
                r#"@fret(1)

import {{ Gallery }} from "@fret_ui/studio/gallery"

export component Scene() {{
    Gallery(w: $view.w, h: $view.h, palette: .{palette})
}}
"#
            )
        },
        |capture_narrow, case, mut ui, label| {
            let MatrixCase {
                viewport,
                text_scale: scale,
                ..
            } = case;
            let track_label = required_text(&ui, "Tracks");
            let ruler = ui.tree.parent(track_label).unwrap();
            let [_, ruler_track]: [_; 2] = ui.tree.children(ruler).try_into().unwrap();
            let asset_grid = only(&ui, Finder::Key("grid"));
            assert_layout_with_clip_exceptions(
                &mut ui,
                viewport,
                scale,
                label,
                |tree, node, container, [_, top, _, bottom]| {
                    // Ruler ticks may extend horizontally beyond the track at either end.
                    if container == ruler_track
                        && tree.parent(node) == Some(ruler_track)
                        && top == 0.0
                        && bottom == 0.0
                    {
                        return true;
                    }
                    if viewport != [672, 560] || scale != 2.0 {
                        return false;
                    }
                    // The tile previews clip the thumbnail icon and kind label within the tile.
                    tree.parent(container) == Some(asset_grid)
                        && tree.children(container).first().copied() == tree.parent(node)
                },
            );

            // Adjacent PropertyRow siblings inside the same parent must never overlap vertically.
            let rows = collect_property_rows(&ui);
            assert_eq!(rows.len(), 5, "{label}: expected all Studio property rows");
            for name in [
                "Position",
                "Focal length",
                "Tint",
                "Preview Mesh",
                "Source Mesh",
            ] {
                assert!(
                    ui.tree.node_ids().any(|node| {
                        ui.tree
                            .text_content(node)
                            .is_some_and(|text| text.as_str() == name)
                            && std::iter::successors(ui.tree.parent(node), |&parent| {
                                ui.tree.parent(parent)
                            })
                            .any(|parent| rows.contains(&parent))
                    }),
                    "{label}: missing property row {name}"
                );
            }
            for &row in &rows {
                required_bounds(&ui, row);
            }
            for (i, &a) in rows.iter().enumerate() {
                let pa = ui.tree.parent(a);
                let ba = required_bounds(&ui, a);
                for &b in &rows[i + 1..] {
                    if ui.tree.parent(b) == pa {
                        let bb = required_bounds(&ui, b);
                        assert!(
                            !rects_overlap(ba, bb, 0.5),
                            "{label}: sibling PropertyRows overlap: {ba:?} vs {bb:?}"
                        );
                    }
                }
            }

            let keyed = required_bounds(&ui, only(&ui, Finder::Key("keyframe-diamond")));
            let focal = required_bounds(&ui, required_text(&ui, "Focal length"));
            assert!(
                keyed.y + keyed.height <= focal.y + 0.25,
                "{label}: keyframe diamond ({keyed:?}) overlaps 'Focal length' ({focal:?})"
            );
            if *capture_narrow && scale == 2.0 {
                ui.pump(Duration::ZERO).unwrap();
                capture_fixture(&mut ui, "studio-gallery-narrow-2x.png");
            }
        },
    );
}

#[test]
fn app_gallery_craft_defaults_and_layout_hold_across_themes_directions_and_scales() {
    CraftMatrix::new(&[
        MatrixCase::new([1220, 860]),
        MatrixCase::new([672, 560]),
        MatrixCase::new([1220, 860]).direction(Direction::Rtl),
        MatrixCase::new([1220, 860]).text_scale(2.0),
    ])
    .layout(LayoutCheck::ValidRects)
    .run(
        &[("light", ()), ("dark", ()), ("high_contrast", ())],
        |theme, _| app_gallery_source(theme),
        |_, _, ui, label| {
            // RenderQuality default: Balanced is checked with visible dot; Draft/High unchecked.
            let radio = |name| {
                let matches = Finder::Label(name)
                    .and(Finder::Role(SemanticsRole::RadioButton))
                    .within(
                        Finder::Label("Render quality")
                            .and(Finder::Role(SemanticsRole::RadioGroup)),
                    )
                    .find(&ui.snapshot());
                assert_eq!(matches.len(), 1, "{label}: missing radio {name}");
                matches[0]
            };
            let balanced = radio("Balanced");
            assert!(
                ui.tree
                    .pseudo_state(balanced)
                    .contains(PseudoState::CHECKED),
                "{label}: Balanced must start checked"
            );
            let dot = ui.tree.find_by_key(balanced, "radio_dot").unwrap();
            let indicator = ui.tree.parent(dot).unwrap();
            let ring = ui.tree.style(indicator).unwrap();
            let center = ui.tree.style(dot).unwrap();
            let dot_bounds = ui.tree.bounds(dot).unwrap();
            assert_eq!(
                [dot_bounds.width, dot_bounds.height],
                [8.0; 2],
                "{label}: radio dot size"
            );
            assert_eq!(ring.border_width, 1.0, "{label}: radio outline width");
            assert_eq!(
                ring.border_color, ring.background,
                "{label}: filled checked indicator"
            );
            assert_eq!(center.opacity, 1.0, "{label}: Balanced dot");
            assert!(
                crate::craft_harness::color_contrast(center.background, ring.background) >= 4.5,
                "{label}: radio dot contrast"
            );
            for other_name in ["Draft", "High"] {
                let other = radio(other_name);
                assert!(
                    !ui.tree.pseudo_state(other).contains(PseudoState::CHECKED),
                    "{label}: {other_name} must start unchecked"
                );
                let other_dot = ui.tree.find_by_key(other, "radio_dot").unwrap();
                let other_ring = ui.tree.style(ui.tree.parent(other_dot).unwrap()).unwrap();
                assert_ne!(
                    ring.background, other_ring.background,
                    "{label}: checked vs unchecked radio interior"
                );
                assert_eq!(
                    ui.tree.style(other_dot).unwrap().opacity,
                    0.0,
                    "{label}: {other_name} dot"
                );
            }

            // The form actions share the logical end of the row and can wrap at narrow widths.
            let [submit]: [_; 1] = Finder::Label("Apply settings")
                .and(Finder::Role(SemanticsRole::Button))
                .find(&ui.snapshot())
                .try_into()
                .expect("Apply settings button");
            let submit_bounds = ui.tree.bounds(submit).unwrap();
            let [publish]: [_; 1] = Finder::Label("Publish preview")
                .and(Finder::Role(SemanticsRole::Button))
                .find(&ui.snapshot())
                .try_into()
                .unwrap();
            let parent = ui.tree.parent(submit).unwrap();
            assert!(
                std::iter::successors(ui.tree.parent(publish), |&n| ui.tree.parent(n))
                    .any(|n| n == parent),
                "{label}"
            );
            let publish_bounds = ui.tree.bounds(publish).unwrap();
            let row = ui.tree.bounds(ui.tree.parent(submit).unwrap()).unwrap();
            assert!(
                submit_bounds.intersection(publish_bounds).is_none(),
                "{label}"
            );
            if row.width >= submit_bounds.width + publish_bounds.width + 8. {
                assert!((submit_bounds.y - publish_bounds.y).abs() < 1., "{label}");
                let gap = (submit_bounds.x - publish_bounds.x - publish_bounds.width)
                    .max(publish_bounds.x - submit_bounds.x - submit_bounds.width);
                assert!((gap - 8.).abs() < 1., "{label}: gap {gap}");
            }
        },
    );
}

fn assert_app_gallery_text_contrast(theme: &str, high_contrast: bool) {
    CraftMatrix::new(&[MatrixCase::new([1220, 860])]).run_with_setup(
        &[(
            &format!("app/{}", theme.replace('_', "-")),
            (theme, high_contrast),
        )],
        |_, &(theme, _)| app_gallery_source(theme),
        |&(_, high_contrast), _, scene| scene.high_contrast(high_contrast),
        |&(_, high_contrast), case, mut ui, label| {
            let [group] = Finder::Label("Gallery section")
                .and(Finder::Role(SemanticsRole::RadioGroup))
                .find(&ui.snapshot())
                .try_into()
                .expect("Gallery section RadioGroup");
            let section_path = ui
                .mounted()
                .unwrap()
                .write_binding(group, "value")
                .expect("Gallery section binding")
                .path();
            for section in [1u64, 2, 3] {
                assert!(
                    ui.store
                        .commit_local_value(section_path, section.into())
                        .is_some()
                );
                ui.pump(Duration::ZERO).unwrap();
                assert_drawlist_text_contrast(
                    &mut ui,
                    case.viewport,
                    &format!("{label}/section-{section}"),
                    high_contrast,
                    16.0,
                );
            }
        },
    );
}

#[test]
fn app_gallery_light_keeps_readable_text_contrast() {
    assert_app_gallery_text_contrast("light", false);
}

#[test]
fn app_gallery_dark_keeps_readable_text_contrast() {
    assert_app_gallery_text_contrast("dark", false);
}

#[test]
fn app_gallery_high_contrast_keeps_readable_text_contrast() {
    assert_app_gallery_text_contrast("high_contrast", true);
}

fn assert_studio_gallery_text_contrast(name: &str, palette: &str, high_contrast: bool) {
    CraftMatrix::new(&[MatrixCase::new([1280, 760])])
        .text_contrast()
        .run_with_setup(
            &[(&format!("studio/{name}"), (palette, high_contrast))],
            |_, &(palette_expr, _)| {
                format!(
                    r#"@fret(1)

import {{ Gallery }} from "@fret_ui/studio/gallery"

export component Scene() {{
    Gallery(palette: {palette_expr})
}}
"#
                )
            },
            |&(_, high_contrast), _, scene| scene.high_contrast(high_contrast),
            |_, _, _, _| {},
        );
}

#[test]
fn studio_gallery_dark_keeps_readable_text_contrast() {
    assert_studio_gallery_text_contrast("dark", ".Dark", false);
}

#[test]
fn studio_gallery_light_keeps_readable_text_contrast() {
    assert_studio_gallery_text_contrast("light", ".Light", false);
}

#[test]
fn studio_gallery_slate_keeps_readable_text_contrast() {
    assert_studio_gallery_text_contrast("slate", ".Slate", false);
}

#[test]
fn studio_gallery_high_contrast_keeps_readable_text_contrast() {
    assert_studio_gallery_text_contrast("high-contrast", ".HighContrast", true);
}

#[test]
fn standalone_dark_app_components_keep_readable_text_contrast() {
    // Standalone dark-mode & open-overlay check:
    // Mounting components on a bare dark root (without caller-supplied `color:`) and opening
    // Dialog/Popover/Sheet/Drawer/Menu/CommandPalette proves every component owns its foreground
    // token ink through overridable skins.
    let standalone_dark = r#"@fret(1)

import {
    Accordion, Alert, AppTokens, Badge, Breadcrumb, Button, CapacityMeter, Card, Checkbox,
    CheckboxGroup, Collapsible, CommandPalette, ConfirmDialog, Dialog, Drawer, EmptyState,
    Fieldset, FileDropzone, Frame, HoverCard, Input, Kbd, Menu, Meter, NumberField, Pagination,
    Popover, ProgressBar, RadioGroup, Select, Sheet, Slider, SparkBar, Spinner, Stepper, Switch,
    Tabs, Tag, Toggle, Tooltip, dark,
} from "@fret_ui/app"

export component Scene() {
    state text_val: String = "Atlas"
    state num_val: Number? = 8.0
    state checked: Bool? = true
    state on_val: Bool = true
    state slider_val: Number = 50.0
    state page: Int = 1
    state tab: RowKey? = 1u64
    state acc: RowKey? = 1u64
    state open_col: Bool = true
    state open_dlg: Bool = true
    state open_pop: Bool = true
    state open_sheet: Bool = false
    state open_drawer: Bool = false
    state open_confirm: Bool = false
    state open_cmd: Bool = false
    state choice: RowKey? = 1u64
    state checks: List<RowKey> = [1u64]
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: dark) {
        Frame(title: "Frame title", description: "Frame desc") {
            Input(label: "Project name", description: "Export folder", value <=> text_val)
            NumberField(label: "Samples", value <=> num_val, min: 1, max: 64)
            Select::<RowKey>(label: "Quality", options: [{ id: 1u64, label: "High" }], value <=> choice)
            Slider(label: "Scale", value <=> slider_val)
            Checkbox(label: "Show grid", checked <=> checked)
            CheckboxGroup(items: [{ id: 1u64, label: "Alpha" }], selected <=> checks)
            RadioGroup(items: [{ id: 1u64, label: "Fast" }], selected <=> choice)
            Switch(label: "Auto-save", checked <=> on_val)
            Toggle(label: "Snap", checked <=> on_val)
            Button(label: "Apply")
            Badge(label: "Ready", tone: .Success)
            Tag(label: "Draft")
            Kbd(label: "Ctrl+K")
            Breadcrumb(items: [{ id: 1u64, label: "Root" }, { id: 2u64, label: "Scene" }])
            Stepper(steps: [{ id: 1u64, label: "One" }, { id: 2u64, label: "Two" }], current: 1u64)
            ProgressBar(label: "Export", value: 60.0)
            Meter(label: "Cache", value: 70.0)
            SparkBar(label: "Pipeline", value: 65.0)
            CapacityMeter(label: "Memory", value: 7.2, max: 16.0, value_text: "7.2 GB")
            Spinner(label: "Syncing", show_label: true)
            Pagination(page <=> page, page_count: 3)
            Fieldset(label: "Metadata") {
                Button(label: "Inspect", variant: .Outline)
            }
            FileDropzone(label: "Drop assets", hint: "PNG or TOML")
            Tabs(items: [{ id: 1u64, label: "General", content: "Tab body" }], selected <=> tab)
            Accordion::<RowKey?>(items: [{ id: 1u64, label: "Advanced", content: "Acc body" }], expanded <=> acc)
            Collapsible(open <=> open_col, label: "Details") {
                Alert(title: "Notice", description: "Saved locally", show_actions: false)
            }
            EmptyState(title: "Empty", description: "Nothing here", show_actions: false)
            Card(title: "Card title", show_footer: false)
            row(gap: 8dp) {
                Tooltip(trigger_label: "Info tip", message: "Helpful detail")
                HoverCard(trigger_label: "Hover info", title: "Card")
                Popover(open <=> open_pop, trigger_label: "Open pop", title: "Pop", description: "Popover detail")
                Menu(trigger_label: "Menu btn", items: [{ id: 1u64, label: "Run" }])
                Sheet(open <=> open_sheet, trigger_label: "Open sheet", title: "Sheet")
                Drawer(open <=> open_drawer, trigger_label: "Open drawer", title: "Drawer")
                ConfirmDialog(open <=> open_confirm, trigger_label: "Open confirm", title: "Confirm")
                CommandPalette(open <=> open_cmd, trigger_label: "Cmd btn", items: [{ id: 1u64, label: "Build" }])
            }
        }
        Dialog(open <=> open_dlg, title: "Project settings") {
            fill body {
                Input(label: "Dialog input", description: "Inside slot", value <=> text_val)
                NumberField(label: "Dialog samples", value <=> num_val, min: 1, max: 64)
            }
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(standalone_dark, [1200, 2200]).mount();
    assert_drawlist_text_contrast(
        &mut ui,
        [1200, 2200],
        "app/standalone-dark-components",
        false,
        16.0,
    );
}

fn mid_y(rect: fret_render::Rect) -> f32 {
    rect.y + rect.height * 0.5
}

#[test]
fn top_pinned_single_line_text_is_centered_in_app_and_studio_components() {
    // 1. App Collections: DataTable column headers & Pagination status/pills.
    let mut app_ui = SceneBuilder::new(&app_gallery_source("dark"), [1220, 860]).mount();
    let [group] = Finder::Label("Gallery section")
        .and(Finder::Role(SemanticsRole::RadioGroup))
        .find(&app_ui.snapshot())
        .try_into()
        .expect("Gallery section RadioGroup");
    let section_path = app_ui
        .mounted()
        .unwrap()
        .write_binding(group, "value")
        .expect("Gallery section binding")
        .path();
    assert!(
        app_ui
            .store
            .commit_local_value(section_path, 3u64.into())
            .is_some()
    );
    app_ui.pump(Duration::ZERO).unwrap();

    let headers = Finder::Role(SemanticsRole::ColumnHeader).find(&app_ui.snapshot());
    assert!(headers.len() >= 2, "expected DataTable column headers");
    for header in headers {
        let text_rect = app_ui.tree.bounds(header).unwrap();
        let parent = app_ui.tree.parent(header).unwrap();
        let clip_rect = app_ui.tree.bounds(parent).unwrap();
        assert!(
            text_rect.height < clip_rect.height - 1.0,
            "DataTable header text ({text_rect:?}) must not stretch to clip height ({clip_rect:?})"
        );
        assert!(
            (mid_y(text_rect) - mid_y(clip_rect)).abs() <= 1.5,
            "DataTable header text ({text_rect:?}) must be vertically centered in clip ({clip_rect:?})"
        );
    }

    assert!(
        app_ui
            .tree
            .find_by_key(app_ui.root(), "pagination_page")
            .is_none()
    );
    let [next_btn] = Finder::Label("Next")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&app_ui.snapshot())
        .try_into()
        .expect("Pagination Next button");
    let [page_one] = Finder::Label("Page 1")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&app_ui.snapshot())
        .try_into()
        .expect("Pagination Page 1 button");
    let next_rect = app_ui.tree.bounds(next_btn).unwrap();
    let page_one_rect = app_ui.tree.bounds(page_one).unwrap();
    assert!(
        (mid_y(page_one_rect) - mid_y(next_rect)).abs() <= 1.5,
        "Pagination page pill ({page_one_rect:?}) must center vertically with Next ({next_rect:?})"
    );
    assert!(
        page_one_rect.width + 1.0 >= page_one_rect.height,
        "Pagination single-digit pill ({page_one_rect:?}) should keep square minimum width"
    );

    // 2. Studio Gallery + horizontal ToolStrip trailing: ScrubNumber handles, AssetTile captions,
    //    Breadcrumb current item, and horizontal ToolStrip trailing inline layout.
    let studio_source = r#"@fret(1)
import { Icons } from "@fret_ui/icons"
import { Gallery } from "@fret_ui/studio/gallery"
import { ToolStrip, ToolItem } from "@fret_ui/studio"
import { studio_dark } from "@fret_ui/studio/themes"

const strip_tools: List<ToolItem> = [
    { id: 1u64, label: "Select", icon: $Icons.check, shortcut: "Q", checked: true },
    { id: 2u64, label: "Move", icon: $Icons.arrow_right, shortcut: "W", checked: false },
]

export component Scene() {
    col(w: 1220dp, h: 900dp) @theme(apply: studio_dark) {
        ToolStrip(tools: strip_tools, active_key: 1u64) {
            fill trailing {
                text("LOCAL", key: "coordinates")
            }
        }
        Gallery(w: 1fr, h: 1fr, palette: .Dark)
    }
}
"#;
    let studio_ui = SceneBuilder::new(studio_source, [1220, 900]).mount();
    let mount = studio_ui.mounted().unwrap();

    let mut checked_handles = 0usize;
    let mut checked_captions = 0usize;
    let mut checked_breadcrumbs = 0usize;
    for node in studio_ui.tree.node_ids() {
        match mount.part(node) {
            Some("handle") => {
                let Some(&child) = studio_ui.tree.children(node).first() else {
                    continue;
                };
                if studio_ui.tree.text_content(child).is_some() {
                    let handle_rect = studio_ui.tree.bounds(node).unwrap();
                    let label_rect = studio_ui.tree.bounds(child).unwrap();
                    assert!(
                        (mid_y(label_rect) - mid_y(handle_rect)).abs() <= 1.5,
                        "ScrubNumber handle label ({label_rect:?}) must center inside handle ({handle_rect:?})"
                    );
                    checked_handles += 1;
                }
            }
            Some("caption") => {
                let caption_rect = studio_ui.tree.bounds(node).unwrap();
                let parent = studio_ui.tree.parent(node).unwrap();
                let bar_rect = studio_ui.tree.bounds(parent).unwrap();
                if bar_rect.height >= 20.0 && bar_rect.height <= 40.0 && caption_rect.height > 0.0 {
                    assert!(
                        (mid_y(caption_rect) - mid_y(bar_rect)).abs() <= 1.5,
                        "AssetTile caption ({caption_rect:?}) must center inside footer bar ({bar_rect:?})"
                    );
                    checked_captions += 1;
                }
            }
            Some("current") => {
                let current_rect = studio_ui.tree.bounds(node).unwrap();
                let parent = studio_ui.tree.parent(node).unwrap();
                let wrap_rect = studio_ui.tree.bounds(parent).unwrap();
                assert!(
                    (mid_y(current_rect) - mid_y(wrap_rect)).abs() <= 1.5,
                    "Breadcrumb current ({current_rect:?}) must center inside wrapper ({wrap_rect:?})"
                );
                checked_breadcrumbs += 1;
            }
            _ => {}
        }
    }
    assert!(
        checked_handles >= 4,
        "expected X/Y/Z/mm scrub handles to be checked, got {checked_handles}"
    );
    assert!(
        checked_captions >= 3,
        "expected AssetTile captions to be checked, got {checked_captions}"
    );
    assert!(
        checked_breadcrumbs >= 1,
        "expected Breadcrumb current item to be checked, got {checked_breadcrumbs}"
    );

    // Horizontal ToolStrip trailing ("LOCAL") stays inline with tool buttons, not stacked below.
    let local_node = studio_ui
        .tree
        .find_by_key(studio_ui.root(), "coordinates")
        .expect("LOCAL label");
    let select_btns = Finder::Label("Select")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&studio_ui.snapshot());
    assert!(
        !select_btns.is_empty(),
        "expected at least one Select tool button"
    );
    let local_rect = studio_ui.tree.bounds(local_node).unwrap();
    let strip_select = select_btns
        .into_iter()
        .map(|node| studio_ui.tree.bounds(node).unwrap())
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap();
    assert!(
        (mid_y(local_rect) - mid_y(strip_select)).abs() <= 4.0,
        "Horizontal ToolStrip trailing ({local_rect:?}) must stay inline with tools ({strip_select:?})"
    );
}

#[test]
fn studio_gallery_density_and_palette_matrix() {
    for (name, palette, density, direction, scale) in [
        ("dark", "Dark", "", Direction::Ltr, 1.0),
        ("narrow", "Light", "", Direction::Ltr, 1.0),
        ("light", "Light", "density: .Standard,", Direction::Ltr, 1.0),
        (
            "contrast",
            "HighContrast",
            "density: .Compact,",
            Direction::Ltr,
            1.0,
        ),
        ("touch", "Dark", "density: .Touch,", Direction::Ltr, 1.0),
        (
            "rtl-2x",
            "Slate",
            "density: .Comfortable,",
            Direction::Rtl,
            2.0,
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ Gallery }} from "@fret_ui/studio/gallery"
export component Scene() {{ Gallery(w: 100vw, h: 100vh, palette: .{palette}, {density}) }}"#
        );
        let viewport = match name {
            "narrow" => [295, 1200],
            "rtl-2x" => [1600, 1080],
            _ => [1280, 860],
        };
        let mut ui = SceneBuilder::new(&source, viewport)
            .direction(direction)
            .font_scale(scale)
            .mount();
        for label in ["Standard", "Compact", "Comfortable", "Touch"] {
            required_bounds(&ui, required_text(&ui, label));
        }
        if matches!(name, "touch" | "rtl-2x") {
            let button = |label| required_bounds(&ui, only(&ui, Finder::Label(label)));
            let group = button("Mute Telescope");
            let child = button("Mute Rotation");
            assert!(
                group.y + group.height <= child.y,
                "{name}: {group:?} {child:?}"
            );
            let sheet = required_bounds(&ui, keyed(&ui, "timeline-dope-sheet"));
            assert!(child.y + child.height <= sheet.y + sheet.height + 0.5);
            let lock = button("Lock Rotation");
            assert!(!rects_overlap(child, lock, 0.5));
            let label = required_text(&ui, "Rotation");
            let row = required_bounds(&ui, ui.tree.parent(label).unwrap());
            assert!(row.width > group.width + lock.width + 60. * scale);
        }
        capture_fixture(&mut ui, &format!("gallery-{name}.png"));
    }
}

#[track_caller]
pub(super) fn visible_studio_target(ui: &FretTester, node: NodeId) -> fret_render::Rect {
    let bounds = ui.tree.visual_bounds(node).unwrap();
    let visible = fret_test::effective_visible_rect(&ui.tree, node, ui.viewport().size())
        .unwrap_or_else(|| panic!("invisible {node:?} at {bounds:?}"));
    assert!(
        visible.width + 0.5 >= bounds.width && visible.height + 0.5 >= bounds.height,
        "clipped {node:?}: {visible:?} vs {bounds:?}"
    );
    visible
}

#[track_caller]
pub(super) fn click_studio_target(ui: &mut FretTester, node: NodeId) {
    visible_studio_target(ui, node);
    ui.click(&Finder::Id(node), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
}

#[test]
fn studio_gallery_narrow_double_scale_scene_tools_and_viewport_are_clickable() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { Gallery } from "@fret_ui/studio/gallery"
export component Scene() { Gallery(w: $view.w, h: $view.h, density: .Standard) }
"#,
        [672, 560],
    )
    .font_scale(2.)
    .mount();
    for name in ["Move", "Rotate", "Select"] {
        let tool = only(&ui, Finder::Label(name));
        click_studio_target(&mut ui, tool);
        assert_eq!(
            ui.tree.semantic_node(tool).unwrap().pressed,
            Some(true),
            "{name}"
        );
    }
    let scene = only(&ui, Finder::Label("Scene viewport"));
    let bounds = visible_studio_target(&ui, scene);
    assert!(bounds.width >= 200. && bounds.height >= 88., "{bounds:?}");
    click_studio_target(&mut ui, scene);
    assert_eq!(ui.tree.focused(), Some(scene));
    let sheet = keyed(&ui, "timeline-dope-sheet");
    assert!(ui.tree.scroll_into_view(ui.root(), sheet));
    ui.pump(Duration::ZERO).unwrap();
    click_studio_target(&mut ui, sheet);
}

#[test]
fn studio_timeline_touch_double_scale_reserves_ruler_and_canvas_in_narrow_panes() {
    let source = r#"@fret(1)
import { TimelineEditor, touch } from "@fret_ui/studio"
action seek() = "seek"
export component Scene() {
    TimelineEditor(w: 100vw, h: 100vh, track_width: 156dp + 4.5rem,
        rows: [{ id: "1", label: "Exposure", top: 0dp, height: 48dp }]) @theme(apply: touch) {
        on seek(time) => emit seek()
    }
}"#;
    for width in [240, 260, 300] {
        let mut ui = SceneBuilder::new(source, [width, 260])
            .font_scale(2.)
            .pointer_coarse()
            .mount();
        let ruler = keyed(&ui, "timeline_ruler");
        let sheet = keyed(&ui, "timeline-dope-sheet");
        let top = visible_studio_target(&ui, ruler);
        let bottom = visible_studio_target(&ui, sheet);
        assert!(
            top.width >= 88. && bottom.width >= 88. && top.height >= 40. && bottom.height >= 48.,
            "{width}: {top:?} {bottom:?}"
        );
        assert!((top.x - bottom.x).abs() < 1., "{top:?} {bottom:?}");
        click_studio_target(&mut ui, ruler);
        assert_action(&mut ui, "seek", None);
        click_studio_target(&mut ui, sheet);
        assert_eq!(ui.tree.focused(), Some(sheet));
    }
}

#[test]
fn studio_timeline_coarse_pointer_exposes_track_actions_before_hover() {
    let source = r#"@fret(1)
import { TimelineEditor, DENSITY } from "@fret_ui/studio"
action mute() = "mute"
action lock() = "lock"
export component Scene() {
    TimelineEditor(w: 100%, h: 100%, track_width: 220dp,
        rows: [{ id: "1", label: "Exposure", top: 0dp, height: 48dp }]) @theme(apply: DENSITY) {
        on track_mute(id, muted) => emit mute()
        on track_lock(id, locked) => emit lock()
    }
}"#;
    for density in ["studio_standard", "compact"] {
        for (label, action) in [("Mute Exposure", "mute"), ("Lock Exposure", "lock")] {
            let mut ui = SceneBuilder::new(&source.replace("DENSITY", density), [420, 240])
                .pointer_coarse()
                .mount();
            let button = only(&ui, Finder::Label(label));
            let bounds = visible_studio_target(&ui, button);
            assert!(
                bounds.width >= 44. && bounds.height >= 44.,
                "{density}: {bounds:?}"
            );
            assert!(fret_test::effective_node_opacity(&ui.tree, button) > 0.99);
            click_studio_target(&mut ui, button);
            assert_action(&mut ui, action, None);
        }
    }
}

#[test]
fn studio_resident_outliner_projection_pumps_without_allocations_at_any_window_size() {
    let source = r#"@fret(1)
import { TreeOutliner } from "@fret_ui/studio"
export component Scene() {
    TreeOutliner(w: 320dp, view_height: 1200dp, row_capacity: 64)
}"#;
    for count in [5u64, 9, 32, 48] {
        let mut ui = SceneBuilder::new(source, [320, 1280]).mount();
        let control = ui.base.control(keyed(&ui, "outline")).unwrap();
        let rows = (1..=count).map(|index| TreeRow::new_typed(index, format!("Object {index}")));
        ui.with_mount(|tree, store, base, _| {
            base.set_tree_view_rows_by_key(tree, store, control, rows)
        })
        .unwrap()
        .unwrap();
        ui.pump_until_settled().unwrap();
        let view = ui.base.tree_view(control).unwrap();
        for index in 1..=count {
            let row = view.row_node_by_key(&RowKey::Uint(index)).unwrap();
            assert!(ui.tree.is_painted(row));
        }
        assert_eq!(
            fret_test::measure_warmed_pump_allocations(&mut ui, 4, 8).unwrap(),
            0,
            "{count} resident rows"
        );
    }
}
