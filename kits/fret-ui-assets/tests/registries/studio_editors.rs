use crate::craft_harness::{SceneBuilder, color_contrast, keyed, required_bounds, required_text};
use fret_core::{layout::Direction, semantics::SemanticsRole};
use fret_test::{Finder, golden::CpuGoldenRenderer};
use std::path::PathBuf;

const CASES: [(&str, &str); 10] = [
    ("Empty", "status: .Empty"),
    (
        "Assigned",
        r#"status: .Assigned, can_reveal: true, subtitle: "Library / Observatory""#,
    ),
    ("Missing", "status: .Missing"),
    (
        "Incompatible",
        r#"status: .Incompatible, reason: "Expected a camera rig""#,
    ),
    ("Pending", "status: .Pending"),
    ("Mixed", "mixed: true, can_reveal: true"),
    ("Read only", "read_only: true, can_reveal: true"),
    ("Disabled", "disabled: true, can_reveal: true"),
    ("Accepting", "drag_state: .Accepting"),
    (
        "Rejecting",
        r#"drag_state: .Rejecting, reason: "Cannot assign a texture""#,
    ),
];

fn board(theme: &str) -> String {
    let mut rows = String::new();
    for (index, (name, options)) in CASES.iter().enumerate() {
        rows.push_str(&format!(
            r#"
        row(w: 1fr, gap: 12dp, align_y: .center) {{
            text("{name}", w: 104dp, color: $StudioTokens.text.secondary, selectable: false)
            AssetReferenceField(key: "asset{index}", reference: "Tripod.mesh", {options})
            EntityReferenceField(key: "entity{index}", reference: "Camera rig", {options})
        }}"#
        ));
    }
    format!(
        r#"@fret(1)
import {{ StudioTokens, AssetReferenceField, EntityReferenceField, {theme} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 840dp, h: 580dp, pad: 16dp, gap: 10dp, text_style: $StudioTokens.font.body, color: $StudioTokens.text.primary, bg: $StudioTokens.surface.panel) @theme(apply: {theme}) {{
        row(w: 1fr, gap: 12dp) {{
            text("REFERENCE", w: 104dp, selectable: false)
            text("Asset", w: 1fr, font_weight: 600, selectable: false)
            text("Entity", w: 1fr, font_weight: 600, selectable: false)
        }}
        {rows}
        row(w: 1fr, gap: 12dp, align_y: .center) {{
            text("RTL / 200 dp", w: 104dp, selectable: false)
            row(w: 200dp, direction: .rtl) {{ AssetReferenceField(reference: "LongObservatoryTelescopeMesh", can_reveal: true) }}
            row(w: 200dp, direction: .rtl) {{ EntityReferenceField(reference: "ObservatoryCameraRig", status: .Missing) }}
        }}
        row(w: 1fr) {{
            frame(opacity: 0.0, key: "ink", size: 1dp, bg: $StudioTokens.text.primary)
            frame(opacity: 0.0, key: "secondary", size: 1dp, bg: $StudioTokens.text.secondary)
            frame(opacity: 0.0, key: "focus", size: 1dp, bg: $StudioTokens.focus.color)
            frame(opacity: 0.0, key: "danger", size: 1dp, bg: $StudioTokens.status.danger)
            frame(opacity: 0.0, key: "accent", size: 1dp, bg: $StudioTokens.accent.primary)
        }}
    }}
}}
"#
    )
}

#[test]
fn reference_states_have_contrast_and_action_gates_in_every_palette() {
    for theme in [
        "studio_dark",
        "studio_light",
        "slate_dark",
        "studio_high_contrast",
    ] {
        let mut ui = SceneBuilder::new(&board(theme), [840, 580]).mount();
        let style = |name: &str| ui.tree.style(keyed(&ui, name)).unwrap();
        for (i, (name, _)) in CASES.iter().enumerate() {
            for kind in ["asset", "entity"] {
                let field = style(&format!("{kind}{i}"));
                for (ink, ratio) in [("ink", 4.5), ("secondary", 4.5), ("focus", 3.0)] {
                    assert!(
                        color_contrast(style(ink).background, field.background) >= ratio,
                        "{theme} {name} {ink}"
                    );
                }
                assert!(color_contrast(field.border_color, field.background) >= 3.0);
                if matches!(i, 2 | 3 | 8 | 9) {
                    assert_eq!(
                        field.border_color,
                        style(if i == 8 { "accent" } else { "danger" }).background
                    );
                }
            }
        }
        let snapshot = ui.snapshot();
        for (label, count) in [("Reveal", 5), ("Locate", 3), ("Clear", 14), ("Pick", 16)] {
            assert_eq!(
                Finder::Label(label)
                    .and(Finder::Role(SemanticsRole::Button))
                    .find(&snapshot)
                    .len(),
                count,
                "{label}"
            );
        }
        if let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            let suffix = theme.strip_prefix("studio_").unwrap_or(theme);
            CpuGoldenRenderer::default()
                .capture(&ui)
                .unwrap()
                .image()
                .save_png(&PathBuf::from(dir).join(format!("reference-fields-states-{suffix}.png")))
                .unwrap();
        }
        crate::craft_harness::key_down(&mut ui, fret_core::KeyCode::Tab);
        ui.pump(std::time::Duration::ZERO).unwrap();
        assert!(ui.tree.focus_visible());
        let focused = ui.tree.focused().unwrap();
        assert!(
            Finder::Label("Asset: None (Mesh)")
                .and(Finder::Role(SemanticsRole::Button))
                .find(&ui.snapshot())
                .contains(&focused)
        );
    }
}

