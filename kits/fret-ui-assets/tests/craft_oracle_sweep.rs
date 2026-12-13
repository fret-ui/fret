//! Pillar 3: Automated CPU craft-oracle sweep across official App, Studio, and Game registries.
//!
//! Runs without a GPU feature gate so layout overlaps, shrinkable scroll children, resting
//! invalid borders, default selection states, dialog alignment, and RTL geometry regressions
//! fail immediately in standard `cargo test --manifest-path kits/Cargo.toml --workspace`.

use std::{sync::Arc, time::Duration};

use fret_base::{RowKey, TreeRow, WriteOutcome};
use fret_core::{
    CursorIcon, EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, NodeKind,
    PointerFilter, PointerId, PseudoState, SeatId, UiAction, UiTree, UiValue,
    input::NavDirection,
    layout::{Direction, Display, Edges, ViewportMetrics},
    runtime::AxisSizing,
    semantics::{SemanticsFlags, SemanticsRole},
    text::{Blob, TextContent},
};
use fret_data::{
    DataStore, PathId, SurfaceEnvironment,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::{Color, DrawCmd, GlyphRunSource, Rect};
use fret_test::{
    Finder, FretTester, Role,
    golden::{CpuGoldenRenderer, RgbaImage},
};
use fret_tooling::{
    oracle::{
        LayoutInput, LayoutIssueKind, LayoutPolicy, OracleVerdict, TextContrastInput,
        TextContrastPaint, inspect_layout_in_viewport, inspect_text_contrast,
    },
    standard_tags,
};

#[path = "fixtures/packages.rs"]
mod package_fixtures;

const INTER: &[u8] = include_bytes!("../assets/fret-ui-app/fonts/InterVariable.ttf");
const MONO: &[u8] = include_bytes!("../assets/fret-ui-app/fonts/JetBrainsMonoVariable.ttf");

fn mount_cpu_scene(
    source: &str,
    viewport: [u32; 2],
    direction: Direction,
    font_scale: f32,
) -> FretTester {
    let size = viewport.map(|extent| extent as f32);
    mount_cpu_scene_with(
        source,
        ViewportMetrics::new(size),
        direction,
        font_scale,
        DataStore::new(),
        true,
    )
}

fn mount_cpu_scene_with(
    source: &str,
    viewport: ViewportMetrics,
    direction: Direction,
    font_scale: f32,
    mut store: DataStore,
    reduced_motion: bool,
) -> FretTester {
    let blueprint = package_fixtures::fixture(source);
    let locale = if direction == Direction::Rtl {
        "ar"
    } else {
        "en-US"
    };
    store.set_system_locale(Some(locale), direction);
    let mut env = SurfaceEnvironment::new(viewport, 96.0, 1.0).with_font_scale(font_scale);
    env.reduced_motion = Some(reduced_motion);
    let tags = standard_tags();
    let mut ui = FretTester::mount_with_options(
        blueprint,
        "Scene",
        viewport.size.into(),
        &tags,
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(env),
            ..MountOptions::default()
        },
    )
    .unwrap();
    ui.set_viewport(env.viewport);
    let root = ui.root();
    ui.store.set_surface_metrics(&ui.tree, root, env);
    ui.tree.set_reduced_motion(reduced_motion);
    ui.text_cache().font_collection_mut().clear();
    for bytes in [INTER, MONO] {
        assert_eq!(
            ui.text_cache()
                .register_font_blob(Blob::new(Arc::new(bytes))),
            1
        );
    }
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    ui
}

fn rects_overlap(a: Rect, b: Rect, eps: f32) -> bool {
    a.x + a.width > b.x + eps
        && b.x + b.width > a.x + eps
        && a.y + a.height > b.y + eps
        && b.y + b.height > a.y + eps
}

fn find_plain_text(tree: &UiTree, text: &str) -> Option<NodeId> {
    tree.node_ids().find(|&id| {
        matches!(tree.text_content(id), Some(TextContent::Plain(s)) if s == text)
            && tree
                .bounds(id)
                .is_some_and(|b| b.width > 0.0 && b.height > 0.0)
    })
}

#[track_caller]
fn required_text(ui: &FretTester, caption: &str) -> NodeId {
    let nodes: Vec<_> = ui
        .tree
        .node_ids()
        .filter(|&id| {
            ui.tree.is_painted(id)
                && matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s == caption)
        })
        .collect();
    let [node]: [_; 1] = nodes
        .try_into()
        .unwrap_or_else(|nodes| panic!("expected one painted {caption:?}, got {nodes:?}"));
    required_bounds(ui, node);
    node
}

#[track_caller]
fn required_bounds(ui: &FretTester, node: NodeId) -> Rect {
    assert!(ui.tree.is_painted(node), "{node:?} is hidden");
    let rect = ui.tree.visual_bounds(node).expect("target has no geometry");
    assert!(
        [rect.x, rect.y, rect.width, rect.height]
            .into_iter()
            .all(f32::is_finite)
            && rect.width > 0.0
            && rect.height > 0.0,
        "{node:?} has invalid geometry: {rect:?}"
    );
    rect
}

#[track_caller]
fn assert_layout(ui: &mut FretTester, viewport: [u32; 2], scale: f32, fixture: &str) {
    assert_layout_with_clip_exceptions(ui, viewport, scale, fixture, |_, _, _, _| false);
}

#[track_caller]
fn assert_layout_with_clip_exceptions(
    ui: &mut FretTester,
    viewport: [u32; 2],
    scale: f32,
    fixture: &str,
    expected_clip: impl Fn(&UiTree, NodeId, NodeId, [f32; 4]) -> bool,
) {
    let mut text = std::mem::take(ui.text_cache());
    let inspection = inspect_layout_in_viewport(
        LayoutInput {
            tree: &ui.tree,
            root: ui.root(),
            source: None,
            text: &mut text,
            text_scale: scale,
            policy: LayoutPolicy::Preview,
        },
        Rect::new(0.0, 0.0, viewport[0] as f32, viewport[1] as f32),
    );
    *ui.text_cache() = text;
    let failures: Vec<_> = inspection
        .issues
        .iter()
        .filter(|issue| match issue.kind {
            LayoutIssueKind::InvalidRect
            | LayoutIssueKind::ZeroWidth
            | LayoutIssueKind::ZeroHeight => true,
            LayoutIssueKind::ChildOverflow { container } => !issue
                .finding
                .overflow_px
                .is_some_and(|overflow| expected_clip(&ui.tree, issue.node, container, overflow)),
            _ => false,
        })
        .map(|issue| {
            (
                &issue.kind,
                issue.node,
                std::iter::successors(Some(issue.node), |&node| ui.tree.parent(node))
                    .filter_map(|node| ui.tree.key(node).map(|key| (node, key)))
                    .collect::<Vec<_>>(),
                ui.tree.text_content(issue.node),
                &issue.finding.measurements,
            )
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{fixture}: layout failures: {failures:?}"
    );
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

#[track_caller]
fn only(ui: &FretTester, finder: Finder<'_>) -> NodeId {
    let matches = finder.find(&ui.snapshot());
    assert_eq!(matches.len(), 1, "expected one match, got {matches:?}");
    matches[0]
}

fn key_down(ui: &mut FretTester, key: KeyCode) {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
}

#[track_caller]
fn assert_action(ui: &mut FretTester, name: &str, value: Option<UiValue>) {
    let output = ui.take_output();
    assert!(
        matches!(output.actions.as_slice(), [UiAction::Trigger { action, payload, .. }]
            if ui.store.action_interner().resolve(*action) == Some(name) && *payload == value),
        "expected {name} {value:?}, got {:?}",
        output.actions
    );
}

#[track_caller]
fn accept_write(ui: &mut FretTester, target: PathId, expected: &UiValue) -> Vec<UiAction> {
    let output = ui.take_output();
    let commits: Vec<_> = output
        .actions
        .iter()
        .filter(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    ..
                }
            )
        })
        .collect();
    let [
        action @ UiAction::SetPath {
            path,
            mode: EditMode::Absolute(value),
            ..
        },
    ] = commits.as_slice()
    else {
        panic!(
            "expected one absolute write to {target:?}, got {:?}",
            output.actions
        );
    };
    assert_eq!((*path, value), (target, expected));
    assert!(ui.store.set(target, expected.clone()));
    let revision = ui.store.revision(target).unwrap();
    assert!(ui.acknowledge_base_write(
        action,
        WriteOutcome::Accepted {
            canonical: expected.clone(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.store.get(target), Some(expected));
    output.actions
}

#[track_caller]
fn assert_reaches_scroll_end(ui: &mut FretTester, viewport: NodeId, tail: NodeId, axis: usize) {
    let content = std::iter::successors(Some(tail), |node| ui.tree.parent(*node))
        .find(|&node| ui.tree.parent(node) == Some(viewport))
        .expect("last item is inside the scroll viewport");
    let style = ui.tree.style(content).unwrap();
    assert_eq!([style.w, style.h][axis], Some(AxisSizing::Fit));
    let range = ui.tree.scroll_limit(viewport);
    assert!(range[axis] > 16.0, "scroll range: {range:?}");
    let bounds = ui.tree.visual_bounds(viewport).unwrap();
    let mut delta = [0.0; 2];
    delta[axis] = 30.0;
    ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ],
        delta,
        modifiers: Modifiers::default(),
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.scroll_offset(viewport)[axis] > 0.0);
    let _ = ui.tree.set_scroll_offset(viewport, range);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.scroll_offset(viewport)[axis], range[axis]);
    let tail = ui.tree.visual_bounds(tail).unwrap();
    let [start, end, tail_start, tail_end] = if axis == 0 {
        [
            bounds.x,
            bounds.x + bounds.width,
            tail.x,
            tail.x + tail.width,
        ]
    } else {
        [
            bounds.y,
            bounds.y + bounds.height,
            tail.y,
            tail.y + tail.height,
        ]
    };
    assert!(
        tail_start >= start - 0.5 && tail_end <= end + 0.5,
        "{tail:?} in {bounds:?}"
    );
}

#[test]
fn official_scroll_views_keep_the_last_row_reachable() {
    let source = r#"@fret(1)
import { DataGrid, GridTileSkin, ScrollArea, Tabs } from "@fret_ui/app"
import { AssetGrid, LogConsole } from "@fret_ui/studio"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp) {
        row(w: 100%, gap: 12dp) {
            LogConsole(w: 320dp, view_height: 64dp, filters: false, can_clear: false, rows: [
                { id: 1u64, message: "First log" }, { id: 2u64, message: "Second log" },
                { id: 3u64, message: "Third log" }, { id: 4u64, message: "Fourth log" },
                { id: 5u64, message: "Final log" },
            ])
            ScrollArea(w: 250dp, h: 64dp, label: "Queue") {
                for index in [1, 2, 3, 4] key index {
                    row(w: 100%, h: 36dp) { text(f"Queue {index}") }
                }
            }
        }
        row(w: 100%, gap: 12dp) {
            Tabs(w: 360dp, orientation: "vertical", items: [
                { id: 1u64, label: "Tab 1" }, { id: 2u64, label: "Tab 2" },
                { id: 3u64, label: "Tab 3" }, { id: 4u64, label: "Tab 4" },
                { id: 5u64, label: "Tab 5" }, { id: 6u64, label: "Tab 6" },
                { id: 7u64, label: "Tab 7" }, { id: 8u64, label: "Tab 8" },
                { id: 9u64, label: "Tab 9" }, { id: 10u64, label: "Tab 10" },
                { id: 11u64, label: "Tab 11" }, { id: 12u64, label: "Final tab" },
            ])
            AssetGrid(label: "Asset browser", w: 240dp, view_height: 96dp, assets: [
                { id: 1u64, label: "Asset A" }, { id: 2u64, label: "Asset B" },
                { id: 3u64, label: "Asset C" }, { id: 4u64, label: "Asset D" },
                { id: 5u64, label: "Asset E" }, { id: 6u64, label: "Final asset" },
            ])
        }
        DataGrid(w: 250dp, viewport_height: 92, show_header: false) {
            fill tile {
                for index in [1, 2, 3, 4, 5, 6, 7, 8] key index {
                    row(w: 92dp, h: 54dp, skin: GridTileSkin, item_key: index)
                        as part tile {
                        text(f"Tile {index}")
                    }
                }
            }
        }
    }
}
"#;
    let mut ui = mount_cpu_scene(source, [720, 650], Direction::Ltr, 1.0);
    for tail in ["Final log", "Queue 4", "Final tab", "Final asset", "Tile 8"] {
        let last = find_plain_text(&ui.tree, tail).unwrap_or_else(|| panic!("missing {tail}"));
        let viewport = std::iter::successors(ui.tree.parent(last), |node| ui.tree.parent(*node))
            .find(|&node| ui.tree.scroll_viewport_rect(node).is_some())
            .unwrap_or_else(|| panic!("no scroll viewport for {tail}"));
        assert_reaches_scroll_end(&mut ui, viewport, last, 1);
    }
}

