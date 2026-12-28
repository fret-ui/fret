//! 7-Dimension Official Component Completeness Matrix for `@fret_ui/studio`.

use fret_core::{
    FocusMode, KeyCode, PseudoState,
    input::NavDirection,
    layout::Direction,
    semantics::{SemanticsActions, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::Color;
use fret_test::Finder;

use super::{
    ExecutedCoverage, assert_clean_at, assert_hover_press_disabled_actions,
    assert_interactive_a11y_roles_and_names, assert_interactive_owner,
    assert_locale_catalog_key_parity, assert_no_plain_text, assert_tab_focus_ring,
    assert_text_present, drained_action_names, find_button, mount_with_arabic_catalogs, press_key,
    press_key_up, resolve_accessible_name, switch_locale,
};
use crate::craft_harness::{
    CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder,
    assert_drawlist_text_contrast_with_required, keyed, only, rects_overlap, required_bounds,
    required_text,
};
use crate::package_fixtures::part;

#[test]
fn studio_bidirectional_exported_catalog_is_complete() {
    let mut coverage = ExecutedCoverage::new("fret-ui-studio");

    for (uri, viewport) in [
        (
            "@fret_ui/stories/src/studio/compound_scene_workbench.fret",
            (1440.0, 960.0),
        ),
        (
            "@fret_ui/stories/src/studio/code_editor.fret",
            (1120.0, 760.0),
        ),
        ("@fret_ui/stories/src/studio/workspace.fret", (960.0, 720.0)),
        (
            "@fret_ui/stories/src/studio/compound_material_workbench.fret",
            (1440.0, 960.0),
        ),
        ("@fret_ui/stories/src/studio/editors.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/studio/tools.fret", (960.0, 720.0)),
        (
            "@fret_ui/stories/src/studio/canvas_workspace.fret",
            (720.0, 540.0),
        ),
        (
            "@fret_ui/stories/src/studio/inspector_scale.fret",
            (960.0, 720.0),
        ),
        (
            "@fret_ui/stories/src/studio/vector_scrub.fret",
            (760.0, 540.0),
        ),
        ("@fret_ui/stories/src/studio/gallery.fret", (960.0, 720.0)),
    ] {
        coverage.mount_and_record_story(uri, viewport);
    }

    let extra_source = r#"@fret(1)
import {
    CodeEditorSurface, CommandGroup, CommandOption, CommandSeparator, CurveEditor, DopeSheet, StudioTokens, TreeOutliner, TreeOutlinerViewport, studio_dark,
} from "@fret_ui/studio"

export component StudioExtras() {
    state selection: List<RowKey> = [1u64]
    col(w: 100%, h: 100%, pad: 8dp, gap: 8dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        TreeOutliner(
            label: "Scene Hierarchy",
            mode: .Inline,
            selection <=> selection,
            view_height: 120dp,
            items: [
                { id: 1u64, label: "Root", branch: true, expanded: true, selected: true, indent: 0dp },
                { id: 2u64, label: "Camera", branch: false, expanded: false, selected: false, indent: 16dp },
            ],
        )
        tree_view {
            col {
                host_slot(key: "content") @wire(headless::TreeView::Content)
                TreeOutlinerViewport(label: "Camera")
            }
        }
        DopeSheet(
            h: 120dp,
            rows: [{ id: "pos", label: "Position", top: 0dp, height: 24dp }],
        )
        CurveEditor(h: 120dp)
        CodeEditorSurface(h: 120dp)
        command_palette(open: true) {
            col @wire(headless::CommandPalette::Content) {
                text_input @wire(headless::CommandPalette::Input)
                CommandGroup(heading: "Tools") {
                    CommandOption(command: { id: 1u64, label: "Snap to grid" })
                }
                CommandSeparator()
            }
        }
    }
}
"#;
    coverage.mount_and_record_entries(
        "studio_extras",
        extra_source,
        &[("StudioExtras", (760.0, 540.0))],
        |_| DataStore::new(),
    );

    coverage.assert_complete(&[
        "CodeEditorSurface",
        "TreeOutliner",
        "DopeSheet",
        "CurveEditor",
        "Gallery",
        "ContextMenuPopupRoot",
        "ContextMenuTarget",
        "ContextMenuPopupContent",
        "ContextMenuSubmenu",
        "ContextMenuAction",
        "ContextMenuCheck",
        "ContextMenuRadio",
        "DockTabBarRoot",
        "DockTabBarStrip",
        "DockTabBarTab",
        "DockTabBarClose",
        "DockTabBarPanel",
        "DockTabBarTools",
        "InspectorSectionRoot",
        "InspectorSectionTrigger",
        "InspectorSectionTitle",
        "InspectorSectionTools",
        "InspectorSectionContent",
        "MenuBarRoot",
        "MenuBarMenu",
        "MenuBarTrigger",
        "MenuBarContent",
        "MenuBarItem",
        "PropertyRowRoot",
        "PropertyRowLabel",
        "PropertyRowMarker",
        "PropertyRowControl",
        "PropertyRowActions",
        "PropertyRowReason",
        "ToolStripRoot",
        "ToolStripGroup",
        "ToolStripItem",
        "ToolStripDivider",
        "ToolStripOverflow",
        "TreeOutlinerRoot",
        "TreeOutlinerViewport",
        "TreeOutlinerEntry",
        "TreeOutlinerColumns",
        "TreeOutlinerAccessories",
    ]);
}

#[test]
fn studio_p2_1_timeline_pointer_targets_excluded_from_tab_order_with_events() {
    let source = r#"@fret(1)
import { StudioTokens, TimelineEditor, studio_dark } from "@fret_ui/studio"

action hit_marker(String)
action hit_seek(Number)
action hit_loop(String)
action hit_range(String)

export component Scene() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        TimelineEditor(
            h: 100%,
            show_transport: true,
            playhead: 1.5,
            zoom: 1.5,
            loop_region: {
                start: 1.0,
                end: 4.0,
                enabled: true,
                visible: true,
                start_x: 40dp,
                end_x: 180dp,
                start_handle: true,
                end_handle: true,
            },
            markers: [{ id: "m1", label: "Intro beat", time: 2.5, x: 100dp, dragging: false }],
            rows: [{ id: "t1", label: "Camera", top: 0dp, height: 24dp }],
            range_bar: {
                domain_start: 0.0,
                domain_end: 10.0,
                start: 2.0,
                end: 6.0,
                start_fraction: 0.2,
                end_fraction: 0.6,
            },
        ) {
            on select_marker(id) => emit hit_marker(id)
            on seek(time) => emit hit_seek(time)
            on loop_range_change(start, end) => emit hit_loop(f"{start:.0}-{end:.0}")
            on range_change(start, end) => emit hit_range(f"{start:.0}-{end:.0}")
        }
    }
}
"#;
    let viewport = [720, 320];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let pointer_only_keys = [
        "timeline_range_bar",
        "timeline_range_start",
        "timeline_range_end",
        "timeline_loop",
        "timeline_loop_start",
        "timeline_loop_end",
    ];
    let pointer_only_nodes: Vec<_> = pointer_only_keys
        .iter()
        .map(|&key| {
            let node = keyed(&ui, key);
            assert_eq!(
                ui.tree.focus_mode(node),
                FocusMode::None,
                "P2-1: pointer-only target {key:?} must have FocusMode::None"
            );
            (key, node)
        })
        .collect();

    // Preserve public exported part aliases (`range_bar`, `loop_start`, `loop_end`).
    assert_eq!(part(&ui, "range_bar"), keyed(&ui, "timeline_range_bar"));
    assert_eq!(part(&ui, "loop_start"), keyed(&ui, "timeline_loop_start"));
    assert_eq!(part(&ui, "loop_end"), keyed(&ui, "timeline_loop_end"));

    // Tab through the TimelineEditor: assert NONE of the pointer-only targets ever receive
    // focus, while `timeline_marker` IS reached by Tab with a visible focus outline and activates.
    let marker = keyed(&ui, "timeline_marker");
    assert_eq!(ui.tree.focus_mode(marker), FocusMode::All);
    assert_tab_focus_ring(&mut ui, marker, viewport, backdrop, "timeline_marker");
    let _ = ui.take_output();
    press_key_up(&mut ui, KeyCode::Enter);
    let marker_actions = drained_action_names(&mut ui);
    assert!(
        marker_actions
            .iter()
            .any(|(name, arg)| name == "hit_marker" && arg.as_deref() == Some("m1")),
        "activating timeline_marker must emit select_marker(\"m1\"): {marker_actions:?}"
    );
    // Continue Tabbing through the rest of the editor and assert zero pointer-only targets are focused.
    for step in 0..48 {
        press_key(&mut ui, KeyCode::Tab);
        if let Some(focused) = ui.tree.focused() {
            for &(key, forbidden) in &pointer_only_nodes {
                assert_ne!(
                    focused, forbidden,
                    "P2-1: Tab step {step} illegally focused pointer-only target {key:?}"
                );
            }
        }
    }

    // Pointer clicks on loop area, loop handles, range bar, and range handles must still emit
    // their expected range payloads!
    for (key, expected_action, expected_payload) in [
        ("timeline_loop", "hit_loop", "1-4"),
        ("timeline_loop_start", "hit_loop", "1-4"),
        ("timeline_loop_end", "hit_loop", "1-4"),
        ("timeline_range_start", "hit_range", "2-6"),
        ("timeline_range_end", "hit_range", "2-6"),
    ] {
        let _ = ui.take_output();
        ui.click(&Finder::Key(key), true).unwrap();
        ui.pump_until_settled().unwrap();
        let actions = drained_action_names(&mut ui);
        assert!(
            actions
                .iter()
                .any(|(name, arg)| name == expected_action
                    && arg.as_deref() == Some(expected_payload)),
            "clicking {key:?} did not emit {expected_action}({expected_payload:?}): {actions:?}"
        );
    }

    // Clicking the exposed start area of timeline_range_bar emits domain range (0-10).
    let _ = ui.take_output();
    let rb = required_bounds(&ui, keyed(&ui, "timeline_range_bar"));
    let bar_point = [rb.x + 8.0, rb.y + rb.height / 2.0];
    ui.dispatch(fret_core::InputEvent::PointerDown {
        id: fret_core::PointerId::Mouse,
        point: bar_point,
        button: fret_core::PointerButton::Primary,
    });
    ui.dispatch(fret_core::InputEvent::PointerUp {
        id: fret_core::PointerId::Mouse,
        point: bar_point,
        button: fret_core::PointerButton::Primary,
    });
    ui.pump_until_settled().unwrap();
    let range_actions = drained_action_names(&mut ui);
    assert!(
        range_actions
            .iter()
            .any(|(name, arg)| name == "hit_range" && arg.as_deref() == Some("0-10")),
        "clicking timeline_range_bar background did not emit hit_range(\"0-10\"): {range_actions:?}"
    );
}

