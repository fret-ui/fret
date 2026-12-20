use crate::craft_harness::{
    SceneBuilder, keyed, only, required_bounds, required_text, text_glyphs,
};
use fret_base::Toast;
use fret_core::{NodeId, semantics::SemanticsRole};
use fret_render::Rect;
use fret_test::{Finder, FretTester};

const DENSITIES: [&str; 3] = ["compact", "regular", "comfortable"];

fn centered(ui: &FretTester, caption: &str) -> Rect {
    let label = required_text(ui, caption);
    let owner = std::iter::successors(ui.tree.parent(label), |&id| ui.tree.parent(id))
        .find(|&id| {
            ui.tree.semantic_node(id).is_some_and(|node| {
                matches!(
                    node.role,
                    SemanticsRole::Button
                        | SemanticsRole::Tab
                        | SemanticsRole::RadioButton
                        | SemanticsRole::CheckBox
                )
            })
        })
        .unwrap_or_else(|| panic!("missing control for {caption}"));
    let button = required_bounds(ui, owner);
    let text = required_bounds(ui, label);
    let glyph = text_glyphs(ui)
        .map(|(_, glyph)| glyph)
        .find(|glyph| button.contains(glyph.x, glyph.y))
        .unwrap_or_else(|| panic!("missing glyph for {caption} in {button:?}"));
    let cap = ui.glyph_font(glyph.key.font_id).unwrap().cap_height_ratio
        * f32::from(glyph.key.size_px_q4)
        / (16.0 * ui.scale_factor());
    let top = glyph.y - cap - button.y;
    let bottom = button.y + button.height - glyph.y;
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
        Button(label: "Hold", hold_ms: 600, min_w: 120dp)
        row(gap: 8dp) {
            IconButton(icon: $Icons.close, a11y_label: "Remove")
            IconButton(icon: $Icons.close, size: .Xs, a11y_label: "Small")
            Button(size: .Icon, label: "Settings") {
                fill prefix { Icon(glyph: $Icons.settings, color: null, a11y: .decorative) }
            }
            Toggle(label: "Pinned")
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
            .push_toast(&mut ui.tree, viewport, Toast::new("Done", None))
            .unwrap();
        ui.pump_until_settled().unwrap();
        for name in ["Apply", "Pinned", "Files", "Edit", "Day", "Week"] {
            centered(&ui, name);
        }
        for (name, width) in [
            ("Minimum", 120.0),
            ("Hold", 120.0),
            ("Explicit", 160.0),
            ("Block", 480.0),
        ] {
            let rect = centered(&ui, name);
            assert!((rect.width - width).abs() <= 0.5, "{name} {rect:?}");
        }
        for name in ["Reset", "Submit"] {
            assert!(centered(&ui, name).width >= 88.0);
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
            let cancel = centered(&ui, "Cancel");
            let save = centered(&ui, "Save changes");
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
        let ui = SceneBuilder::new(&source.replace("DENSITY", density), [320, 128]).mount();
        centered(&ui, "Workspace");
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
                assert_eq!(metrics.lines > 1, wrapping, "{caption}");
                let lines = if key == "switch_track" {
                    1
                } else {
                    metrics.lines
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