#[test]
fn scroll_area_keeps_horizontal_and_two_axis_overflow() {
    for orientation in ["horizontal", "both"] {
        let source = format!(
            r#"@fret(1)
import {{ ScrollArea }} from "@fret_ui/app"
export component Scene() {{
    ScrollArea(w: 144dp, h: 80dp, orientation: "{orientation}") {{
        row(w: 160dp, h: 48dp) {{ text("First") }}
        row(w: 280dp, h: 72dp) {{ text("Last", w: 100%, text_align: .end) }}
    }}
}}
"#
        );
        let mut ui = mount_cpu_scene(&source, [400, 200], Direction::Ltr, 1.0);
        let viewport = only(&ui, Finder::Key("scroll_area_viewport"));
        let content = ui.tree.children(viewport)[0];
        let range = ui.tree.scroll_limit(viewport);
        assert_eq!(ui.tree.style(content).unwrap().w, Some(AxisSizing::Fit));
        assert!(range[0] > 100.0, "{orientation}: {range:?}");
        if orientation == "both" {
            let last = find_plain_text(&ui.tree, "Last").unwrap();
            assert_reaches_scroll_end(&mut ui, viewport, last, 1);
        }
    }
}

#[test]
fn color_picker_retains_its_scrollable_controls_in_a_short_surface() {
    let source = r##"@fret(1)
import { ColorPickerPopover } from "@fret_ui/studio"
export component Scene() {
    state hex: String = "#4488ff"
    col(w: 100%, h: 100%, pad: 12dp) {
        ColorPickerPopover(open: true, hex <=> hex, hdr: true, w: 220dp) {
            fill tools {
                col(h: 420dp) { text("Picker tools") }
            }
        }
    }
}
"##;
    let mut ui = mount_cpu_scene(source, [440, 450], Direction::Ltr, 1.0);
    let viewport = only(&ui, Finder::Key("color-picker-panel"));
    let last = only(
        &ui,
        Finder::Label("Save swatch").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_reaches_scroll_end(&mut ui, viewport, last, 1);
}

#[test]
fn tag_input_projects_invalid_focus_and_anchors_its_results() {
    let source = r#"@fret(1)
import { TagInput, light } from "@fret_ui/app"
export component Scene() {
    state tags: List<RowKey> = [1u64]
    col(w: 100%, h: 100%, pad: 24dp) @theme(apply: light) {
        TagInput(w: 280dp, label: "Project tags", value <=> tags,
            description: "Choose a project tag.",
            error: "MissingProjectTagMissingProjectTagMissingProjectTagMissingProjectTag",
            items: [{ id: 1u64, label: "Design" }, { id: 2u64, label: "QA" }],
        )
    }
}
"#;
    let mut ui = mount_cpu_scene(source, [512, 400], Direction::Ltr, 1.0);
    let editor = package_fixtures::part(&ui, "input");
    let frame = ui.tree.parent(editor).unwrap();
    let error = find_plain_text(
        &ui.tree,
        "MissingProjectTagMissingProjectTagMissingProjectTagMissingProjectTag",
    )
    .unwrap();
    assert!(ui.tree.is_text_selectable(error));
    assert!(
        ui.tree
            .semantic_flags(frame)
            .contains(SemanticsFlags::INVALID)
    );
    assert!(
        ui.tree
            .authored_semantics(editor)
            .unwrap()
            .flags
            .contains(SemanticsFlags::INVALID)
    );
    assert_eq!(
        ui.tree.semantic_node(editor).unwrap().described_by,
        Some(error)
    );
    let mut text = std::mem::take(ui.text_cache());
    assert!(text.full_text_metrics(&ui.tree, error).unwrap().lines > 1);
    *ui.text_cache() = text;
    let rest = ui.tree.style(frame).unwrap();
    assert_eq!(rest.decoration.map_or(0.0, |ink| ink.ring_width), 0.0);

    assert!(ui.tree.set_focus_in(ui.root(), editor));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(editor));
    let frame_style = ui.tree.style(frame).unwrap();
    let ring = frame_style.decoration.unwrap();
    assert!(
        ring.ring_width >= 2.0 && ring.ring_color.r > ring.ring_color.g,
        "{ring:?}, editor {:?}, frame {:?}",
        ui.tree.pseudo_state(editor),
        ui.tree.pseudo_state(frame)
    );
    assert!(ui.tree.pseudo_state(editor).contains(PseudoState::FOCUSED));

    let popup = package_fixtures::part(&ui, "content");
    assert!(ui.tree.is_painted(popup));
    let popup = ui.tree.visual_bounds(popup).unwrap();
    let anchor = ui.tree.visual_bounds(frame).unwrap();
    assert!((popup.x - anchor.x).abs() <= 1.0, "{popup:?}, {anchor:?}");
    assert!(
        (popup.y - (anchor.y + anchor.height)).abs() <= 1.0,
        "{popup:?}, {anchor:?}"
    );
}

#[test]
fn active_grid_tile_and_invalid_destructive_button_keep_their_focus_cues() {
    let source = r#"@fret(1)
import { Button, DataGrid, GridTileSkin, Switch, light } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 8dp) @theme(apply: light) {
        Switch(label: "Enabled switch")
        Switch(label: "Disabled switch", disabled: true)
        Button(label: "Delete", variant: .DestructiveSolid, aria_invalid: true)
        DataGrid(w: 260dp) {
            fill tile {
                frame(key: "file_tile", w: 92dp, h: 54dp, skin: GridTileSkin, item_key: 1u64)
                    as part tile
            }
        }
    }
}
"#;
    let mut ui = mount_cpu_scene(source, [400, 360], Direction::Ltr, 1.0);
    let switch = |name| Finder::Label(name).and(Finder::Role(SemanticsRole::Switch));
    let enabled = only(&ui, switch("Enabled switch"));
    let disabled = only(&ui, switch("Disabled switch"));
    let enabled_style = ui.tree.style(enabled).unwrap();
    let disabled_style = ui.tree.style(disabled).unwrap();
    assert!(
        ui.tree
            .semantic_flags(disabled)
            .contains(SemanticsFlags::DISABLED)
    );
    assert!(disabled_style.opacity < enabled_style.opacity);
    assert_eq!(enabled_style.cursor, Some(CursorIcon::Pointer));
    assert_ne!(disabled_style.cursor, Some(CursorIcon::Pointer));

    let destructive = only(
        &ui,
        Finder::Label("Delete").and(Finder::Role(SemanticsRole::Button)),
    );
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(enabled));
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(destructive));
    assert!(
        ui.tree
            .pseudo_state(destructive)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    assert!(
        ui.tree
            .semantic_flags(destructive)
            .contains(SemanticsFlags::INVALID)
    );
    let tile = only(&ui, Finder::Key("file_tile"));
    ui.tree
        .set_pseudo_state(tile, PseudoState::FOCUS_VISIBLE | PseudoState::ACTIVE, true);
    ui.pump(Duration::ZERO).unwrap();
    let ring = |node| ui.tree.style(node).unwrap().decoration.unwrap();
    assert_eq!(ring(destructive).ring_width, 3.0);
    assert_eq!(ring(destructive).ring_offset, 2.0);
    assert!(ring(tile).ring_width >= 2.0);
    assert_eq!(ring(tile).ring_offset, 0.0);
}

#[test]
fn studio_coordinate_order_and_disabled_link_follow_direction_and_theme() {
    for (theme, opacity) in [("studio_dark", 0.5), ("studio_high_contrast", 1.0)] {
        let source = format!(
            r#"@fret(1)
import {{ Vec3Row, {theme} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100%, h: 100%, pad: 16dp) @theme(apply: {theme}) {{
        Vec3Row(label: "Position", read_only: true, show_link: true)
    }}
}}
"#
        );
        let ui = mount_cpu_scene(&source, [780, 180], Direction::Rtl, 1.0);
        let axes = ["X", "Y", "Z"].map(|name| find_plain_text(&ui.tree, name).unwrap());
        let bounds = axes.map(|axis| {
            assert_eq!(ui.tree.resolved_layout_direction(axis), Direction::Ltr);
            ui.tree.visual_bounds(axis).unwrap()
        });
        for pair in bounds.windows(2) {
            let [before, after] = [pair[0], pair[1]];
            assert!(after.y > before.y + 1.0 || after.x > before.x, "{bounds:?}");
        }
        let link = only(
            &ui,
            Finder::Label("Link Position axes").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(
            ui.tree
                .semantic_flags(link)
                .contains(SemanticsFlags::DISABLED)
        );
        assert_eq!(ui.tree.style(link).unwrap().opacity, opacity, "{theme}");
    }
}

