//! 7-Dimension Official Component Completeness Matrix for `@fret_ui/studio`.

use std::time::Duration;

use fret_core::{
    KeyCode, PseudoState, input::NavDirection, layout::Direction, semantics::SemanticsRole,
};
use fret_render::Color;
use fret_test::Finder;

use super::{
    assert_bidirectional_catalog, assert_clean_at, assert_hover_press_disabled,
    assert_interactive_a11y_roles_and_names, assert_locale_catalog_key_parity,
    assert_no_plain_text, assert_tab_focus_ring, assert_text_present, find_button, press_key_up,
    switch_locale,
};
use crate::craft_harness::{
    CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder, only, rects_overlap, required_bounds,
    required_text,
};

const STUDIO_EXERCISED_COMPONENTS: &[&str] = &[
    "AssetGrid",
    "AssetPickerPopover",
    "AssetReferenceField",
    "BezierCurve",
    "Breadcrumb",
    "CanvasEditors",
    "ColorField",
    "ColorPickerPopover",
    "CommandPalette",
    "ContextMenu",
    "CurveEditor",
    "DataTable",
    "DevTools",
    "DockTabBar",
    "DopeSheet",
    "DopesheetEditor",
    "EntityReferenceField",
    "FrameHistoryBarChart",
    "GradientRamp",
    "IconButton",
    "InspectorSection",
    "LogConsole",
    "MenuBar",
    "NodeGraph",
    "ProfilerFlameGraph",
    "PropertyGroup",
    "PropertyInspector",
    "PropertyRow",
    "ReorderableList",
    "ScrubNumber",
    "SplitPanel",
    "StatusBar",
    "StudioScrollArea",
    "Submenu",
    "TimelineEditor",
    "ToggleButton",
    "ToolStrip",
    "TreeOutliner",
    "Vec2Row",
    "Vec3Row",
    "Vec4Row",
    "WorkbenchColorPicker",
    "WorkbenchInspector",
    "WorkbenchOutliner",
    "WorkbenchTitlebar",
];

// Row/tile helpers and gallery compositions covered through their owning components.
const STUDIO_AUXILIARY_COMPONENTS: &[&str] = &[
    "AssetPickerRow",
    "AssetTile",
    "ColorPickerPalette",
    "DevToolsElement",
    "Gallery",
    "GalleryDensityPicker",
    "GalleryTint",
    "LogRow",
    "OutlinerRow",
    "PreviewAssetRow",
    "PreviewInspector",
    "TreeOutlinerRow",
    "WorkbenchOutlinerRow",
];

#[test]
fn studio_bidirectional_exported_catalog_is_complete() {
    assert_bidirectional_catalog(
        "fret-ui-studio",
        STUDIO_EXERCISED_COMPONENTS,
        STUDIO_AUXILIARY_COMPONENTS,
    );
}

#[test]
fn studio_dim1_keyboard_focus_activation_and_inset_focus_cue() {
    let source = r#"@fret(1)
import {
    Breadcrumb, DockTabBar, IconButton, InspectorSection, ScrubNumber,
    StudioTokens, ToggleButton, ToolStrip, studio_dark,
} from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state toggled: Bool = false
    state active_tab: RowKey? = 1u64
    state clicks: Int = 0
    state num: Number? = 12.0
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        row(gap: 8dp, align_y: .center) {
            IconButton(label: "Inspect", icon: $Icons.settings) { on activate => set clicks = clicks + 1 }
            ToggleButton(label: "Snap grid", icon: $Icons.check, checked <=> toggled)
        }
        Breadcrumb(items: [{ id: 1u64, label: "Scene" }, { id: 2u64, label: "Camera" }])
        DockTabBar(
            active <=> active_tab,
            tabs: [{ id: 1u64, label: "Viewport" }, { id: 2u64, label: "Shader" }],
        )
        ToolStrip(
            tools: [
                { id: 1u64, label: "Select", shortcut: null, checked: null },
                { id: 2u64, label: "Move", shortcut: null, checked: null },
            ],
        )
        InspectorSection(label: "Transform", expanded: true) {
            ScrubNumber(value <=> num, label: "X", accessible_name: "Position X")
        }
        text(f"Activations: {clicks}")
    }
}
"#;
    let viewport = [560, 420];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let inspect = find_button(&ui, "Inspect");
    assert_tab_focus_ring(&mut ui, inspect, viewport, backdrop, "studio IconButton");
    press_key_up(&mut ui, KeyCode::Enter);
    required_text(&ui, "Activations: 1");

    let snap = find_button(&ui, "Snap grid");
    assert_tab_focus_ring(&mut ui, snap, viewport, backdrop, "studio ToggleButton");
    press_key_up(&mut ui, KeyCode::Space);
    assert!(ui.tree.pseudo_state(snap).contains(PseudoState::CHECKED));

    let crumb = only(
        &ui,
        Finder::Label("Scene").and(Finder::Role(SemanticsRole::Link)),
    );
    assert_tab_focus_ring(&mut ui, crumb, viewport, backdrop, "studio Breadcrumb");

    let tab = only(
        &ui,
        Finder::Label("Viewport").and(Finder::Role(SemanticsRole::Tab)),
    );
    assert_tab_focus_ring(&mut ui, tab, viewport, backdrop, "studio DockTabBar");
    press_key_up(&mut ui, KeyCode::Arrow(NavDirection::Right));
    let shader = only(
        &ui,
        Finder::Label("Shader").and(Finder::Role(SemanticsRole::Tab)),
    );
    assert!(ui.tree.pseudo_state(shader).contains(PseudoState::SELECTED));
}

