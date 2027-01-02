use crate::craft_harness::{
    SceneBuilder, keyed, only, paint_commands, required_bounds, required_text,
};
use fret_base::Toast;
use fret_core::{NodeId, semantics::SemanticsRole};
use fret_render::{Color, DrawCmd, GlyphRunSource, PixelSnap, Rect};
use fret_test::{Finder, FretTester};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
};

const DENSITIES: [&str; 3] = ["compact", "regular", "comfortable"];

// Mark just the caption for a paint pass. An icon or another text run may precede it.
fn caption_metrics(ui: &mut FretTester, label: NodeId, caption: &str) -> (f32, f32) {
    let original = ui.tree.node_foreground(label);
    let marker = Color::from_srgb8(17, 83, 197, 255);
    assert!(!crate::craft_harness::text_glyphs(ui).any(|(color, _)| color == marker));
    ui.tree
        .node_mut(label)
        .unwrap()
        .set_text_color(marker)
        .unwrap();
    ui.pump_until_settled().unwrap();
    let metrics = marked_metrics(ui, marker, caption);
    ui.tree
        .node_mut(label)
        .unwrap()
        .set_text_color(original)
        .unwrap();
    ui.pump_until_settled().unwrap();
    metrics
}

fn marked_metrics(ui: &FretTester, marker: Color, caption: &str) -> (f32, f32) {
    let list = ui.draw_list();
    let scale = ui.scale_factor();
    let mut clips = Vec::new();
    let mut metrics = None;
    for (cmd, world) in paint_commands(ui) {
        match cmd {
            DrawCmd::PushClip(shape) => {
                let contour = list
                    .resolve_clip(*shape, PixelSnap::new(scale, world))
                    .unwrap();
                clips.push((contour, world.inverse(0.0).unwrap()));
            }
            DrawCmd::PopClip => {
                clips.pop().unwrap();
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                color,
                ..
            } if *color == marker => {
                for glyph in &list.glyphs()[*start as usize..(*start + *count) as usize] {
                    let font = ui.glyph_font(glyph.key.font_id).unwrap();
                    let face =
                        FontRef::from_index(font.face.data.as_ref(), font.face.index).unwrap();
                    let glyph_id = GlyphId::from(glyph.key.glyph_id);
                    if face.charmap().map(' ') == Some(glyph_id) {
                        continue;
                    }
                    let size = f32::from(glyph.key.size_px_q4) / 16.0;
                    let coords: Vec<_> = font
                        .normalized_coords
                        .iter()
                        .copied()
                        .map(NormalizedCoord::from_bits)
                        .collect();
                    let bounds = face
                        .glyph_metrics(Size::new(size), LocationRef::new(&coords))
                        .bounds(glyph_id)
                        .expect("caption glyph bounds");
                    assert!(bounds.x_min < bounds.x_max && bounds.y_min < bounds.y_max);
                    let baseline = world.point([glyph.x, glyph.y])[1];
                    let cap = font.cap_height_ratio * size / scale;
                    metrics.get_or_insert((baseline, cap));
                    // Intersect in each clip's own space, including rounded corners and open axes.
                    let pad = if font.synthesis.embolden() {
                        size / 32.0
                    } else {
                        0.0
                    };
                    let skew = font.synthesis.skew().unwrap_or_default().to_radians().tan();
                    for x in [bounds.x_min - pad, bounds.x_max + pad] {
                        for y in [bounds.y_min - pad, bounds.y_max + pad] {
                            let point = world
                                .point([glyph.x + (x + skew * y) / scale, glyph.y - y / scale]);
                            for &(clip, inverse) in &clips {
                                assert!(
                                    clip.contains(inverse.point(point)),
                                    "{caption} ink clipped at {point:?} by {clip:?}"
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    metrics.unwrap_or_else(|| panic!("missing glyphs for {caption}"))
}

fn centered(ui: &mut FretTester, caption: &str) -> Rect {
    let label = required_text(ui, caption);
    let owner = std::iter::successors(ui.tree.parent(label), |&id| ui.tree.parent(id))
        .find(|&id| {
            ui.tree.semantic_node(id).is_some_and(|node| {
                matches!(
                    node.role,
                    SemanticsRole::Button
                        | SemanticsRole::Link
                        | SemanticsRole::Tab
                        | SemanticsRole::RadioButton
                        | SemanticsRole::CheckBox
                )
            })
        })
        .unwrap_or_else(|| panic!("missing control for {caption}"));
    let button = required_bounds(ui, owner);
    let content = ui
        .tree
        .find_by_key(owner, "button_content")
        .filter(|&id| ui.tree.children(id).len() > 1)
        .unwrap_or(label);
    let text = required_bounds(ui, content);
    let (baseline, cap) = caption_metrics(ui, label, caption);
    let top = baseline - cap - button.y;
    let bottom = button.y + button.height - baseline;
    let left = text.x - button.x;
    let right = button.x + button.width - text.x - text.width;
    assert!(
        cap > 0.0 && (top - bottom).abs() <= 1.5,
        "{caption} vertical {top}/{bottom} in {button:?}"
    );
    assert!(
        (left - right).abs() <= 1.5,
        "{caption} horizontal {left}/{right} in {button:?}"
    );
    button
}

fn square(ui: &FretTester, id: NodeId) -> Rect {
    let bounds = required_bounds(ui, id);
    assert!(
        (bounds.width - bounds.height).abs() <= 0.5,
        "{id:?} {bounds:?}"
    );
    bounds
}

#[test]
fn app_buttons_fill_their_frames_and_center_captions() {
    let source = r#"@fret(1)
import { Button, IconButton, Toggle, SearchInput, Tabs, SegmentedControl, Form, ToastViewport, DENSITY } from "@fret_ui/app"
import { Icons, Icon } from "@fret_ui/icons"
export component Scene() {
    state query: String = "Test"
    state selected: RowKey? = 1u64
    col(w: 480dp, h: 880dp, gap: 8dp) @theme(apply: DENSITY) {
        row(gap: 8dp) {
            Button(label: "Apply")
            Button(label: "Minimum", min_w: 120dp)
            Button(label: "Explicit", w: 160dp)
        }
        Button(label: "Block", block: true)
        Button(label: "Hold", hold_duration: 600ms, min_w: 120dp)
        row(gap: 8dp) {
            IconButton(icon: $Icons.close, a11y_label: "Remove")
            IconButton(icon: $Icons.close, size: .Xs, a11y_label: "Small")
            Button(size: .Icon, label: "Settings") {
                fill prefix { Icon(glyph: $Icons.settings, color: null, a11y: .decorative) }
            }
            Toggle(label: "Pinned")
            Button(label: "Mapping") {
                fill prefix { Icon(glyph: $Icons.settings, color: null, a11y: .decorative) }
            }
        }
        SearchInput(query <=> query)
        Tabs(selected <=> selected, items: [{id: 1u64, label: "Files"}, {id: 2u64, label: "Edit"}])
        SegmentedControl(selected <=> selected, items: [{id: 1u64, label: "Day"}, {id: 2u64, label: "Week"}])
        Form(show_submit: true, show_reset: true)
        ToastViewport()
    }
}"#;
    for density in DENSITIES {
        let mut ui = SceneBuilder::new(&source.replace("DENSITY", density), [480, 880]).mount();
        let viewport = ui.base.control(keyed(&ui, "toast_viewport")).unwrap();
        ui.base
            .push_toast(&mut ui.tree, viewport, Toast::new("Done"))
            .unwrap();
        ui.pump_until_settled().unwrap();
        for name in ["Apply", "Mapping", "Pinned", "Files", "Edit", "Day", "Week"] {
            centered(&mut ui, name);
        }
        for (name, width) in [
            ("Minimum", 120.0),
            ("Hold", 120.0),
            ("Explicit", 160.0),
            ("Block", 480.0),
        ] {
            let rect = centered(&mut ui, name);
            assert!((rect.width - width).abs() <= 0.5, "{name} {rect:?}");
        }
        for name in ["Reset", "Submit"] {
            assert!(centered(&mut ui, name).width >= 88.0);
        }
        for name in ["Remove", "Small", "Settings"] {
            let owner = only(
                &ui,
                Finder::Label(name).and(Finder::Role(SemanticsRole::Button)),
            );
            let button = square(&ui, owner);
            let icon = required_bounds(&ui, ui.tree.find_by_key(owner, "button_content").unwrap());
            let dx = icon.x + icon.width / 2.0 - button.x - button.width / 2.0;
            let dy = icon.y + icon.height / 2.0 - button.y - button.height / 2.0;
            assert!(
                dx.abs() <= 0.5 && dy.abs() <= 0.5,
                "{name} {icon:?} {button:?}"
            );
        }
        square(&ui, keyed(&ui, "search_clear"));
        let dismiss = crate::package_fixtures::parts(&ui, "toast_dismiss")
            .find(|&id| ui.tree.is_painted(id))
            .expect("visible toast dismiss control");
        square(&ui, dismiss);
    }
}

#[test]
fn coarse_icon_buttons_offer_square_touch_targets() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { Button, IconButton } from "@fret_ui/app/core"
import { comfortable } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"
action dismiss()
export component Scene() {
    row(gap: 8dp) @theme(apply: comfortable) {
        IconButton(icon: $Icons.close, a11y_label: "Close", size: .Xs) {
            on activate => emit dismiss()
        }
        IconButton(icon: $Icons.settings, a11y_label: "Large", size: .Xl)
        Button(label: "X", size: .Icon)
    }
}"#,
        [200, 72],
    )
    .pointer_coarse()
    .mount();
    for label in ["Close", "Large", "X"] {
        let id = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(square(&ui, id).width >= 44.0);
    }
    ui.by_role(fret_test::Role::Button, "Close")
        .invoke()
        .unwrap();
    super::assert_action(&mut ui, "dismiss", None);
}

#[test]
fn dialog_actions_share_a_centerline_and_minimum_width() {
    let source = r#"@fret(1)
import { PANEL, DENSITY } from "@fret_ui/app"
export component Scene() {
    state shown: Bool = true
    col(w: 100%, h: 100%) @theme(apply: DENSITY) {
        PANEL(open <=> shown, confirm_label: "Save changes", OPTIONS) {
            fill body { text("Project name") }
        }
    }
}"#;
    for density in DENSITIES {
        for panel in ["Dialog", "ConfirmDialog", "AlertDialog"] {
            let options = if panel == "Dialog" {
                "show_cancel: true, show_confirm: true"
            } else {
                ""
            };
            let scene = source
                .replace("PANEL", panel)
                .replace("DENSITY", density)
                .replace("OPTIONS", options);
            let mut ui = SceneBuilder::new(&scene, [660, 480]).mount();
            ui.pump_until_settled().unwrap();
            assert!(
                ui.tree.is_painted(keyed(&ui, "dialog_panel")),
                "{panel} {density}"
            );
            if panel == "Dialog" {
                square(&ui, keyed(&ui, "dialog_close"));
            }
            let cancel = centered(&mut ui, "Cancel");
            let save = centered(&mut ui, "Save changes");
            assert!(
                cancel.width >= 88.0 && save.width >= 88.0,
                "{cancel:?} {save:?}"
            );
            assert!((cancel.height - save.height).abs() <= 0.5);
            assert!((cancel.y + cancel.height / 2.0 - save.y - save.height / 2.0).abs() <= 0.5);
        }
    }
}

#[test]
fn studio_buttons_center_labels_and_icons_at_each_density() {
    let source = r#"@fret(1)
import { Breadcrumb, IconButton, DENSITY } from "@fret_ui/studio"
export component Scene() {
    col(w: 320dp, gap: 8dp) @theme(apply: DENSITY) {
        Breadcrumb(items: [{id: 1, label: "Workspace"}, {id: 2, label: "View"}])
        IconButton(label: "Options")
    }
}"#;
    for density in ["compact", "studio_standard", "studio_comfortable"] {
        let mut ui = SceneBuilder::new(&source.replace("DENSITY", density), [320, 128]).mount();
        centered(&mut ui, "Workspace");
        square(&ui, only(&ui, Finder::Label("Options")));
    }
}

#[test]
fn choice_marks_follow_the_first_line_while_switches_center_the_whole_label() {
    let source = r#"@fret(1)
import { Checkbox, RadioGroup, Switch } from "@fret_ui/app"
export component Scene() {
    col(w: 210dp, gap: 8dp) {
        Checkbox(label: "Show", checked: true)
        Checkbox(label: "Show a long label that wraps naturally")
        RadioGroup(items: [{id: 1, label: "Read"}, {id: 2, label: "Read a long label that wraps naturally"}], selected: 1)
        Switch(label: "Sync")
        Switch(label: "Sync a long label that wraps naturally")
    }
}"#;
    for scale in [1.0, 2.0] {
        let mut ui = SceneBuilder::new(source, [240, 1100])
            .font_scale(scale)
            .mount();
        for (name, key) in [
            ("Show", "checkbox_mark"),
            ("Read", "radio_indicator"),
            ("Sync", "switch_track"),
        ] {
            for wrapping in [false, true] {
                let caption = if wrapping {
                    format!("{name} a long label that wraps naturally")
                } else {
                    name.to_owned()
                };
                let id = required_text(&ui, &caption);
                let owner = ui.tree.parent(id).unwrap();
                let mark = required_bounds(&ui, ui.tree.find_by_key(owner, key).unwrap());
                let label = required_bounds(&ui, id);
                let (tree, cache) = ui.tree_and_text_cache();
                let metrics = cache.full_text_metrics(tree, id).unwrap();
                assert_eq!(metrics.lines() > 1, wrapping, "{caption}");
                let lines = if key == "switch_track" {
                    1
                } else {
                    metrics.lines()
                };
                let center = label.y + label.height / (2.0 * lines as f32);
                assert!(
                    (mark.y + mark.height / 2.0 - center).abs() <= 1.0,
                    "{caption}: {mark:?} {label:?}"
                );
            }
        }
    }
}

#[test]
#[should_panic(expected = "Mapping ink clipped")]
fn caption_oracle_rejects_a_descender_cut_by_an_ancestor() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
export component Scene() {
    col(w: 160dp, h: 64dp, align_y: .center) {
        row(overflow_y: .clip) {
            text("Mapping", overflow: .clip)
        }
    }
}"#,
        [160, 64],
    )
    .mount();
    let label = required_text(&ui, "Mapping");
    assert!(ui.tree.node_mut(label).unwrap().apply_property(
        "text-box-trim",
        &fret_core::UiValue::Str("cap-alphabetic".into())
    ));
    ui.pump_until_settled().unwrap();
    caption_metrics(&mut ui, label, "Mapping");
}