#[test]
fn devtools_element_actions_have_distinct_focus_and_activation_in_rtl() {
    let source = r#"@fret(1)
import { DevTools, studio_dark } from "@fret_ui/studio"
export component Scene() {
    state selected: Bool = false
    state expanded: Bool = false
    col(w: 100%, h: 100%) @theme(apply: studio_dark) {
        DevTools(elements: [{ id: 1u64, label: "Transforms", branch: true, expanded: expanded }]) {
            on select_element(key) => set selected = key == 1u64
            on toggle_branch(key) => set expanded = key == 1u64 && !expanded
        }
        if selected { text("Selected element") }
    }
}
"#;
    let mut ui = mount_cpu_scene(source, [620, 400], Direction::Rtl, 1.0);
    let button = |name| Finder::Label(name).and(Finder::Role(SemanticsRole::Button));
    let item = only(&ui, button("Transforms"));
    let expand = only(&ui, button("Expand Transforms"));
    assert_eq!(ui.tree.parent(item), ui.tree.parent(expand));
    for control in Finder::Role(SemanticsRole::Button).find(&ui.snapshot()) {
        assert!(
            std::iter::successors(ui.tree.parent(control), |node| ui.tree.parent(*node)).all(
                |node| ui
                    .tree
                    .semantic_node(node)
                    .is_none_or(|semantics| semantics.role != SemanticsRole::Button)
            )
        );
    }
    let icon = ui.tree.children(expand)[0];
    assert!(ui.tree.style(icon).unwrap().mirror_rtl);
    assert_eq!(ui.tree.resolved_layout_direction(icon), Direction::Rtl);
    assert!(ui.tree.set_focus_in(ui.root(), item));
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(expand));
    key_down(&mut ui, KeyCode::Enter);
    assert!(find_plain_text(&ui.tree, "Selected element").is_none());
    let collapse = only(&ui, button("Collapse Transforms"));
    assert!(
        !ui.tree
            .style(ui.tree.children(collapse)[0])
            .unwrap()
            .mirror_rtl
    );
    ui.click(&button("Collapse Transforms"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    only(&ui, button("Expand Transforms"));
    ui.click(&button("Transforms"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(find_plain_text(&ui.tree, "Selected element").is_some());
}

#[test]
fn scaled_password_pin_table_and_inventory_leave_room_for_glyphs() {
    let source = r#"@fret(1)
import { AppTokens, DataTable, PasswordInput, PinInput, light } from "@fret_ui/app"
import { InventoryGrid } from "@fret_ui/game"
export component Scene() {
    state password: Secret<String> = "abc"
    state other_password: Secret<String> = "a-longer-password-fixture"
    state digits: String = "812"
    col(w: 286dp, h: 100%, pad: 12dp, gap: 8dp, text_style: $AppTokens.font.body)
        @theme(apply: light) {
        PasswordInput(label: "Password", value <=> password)
        PasswordInput(label: "New password", value <=> other_password)
        PinInput(value <=> digits, length: 3)
        DataTable(
            columns: [{ id: 1u64, label: "Files" }],
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Sky.png" }] }],
        )
        InventoryGrid(slots: [{ id: 1u64, label: "Medkit", quantity: 3 }])
    }
}
"#;
    let viewport = [286, 830];
    let normal = mount_cpu_scene(source, viewport, Direction::Ltr, 1.0);
    let mut scaled = mount_cpu_scene(source, viewport, Direction::Ltr, 2.0);
    let editors = |ui: &FretTester| {
        let editors = Finder::Role(SemanticsRole::TextInput)
            .find(&ui.snapshot())
            .into_iter()
            .filter(|&node| {
                ui.tree
                    .semantic_flags(node)
                    .contains(SemanticsFlags::SECRET)
            })
            .collect::<Vec<_>>();
        let [first, second]: [_; 2] = editors.try_into().expect("two password editors");
        let sizes = [first, second].map(|node| {
            let bounds = ui.tree.bounds(node).unwrap();
            let semantic = ui.tree.semantic_node(node).unwrap();
            assert_eq!(semantic.value, None);
            [bounds.width, bounds.height]
        });
        assert_eq!(
            sizes[0], sizes[1],
            "password geometry depends on public metrics"
        );
        sizes[0]
    };
    let [width, height] = editors(&scaled);
    assert!(width > 0.0 && width < viewport[0] as f32);
    assert!(height > editors(&normal)[1] * 1.5);
    let draw = scaled.draw_list();
    let mut masked_glyphs = 0;
    for command in draw.commands() {
        if let DrawCmd::GlyphRun {
            source: GlyphRunSource::PrivateText { start, count },
            ..
        } = command
        {
            masked_glyphs += *count;
            assert!(
                draw.glyphs()[*start as usize..(*start + *count) as usize]
                    .iter()
                    .all(|glyph| f32::from(glyph.key.size_px_q4) / 16.0 <= height)
            );
        }
    }
    assert!(
        masked_glyphs > 0,
        "the password fixture must draw masked ink"
    );

    let normal_digit = find_plain_text(&normal.tree, "8").unwrap();
    let scaled_digit = find_plain_text(&scaled.tree, "8").unwrap();
    let normal_digit = normal.tree.bounds(normal_digit).unwrap();
    let scaled_digit = scaled.tree.bounds(scaled_digit).unwrap();
    assert!(scaled_digit.width > normal_digit.width && scaled_digit.height > normal_digit.height);
    let stack = package_fixtures::parts(&scaled, "input")
        .find(|&input| {
            scaled
                .tree
                .semantic_node(input)
                .and_then(|node| node.label)
                .as_deref()
                == Some("Verification code")
        })
        .and_then(|input| scaled.tree.parent(input))
        .expect("PIN editor stack");
    assert!(scaled.tree.bounds(stack).unwrap().height >= scaled_digit.height);

    let mut text = std::mem::take(scaled.text_cache());
    for caption in ["8", "1", "2", "Files", "Sky.png", "Medkit", "×3"] {
        let node =
            find_plain_text(&scaled.tree, caption).unwrap_or_else(|| panic!("missing {caption}"));
        let content = scaled.tree.content_bounds(node).unwrap();
        let metrics = text.full_text_metrics(&scaled.tree, node).unwrap();
        let parent = scaled.tree.parent(node).unwrap();
        let available = scaled.tree.content_bounds(parent).unwrap();
        assert!(
            metrics.size[0] <= content.width.min(available.width) + 0.5
                && metrics.size[1] <= content.height.min(available.height) + 0.5,
            "{caption}: text {metrics:?} inside {content:?} and {available:?}"
        );
    }
    for caption in ["Files", "Sky.png", "Medkit"] {
        let extent = |ui: &FretTester| {
            let node = find_plain_text(&ui.tree, caption).unwrap();
            let parent = ui.tree.parent(node).unwrap();
            ui.tree.bounds(parent).unwrap()
        };
        if caption == "Medkit" {
            assert!(extent(&scaled).width > extent(&normal).width * 1.5);
        } else {
            assert!(extent(&scaled).height > extent(&normal).height);
        }
    }
}

#[test]
fn six_digit_pin_and_separator_fit_the_narrow_high_contrast_rtl_column() {
    let source = r#"@fret(1)
import { PinInput, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(w: 286dp, pad: 8dp) @theme(apply: high_contrast) {
        PinInput(value: "123456", separator_at: 3)
    }
}
"#;
    let mut ui = mount_cpu_scene(source, [286, 180], Direction::Rtl, 2.0);
    let labels = ["1", "2", "3", "–", "4", "5", "6"];
    let mut right = 0.0;
    let mut text = std::mem::take(ui.text_cache());
    for label in labels {
        let node = find_plain_text(&ui.tree, label).unwrap();
        let bounds = ui.tree.bounds(node).unwrap();
        let content = ui.tree.content_bounds(node).unwrap();
        let metrics = text.full_text_metrics(&ui.tree, node).unwrap();
        assert!(bounds.x >= right - 0.5 && bounds.x + bounds.width <= 286.0);
        assert!(metrics.size[0] <= content.width + 0.5 && metrics.size[1] <= content.height + 0.5);
        right = bounds.x + bounds.width;
    }
}

#[test]
fn disabled_menu_item_takes_keyboard_focus_and_keeps_its_ring() {
    let mut ui = mount_cpu_scene(
        r#"@fret(1)
import { Menu, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp) @theme(apply: high_contrast) {
        Menu(trigger_label: "Commands", items: [
            { id: 1u64, label: "Available" },
            { id: 2u64, label: "Unavailable", disabled: true },
        ])
    }
}
"#,
        [360, 220],
        Direction::Ltr,
        1.0,
    );
    key_down(&mut ui, KeyCode::Tab);
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    let item = |label| Finder::Role(SemanticsRole::MenuItem).and(Finder::Label(label));
    let first = only(&ui, item("Available"));
    let disabled = only(&ui, item("Unavailable"));
    assert_eq!(ui.tree.focused(), Some(first));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(disabled));
    assert!(
        ui.tree
            .pseudo_state(disabled)
            .contains(PseudoState::DISABLED | PseudoState::FOCUS_VISIBLE)
    );
    let ring = ui.tree.style(disabled).unwrap().decoration.unwrap();
    assert_eq!(ring.ring_width, 2.0);
    assert_eq!(ring.ring_color.a, 1.0);
    key_down(&mut ui, KeyCode::Enter);
    assert_eq!(ui.tree.focused(), Some(disabled));
    assert!(ui.take_output().actions.is_empty());
}

#[test]
fn studio_gallery_property_rows_never_overlap_across_viewports_themes_and_text_scales() {
    for palette in ["Light", "Dark", "HighContrast"] {
        let source = format!(
            r#"@fret(1)

import {{ Gallery }} from "@fret_ui/studio/gallery.fret"

export component Scene() {{
    Gallery(w: $view.w, h: $view.h, palette: .{palette})
}}
"#
        );
        for (viewport, scale) in [([672, 560], 1.0), ([1220, 860], 1.0), ([672, 560], 2.0)] {
            let mut ui = mount_cpu_scene(&source, viewport, Direction::Ltr, scale);
            let label = format!("{palette} {}x{} @{scale}x", viewport[0], viewport[1]);
            let track_label = required_text(&ui, "Tracks");
            let ruler = ui.tree.parent(track_label).unwrap();
            let [_, ruler_track]: [_; 2] = ui.tree.children(ruler).try_into().unwrap();
            let sheet = ui.tree.parent(ruler).unwrap();
            let [_, body]: [_; 2] = ui.tree.children(sheet).try_into().unwrap();
            let tracks = ui.tree.children(body)[0];
            let pane_clip =
                std::iter::successors(ui.tree.parent(sheet), |&node| ui.tree.parent(node))
                    .find(|&node| ui.tree.clip_axes(node)[1]);
            let asset_grid = only(&ui, Finder::Key("grid"));
            assert_layout_with_clip_exceptions(
                &mut ui,
                viewport,
                scale,
                &label,
                |tree, node, container, [left, top, right, bottom]| {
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
                    // The fixed dope sheet can extend below the split pane at this size.
                    if Some(container) == pane_clip
                        && std::iter::successors(Some(node), |&node| tree.parent(node))
                            .any(|node| node == sheet)
                        && left == 0.0
                        && top == 0.0
                        && right == 0.0
                    {
                        return true;
                    }
                    // The fixed track rows center their text even when its line box is taller.
                    if container == tracks
                        && tree.parent(node).and_then(|row| tree.parent(row)) == Some(tracks)
                        && tree.text_content(node).is_some()
                        && left == 0.0
                        && right == 0.0
                    {
                        return true;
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

            let keyed = required_bounds(&ui, required_text(&ui, "Keyed"));
            let focal = required_bounds(&ui, required_text(&ui, "Focal length"));
            assert!(
                keyed.y + keyed.height <= focal.y + 0.25,
                "{label}: 'Keyed' ({keyed:?}) overlaps 'Focal length' ({focal:?})"
            );
            if palette == "Light" && scale == 2.0 {
                ui.pump(Duration::ZERO).unwrap();
                capture_fixture(&mut ui, "studio-gallery-narrow-2x.png");
            }
        }
    }
}

#[test]
fn app_gallery_craft_defaults_and_layout_hold_across_themes_directions_and_scales() {
    for (theme, module) in [
        ("light", "@fret_ui/app/themes/light.fret"),
        ("dark", "@fret_ui/app/themes/dark.fret"),
        ("high_contrast", "@fret_ui/app/themes/high_contrast.fret"),
    ] {
        let source = format!(
            r#"@fret(1)

import {{ Gallery }} from "@fret_ui/app/gallery.fret"
import {{ {theme} }} from "{module}"

export component Scene() {{
    Gallery(w: 100%, h: 100%) @theme(apply: {theme})
}}
"#
        );
        for (viewport, dir, scale) in [
            ([1220, 860], Direction::Ltr, 1.0),
            ([672, 560], Direction::Ltr, 1.0),
            ([1220, 860], Direction::Rtl, 1.0),
            ([1220, 860], Direction::Ltr, 2.0),
        ] {
            let mut ui = mount_cpu_scene(&source, viewport, dir, scale);
            let label = format!("{theme} {dir:?} {}x{} @{scale}x", viewport[0], viewport[1]);

            let vp = Rect::new(0.0, 0.0, viewport[0] as f32, viewport[1] as f32);
            let mut text = std::mem::take(ui.text_cache());
            let inspection = inspect_layout_in_viewport(
                LayoutInput {
                    tree: &ui.tree,
                    root: ui.root(),
                    source: None,
                    text: &mut text,
                    text_scale: scale,
                    policy: LayoutPolicy::Preview,
                },
                vp,
            );
            *ui.text_cache() = text;
            let invalid: Vec<_> = inspection
                .issues
                .iter()
                .filter(|issue| matches!(issue.kind, LayoutIssueKind::InvalidRect))
                .collect();
            assert!(
                invalid.is_empty(),
                "{label}: invalid layout rects: {invalid:?}"
            );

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
            assert_eq!(
                ui.tree.style(dot).unwrap().opacity,
                1.0,
                "{label}: Balanced dot"
            );
            for other_name in ["Draft", "High"] {
                let other = radio(other_name);
                assert!(
                    !ui.tree.pseudo_state(other).contains(PseudoState::CHECKED),
                    "{label}: {other_name} must start unchecked"
                );
                let other_dot = ui.tree.find_by_key(other, "radio_dot").unwrap();
                assert_eq!(
                    ui.tree.style(other_dot).unwrap().opacity,
                    0.0,
                    "{label}: {other_name} dot"
                );
            }

            // Form submit button spans full form width in Gallery.
            let [submit]: [_; 1] = Finder::Label("Apply settings")
                .and(Finder::Role(SemanticsRole::Button))
                .find(&ui.snapshot())
                .try_into()
                .expect("Apply settings button");
            let submit_bounds = ui.tree.bounds(submit).unwrap();
            let form_bounds = ui.tree.bounds(ui.tree.parent(submit).unwrap()).unwrap();
            assert!(
                submit_bounds.width >= form_bounds.width * 0.85,
                "{label}: Apply settings ({submit_bounds:?}) should span form ({form_bounds:?})"
            );
        }
    }
}

#[test]
fn app_component_craft_dialog_footer_ghost_close_invalid_borders_and_carousel_caption() {
    let source = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"
import { Button } from "@fret_ui/app/components/button.fret"
import { Carousel } from "@fret_ui/app/components/carousel.fret"
import { Dialog } from "@fret_ui/app/components/dialog.fret"
import { SegmentedControl } from "@fret_ui/app/components/segmented_control.fret"
import { Switch } from "@fret_ui/app/components/switch.fret"

export component Scene() {
    state writing: Bool = true
    state segment: RowKey? = 1u64
    state page: Int = 1
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, gap: $AppTokens.space.md, bg: $AppTokens.surface.base) @theme(apply: light) {
        Switch(checked <=> writing, label: "Write", aria_invalid: true)
        SegmentedControl(
            items: [{ id: 1u64, label: "Summary" }, { id: 2u64, label: "Details" }],
            selected <=> segment,
            aria_invalid: true,
        )
        Carousel(
            page <=> page,
            autoplay: 1500,
            slides: [{ id: 1u64, label: "Morning" }, { id: 2u64, label: "Evening" }],
        )
        Dialog(open: true, title: "Project settings") {
            fill body { text("Body copy") }
            fill footer {
                Button(label: "Cancel", variant: .Secondary)
                Button(label: "Save", variant: .Solid)
            }
        }
    }
}
"#;
    let ui = mount_cpu_scene(source, [720, 560], Direction::Ltr, 1.0);

    // 1. Resting invalid Switch and checked SegmentedControl both show a visible danger border.
    for (name, role) in [
        ("Write", SemanticsRole::Switch),
        ("Summary", SemanticsRole::RadioButton),
    ] {
        let [node]: [_; 1] = Finder::Label(name)
            .and(Finder::Role(role))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let style = ui.tree.style(node).unwrap();
        let has_border = style.border_width > 0.0
            || style
                .border_width_overrides
                .into_iter()
                .flatten()
                .any(|w| w > 0.0);
        assert!(
            has_border,
            "{name}: invalid control must have non-zero resting border width"
        );
        assert!(
            style.border_color.r > style.border_color.g && style.border_color.a > 0.7,
            "{name}: invalid resting border must be danger-tinted, got {:?}",
            style.border_color
        );
    }

    // 2. Dialog footer spans panel width and right-aligns buttons; close button is ghost (no resting border/fill).
    let [dialog]: [_; 1] = Finder::Role(SemanticsRole::Dialog)
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let dialog_bounds = ui.tree.bounds(dialog).unwrap();
    let [cancel]: [_; 1] = Finder::Label("Cancel")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let cancel_bounds = ui.tree.bounds(cancel).unwrap();
    assert!(
        cancel_bounds.x > dialog_bounds.x + dialog_bounds.width * 0.4,
        "Dialog footer Cancel ({cancel_bounds:?}) must align toward logical end of panel ({dialog_bounds:?})"
    );
    let close = ui
        .tree
        .find_by_key(dialog, "dialog_close")
        .expect("Dialog close button");
    let close_style = ui.tree.style(close).unwrap();
    assert_eq!(
        close_style.background.a, 0.0,
        "Dialog close button should use ghost transparent resting background"
    );
    assert_eq!(
        close_style.border_color.a, 0.0,
        "Dialog close button should use ghost transparent resting border"
    );

    // 3. Carousel autoplay toggle updates both visible caption and a11y_label on activation.
    let toggle = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| ui.mounted().unwrap().part(n) == Some("autoplay_toggle"))
        .expect("Carousel autoplay_toggle part");
    let visible_text = |ui: &FretTester| {
        ui.tree
            .children(toggle)
            .iter()
            .copied()
            .filter(|&c| {
                ui.tree.style(c).is_some_and(|s| {
                    s.display != Display::None
                        && s.display_mode != fret_core::layout::DisplayMode::None
                })
            })
            .find_map(|c| match ui.tree.text_content(c) {
                Some(TextContent::Plain(t)) => Some(t.to_owned()),
                _ => None,
            })
    };
    let visible_icon_count = |ui: &FretTester| {
        ui.tree
            .children(toggle)
            .iter()
            .copied()
            .filter(|&c| {
                matches!(ui.tree.kind(c), Some(NodeKind::Icon { .. }))
                    && ui.tree.style(c).is_some_and(|s| {
                        s.display != Display::None
                            && s.display_mode != fret_core::layout::DisplayMode::None
                    })
            })
            .count()
    };
    assert_eq!(visible_text(&ui).as_deref(), Some("Pause slide rotation"));
    assert_eq!(visible_icon_count(&ui), 1);

    // Focus toggle directly (Dialog is modal, so activate via programmatic focus + Enter or direct press on a non-modal scene).
    let carousel_only = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"
import { Carousel } from "@fret_ui/app/components/carousel.fret"

export component Scene() {
    state page: Int = 1
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) @theme(apply: light) {
        Carousel(
            page <=> page,
            autoplay: 1500,
            slides: [{ id: 1u64, label: "Morning" }, { id: 2u64, label: "Evening" }],
        )
    }
}
"#;
    let mut c_ui = mount_cpu_scene(carousel_only, [440, 180], Direction::Ltr, 1.0);
    let c_toggle = c_ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| c_ui.mounted().unwrap().part(n) == Some("autoplay_toggle"))
        .unwrap();
    assert!(c_ui.tree.set_focus_in(c_ui.root(), c_toggle));
    c_ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
        repeat: false,
    });
    c_ui.pump(Duration::ZERO).unwrap();
    let visible_after = c_ui
        .tree
        .children(c_toggle)
        .iter()
        .copied()
        .filter(|&c| {
            c_ui.tree.style(c).is_some_and(|s| {
                s.display != Display::None && s.display_mode != fret_core::layout::DisplayMode::None
            })
        })
        .find_map(|c| match c_ui.tree.text_content(c) {
            Some(TextContent::Plain(t)) => Some(t.to_owned()),
            _ => None,
        });
    assert_eq!(visible_after.as_deref(), Some("Start slide rotation"));
    assert_eq!(
        c_ui.tree.semantic_node(c_toggle).unwrap().label.as_deref(),
        Some("Start slide rotation")
    );
}