#[test]
fn studio_dim2_pointer_hover_pressed_and_disabled_transitions() {
    let source = r#"@fret(1)
import { IconButton, StudioTokens, ToggleButton, studio_dark } from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        row(gap: 8dp) {
            IconButton(label: "Studio icon on", icon: $Icons.settings)
            IconButton(label: "Studio icon off", icon: $Icons.settings, disabled: true)
        }
        row(gap: 8dp) {
            ToggleButton(label: "Studio toggle on", icon: $Icons.check)
            ToggleButton(label: "Studio toggle off", icon: $Icons.check, disabled: true)
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [360, 180]).mount();
    for (enabled, disabled) in [
        ("Studio icon on", "Studio icon off"),
        ("Studio toggle on", "Studio toggle off"),
    ] {
        let on = find_button(&ui, enabled);
        let off = find_button(&ui, disabled);
        assert_hover_press_disabled(&mut ui, on, off, enabled);
    }
}

#[test]
fn studio_dim3_all_official_themes_have_clean_layout_and_contrast() {
    let mut backgrounds = Vec::<Color>::new();
    CraftMatrix::new(&[MatrixCase::new([820, 760])])
        .layout(LayoutCheck::Clean)
        .text_contrast()
        .run_with_setup(
            &[
                ("studio_dark", false),
                ("studio_light", false),
                ("studio_high_contrast", true),
                ("slate_dark", false),
            ],
            |theme, _| {
                format!(
                    r#"@fret(1)
import {{
    Breadcrumb, DockTabBar, IconButton, InspectorSection, LogConsole, PropertyRow,
    ScrubNumber, StatusBar, StudioTokens, ToggleButton, ToolStrip, Vec3Row, {theme},
}} from "@fret_ui/studio"
import {{ Icons }} from "@fret_ui/icons"

export component Scene() {{
    state tab: RowKey? = 1u64
    state exposure: Number? = 1.5
    col(key: "themed_root", w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel, text_style: $StudioTokens.font.body)
        @theme(apply: {theme}) {{
        DockTabBar(active <=> tab, tabs: [{{ id: 1u64, label: "Scene" }}, {{ id: 2u64, label: "Material" }}])
        row(gap: 8dp, align_y: .center) {{
            Breadcrumb(items: [{{ id: 1u64, label: "World" }}, {{ id: 2u64, label: "Hero" }}])
            IconButton(label: "Settings", icon: $Icons.settings)
            ToggleButton(label: "Wireframe", icon: $Icons.check, checked: true)
        }}
        ToolStrip(tools: [
            {{ id: 1u64, label: "Select", shortcut: null, checked: null }},
            {{ id: 2u64, label: "Translate", shortcut: null, checked: null }},
        ])
        InspectorSection(label: "Camera", expanded: true) {{
            PropertyRow(label: "Exposure") {{
                fill control {{ ScrubNumber(value <=> exposure, accessible_name: "Exposure") }}
            }}
            Vec3Row(label: "Position")
        }}
        LogConsole(w: 100%, view_height: 96dp, rows: [
            {{ id: 1u64, message: "Shader compiled" }},
            {{ id: 2u64, message: "Pipeline ready" }},
        ])
        StatusBar(label: "Viewport ready", frame: 144, fps: 60.0, metric: "16.6 ms")
    }}
}}
"#
                )
            },
            |&hc, _, scene| scene.high_contrast(hc),
            |_, _, ui, ctx| {
                assert_interactive_a11y_roles_and_names(&ui, ctx);
                backgrounds.push(
                    ui.tree
                        .style(crate::craft_harness::keyed(&ui, "themed_root"))
                        .unwrap()
                        .background,
                );
            },
        );
    assert_ne!(backgrounds[0], backgrounds[1]);
    assert_ne!(backgrounds[0], backgrounds[2]);
    assert_ne!(backgrounds[0], backgrounds[3]);
}