#[test]
fn narrow_rtl_and_double_scale_preserve_actions_and_canvas() {
    let source = r#"@fret(1)
import { AssetReferenceField, EntityReferenceField, DopesheetEditor } from "@fret_ui/studio"
export component Scene() {
    col(w: 200dp, h: 400dp, overflow: .clip) {
        AssetReferenceField(reference: "VeryLongAssetName", can_reveal: true)
        EntityReferenceField(reference: "Rig", status: .Missing)
        DopesheetEditor(read_only: true, tracks: [{ id: "1:0", name: "Location", kind: "curve" }], selection_count: 1, selected_key: { kind: "quat", tick: 21, quaternion_w: 1.0, interpolation: "slerp" })
    }
}"#;
    for direction in [Direction::Ltr, Direction::Rtl] {
        let ui = SceneBuilder::new(source, [200, 400])
            .font_scale(2.0)
            .direction(direction)
            .mount();
        if direction == Direction::Rtl
            && let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR")
        {
            std::fs::create_dir_all(&dir).unwrap();
            CpuGoldenRenderer::default()
                .capture(&ui)
                .unwrap()
                .image()
                .save_png(&PathBuf::from(dir).join("studio-editors-rtl-2x.png"))
                .unwrap();
        }
        for title in [
            "VeryLongAssetName",
            "Locate",
            "Missing: Rig",
            "00:00:00.000",
        ] {
            let bounds = required_bounds(&ui, required_text(&ui, title));
            assert!(
                bounds.x >= 0.0
                    && bounds.x + bounds.width <= 200.1
                    && bounds.width > 0.0
                    && bounds.height < 36.0,
                "{title} {bounds:?}"
            );
        }
        for title in ["1 selected", "Tick 21", "Quat 0.00  0.00  0.00  1.00"] {
            let bounds = required_bounds(&ui, required_text(&ui, title));
            assert!(
                bounds.x >= 0.
                    && bounds.x + bounds.width <= 200.1
                    && bounds.y + bounds.height <= 400.1,
                "{direction:?} {title} {bounds:?}"
            );
        }
        let canvas = required_bounds(&ui, keyed(&ui, "dopesheet_canvas"));
        assert!(canvas.width >= 90.0 && canvas.height > 80.0, "{canvas:?}");
    }
}

#[test]
fn reference_events_and_editor_transport_are_controlled() {
    let source = r#"@fret(1)
import { EntityReferenceField, DopesheetEditor } from "@fret_ui/studio"
export component Scene() {
    state last: String = "idle"
    col(w: 100%, h: 100%) {
        EntityReferenceField(reference: "Rig", status: .Missing) {
            on locate => set last = "located"
            on clear => set last = "cleared"
            on pick => set last = "picked"
        }
        text(last, selectable: false)
        DopesheetEditor(can_undo: true) {
            on play_pause => set last = "played"
            on undo => set last = "undone"
        }
    }
}"#;
    let mut ui = SceneBuilder::new(source, [800, 300]).mount();
    for (action, receipt) in [
        ("Pick", "picked"),
        ("Locate", "located"),
        ("Clear", "cleared"),
        ("Play", "played"),
        ("Undo", "undone"),
    ] {
        ui.click(
            &Finder::Label(action).and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        required_text(&ui, receipt);
    }
}

#[test]
fn dopesheet_accesskit_reports_controlled_toggle_and_radio_states() {
    use fret_a11y::accesskit::{Role, Toggled};
    use fret_test::test_support::live_access::LiveAccess;
    let source = r#"@fret(1)
import { DopesheetEditor } from "@fret_ui/studio"
export component Scene() {
    state looping: Bool = false
    state snapping: Bool = true
    state curves: Bool = false
    DopesheetEditor(
        w: 100vw, h: 100vh, loop_enabled: looping, snap_enabled: snapping,
        mode: curves ? .Curves : .DopeSheet,
        selection_count: 1,
        selected_key: {
            kind: "curve", tick: 21, scalar: 0.5, interpolation: "linear",
            tangent_mode: "auto", effective_locked: true,
        },
    ) {
        on loop_change(next) => set looping = next
        on snap_change(next) => set snapping = next
        on mode_change(next) => set curves = next == .Curves
    }
}"#;
    let mut ui = SceneBuilder::new(source, [920, 350]).mount();
    let mut live = LiveAccess::new(&ui);
    for label in [
        "Decrease value",
        "Increase value",
        "Interpolation  linear",
        "Tangent  auto",
    ] {
        let id = Finder::Label(label)
            .and(Finder::Role(SemanticsRole::Button))
            .find(&ui.snapshot())[0];
        assert!(live.node(id).data().is_disabled(), "{label}");
    }
    let control = |label: &'static str| {
        let role = match label {
            "Loop" | "Snap" => SemanticsRole::Button,
            _ => SemanticsRole::RadioButton,
        };
        Finder::Label(label).and(Finder::Role(role))
    };
    for changed in [false, true] {
        if changed {
            for label in ["Loop", "Snap", "Curves"] {
                ui.click(&control(label), true).unwrap();
            }
            live.replay(&ui);
        }
        for (label, role, on) in [
            ("Loop", Role::Button, changed),
            ("Snap", Role::Button, !changed),
            ("Dope Sheet", Role::RadioButton, !changed),
            ("Curves", Role::RadioButton, changed),
            ("Split", Role::RadioButton, false),
        ] {
            let id = control(label).find(&ui.snapshot())[0];
            let node = live.node(id);
            assert_eq!(node.role(), role, "{label}");
            assert_eq!(
                node.data().toggled(),
                Some(if on { Toggled::True } else { Toggled::False }),
                "{label}"
            );
        }
    }
}