#[test]
fn game_hud_vitals_and_cast_bars_preserve_geometry_in_ltr_and_rtl() {
    let source = r#"@fret(1)

import { GameTokens } from "@fret_ui/game/tokens.fret"
import { CastBar } from "@fret_ui/game/components/cast_bar.fret"
import { VitalBar } from "@fret_ui/game/components/combat_vitals.fret"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16px, gap: 12px, bg: $GameTokens.curtain) {
        VitalBar(label: "Health", current: 0.36, ghost: 0.64, shield: 0.28, readout: "36 / 100", w: 100%)
        VitalBar(label: "Ward", current: 0.36, ghost: 0.64, shield: 0.28, segmented: true, w: 100%)
        row(w: 100%, gap: 8px) {
            CastBar(spell: "Recall", status: .Interrupted, progress: 0.47, w: 1fr)
            CastBar(spell: "Blink", status: .Failed, progress: 0.3, w: 1fr)
            CastBar(spell: "Beacon", status: .Completed, progress: 0.93, w: 1fr)
        }
    }
}
"#;
    for dir in [Direction::Ltr, Direction::Rtl] {
        let mut ui = mount_cpu_scene(source, [480, 280], dir, 1.0);
        assert_layout(&mut ui, [480, 280], 1.0, "combat vitals and cast bars");
        let [ward]: [_; 1] = Finder::Label("Ward")
            .and(Finder::Role(SemanticsRole::ProgressIndicator))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let segments = ui.tree.children(ui.tree.children(ward)[1]);
        assert_eq!(segments.len(), 4);
        let b0 = ui.tree.visual_bounds(segments[0]).unwrap();
        let b1 = ui.tree.visual_bounds(segments[1]).unwrap();
        assert!(b0.width > 10.0 && b0.height > 4.0);
        if dir == Direction::Rtl {
            assert!(b0.x > b1.x, "RTL segments must flow right-to-left");
        } else {
            assert!(b0.x < b1.x, "LTR segments must flow left-to-right");
        }

        let colors: Vec<_> = ["Recall, Interrupted", "Blink, Failed", "Beacon, Completed"]
            .into_iter()
            .map(|label| {
                let [cast]: [_; 1] = Finder::Label(label)
                    .find(&ui.snapshot())
                    .try_into()
                    .unwrap();
                let [_, track, _]: [_; 3] = ui.tree.children(cast).try_into().unwrap();
                let [fill]: [_; 1] = ui.tree.children(track).try_into().unwrap();
                assert!(ui.tree.visual_bounds(track).unwrap().width > 40.0);
                ui.tree.style(fill).unwrap().background
            })
            .collect();
        assert_ne!(colors[0], colors[1]);
        assert_ne!(colors[1], colors[2]);
        assert_ne!(colors[0], colors[2]);
    }
}