#[test]
fn studio_dim4_all_density_tiers_scale_monotonically() {
    let source = r#"@fret(1)
import {
    DockTabBar, IconButton, InspectorSection, PropertyRow, ScrubNumber,
    StatusBar, StudioTokens, studio_dark, DENSITY,
} from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state val: Number? = 4.0
    col(w: 100%, h: 100%, pad: 8dp, gap: 8dp, bg: $StudioTokens.surface.panel)
        @theme(apply: [studio_dark, DENSITY]) {
        DockTabBar(active: 1u64, tabs: [{ id: 1u64, label: "Editor" }])
        IconButton(label: "Options", icon: $Icons.settings)
        InspectorSection(label: "Mesh", expanded: true) {
            PropertyRow(label: "Scale") {
                fill control { ScrubNumber(value <=> val, accessible_name: "Scale") }
            }
        }
        StatusBar(key: "status_bar_probe", label: "Idle", frame: 10, fps: 60.0)
    }
}
"#;
    let mut rows = Vec::new();
    for density in ["compact", "studio_standard", "studio_comfortable", "touch"] {
        let mut ui = SceneBuilder::new(&source.replace("DENSITY", density), [480, 360]).mount();
        assert_clean_at(
            &mut ui,
            [480, 360],
            1.0,
            &format!("studio density {density}"),
        );
        let icon_h = required_bounds(&ui, find_button(&ui, "Options")).height;
        let status_h =
            required_bounds(&ui, crate::craft_harness::keyed(&ui, "status_bar_probe")).height;
        assert!(icon_h > 0.0 && status_h > 0.0);
        rows.push((density, icon_h, status_h));
    }
    assert!(
        rows[0].1 < rows[1].1 && rows[1].1 < rows[2].1 && rows[2].1 < rows[3].1,
        "Studio IconButton heights must increase strictly across densities: {rows:?}"
    );
    assert!(
        rows[3].1 >= 44.0,
        "Studio touch density must enforce >= 44dp targets: {rows:?}"
    );
    assert!(
        rows[0].2 <= rows[1].2 && rows[1].2 <= rows[2].2 && rows[2].2 <= rows[3].2,
        "Studio StatusBar heights must be monotonic: {rows:?}"
    );
}

#[test]
fn studio_dim5_text_scaling_1x_and_2x_zero_clip_and_zero_overlap() {
    let source = r#"@fret(1)
import {
    Breadcrumb, DockTabBar, InspectorSection, PropertyRow, ScrubNumber,
    StatusBar, StudioTokens, ToolStrip, studio_dark,
} from "@fret_ui/studio"

export component Scene() {
    state gain: Number? = 2.0
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel, text_style: $StudioTokens.font.body)
        @theme(apply: studio_dark) {
        DockTabBar(active: 1u64, tabs: [{ id: 1u64, label: "Outliner" }, { id: 2u64, label: "Inspector" }])
        Breadcrumb(items: [{ id: 1u64, label: "Root" }, { id: 2u64, label: "Rig" }])
        ToolStrip(tools: [
            { id: 1u64, label: "Move", shortcut: null, checked: null },
            { id: 2u64, label: "Rotate", shortcut: null, checked: null },
        ])
        InspectorSection(label: "Light", expanded: true) {
            PropertyRow(label: "Gain") {
                fill control { ScrubNumber(value <=> gain, accessible_name: "Gain") }
            }
        }
        StatusBar(label: "Baked", frame: 24, fps: 120.0)
    }
}
"#;
    let viewport = [580, 620];
    let normal = SceneBuilder::new(source, viewport).font_scale(1.0).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    assert_clean_at(&mut scaled, viewport, 2.0, "studio 2.0x text scale");
    assert_interactive_a11y_roles_and_names(&scaled, "studio 2.0x text scale");

    let n_gain = required_bounds(&normal, required_text(&normal, "Gain"));
    let s_gain = required_bounds(&scaled, required_text(&scaled, "Gain"));
    assert!(
        s_gain.height > n_gain.height * 1.4,
        "{n_gain:?} vs {s_gain:?}"
    );

    let t1 = required_bounds(
        &scaled,
        only(
            &scaled,
            Finder::Label("Outliner").and(Finder::Role(SemanticsRole::Tab)),
        ),
    );
    let t2 = required_bounds(
        &scaled,
        only(
            &scaled,
            Finder::Label("Inspector").and(Finder::Role(SemanticsRole::Tab)),
        ),
    );
    assert!(!rects_overlap(t1, t2, 0.5), "2.0x studio tabs overlap");
}