#[test]
fn studio_dim1_keyboard_focus_activation_and_inset_focus_cue() {
    let source = r#"@fret(1)
import {
    Breadcrumb, DockTabBar, IconButton, InspectorSection, ScrubNumber,
    StudioTokens, ToggleButton, ToolStrip, TreeOutliner, studio_dark,
} from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state toggled: Bool = false
    state active_tab: RowKey? = 1u64
    state clicks: Int = 0
    state num: Number? = 12.0
    state selection: List<RowKey> = [1u64]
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
        TreeOutliner(
            label: "Hierarchy",
            mode: .Inline,
            selection <=> selection,
            view_height: 84dp,
            items: [
                { id: 1u64, label: "World", branch: true, expanded: true, selected: true, indent: 0dp },
                { id: 2u64, label: "SunLight", branch: false, expanded: false, selected: false, indent: 16dp },
            ],
        )
        text(f"Activations: {clicks}")
    }
}
"#;
    let viewport = [560, 560];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let inspect = find_button(&ui, "Inspect");
    assert_interactive_owner(
        &ui,
        inspect,
        SemanticsRole::Button,
        Some("Inspect"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "studio IconButton owner",
    );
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
    assert_interactive_owner(
        &ui,
        crumb,
        SemanticsRole::Link,
        Some("Scene"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "studio Breadcrumb link",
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

    // P2-16: Locate Studio ScrubNumber explicitly and verify SpinButton role, name, and actions!
    let scrub_owner = only(
        &ui,
        Finder::Label("Position X").and(Finder::Role(SemanticsRole::SpinButton)),
    );
    assert_interactive_owner(
        &ui,
        scrub_owner,
        SemanticsRole::SpinButton,
        Some("Position X"),
        SemanticsActions::FOCUS
            | SemanticsActions::INCREMENT
            | SemanticsActions::DECREMENT
            | SemanticsActions::SET_VALUE,
        "studio ScrubNumber SpinButton",
    );
    assert_tab_focus_ring(
        &mut ui,
        scrub_owner,
        viewport,
        backdrop,
        "studio ScrubNumber",
    );

    // P1-1: Verify TreeOutliner mounted and keyboard-focusable.
    let outliner_list = keyed(&ui, "outline-inline");
    assert_interactive_owner(
        &ui,
        outliner_list,
        SemanticsRole::ListBox,
        Some("Hierarchy"),
        SemanticsActions::FOCUS,
        "studio TreeOutliner inline listbox",
    );
    assert_text_present(&ui, "SunLight", "studio TreeOutliner item");
}

#[test]
fn studio_dim2_pointer_hover_pressed_and_disabled_transitions() {
    let source = r#"@fret(1)
import { IconButton, StudioTokens, ToggleButton, studio_dark } from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"

action fired(String)

export component Scene() {
    state tog_on: Bool = false
    state tog_off: Bool = false
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        row(gap: 8dp) {
            IconButton(label: "Studio icon on", icon: $Icons.settings) { on activate => emit fired("Studio icon on") }
            IconButton(label: "Studio icon off", icon: $Icons.settings, disabled: true) { on activate => emit fired("Studio icon off") }
        }
        row(gap: 8dp) {
            ToggleButton(label: "Studio toggle on", icon: $Icons.check, checked <=> tog_on) { on activate => emit fired("Studio toggle on") }
            ToggleButton(label: "Studio toggle off", icon: $Icons.check, checked <=> tog_off, disabled: true) { on activate => emit fired("Studio toggle off") }
        }
    }
}
"#;
    // P2-15: Normal motion (`reduced_motion(false)`), target-scoped paint diffs, observable actions!
    let mut ui = SceneBuilder::new(source, [360, 180])
        .reduced_motion(false)
        .mount();
    for (enabled, disabled) in [
        ("Studio icon on", "Studio icon off"),
        ("Studio toggle on", "Studio toggle off"),
    ] {
        let on = find_button(&ui, enabled);
        let off = find_button(&ui, disabled);
        assert_hover_press_disabled_actions(
            &mut ui,
            on,
            off,
            ("fired", Some(enabled)),
            None,
            enabled,
        );
    }
}

#[test]
fn studio_dim3_all_official_themes_have_clean_layout_and_contrast() {
    let mut backgrounds = Vec::<Color>::new();
    CraftMatrix::new(&[MatrixCase::new([820, 920])])
        .layout(LayoutCheck::Clean)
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
    ScrubNumber, StatusBar, StudioTokens, ToggleButton, ToolStrip, TreeOutliner, Vec3Row, {theme},
}} from "@fret_ui/studio"
import {{ Icons }} from "@fret_ui/icons"