#[test]
fn recycled_workbench_outliner_rows_use_live_keys_actions_and_disclosure() {
    let source = r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp) {
        WorkbenchOutliner(w: 100%, h: 150dp)
    }
}
"#;
    let first_key = RowKey::Uint(9_007_199_254_740_999);
    let replacement_key = RowKey::Int(-7);
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut ui = mount_cpu_scene(source, [360, 180], direction, 1.0);
        let outline = only(&ui, Finder::Key("outline"));
        let control = ui.base.control(outline).unwrap();
        let set_rows = |ui: &mut FretTester, rows: Vec<TreeRow<RowKey>>| {
            ui.with_mount(|tree, store, base, _| {
                base.set_tree_view_rows_by_key(tree, store, control, rows)
            })
            .unwrap()
            .unwrap();
            ui.pump(Duration::ZERO).unwrap();
        };
        let row = |ui: &FretTester, key| {
            ui.base
                .tree_view(control)
                .unwrap()
                .row_node_by_key(key)
                .unwrap()
        };
        let mut child = TreeRow::new_typed("first-child", "First child");
        child.parent = Some(first_key.clone());
        set_rows(
            &mut ui,
            vec![TreeRow::new_typed(first_key.clone(), "Mesh"), child],
        );
        let slot = row(&ui, &first_key);
        let old_occupant = ui.tree.occupant_id(slot).unwrap();
        let chevron = ui.tree.find_by_key(slot, "disclosure-chevron").unwrap();
        let trigger = ui.tree.parent(chevron).unwrap();
        let assert_chevron = |ui: &FretTester, open| {
            required_bounds(ui, chevron);
            let [x, y, ..] = ui.tree.world_affine(chevron).unwrap().to_cols_array();
            assert!(ui.tree.style(chevron).unwrap().mirror_rtl);
            assert_eq!(ui.tree.resolved_layout_direction(chevron), direction);
            assert_eq!(
                ui.tree.pseudo_state(trigger).contains(PseudoState::OPEN),
                open
            );
            if open {
                let down = if direction == Direction::Rtl {
                    -1.0
                } else {
                    1.0
                };
                assert!(x.abs() < 1e-5 && (y - down).abs() < 1e-5);
            } else {
                assert_eq!([x, y], [1.0, 0.0]);
            }
        };
        assert_chevron(&ui, false);
        for expanded in [true, false, true] {
            assert!(
                ui.with_mount(|tree, store, base, _| {
                    base.set_tree_row_expanded(
                        tree,
                        store,
                        control,
                        &first_key.focus_key(),
                        expanded,
                    )
                })
                .unwrap()
                .unwrap()
            );
            ui.pump(Duration::ZERO).unwrap();
            assert_chevron(&ui, expanded);
        }

        let hide = Finder::Label("Hide Mesh").and(Finder::Role(SemanticsRole::Button));
        ui.click(&hide, true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(
            &mut ui,
            "studio.outliner.visibility",
            Some(UiValue::from(first_key.focus_key())),
        );

        set_rows(&mut ui, vec![]);
        let mut child = TreeRow::new_typed("replacement-child", "Replacement child");
        child.parent = Some(replacement_key.clone());
        set_rows(
            &mut ui,
            vec![TreeRow::new_typed(replacement_key.clone(), "Camera"), child],
        );
        assert_eq!(
            row(&ui, &replacement_key),
            slot,
            "the test must reuse a slot"
        );
        assert!(!old_occupant.is_live_in(&ui.tree));
        assert_chevron(&ui, false);

        let view = ui.base.tree_view(control).unwrap();
        let mount = view.row_mount(&replacement_key.focus_key()).unwrap();
        let projection = mount.state_path(None, "projection").unwrap();
        let publish = |ui: &mut FretTester, key: &RowKey, visible, locked, available: [bool; 3]| {
            let [visibility, lock, layers] = available;
            let actions = UiValue::Object(Arc::new(
                [
                    ("visible".into(), UiValue::Bool(visible)),
                    ("locked".into(), UiValue::Bool(locked)),
                    ("can_toggle_visibility".into(), UiValue::Bool(visibility)),
                    ("can_toggle_lock".into(), UiValue::Bool(lock)),
                    ("can_change_layer".into(), UiValue::Bool(layers)),
                ]
                .into_iter()
                .collect(),
            ));
            let value = UiValue::Object(Arc::new(
                [
                    ("key".into(), UiValue::from(key.focus_key())),
                    ("actions".into(), actions),
                    ("disabled".into(), UiValue::Bool(false)),
                ]
                .into_iter()
                .collect(),
            ));
            assert!(ui.store.set(projection, value));
            ui.pump(Duration::ZERO).unwrap();
        };
        let visibility = ui.tree.find_by_key(slot, "visibility").unwrap();
        let glyph = ui.tree.children(visibility)[0];
        let eye = ui.tree.kind(glyph).unwrap().clone();
        assert!(matches!(&eye, NodeKind::Icon { .. }));
        publish(&mut ui, &first_key, false, true, [false; 3]);
        only(&ui, Finder::Label("Hide Camera"));
        publish(&mut ui, &replacement_key, false, true, [true, true, false]);
        assert!(
            Finder::Label("Change layer for Camera")
                .find(&ui.snapshot())
                .is_empty()
        );
        let show = Finder::Label("Show Camera").and(Finder::Role(SemanticsRole::Button));
        assert_eq!(
            only(
                &ui,
                Finder::Label("Show Camera").and(Finder::Role(SemanticsRole::Button))
            ),
            visibility
        );
        assert!(matches!(ui.tree.kind(glyph), Some(NodeKind::Icon { .. })));
        assert!(
            ui.tree.kind(glyph).unwrap() != &eye,
            "the live visibility glyph must switch"
        );
        ui.click(&show, true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(
            &mut ui,
            "studio.outliner.visibility",
            Some(UiValue::from(replacement_key.focus_key())),
        );
        only(&ui, Finder::Label("Show Camera"));

        let unlock = only(
            &ui,
            Finder::Label("Unlock Camera").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(ui.tree.set_focus_in(ui.root(), unlock));
        key_down(&mut ui, KeyCode::Enter);
        ui.dispatch(InputEvent::KeyUp {
            stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
        });
        ui.pump(Duration::ZERO).unwrap();
        assert_action(
            &mut ui,
            "studio.outliner.lock",
            Some(UiValue::from(replacement_key.focus_key())),
        );

        publish(&mut ui, &replacement_key, true, false, [false, false, true]);
        for label in ["Hide Camera", "Lock Camera"] {
            assert!(Finder::Label(label).find(&ui.snapshot()).is_empty());
        }
        publish(&mut ui, &replacement_key, true, false, [true; 3]);
        only(&ui, Finder::Label("Hide Camera"));
        only(&ui, Finder::Label("Lock Camera"));
        ui.by_role(Role::Button, "Change layer for Camera")
            .invoke()
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(
            &mut ui,
            "studio.outliner.layer",
            Some(UiValue::from(replacement_key.focus_key())),
        );
        assert_layout(&mut ui, [360, 180], 1.0, "pooled workbench outliner");
        if direction == Direction::Ltr {
            capture_fixture(&mut ui, "studio-outliner-recycled.png");
        }
    }
}

#[test]
fn studio_collections_switch_from_loading_to_empty_to_rows() {
    let source = r#"@fret(1)
import { DataTable, TreeOutliner, WorkbenchOutliner } from "@fret_ui/studio"

extern readonly loading: Bool
extern readonly empty: Bool
action visibility(RowKey)

export component Scene() {
    col(w: 100%, h: 100%, gap: 8dp) {
        DataTable(loading: loading, empty: empty, viewport_height: 64dp,
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Stale file" }] }])
        WorkbenchOutliner(loading: loading, empty: empty, h: 128dp, projected_items: [
            { item: { id: 2u64, label: "Stale mesh" }, actions: { visible: false, locked: true, can_change_layer: false } },
        ]) {
            on visibility(id) => emit visibility(id)
        }
        TreeOutliner(label: "Virtual outline", loading: loading, empty: empty,
            view_height: 64dp, loading_label: "Loading hierarchy", empty_label: "No hierarchy")
    }
}
"#;
    let mut store = DataStore::new();
    let loading = store.path("loading");
    let empty = store.path("empty");
    assert!(store.set(loading, false.into()));
    assert!(store.set(empty, false.into()));
    let size = [360, 340];
    let mut ui = mount_cpu_scene_with(
        source,
        ViewportMetrics::new([360.0, 340.0]),
        Direction::Ltr,
        1.0,
        store,
        true,
    );
    let outline = only(
        &ui,
        Finder::Label("Virtual outline").and(Finder::Role(SemanticsRole::Tree)),
    );
    let control = ui.base.control(outline).unwrap();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(
            tree,
            store,
            control,
            [TreeRow::new_typed(3u64, "Stale branch")],
        )
    })
    .unwrap()
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    for caption in ["Stale file", "Stale mesh", "Stale branch"] {
        required_text(&ui, caption);
    }

    let show = Finder::Label("Show Stale mesh").and(Finder::Role(SemanticsRole::Button));
    only(&ui, Finder::Label("Unlock Stale mesh"));
    assert!(
        Finder::Label("Change layer for Stale mesh")
            .find(&ui.snapshot())
            .is_empty()
    );
    let actions = ["Loading entries…", "Loading objects…", "Loading hierarchy"];
    let empty_labels = ["No entries", "No objects", "No hierarchy"];
    assert!(ui.store.set(loading, true.into()));
    assert!(ui.store.set(empty, true.into()));
    for (loading, active, absent) in [
        (true, actions, empty_labels),
        (false, empty_labels, actions),
    ] {
        if !loading {
            let loading_path = ui.store.path("loading");
            assert!(ui.store.set(loading_path, false.into()));
        }
        ui.pump(Duration::ZERO).unwrap();
        assert!(show.find(&ui.snapshot()).is_empty());
        for caption in active {
            required_text(&ui, caption);
        }
        for caption in absent
            .into_iter()
            .chain(["Stale file", "Stale mesh", "Stale branch"])
        {
            assert!(
                find_plain_text(&ui.tree, caption).is_none(),
                "unexpected {caption}"
            );
        }
        assert_layout(&mut ui, size, 1.0, "studio collection feedback");
    }
    assert!(ui.store.set(empty, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.click(&show, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "visibility", Some(2u64.into()));
}

#[test]
fn suspended_outliner_blocks_keyboard_row_operations_and_keeps_search_usable() {
    let source = r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"
extern readonly loading: Bool
extern readonly empty: Bool
extern selected: List<RowKey>
extern query: String
action deleted(List<RowKey>)
action selected_rows(List<RowKey>)

export component Scene() {
    WorkbenchOutliner(loading: loading, empty: empty, selection <=> selected, query <=> query,
        w: 360dp, h: 160dp) {
        on delete(keys) => emit deleted(keys)
        on select(keys) => emit selected_rows(keys)
    }
}
"#;
    for keys in [vec![], vec![2u64.into()]] {
        let mut store = DataStore::new();
        let loading = store.path("loading");
        let empty = store.path("empty");
        let selection = store.path("selected");
        let query = store.path("query");
        let selected = UiValue::List(keys.into_iter().collect());
        assert!(store.set(loading, false.into()));
        assert!(store.set(empty, false.into()));
        assert!(store.set(selection, selected.clone()));
        assert!(store.set(query, "".into()));
        let mut ui = mount_cpu_scene_with(
            source,
            ViewportMetrics::new([360.0, 200.0]),
            Direction::Ltr,
            1.0,
            store,
            true,
        );
        let outline = only(&ui, Finder::Key("outline"));
        let control = ui.base.control(outline).unwrap();
        ui.with_mount(|tree, store, base, _| {
            base.set_tree_view_rows_by_key(
                tree,
                store,
                control,
                [
                    TreeRow::new_typed(1u64, "Mesh"),
                    TreeRow::new_typed(2u64, "Camera"),
                ],
            )
        })
        .unwrap()
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        for suspended in [loading, empty] {
            assert!(ui.tree.set_focus_in(ui.root(), outline));
            assert!(ui.store.set(suspended, true.into()));
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.focused(), Some(outline));
            assert!(find_plain_text(&ui.tree, "Mesh").is_none());
            key_down(&mut ui, KeyCode::Delete);
            key_down(&mut ui, KeyCode::Enter);
            ui.dispatch(InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Character("a".into()),
                    Modifiers {
                        ctrl: true,
                        ..Modifiers::default()
                    },
                ),
                repeat: false,
            });
            for modifiers in [
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
            ] {
                ui.dispatch(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Down), modifiers),
                    repeat: false,
                });
            }
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.take_output().actions.is_empty());
            assert_eq!(ui.store.get(selection), Some(&selected));

            let search = only(&ui, Finder::Label("Search objects"));
            ui.click(&Finder::Id(search), true).unwrap();
            assert_eq!(ui.tree.focused(), Some(search));
            key_down(&mut ui, KeyCode::End);
            let input = if suspended == loading { "m" } else { "e" };
            assert!(ui.dispatch(InputEvent::TextCommit(input.into())).consumed);
            ui.pump(Duration::ZERO).unwrap();
            let expected: UiValue = if suspended == loading { "m" } else { "me" }.into();
            let actions = ui.take_output().actions;
            assert!(actions.iter().any(|action| matches!(action,
                UiAction::SetPath { path, mode: EditMode::Absolute(value), phase: EditPhase::Commit, .. }
                if *path == query && *value == expected
            )), "expected search write {expected:?}, got {actions:?}");
            assert!(ui.store.set(query, expected));
            assert!(ui.store.set(suspended, false.into()));
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            required_text(&ui, "Mesh");
        }
        assert!(ui.tree.set_focus_in(ui.root(), outline));
        key_down(&mut ui, KeyCode::Delete);
        let key = if selected.as_list().unwrap().is_empty() {
            1u64
        } else {
            2u64
        };
        assert_action(
            &mut ui,
            "deleted",
            Some(UiValue::List([key.into()].into_iter().collect())),
        );
    }
}