#[test]
fn studio_dim6_ltr_and_rtl_mirroring_preserves_ltr_coordinate_islands() {
    let source = r#"@fret(1)
import {
    Breadcrumb, DockTabBar, StatusBar, StudioTokens, Vec3Row, studio_dark,
} from "@fret_ui/studio"

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        Breadcrumb(items: [{ id: 1u64, label: "Project" }, { id: 2u64, label: "Level" }])
        DockTabBar(active: 1u64, tabs: [{ id: 1u64, label: "First" }, { id: 2u64, label: "Second" }])
        Vec3Row(label: "Position")
        StatusBar(label: "Ready", frame: 10, fps: 60.0)
    }
}
"#;
    let ltr = SceneBuilder::new(source, [640, 320])
        .direction(Direction::Ltr)
        .mount();
    let rtl = SceneBuilder::new(source, [640, 320])
        .direction(Direction::Rtl)
        .mount();

    assert!(
        required_bounds(&ltr, required_text(&ltr, "First")).x
            < required_bounds(&ltr, required_text(&ltr, "Second")).x
    );
    assert!(
        required_bounds(&rtl, required_text(&rtl, "First")).x
            > required_bounds(&rtl, required_text(&rtl, "Second")).x
    );

    // Physical .ltr island: Vec3Row X -> Y -> Z stay LTR direction and ordered (X->Y->Z) even in RTL.
    let axes = ["X", "Y", "Z"].map(|axis| required_text(&rtl, axis));
    let bounds = axes.map(|node| {
        assert_eq!(rtl.tree.resolved_layout_direction(node), Direction::Ltr);
        required_bounds(&rtl, node)
    });
    for pair in bounds.windows(2) {
        assert!(
            pair[1].x > pair[0].x || pair[1].y > pair[0].y + 1.0,
            "Vec3Row X/Y/Z must stay ordered LTR/top-to-bottom in RTL: {bounds:?}"
        );
    }
}

#[test]
fn studio_dim7_a11y_and_live_locale_switching_en_fr_de_and_expanded_rtl() {
    let source = r#"@fret(1)
import {
    CommandPalette, LogConsole, StatusBar, StudioTokens, studio_dark,
} from "@fret_ui/studio"

export component Scene() {
    state open: Bool = true
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        StatusBar(frame: 12, fps: 60.0)
        LogConsole(w: 100%, view_height: 96dp, rows: [])
        CommandPalette(open <=> open, commands: [])
    }
}
"#;
    assert_locale_catalog_key_parity("@fret_ui/studio");
    let mut ui = SceneBuilder::new(source, [680, 560]).mount();
    for (locale, ready, empty_cmds) in [
        ("en", "Ready", "No matching commands"),
        ("fr", "Prêt", "Aucune commande correspondante"),
        ("de", "Bereit", "Keine passenden Befehle"),
    ] {
        switch_locale(&mut ui, locale, Direction::Ltr);
        assert_interactive_a11y_roles_and_names(&ui, &format!("studio locale {locale}"));
        assert_text_present(&ui, ready, &format!("studio locale {locale}"));
        assert_text_present(&ui, empty_cmds, &format!("studio locale {locale}"));
        if locale != "en" {
            assert_no_plain_text(
                &ui,
                &["Ready", "No matching commands"],
                &format!("studio locale {locale}"),
            );
        }
    }

    let pseudo = fret_data::i18n::PseudoLocalizer::transform("Viewport ready", Direction::Rtl);
    let rtl_scene = r#"@fret(1)
import { StatusBar, StudioTokens, studio_dark } from "@fret_ui/studio"
extern pseudo_label: String
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        StatusBar(label: pseudo_label, frame: 12, fps: 60.0)
    }
}
"#;
    let mut store = fret_data::DataStore::new();
    let key = store.path("pseudo_label");
    let _ = store.set(key, pseudo.clone().into());
    let mut rtl_ui = SceneBuilder::new(rtl_scene, [640, 140])
        .direction(Direction::Rtl)
        .store(store)
        .mount();
    rtl_ui.pump(Duration::ZERO).unwrap();
    assert_clean_at(&mut rtl_ui, [640, 140], 1.0, "studio expanded rtl pseudo");
    assert_text_present(&rtl_ui, &pseudo, "studio expanded rtl pseudo");
}