export component Scene() {{
    state tab: RowKey? = 1u64
    state exposure: Number? = 1.5
    state selection: List<RowKey> = [1u64]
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
        TreeOutliner(
            label: "Hierarchy",
            mode: .Inline,
            selection <=> selection,
            view_height: 88dp,
            items: [
                {{ id: 1u64, label: "MeshRoot", branch: true, expanded: true, selected: true, indent: 0dp }},
                {{ id: 2u64, label: "DirectionalLight", branch: false, expanded: false, selected: false, indent: 16dp }},
            ],
        )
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
            |&hc, case, mut ui, ctx| {
                // P2-24: Explicit contrast verdicts on all key Studio labels across all 4 themes!
                assert_drawlist_text_contrast_with_required(
                    &mut ui,
                    case.viewport,
                    ctx,
                    hc,
                    16.0,
                    &[
                        "Scene",
                        "Material",
                        "World",
                        "Select",
                        "Camera",
                        "Exposure",
                        "Position",
                        "Hierarchy",
                        "MeshRoot",
                        "Shader compiled",
                        "Viewport ready",
                    ],
                );
                assert_interactive_a11y_roles_and_names(&ui, ctx);
                // P2-16: Verify ScrubNumber SpinButton owner explicitly in every theme.
                let exposure_spin = only(
                    &ui,
                    Finder::Label("Exposure").and(Finder::Role(SemanticsRole::SpinButton)),
                );
                assert_interactive_owner(
                    &ui,
                    exposure_spin,
                    SemanticsRole::SpinButton,
                    Some("Exposure"),
                    SemanticsActions::FOCUS
                        | SemanticsActions::INCREMENT
                        | SemanticsActions::DECREMENT,
                    ctx,
                );
                backgrounds.push(ui.tree.style(keyed(&ui, "themed_root")).unwrap().background);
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
    StatusBar, StudioTokens, TreeOutliner, TreeOutlinerViewport, studio_dark, DENSITY,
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
        TreeOutliner(
            label: "Objects",
            mode: .Inline,
            view_height: 76dp,
            items: [{ id: 1u64, label: "Cube", branch: false, expanded: false, selected: true, indent: 0dp }],
        )
        StatusBar(key: "status_bar_probe", label: "Idle", frame: 10, fps: 60.0)
    }
}
"#;
    let mut rows = Vec::new();
    for density in ["compact", "studio_standard", "studio_comfortable", "touch"] {
        let mut ui = SceneBuilder::new(&source.replace("DENSITY", density), [480, 520]).mount();
        assert_clean_at(
            &mut ui,
            [480, 520],
            1.0,
            &format!("studio density {density}"),
        );
        let icon_h = required_bounds(&ui, find_button(&ui, "Options")).height;
        let status_h = required_bounds(&ui, keyed(&ui, "status_bar_probe")).height;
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
    StatusBar, StudioTokens, ToolStrip, TreeOutliner, studio_dark,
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
        TreeOutliner(
            label: "Scene",
            mode: .Inline,
            view_height: 112dp,
            items: [{ id: 1u64, label: "Camera", branch: false, expanded: false, selected: true, indent: 0dp }],
        )
        StatusBar(label: "Baked", frame: 24, fps: 120.0)
    }
}
"#;
    let viewport = [680, 920];
    let mut normal = SceneBuilder::new(source, viewport).font_scale(1.0).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    // P1-2: Enforce ZERO `TextTruncation` at BOTH 1.0x and 2.0x text scale!
    assert_clean_at(&mut normal, viewport, 1.0, "studio 1.0x text scale");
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
fn studio_dim7_a11y_and_live_locale_switching_en_fr_de_and_ar_rtl() {
    let source = r#"@fret(1)
import {
    CommandPalette, LogConsole, StatusBar, StudioTokens, TreeOutliner, TreeOutlinerViewport, studio_dark,
} from "@fret_ui/studio"

export component Scene() {
    state open: Bool = true
    col(key: "studio_l10n_root", w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        StatusBar(frame: 12, fps: 60.0)
        TreeOutliner(empty: true, view_height: 64dp)
        LogConsole(w: 100%, view_height: 96dp, rows: [])
        CommandPalette(open <=> open, commands: [])
    }
}
"#;
    assert_locale_catalog_key_parity("@fret_ui/studio");
    let mut ui = mount_with_arabic_catalogs(
        source,
        &[(
            "@fret_ui/studio",
            &[
                ("fret-ui-studio-ready", "جاهز"),
                ("fret-ui-studio-command-empty", "لا توجد أوامر مطابقة"),
                ("fret-ui-studio-command-search", "البحث في الأوامر"),
                ("fret-ui-studio-outliner", "مخطط المشهد"),
                ("fret-ui-studio-no-objects", "لا توجد كائنات"),
                ("fret-ui-studio-output", "المخرجات"),
                ("fret-ui-studio-search-log", "البحث في السجل"),
                ("fret-ui-studio-clear", "مسح"),
            ],
        )],
        [720, 720],
    );
    for (locale, ready, empty_cmds, outliner) in [
        ("en", "Ready", "No matching commands", "Outliner"),
        ("fr", "Prêt", "Aucune commande correspondante", "Hiérarchie"),
        (
            "de",
            "Bereit",
            "Keine passenden Befehle",
            "Objekthierarchie",
        ),
    ] {
        switch_locale(&mut ui, locale, Direction::Ltr);
        assert_interactive_a11y_roles_and_names(&ui, &format!("studio locale {locale}"));
        assert_text_present(&ui, ready, &format!("studio locale {locale}"));
        assert_text_present(&ui, empty_cmds, &format!("studio locale {locale}"));
        assert_text_present(&ui, outliner, &format!("studio locale {locale}"));
        if locale != "en" {
            assert_no_plain_text(
                &ui,
                &["Ready", "No matching commands", "Outliner"],
                &format!("studio locale {locale}"),
            );
        }
    }

    // P2-17: Live same-mount `en -> fr -> de -> ar` Arabic switching via compiled in-memory ar.ftl!
    switch_locale(&mut ui, "ar", Direction::Rtl);
    assert_interactive_a11y_roles_and_names(&ui, "studio live arabic rtl");
    for ar_label in [
        "جاهز",
        "لا توجد أوامر مطابقة",
        "مخطط المشهد",
        "لا توجد كائنات",
    ] {
        assert_text_present(&ui, ar_label, "studio live arabic rtl");
    }
    assert_no_plain_text(
        &ui,
        &[
            "Ready",
            "No matching commands",
            "Outliner",
            "Bereit",
            "Objekthierarchie",
        ],
        "studio live arabic rtl",
    );
    assert_eq!(
        ui.tree
            .resolved_layout_direction(keyed(&ui, "studio_l10n_root")),
        Direction::Rtl
    );
    let log_search = keyed(&ui, "search");
    assert_eq!(
        resolve_accessible_name(&ui, log_search).as_deref(),
        Some("البحث في السجل")
    );
}