#[test]
fn projected_outliner_rows_support_controlled_selection_and_independent_accessories() {
    let source = r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"
extern selected: List<RowKey>
action selected_rows(List<RowKey>)
action hide(RowKey)
action lock(RowKey)
action layer(RowKey)

export component Scene() {
    WorkbenchOutliner(w: 360dp, h: 180dp, selection <=> selected, projected_items: [
        { item: { id: 17u64, label: "Mesh" } },
        { item: { id: 23u64, label: "Camera" } },
        { item: { id: 91u64, label: "Light" } },
    ]) {
        on select(keys) => emit selected_rows(keys)
        on visibility(key) => emit hide(key)
        on lock(key) => emit lock(key)
        on layer(key) => emit layer(key)
    }
}
"#;
    let mut store = DataStore::new();
    let selection = store.path("selected");
    assert!(store.set(selection, UiValue::List(Default::default())));
    let mut ui = mount_cpu_scene_with(
        source,
        ViewportMetrics::new([360.0, 200.0]),
        Direction::Ltr,
        1.0,
        store,
        true,
    );
    ui.click(
        &Finder::Label("Mesh").and(Finder::Role(SemanticsRole::Option)),
        true,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let mesh_selection = UiValue::List([17u64.into()].into_iter().collect());
    let actions = accept_write(&mut ui, selection, &mesh_selection);
    assert!(actions.iter().any(|action| matches!(action, UiAction::Trigger { action, payload: Some(keys), .. }
        if ui.store.action_interner().resolve(*action) == Some("selected_rows") && *keys == mesh_selection)), "{actions:?}");

    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    let list = only(&ui, Finder::Role(SemanticsRole::ListBox));
    let camera = only(
        &ui,
        Finder::Label("Camera").and(Finder::Role(SemanticsRole::Option)),
    );
    assert_eq!(
        ui.tree.semantic_node(list).unwrap().active_descendant,
        Some(camera)
    );
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Down),
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        ),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    let range = UiValue::List([17u64, 23, 91].into_iter().map(UiValue::from).collect());
    let actions = accept_write(&mut ui, selection, &range);
    assert!(
        actions.iter().any(
            |action| matches!(action, UiAction::Trigger { action, payload: Some(keys), .. }
        if ui.store.action_interner().resolve(*action) == Some("selected_rows") && *keys == range)
        ),
        "{actions:?}"
    );
    for (label, action) in [
        ("Hide Mesh", "hide"),
        ("Lock Mesh", "lock"),
        ("Change layer for Mesh", "layer"),
    ] {
        ui.click(&Finder::Label(label), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, action, Some(17u64.into()));
        assert_eq!(ui.store.get(selection), Some(&range));
    }
}

#[test]
fn standalone_outliner_row_uses_action_state_unless_explicitly_overridden() {
    let ui = mount_cpu_scene(
        r#"@fret(1)
import { WorkbenchOutlinerRow } from "@fret_ui/studio/components/workbench_outliner.fret"

export component Scene() {
    col(w: 360dp) {
        WorkbenchOutlinerRow(item: { id: 1u64, label: "Mesh" }, actions: { visible: false, locked: true })
        WorkbenchOutlinerRow(item: { id: 2u64, label: "Camera" }, actions: { visible: false, locked: true },
            visible: true, locked: false)
    }
}
"#,
        [360, 120],
        Direction::Ltr,
        1.0,
    );
    for label in ["Show Mesh", "Unlock Mesh", "Hide Camera", "Lock Camera"] {
        only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
    }
}

#[test]
fn workbench_inspector_projects_mixed_values_and_reset_capability_independently() {
    let source = r#"@fret(1)
import { WorkbenchInspector } from "@fret_ui/studio"
export component Scene() {
    WorkbenchInspector(w: 100%, h: 100%, model: { targets: [1u64, 2u64], groups: [{
        id: 1u64, label: "Selection", fields: [
            { id: 1u64, label: "Mixed only", path: "mixed", value: .Number(null), status: { mixed: true } },
            { id: 2u64, label: "Overridden", path: "override", value: .Number(2.0), status: { overridden: true } },
            { id: 3u64, label: "Mixed override", path: "partial", value: .Number(null), status: { overridden: true, mixed: true } },
            { id: 4u64, label: "No reset path", value: .Number(4.0), status: { overridden: true } },
        ],
    }] })
}
"#;
    let size = [464, 360];
    let mut ui = mount_cpu_scene(source, size, Direction::Ltr, 1.0);
    assert_layout(&mut ui, size, 1.0, "WorkbenchInspector");
    for (label, overridden, reset) in [
        ("Mixed only", false, false),
        ("Overridden", true, true),
        ("Mixed override", true, true),
        ("No reset path", true, false),
    ] {
        let parent = ui.tree.parent(required_text(&ui, label)).unwrap();
        let column = ui.tree.style(parent).unwrap();
        let marker = column.border_inline_colors[0].unwrap_or(column.border_color);
        assert_eq!(marker.a > 0.0, overridden, "{label}");
        let revert = format!("Revert {label}");
        let buttons = Finder::Label(&revert)
            .and(Finder::Role(SemanticsRole::Button))
            .find(&ui.snapshot());
        assert_eq!(buttons.len(), usize::from(reset), "{label}");
    }
    for label in ["Mixed only: Mixed values", "Mixed override: Mixed values"] {
        let status = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Status)),
        );
        required_bounds(&ui, status);
    }
}

#[test]
fn radial_wheel_chips_and_hub_fit_at_default_and_compact_sizes() {
    let size = [368, 368];
    for (count, explicit_size) in [
        (4, Some(180)),
        (2, None),
        (4, None),
        (6, None),
        (8, None),
        (6, Some(264)),
        (8, Some(264)),
    ] {
        let hub_caption = if explicit_size == Some(180) {
            "Big Dig"
        } else {
            "Deploy shield"
        };
        let mut items = format!(r#"{{ id: "0", label: "{hub_caption}" }}"#);
        for index in 1..count {
            use std::fmt::Write as _;
            if count > 4 && index == count - 1 {
                write!(
                    items,
                    r#", {{ id: "{index}", label: "Map", disabled: true }}"#
                )
                .unwrap();
            } else {
                write!(items, ", {{ id: \"{index}\", label: \"Action {index}\" }}").unwrap();
            }
        }
        let size_arg = explicit_size.map_or_else(String::new, |dp| format!(", size: {dp}"));
        for angle in [0, 22, 45] {
            let source = format!(
                r#"@fret(1)
import {{ RadialWheel }} from "@fret_ui/hud_recipes/radial_wheel.fret"

export component Scene() {{
    col(w: 100%, h: 100%, pad: 12dp) {{
        RadialWheel(items: [{items}], start_angle: {angle}{size_arg})
    }}
}}
"#
            );
            for scale in [1.0, 2.0] {
                let mut ui = mount_cpu_scene(&source, size, Direction::Ltr, scale);
                let wheel = only(
                    &ui,
                    Finder::Label("Action wheel").and(Finder::Role(SemanticsRole::Menu)),
                );
                let bounds = required_bounds(&ui, wheel);
                let expected = explicit_size.unwrap_or(if count >= 6 { 336 } else { 264 });
                assert_eq!([bounds.width, bounds.height], [expected as f32; 2]);
                let center = [
                    bounds.x + bounds.width / 2.0,
                    bounds.y + bounds.height / 2.0,
                ];
                let fixture =
                    format!("{count} sectors, {expected}dp, {angle} degrees, {scale}x text");
                let sectors: Vec<_> = (0..count)
                    .map(|index| {
                        let label = if index == 0 {
                            hub_caption.to_owned()
                        } else if count > 4 && index == count - 1 {
                            "Map".to_owned()
                        } else {
                            format!("Action {index}")
                        };
                        only(
                            &ui,
                            Finder::Label(&label).and(Finder::Role(SemanticsRole::MenuItem)),
                        )
                    })
                    .collect();
                let mut rects = Vec::new();
                let mut text = std::mem::take(ui.text_cache());
                for (index, sector) in sectors.iter().copied().enumerate() {
                    let rect = required_bounds(&ui, sector);
                    let chip = ui.tree.find_by_key(sector, "radial-chip").unwrap();
                    let chip_bounds = required_bounds(&ui, chip);
                    assert!(
                        chip_bounds.y >= rect.y - 0.5
                            && chip_bounds.y + chip_bounds.height <= rect.y + rect.height + 0.5,
                        "{fixture}: chip text {chip_bounds:?} extends outside {rect:?}"
                    );
                    if count > 4 {
                        let disabled = index == count - 1;
                        assert_eq!(
                            ui.tree
                                .semantic_flags(sector)
                                .contains(SemanticsFlags::DISABLED),
                            disabled
                        );
                        let caption = if disabled {
                            "Map".into()
                        } else {
                            (index + 1).to_string()
                        };
                        assert_eq!(ui.tree.text_content(chip).unwrap().as_str(), caption);
                        let metrics = text.full_text_metrics(&ui.tree, chip).unwrap();
                        let available = ui.tree.content_bounds(sector).unwrap();
                        assert!(
                            metrics.size[0] <= available.width + 0.5
                                && metrics.size[1] <= available.height + 0.5,
                            "{fixture} {caption}: {metrics:?} in {available:?}"
                        );
                    }
                    for x in [rect.x, rect.x + rect.width] {
                        for y in [rect.y, rect.y + rect.height] {
                            assert!(
                                (x - center[0]).hypot(y - center[1]) < bounds.width / 2.0,
                                "{fixture}: {rect:?} crosses the rim"
                            );
                        }
                    }
                    for &other in &rects {
                        assert!(
                            !rects_overlap(rect, other, 0.0),
                            "{fixture}: {rect:?} overlaps {other:?}"
                        );
                    }
                    rects.push(rect);
                }
                *ui.text_cache() = text;

                let root = ui.root();
                let control = ui.base.control(wheel).unwrap();
                let radians = (angle as f32).to_radians();
                assert!(ui.tree.set_focus_in(root, wheel));
                if count > 4 {
                    let disabled_angle = radians - std::f32::consts::TAU / count as f32;
                    assert_eq!(
                        ui.base.aim_radial_menu(
                            &mut ui.tree,
                            root,
                            SeatId::PRIMARY,
                            control,
                            [disabled_angle.cos(), disabled_angle.sin()],
                            0.0,
                        ),
                        None,
                        "{fixture}: disabled sector accepted aim"
                    );
                }
                assert_eq!(
                    ui.base.aim_radial_menu(
                        &mut ui.tree,
                        root,
                        SeatId::PRIMARY,
                        control,
                        [radians.cos(), radians.sin()],
                        0.0
                    ),
                    Some(sectors[0])
                );
                ui.pump(Duration::ZERO).unwrap();
                let hub = ui.tree.find_by_key(sectors[0], "radial-hub").unwrap();
                let [caption]: [_; 1] = ui.tree.children(hub).try_into().unwrap();
                assert_eq!(ui.tree.text_content(caption).unwrap().as_str(), hub_caption);
                let caption_bounds = required_bounds(&ui, caption);
                let hub_bounds = required_bounds(&ui, hub);
                if explicit_size == Some(180) && scale == 2.0 {
                    let mut text = std::mem::take(ui.text_cache());
                    let metrics = text.full_text_metrics(&ui.tree, caption).unwrap();
                    *ui.text_cache() = text;
                    assert_eq!(metrics.lines, 2);
                    assert!(
                        metrics.size[0] <= hub_bounds.width + 0.5
                            && metrics.size[1] <= hub_bounds.height + 0.5,
                        "{fixture}: {metrics:?} in {hub_bounds:?}"
                    );
                    assert!(
                        caption_bounds.y >= hub_bounds.y - 0.5
                            && caption_bounds.y + caption_bounds.height
                                <= hub_bounds.y + hub_bounds.height + 0.5,
                        "{fixture}: {caption_bounds:?} clipped by {hub_bounds:?}"
                    );
                    if angle == 22 {
                        capture_fixture(&mut ui, "radial-180-wrapped-2x.png");
                    }
                }
                assert!((hub_bounds.x + hub_bounds.width / 2.0 - center[0]).abs() < 1.0);
                assert!((hub_bounds.y + hub_bounds.height / 2.0 - center[1]).abs() < 1.0);
                assert!(
                    rects
                        .into_iter()
                        .all(|rect| !rects_overlap(rect, hub_bounds, 0.0))
                );
                if count == 8 && explicit_size == Some(264) && angle == 22 && scale == 2.0 {
                    capture_fixture(&mut ui, "radial-8-rotated-2x.png");
                }
                assert_layout(&mut ui, size, scale, &fixture);
            }
        }
    }
}

#[test]
fn keybind_recapture_retires_the_cancel_notice_and_its_description() {
    let source = r#"@fret(1)
import { KeybindCapture } from "@fret_ui/hud_recipes/keybind_capture.fret"
extern readonly capturing: Bool
extern readonly conflict: String
action cancelled()

export component Scene() {
    KeybindCapture &capture(capturing: capturing, conflict: conflict) {
        on cancel => emit cancelled()
    }
}
"#;
    for reduced_motion in [false, true] {
        let mut store = DataStore::new();
        let capturing = store.path("capturing");
        let conflict = store.path("conflict");
        assert!(store.set(capturing, false.into()));
        assert!(store.set(conflict, "".into()));
        let mut ui = mount_cpu_scene_with(
            source,
            ViewportMetrics::new([440.0, 144.0]),
            Direction::Ltr,
            1.0,
            store,
            reduced_motion,
        );
        let trigger = only(&ui, Finder::Label("Interact: Key(E)"));
        let capture = ui.mounted().unwrap().named_node("capture").unwrap();
        let control = ui.base.control(capture).unwrap();
        let arm = |ui: &mut FretTester| {
            ui.click(&Finder::Label("Interact: Key(E)"), true).unwrap();
            assert!(ui.base.input_capture_is_armed(control));
            assert!(ui.store.set(capturing, true.into()));
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(
                only(ui, Finder::Label("Interact: Press a key or button")),
                trigger
            );
            assert!(
                ui.tree
                    .semantic_node(trigger)
                    .unwrap()
                    .described_by
                    .is_none()
            );
        };
        arm(&mut ui);
        key_down(&mut ui, KeyCode::Escape);
        assert_action(&mut ui, "cancelled", None);
        assert!(ui.store.set(capturing, false.into()));
        ui.pump(Duration::from_millis(16)).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let notice = required_text(&ui, "Capture cancelled");
        assert_eq!(
            ui.tree.semantic_node(trigger).unwrap().described_by,
            Some(notice)
        );

        arm(&mut ui);
        assert!(
            find_plain_text(&ui.tree, "Capture cancelled").is_none(),
            "reduced motion: {reduced_motion}"
        );
        assert!(ui.store.set(capturing, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            find_plain_text(&ui.tree, "Capture cancelled").is_none(),
            "reduced motion: {reduced_motion}"
        );
        assert!(
            ui.tree
                .semantic_node(trigger)
                .unwrap()
                .described_by
                .is_none()
        );

        key_down(&mut ui, KeyCode::Escape);
        assert_action(&mut ui, "cancelled", None);
        assert!(ui.store.set(conflict, "Already bound to Jump".into()));
        ui.pump(Duration::ZERO).unwrap();
        let status = required_text(&ui, "Already bound to Jump");
        assert_eq!(
            ui.tree.semantic_node(trigger).unwrap().described_by,
            Some(status)
        );
        assert!(find_plain_text(&ui.tree, "Capture cancelled").is_none());
        arm(&mut ui);
        assert!(find_plain_text(&ui.tree, "Already bound to Jump").is_none());
    }
}

#[test]
fn default_keybind_capture_rearms_and_cancels_before_time_advances() {
    let source = r#"@fret(1)
import { KeybindCapture } from "@fret_ui/hud_recipes/keybind_capture.fret"
action cancelled()

export component Scene() {
    KeybindCapture &capture {
        on cancel => emit cancelled()
    }
}
"#;
    for reduced_motion in [false, true] {
        let mut ui = mount_cpu_scene_with(
            source,
            ViewportMetrics::new([440.0, 144.0]),
            Direction::Ltr,
            1.0,
            DataStore::new(),
            reduced_motion,
        );
        let finder = Finder::Label("Interact: Key(E)");
        let trigger = only(&ui, Finder::Label("Interact: Key(E)"));
        let capture = ui.mounted().unwrap().named_node("capture").unwrap();
        let control = ui.base.control(capture).unwrap();
        for _ in 0..2 {
            ui.click(&finder, true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.base.input_capture_is_armed(control));
            assert!(find_plain_text(&ui.tree, "Capture cancelled").is_none());
            assert_eq!(ui.tree.semantic_node(trigger).unwrap().described_by, None);
            key_down(&mut ui, KeyCode::Escape);
            assert_action(&mut ui, "cancelled", None);
            ui.pump(Duration::from_millis(16)).unwrap();
            let notice = required_text(&ui, "Capture cancelled");
            assert_eq!(
                ui.tree.semantic_node(trigger).unwrap().described_by,
                Some(notice)
            );
        }
    }
}

#[test]
fn hud_safe_frame_insets_preserve_physical_edges_with_asymmetric_safe_areas() {
    for (profile, band, inset) in [
        ("Desktop", "Action", 0.0),
        ("Handheld", "Action", 0.0),
        ("Tv", "Title", 0.05),
    ] {
        let source = format!(
            r##"@fret(1)
import {{ HudSafeFrame }} from "@fret_ui/game"
extern readonly use_safe_area: Bool

export component Scene() {{
    stack(w: 480dp, h: 300dp) {{
        HudSafeFrame(viewport: .{profile}, band: .{band}, respect_safe_area: use_safe_area,
            pad_x: 8dp) {{
            fill content {{ frame(w: 100%, h: 100%, bg: #afe) }}
        }}
    }}
}}
"##
        );
        let mut viewport = ViewportMetrics::new([480.0, 300.0]);
        viewport.safe_area = Edges {
            left: 43.0,
            right: 9.0,
            top: 21.0,
            bottom: 37.0,
        };
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut store = DataStore::new();
            let use_safe_area = store.path("use_safe_area");
            assert!(store.set(use_safe_area, true.into()));
            let mut ui = mount_cpu_scene_with(&source, viewport, direction, 1.0, store, true);
            for physical in [true, false] {
                if !physical {
                    assert!(ui.store.set(use_safe_area, false.into()));
                    ui.pump(Duration::ZERO).unwrap();
                }
                let safe = only(&ui, Finder::Key("game-safe-inner"));
                let actual = required_bounds(&ui, safe);
                let [w, h] = viewport.size;
                let area = if physical {
                    viewport.safe_area
                } else {
                    Edges::default()
                };
                let w = w - area.left - area.right - 16.0;
                let h = h - area.top - area.bottom;
                let expected = [
                    8.0 + area.left + w * inset,
                    area.top + h * inset,
                    w * (1.0 - 2.0 * inset),
                    h * (1.0 - 2.0 * inset),
                ];
                for (actual, expected) in [actual.x, actual.y, actual.width, actual.height]
                    .into_iter()
                    .zip(expected)
                {
                    assert!(
                        (actual - expected).abs() <= 0.5,
                        "{profile}, {direction:?}, physical {physical}: {actual} != {expected}"
                    );
                }
                assert_layout(&mut ui, [480, 300], 1.0, profile);
                if profile == "Desktop" && physical {
                    let name = if direction == Direction::Rtl {
                        "hud-safe-frame-rtl.png"
                    } else {
                        "hud-safe-frame-ltr.png"
                    };
                    capture_fixture(&mut ui, name);
                }
            }
        }
    }
}

#[test]
fn inventory_grid_forwards_selected_details_and_activation_status() {
    let source = r#"@fret(1)
import { InventoryGrid, InventorySlot } from "@fret_ui/game"
extern readonly equipped: RowKey?
extern readonly legacy: List<InventorySlot>
action equip(RowKey)

export component Scene() {
    col(gap: 8dp) {
        InventoryGrid(slots: legacy)
        InventoryGrid(selected: equipped, slot_views: [
            { item: { id: 1u64, label: "Relay", rarity: .Rare }, show_rarity: true, details: "Equipped relay" },
            { item: { id: 2u64, label: "Ward" }, cooldown: 0.5, insufficient_resource: true, allow_cooldown_queue: true },
            { item: { id: 3u64, label: "Beacon" }, details: "Signals allies", cooldown: 0.4, allow_cooldown_queue: true },
            { item: { id: 4u64, label: "Dash" }, cooldown: 0.8 },
        ]) {
            on activate(id) => emit equip(id)
        }
    }
}
"#;
    let mut store = DataStore::new();
    let equipped = store.path("equipped");
    let legacy = store.path("legacy");
    let old_card = UiValue::Object(Arc::new(
        [
            ("id".into(), 5u64.into()),
            ("label".into(), "Wrench".into()),
            ("quantity".into(), 2i64.into()),
            ("rarity".into(), 0u64.into()),
            ("disabled".into(), false.into()),
        ]
        .into_iter()
        .collect(),
    ));
    assert!(store.set(legacy, vec![old_card].into()));
    assert!(store.set(equipped, 1u64.into()));
    let mut ui = mount_cpu_scene_with(
        source,
        ViewportMetrics::new([500.0, 320.0]),
        Direction::Ltr,
        1.0,
        store,
        true,
    );
    let button = |label| Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
    required_bounds(&ui, only(&ui, button("Wrench")));
    required_text(&ui, "×2");
    let relay = only(&ui, button("Relay, ▲ Rare"));
    let beacon = only(&ui, button("Beacon, Cooldown, queue available"));
    for label in ["Ward, Insufficient resource", "Dash, Cooldown"] {
        assert!(
            ui.tree
                .semantic_flags(only(&ui, button(label)))
                .contains(SemanticsFlags::DISABLED)
        );
        assert!(ui.by_role(Role::Button, label).invoke().is_err());
    }
    required_text(&ui, "▲ Rare");
    required_text(&ui, "OOM");
    required_text(&ui, "Equipped relay");
    assert!(ui.tree.pseudo_state(relay).contains(PseudoState::SELECTED));
    ui.by_role(Role::Button, "Beacon, Cooldown, queue available")
        .invoke()
        .unwrap();
    assert_action(&mut ui, "equip", Some(3u64.into()));
    assert!(ui.tree.pseudo_state(relay).contains(PseudoState::SELECTED));
    assert!(!ui.tree.pseudo_state(beacon).contains(PseudoState::SELECTED));
    assert!(ui.store.set(equipped, 3u64.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(!ui.tree.pseudo_state(relay).contains(PseudoState::SELECTED));
    assert!(ui.tree.pseudo_state(beacon).contains(PseudoState::SELECTED));
    assert!(find_plain_text(&ui.tree, "Equipped relay").is_none());
    required_text(&ui, "Signals allies");
    assert_layout(&mut ui, [500, 320], 1.0, "inventory grid");
}

fn save_capture(image: &RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_CRAFT_CAPTURE_DIR") {
        image
            .save_png(&std::path::PathBuf::from(dir).join(name))
            .unwrap();
    }
}

fn capture_fixture(ui: &mut FretTester, name: &str) {
    if std::env::var_os("FRET_CRAFT_CAPTURE_DIR").is_some() {
        ui.pump(Duration::ZERO).unwrap();
        let image = CpuGoldenRenderer::default().capture(ui).unwrap().image;
        save_capture(&image, name);
    }
}

fn luminance([r, g, b, a]: [u8; 4]) -> f32 {
    let color = Color::from_srgb8(r, g, b, a);
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn standalone_vitals_and_resource_labels_have_contrast_over_white() {
    let size = [408, 300];
    for (theme, name) in [("null", "default"), ("hud_high_contrast", "high-contrast")] {
        let source = format!(
            r##"@fret(1)
import {{ VitalBar, hud_high_contrast }} from "@fret_ui/game"
import {{ ResourceBar }} from "@fret_ui/hud_recipes/resource_bar.fret"

export component Scene() {{
    col(w: 100%, h: 100%, bg: #fff, pad: 12dp, gap: 12dp) @theme(apply: {theme}) {{
        VitalBar(label: "Hull", readout: "86 / 100", current: 0.86, w: 228dp)
        VitalBar(label: "Critical armor", readout: "18 / 100", current: 0.18, w: 228dp)
        ResourceBar(label: "Reserve", readout: "32 / 100", current: 0.32, w: 228dp)
        col(w: 244dp, bg: #111, pad: 8dp, gap: 8dp) {{
            VitalBar(label: "Panel vitals", current: 0.4, backing: false)
            ResourceBar(label: "Panel reserve", current: 0.4, backing: false)
        }}
    }}
}}
"##
        );
        let mut ui = mount_cpu_scene(&source, size, Direction::Ltr, 1.0);
        let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
        assert_layout(&mut ui, size, 1.0, name);
        assert_eq!(image.pixel(3, 3), Some([255; 4]));
        for caption in [
            "Hull",
            "86 / 100",
            "Critical armor",
            "18 / 100",
            "Reserve",
            "32 / 100",
        ] {
            let label = required_text(&ui, caption);
            let bar = ui.tree.parent(ui.tree.parent(label).unwrap()).unwrap();
            let rect = required_bounds(&ui, label);
            let backing = required_bounds(&ui, bar);
            let alpha = ui.tree.style(bar).unwrap().background.a;
            assert!(alpha > 0.0 && (alpha == 1.0) == (name == "high-contrast"));
            let bg = luminance(
                image
                    .pixel(
                        (backing.x + 5.0) as u32,
                        (rect.y + rect.height / 2.0) as u32,
                    )
                    .unwrap(),
            );
            let mut brightest: f32 = 0.0;
            for y in rect.y.ceil() as u32..(rect.y + rect.height).floor() as u32 {
                for x in rect.x.ceil() as u32..(rect.x + rect.width).floor() as u32 {
                    brightest = brightest.max(luminance(image.pixel(x, y).unwrap()));
                }
            }
            let ratio = contrast(brightest, bg);
            assert!(
                brightest > bg && ratio >= 4.5,
                "{name} {caption}: {ratio:.2}:1"
            );
        }
        for caption in ["Panel vitals", "Panel reserve"] {
            let label = required_text(&ui, caption);
            let bar = ui.tree.parent(ui.tree.parent(label).unwrap()).unwrap();
            assert_eq!(ui.tree.style(bar).unwrap().background.a, 0.0);
        }
        save_capture(&image, &format!("bright-hud-{name}.png"));
    }
}

#[test]
fn color_picker_dual_stroke_is_visible_over_the_gradient_and_matching_swatch() {
    let size = [450, 500];
    for palette in ["studio_light", "studio_dark", "studio_high_contrast"] {
        for (body, finder, sample, name) in [
            (
                r#"ColorPickerPopover(
                    w: 248dp, open: true,
                    picker_view: { linear: $StudioTokens.border.focus, plane_color: $StudioTokens.border.focus,
                        plane_x: 50%, plane_y: 50% },
                )"#,
                Finder::Key("color-picker-sv"),
                &[0.2, 0.8][..],
                "plane",
            ),
            (
                r#"ColorPickerPalette(w: 248dp, swatches: { saved: [{ id: 1u64, label: "Focus match",
                    display: $StudioTokens.border.focus, color: $StudioTokens.border.focus }] })"#,
                Finder::Label("Focus match").and(Finder::Role(SemanticsRole::Button)),
                &[0.5][..],
                "swatch",
            ),
        ] {
            let source = format!(
                r#"@fret(1)
import {{ ColorPickerPalette, ColorPickerPopover, StudioTokens, {palette} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100%, h: 100%, pad: 16dp, bg: $StudioTokens.surface.panel) @theme(apply: {palette}) {{
        {body}
    }}
}}
"#
            );
            let mut ui = mount_cpu_scene(&source, size, Direction::Ltr, 1.0);
            let target = only(&ui, finder);
            let stroke = ui.tree.find_by_key(target, "picker-focus-stroke").unwrap();
            assert_eq!(ui.tree.style(stroke).unwrap().opacity, 0.0);
            assert_eq!(
                ui.tree.style(stroke).unwrap().pointer_filter,
                PointerFilter::IgnoreTree
            );
            let rect = required_bounds(&ui, stroke);
            let mut renderer = CpuGoldenRenderer::default();
            let rest = renderer.capture(&ui).unwrap().image;
            assert!(ui.tree.set_focus_in(ui.root(), target));
            key_down(&mut ui, KeyCode::Character("q".into()));
            assert!(
                ui.tree
                    .pseudo_state(target)
                    .contains(PseudoState::FOCUS_VISIBLE)
            );
            assert_eq!(ui.tree.style(stroke).unwrap().opacity, 1.0);
            let focused = renderer.capture(&ui).unwrap().image;
            assert_eq!(required_bounds(&ui, stroke), rect);
            for &position in sample {
                let x = (rect.x + rect.width * position) as u32;
                for y in [
                    rect.y.ceil() as u32,
                    (rect.y + rect.height).floor() as u32 - 5,
                ] {
                    let mut cue: f32 = 0.0;
                    for y in y..y + 5 {
                        let after = luminance(focused.pixel(x, y).unwrap());
                        let before = luminance(rest.pixel(x, y).unwrap());
                        cue = cue.max(contrast(before, after));
                    }
                    assert!(cue >= 3.0, "{palette} {name} ({x}, {y}): {cue:.2}:1");
                }
            }
            save_capture(&focused, &format!("color-picker-{name}-{palette}.png"));
        }
    }
}

fn assert_drawlist_text_contrast(
    ui: &mut FretTester,
    viewport: [u32; 2],
    context: &str,
    high_contrast: bool,
) {
    let root = ui.root();
    let backdrop = ui
        .tree
        .style(root)
        .map(|style| style.background)
        .filter(|color| color.a >= 0.999)
        .unwrap_or(fret_render::Color::WHITE);
    let viewport_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: viewport[0] as f32,
        height: viewport[1] as f32,
    };
    let draw = ui.draw_list().clone();
    let paint = {
        let (tree, text) = ui.tree_and_text_cache();
        TextContrastPaint::capture(tree, root, text, &draw, 1.0, viewport_rect, backdrop)
    };
    let empty_uris = std::collections::BTreeMap::new();
    let mut checked = 0usize;
    let mut violations = Vec::new();
    for id in ui.tree.node_ids() {
        let Some(finding) = inspect_text_contrast(TextContrastInput {
            tree: &ui.tree,
            node: id,
            source: None,
            file_uris: &empty_uris,
            viewport: viewport_rect,
            paint: &paint,
            root_font_size: 16.0,
            high_contrast,
        }) else {
            continue;
        };
        if finding.verdict == OracleVerdict::Pass {
            checked += 1;
        } else if finding.verdict == OracleVerdict::Fail {
            checked += 1;
            let label = ui
                .tree
                .text_content(id)
                .map(|t| t.as_str().to_owned())
                .unwrap_or_default();
            violations.push(format!("{label:?}: {:?}", finding.measurements));
        }
    }
    assert!(
        checked > 0,
        "{context}: contrast oracle found zero enforceable text samples"
    );
    assert!(
        violations.is_empty(),
        "{context}: DrawList WCAG text contrast failures ({checked} checked):\n{}",
        violations.join("\n")
    );
}

#[test]
fn official_galleries_keep_readable_text_contrast_across_all_themes() {
    for (label, theme_file, theme_expr, high_contrast) in [
        ("app/light", "light.fret", "light", false),
        ("app/dark", "dark.fret", "dark", false),
        (
            "app/high-contrast",
            "high_contrast.fret",
            "high_contrast",
            true,
        ),
    ] {
        let source = format!(
            r#"@fret(1)

import {{ {theme_expr} }} from "@fret_ui/app/themes/{theme_file}"
import {{ Gallery }} from "@fret_ui/app/gallery.fret"

export component Scene() {{
    Gallery(w: 100%, h: 100%) @theme(apply: {theme_expr})
}}
"#
        );
        let mut ui = mount_cpu_scene(&source, [1220, 860], Direction::Ltr, 1.0);
        if high_contrast {
            let root = ui.root();
            let mut env = SurfaceEnvironment::new(ViewportMetrics::new([1220.0, 860.0]), 96.0, 1.0);
            env.reduced_motion = Some(true);
            env.high_contrast = true;
            ui.store.set_surface_metrics(&ui.tree, root, env);
            ui.pump(Duration::ZERO).unwrap();
        }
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
            .path;
        for section in [1u64, 2, 3] {
            assert!(
                ui.store
                    .commit_local_value(section_path, section.into())
                    .is_some()
            );
            ui.pump(Duration::ZERO).unwrap();
            assert_drawlist_text_contrast(
                &mut ui,
                [1220, 860],
                &format!("{label}/section-{section}"),
                high_contrast,
            );
        }
    }

    for (label, palette_expr, high_contrast) in [
        ("studio/dark", ".Dark", false),
        ("studio/light", ".Light", false),
        ("studio/slate", ".Slate", false),
        ("studio/high-contrast", ".HighContrast", true),
    ] {
        let source = format!(
            r#"@fret(1)

import {{ Gallery }} from "@fret_ui/studio/gallery.fret"

export component Scene() {{
    Gallery(palette: {palette_expr})
}}
"#
        );
        let mut ui = mount_cpu_scene(&source, [1280, 760], Direction::Ltr, 1.0);
        if high_contrast {
            let root = ui.root();
            let mut env = SurfaceEnvironment::new(ViewportMetrics::new([1280.0, 760.0]), 96.0, 1.0);
            env.reduced_motion = Some(true);
            env.high_contrast = true;
            ui.store.set_surface_metrics(&ui.tree, root, env);
            ui.pump(Duration::ZERO).unwrap();
        }
        assert_drawlist_text_contrast(&mut ui, [1280, 760], label, high_contrast);
    }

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
            Select::<RowKey>(label: "Quality", options: [{ id: 1u64, label: "High" }], selected <=> choice)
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
    let mut ui = mount_cpu_scene(standalone_dark, [1200, 2200], Direction::Ltr, 1.0);
    assert_drawlist_text_contrast(
        &mut ui,
        [1200, 2200],
        "app/standalone-dark-components",
        false,
    );
}

#[test]
fn app_components_honor_caller_skin_inline_color_and_header_part_overrides() {
    let source = r#"@fret(1)

import { AppTokens, CardFrame, Fieldset, Form, Frame, ProgressBar, Switch, light } from "@fret_ui/app"

skin InverseSkin {
    bg: #000000
    color: #FFFFFF
}

export component Scene() {
    state enabled: Bool = false
    col(w: 100%, h: 100%, pad: 12dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Fieldset(label: "Inverse fieldset", skin: InverseSkin)
        Switch(label: "Inverse switch", checked <=> enabled, skin: InverseSkin)
        ProgressBar(label: "Inverse progress", value: 50.0, show_value: false, skin: InverseSkin)
        Form(label: "Inverse form", skin: InverseSkin)
        Frame(title: "Root color frame", bg: #000000, color: #FFFFFF)
        CardFrame(title: "Header override card", show_footer: false) {
            override part header {
                bg: #000000
                color: #FFFFFF
            }
        }
    }
}
"#;
    let mut ui = mount_cpu_scene(source, [640, 480], Direction::Ltr, 1.0);
    for label in [
        "Inverse fieldset",
        "Inverse switch",
        "Inverse progress",
        "Root color frame",
        "Header override card",
    ] {
        let node = find_plain_text(&ui.tree, label)
            .unwrap_or_else(|| panic!("expected visible text {label:?}"));
        let fg = ui.tree.node_foreground(node);
        assert!(
            fg.r > 0.95 && fg.g > 0.95 && fg.b > 0.95,
            "{label:?} must honor caller white foreground override, got {fg:?}"
        );
    }
    let form_root = only(&ui, Finder::Label("Inverse form"));
    let form_fg = ui.tree.node_foreground(form_root);
    assert!(
        form_fg.r > 0.95 && form_fg.g > 0.95 && form_fg.b > 0.95,
        "Form root must honor caller skin white foreground override, got {form_fg:?}"
    );
    assert_drawlist_text_contrast(&mut ui, [640, 480], "app/caller-override-inverse", false);
}
