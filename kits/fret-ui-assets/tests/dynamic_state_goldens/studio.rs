use std::time::Duration;

use fret_base::TreeRow;
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    PointerButton, PointerId, PseudoState, SeatId, UiTree, UiValue,
    input::PointerPhase,
    layout::Direction,
    paint::{PaintCache, PaintOverlay, PaintOverlayContext, extract_draw_list_with_overlay},
    semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::{BorderStyle, Color, DrawCmd, DrawList, Rect};
use fret_test::{Finder, FretTester, golden::GoldenTolerance};

use crate::{
    craft_harness::{key_down, only as find},
    dynamic_state_goldens::fixtures::{
        STATE_TOLERANCE, assert_gpu_and_cpu_parity, assert_pixel_color, maybe_save_artifact,
        mount_dynamic_scene, mount_dynamic_scene_with_store, mouse,
    },
    gpu_renderer, inspector_color,
};

#[test]
fn studio_outliner_dims_selection_when_focus_leaves_the_tree() {
    let source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes/dark.fret"

import { TreeOutliner } from "@fret_ui/studio/components/tree_outliner.fret"

export component Scene() {
    state selection: List<RowKey> = [1u64]
    col(w: 320px, h: 180px, bg: $StudioTokens.surface.base) {
        TreeOutliner(selection <=> selection, row_capacity: 8)
        button(key: "outside", a11y_label: "Outside")
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [320, 180], 1.0, Direction::Ltr, |_| {});
    let root = ui.root();
    let outline = find(&ui, Finder::Key("outline"));
    let control = ui.base.control(outline).unwrap();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(
            tree,
            store,
            control,
            [
                TreeRow::new_typed(1u64, "Camera"),
                TreeRow::new_typed(2u64, "Light"),
            ],
        )
        .unwrap();
    })
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let row = find(
        &ui,
        Finder::Label("Camera").and(Finder::Role(SemanticsRole::TreeItem)),
    );
    assert!(ui.tree.set_focus_in(root, outline));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.state_attr(row, "data-active"), Some("true"));
    assert_eq!(ui.tree.state_attr(row, "data-tree-focused"), Some("true"));
    let header = find(&ui, Finder::Key("header"));
    assert!(
        ui.tree
            .state_attr(header, "data-visual-focus-within")
            .is_some()
    );
    let focused_header = ui.tree.style(header).unwrap().border_color;
    let focused = ui.tree.style(row).unwrap();

    let outside = find(&ui, Finder::Key("outside"));
    assert!(ui.tree.set_focus_in(root, outside));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.state_attr(header, "data-visual-focus-within"), None);
    assert_ne!(ui.tree.style(header).unwrap().border_color, focused_header);
    assert!(ui.tree.pseudo_state(row).contains(PseudoState::SELECTED));
    assert_eq!(ui.tree.state_attr(row, "data-active"), Some("true"));
    assert_eq!(ui.tree.state_attr(row, "data-tree-focused"), None);
    let unfocused = ui.tree.style(row).unwrap();
    assert_ne!(focused.background, unfocused.background);
    assert_ne!(focused.border_color, unfocused.border_color);
    assert_eq!(unfocused.decoration.map_or(0.0, |d| d.ring_width), 0.0);
    assert_gpu_and_cpu_parity(
        "dynamic_studio_unfocused_outliner",
        &mut ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 1000,
        },
    );
}

#[test]
fn studio_asset_tiles_show_capture_and_drop_feedback() {
    let source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes/dark.fret"

import { AssetGrid, AssetTile } from "@fret_ui/studio/components/asset_grid.fret"

extern readonly rejected: Bool

export component Scene() {
    state selected: RowKey? = 1u64
    col(w: 360px, h: 156px, bg: $StudioTokens.surface.base) {
        AssetGrid(virtualized: true, selection <=> selected, view_height: 112px, content_height: 96px) {
            fill virtual_rows {
                row(gap: $StudioTokens.space.sm) {
                    AssetTile(
                        label: "Atlas",
                        asset_key: 1u64,
                        draggable: true,
                        drag_kind: 17,
                        drag_handle: 1,
                        w: 100px,
                        h: 80px,
                    ) as part option = option
                    AssetTile(label: "River", asset_key: 2u64, drop_rejected: rejected, w: 100px, h: 80px)
                        as part option = option
                    AssetTile(label: "Forest", asset_key: 3u64, w: 100px, h: 80px)
                        as part option = option
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let rejected_path = store.path("rejected");
    assert!(store.set(rejected_path, UiValue::Bool(false)));
    let mut ui =
        mount_dynamic_scene_with_store(source, [360, 156], 1.0, Direction::Ltr, store, |_| {});
    let tiles = ["Atlas", "River", "Forest"].map(|label| {
        find(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Option)),
        )
    });
    let [source, rejected, destination] = tiles;
    let accept = fret_core::input::DropTarget::new(fret_core::input::DragKindId(17));
    ui.tree.set_drop_target(destination, Some(accept));
    let list = find(&ui, Finder::Key("assets-listbox"));
    assert!(ui.tree.set_focus_in(ui.root(), list));
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Home, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.state_attr(source, "data-active"), Some("true"));
    assert!(
        !ui.tree
            .pseudo_state(source)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    let active = ui.tree.style(source).unwrap();
    let inset = active
        .decoration
        .unwrap()
        .shadows
        .into_iter()
        .find(|shadow| shadow.inset)
        .unwrap();
    assert_eq!(inset.spread, 1.0);

    mouse(&mut ui, PointerPhase::Move([0.0; 2]), source);
    mouse(&mut ui, PointerPhase::Down(PointerButton::Primary), source);
    mouse(&mut ui, PointerPhase::Move([108.0, 0.0]), rejected);
    let path = ui.store.path("rejected");
    assert!(ui.store.set(path, UiValue::Bool(true)));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.drag_session().is_some());
    let border = |ui: &FretTester, id| {
        ui.tree
            .style(id)
            .unwrap()
            .decoration
            .map_or(BorderStyle::Solid, |decoration| decoration.border_style)
    };
    assert_eq!(border(&ui, source), BorderStyle::Dashed);
    assert_eq!(border(&ui, rejected), BorderStyle::Dashed);
    assert!(
        !ui.tree
            .pseudo_state(rejected)
            .contains(PseudoState::DRAG_OVER)
    );

    mouse(&mut ui, PointerPhase::Move([108.0, 0.0]), destination);
    assert!(ui.store.set(path, UiValue::Bool(false)));
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree
            .pseudo_state(destination)
            .contains(PseudoState::DRAG_OVER)
    );
    let accepted = ui.tree.style(destination).unwrap().background;
    assert_eq!(border(&ui, rejected), BorderStyle::Solid);
    assert_ne!(accepted, ui.tree.style(rejected).unwrap().background);
    assert_gpu_and_cpu_parity(
        "dynamic_studio_asset_drop",
        &mut ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 1000,
        },
    );
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(border(&ui, source), BorderStyle::Solid);
    assert!(
        !ui.tree
            .pseudo_state(destination)
            .contains(PseudoState::DRAG_OVER)
    );
}

#[test]
fn gpu_z3_property_inspector_mixed_color_and_reset_indicator() {
    let source = inspector_color::scene();
    let mut ui = mount_dynamic_scene_with_store(
        &source,
        [420, 284],
        1.0,
        Direction::Ltr,
        inspector_color::initial_store(),
        |_| {},
    );
    let mut controller = fret_inspector::InspectorController::default();
    let targets = inspector_color::TintTargets::new();
    inspector_color::publish(&mut ui, &mut controller, &targets);
    ui.pump(Duration::ZERO).unwrap();
    let mixed = find(
        &ui,
        Finder::Label("Tint").and(Finder::Role(SemanticsRole::Button)),
    );
    let mixed_text = ui.tree.children(mixed).iter().any(|&child| {
        matches!(
            ui.tree.text_content(child),
            Some(fret_core::text::TextContent::Plain(text)) if text == "Mixed colors"
        )
    });
    assert!(
        mixed_text,
        "mixed color trigger should show Mixed colors label"
    );
    let row = std::iter::successors(Some(mixed), |&node| ui.tree.parent(node))
        .find(|&node| ui.mounted().unwrap().part(node) == Some("property"))
        .unwrap();
    let reset = find(&ui, Finder::Label("Revert Tint"));
    mouse(&mut ui, PointerPhase::Move([1.0, 0.0]), mixed);
    ui.pump(Duration::ZERO).unwrap();
    let label_column = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&node| {
            ui.mounted().unwrap().part(node) == Some("label_column")
                && std::iter::successors(Some(node), |&n| ui.tree.parent(n)).any(|n| n == row)
        })
        .unwrap();
    let rim = find(
        &ui,
        Finder::Label("Rim").and(Finder::Role(SemanticsRole::Button)),
    );
    let sample = ui.tree.children(rim)[0];
    let baseline = assert_gpu_and_cpu_parity(
        "z3_property_inspector_color_override",
        &mut ui,
        STATE_TOLERANCE,
    );
    let mid = |node| {
        let bounds = ui.tree.visual_bounds(node).unwrap();
        [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ]
    };
    assert!(ui.tree.style(reset).unwrap().opacity > 0.9);
    let override_color = ui
        .draw_list()
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::SdfQuad {
                bounds,
                paint: Some(paint),
                ..
            } if *bounds == ui.tree.visual_bounds(label_column).unwrap() => {
                let qp = ui.draw_list().quad_paint(*paint)?;
                qp.decoration
                    .and_then(|d| ui.draw_list().decoration(d))
                    .and_then(|d| d.border_colors)
                    .map(|colors| colors.left)
                    .or(Some(qp.border_color))
            }
            _ => None,
        })
        .expect("PropertyRow label_column must emit a left override border color");
    assert!(override_color.a > 0.0);
    let col_bounds = ui.tree.visual_bounds(label_column).unwrap();
    let mark_point = [col_bounds.x + 1.0, col_bounds.y + col_bounds.height / 2.0];
    assert_pixel_color(&baseline, mark_point, override_color);
    let mark_pixel = baseline.pixel(mark_point[0] as u32, mark_point[1] as u32);
    let reset_bounds = ui.tree.visual_bounds(reset).unwrap();
    assert!(
        (reset_bounds.y as u32..(reset_bounds.y + reset_bounds.height) as u32).any(|y| {
            (reset_bounds.x as u32..(reset_bounds.x + reset_bounds.width) as u32)
                .any(|x| baseline.pixel(x, y) == mark_pixel)
        }),
        "the reset glyph should paint in the override color"
    );
    assert_pixel_color(&baseline, mid(sample), inspector_color::OVERRIDE);
}

#[test]
fn gpu_z3_timeline_focus_paints_above_the_opaque_renderer() {
    use fret_timeline::{
        TimelineController, TimelinePanes, TimelineRenderer, TimelineSnapshot, TimelineTrack,
        TrackId,
    };

    let source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes/dark.fret"

import { TimelineEditor } from "@fret_ui/studio/components/timeline_editor.fret"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16px, bg: $StudioTokens.surface.base) {
        TimelineEditor(
            rows: [{ id: "8", label: "Geometry", top: 0px, height: 28px, group: true,
            child: false, collapsed: false, muted: false, locked: false, selected: false }],
            w: 100%,
            h: 100%,
        )
    }
}
"#;
    const SIZE: [u32; 2] = [520, 210];
    let mut ui = mount_dynamic_scene(source, SIZE, 1.0, Direction::Ltr, |_| {});
    let canvas = find(&ui, Finder::Key("timeline-dope-sheet"));
    let pane = ui.tree.parent(canvas).unwrap();
    let timeline = TimelineController::new(
        TimelineSnapshot::new(vec![TimelineTrack::group(TrackId(1), "Geometry")]).unwrap(),
    );
    let panes = TimelinePanes::bind(&ui.tree, ui.mounted().unwrap(), Some(canvas), None);
    let mut renderer = TimelineRenderer::default();
    let background = renderer.style.background;
    let mut capture = |ui: &mut FretTester| {
        ui.pump(Duration::ZERO).unwrap();
        let mut text = std::mem::take(ui.text_cache());
        let mut list = DrawList::new();
        extract_draw_list_with_overlay(
            &ui.tree,
            pane,
            &mut text,
            &mut PaintCache::default(),
            ui.scale_factor(),
            &mut list,
            &mut renderer.overlay(&timeline, panes),
        );
        *ui.text_cache() = text;
        assert!(list.commands().iter().any(
            |command| matches!(command, DrawCmd::SdfQuad { fill, .. } if *fill == background)
        ));
        let frame = gpu_renderer().capture_draw_list(&list, SIZE, 1.0);
        frame.unwrap().image
    };
    let resting = capture(&mut ui);
    for _ in 0..12 {
        if ui.tree.focused() == Some(canvas) {
            break;
        }
        key_down(&mut ui, KeyCode::Tab);
    }
    assert_eq!(ui.tree.focused(), Some(canvas));
    assert!(
        ui.tree
            .pseudo_state(canvas)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    let focused = capture(&mut ui);
    let [_, feedback] = ui.tree.children(pane).try_into().unwrap();
    let ring = ui.tree.style(feedback).unwrap().decoration.unwrap();
    assert_eq!(ring.ring_width, 2.0);
    let bounds = ui.tree.visual_bounds(canvas).unwrap();
    let edge = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height - 1.0,
    ];
    assert_ne!(
        resting.pixel(edge[0] as u32, edge[1] as u32),
        focused.pixel(edge[0] as u32, edge[1] as u32)
    );
    assert_pixel_color(&focused, edge, ring.ring_color);
    maybe_save_artifact("z3_timeline_focus_above_canvas", &focused);
}

fn assert_graph_feedback_over_host_canvas(ui: &mut FretTester, graph: NodeId, status: NodeId) {
    struct OpaqueCanvas(NodeId);
    const BACKGROUND: Color = Color::from_linear(0.01, 0.02, 0.04, 1.0);

    impl PaintOverlay for OpaqueCanvas {
        fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
            (node == self.0).then_some(bounds)
        }

        fn paint(&mut self, _: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
            out.push(DrawCmd::SdfQuad {
                bounds: context.bounds,
                fill: BACKGROUND,
                border_width: Default::default(),
                paint: None,
                opacity: context.opacity,
            });
        }
    }

    let mut text = std::mem::take(ui.text_cache());
    let mut list = DrawList::new();
    extract_draw_list_with_overlay(
        &ui.tree,
        ui.root(),
        &mut text,
        &mut PaintCache::default(),
        ui.scale_factor(),
        &mut list,
        &mut OpaqueCanvas(graph),
    );
    *ui.text_cache() = text;
    let host = list
        .commands()
        .iter()
        .position(|command| matches!(command, DrawCmd::SdfQuad { fill, .. } if *fill == BACKGROUND))
        .unwrap();
    let overlays = &list.commands()[host + 1..];
    let status_bounds = ui.tree.bounds(status).unwrap();
    let status_fill = ui.tree.style(status).unwrap().background;
    assert!(overlays.iter().any(|command| matches!(command,
        DrawCmd::SdfQuad { bounds, fill, .. } if *bounds == status_bounds && *fill == status_fill
    )));
    assert!(overlays.iter().any(|command| {
        let DrawCmd::SdfQuad {
            paint: Some(paint), ..
        } = command
        else {
            return false;
        };
        list.quad_paint(*paint)
            .and_then(|paint| paint.decoration)
            .and_then(|decoration| list.decoration(decoration))
            .is_some_and(|decoration| decoration.ring_width >= 2.0)
    }));
}

#[test]
fn gpu_dynamic_studio_chrome_scales_and_keeps_overflowed_tabs_reachable() {
    let source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes/dark.fret"

import { MenuBar } from "@fret_ui/studio/components/menu_bar.fret"

import { DockTabBar } from "@fret_ui/studio/components/dock_tab_bar.fret"

import { NodeGraph } from "@fret_ui/studio/components/node_graph.fret"

import { AssetPickerPopover } from "@fret_ui/studio/components/asset_picker_popover.fret"

import { ColorPickerPopover } from "@fret_ui/studio/components/color_picker_popover.fret"

extern readonly show_assets: Bool

extern readonly show_color: Bool

extern readonly valid_connection: Bool

export component Scene() {
    state tab: RowKey? = 15u64
    col(
        w: 560px,
        h: 710px,
        pad: $StudioTokens.space.lg,
        gap: $StudioTokens.space.sm,
        bg: $StudioTokens.surface.base,
    ) {
        MenuBar(menus: [{ id: 13u64, label: "File", items: [{ id: 14u64, label: "New" }] }])
        DockTabBar(
            active <=> tab,
            tabs: [
            { id: 15u64, label: "Scene overview" },
            { id: 16u64, label: "Material library" },
            { id: 17u64, label: "Animation", reorder_target: .Before },
        ],
            w: 248px,
        )
        NodeGraph(projection: { zoom: 1, lod: "full", selection_count: 0u64, hovered_port: null, preview: {
            state: valid_connection == true ? "valid" : "rejected",
            fixed: { node: 1u64, port: 2u64 }, target: { node: 3u64, port: 4u64 },
            replacing: null, reason: "Ports use different types", cubic: [],
        } }, h: 136px)
        row(gap: $StudioTokens.space.lg) {
            AssetPickerPopover(open: show_assets == true, query: "Atlas", empty: true, w: 192px)
            ColorPickerPopover(open: show_color == true, label: "Tint")
        }
    }
}
"#;
    let mut store = DataStore::new();
    for name in ["show_assets", "show_color", "valid_connection"] {
        let p = store.path(name);
        assert!(store.set(p, false.into()));
    }
    let mut ui =
        mount_dynamic_scene_with_store(source, [560, 710], 1.0, Direction::Ltr, store, |env| {
            *env = env.with_font_scale(2.0);
        });
    let bar = find(&ui, Finder::Role(SemanticsRole::MenuBar));
    assert!(ui.tree.bounds(bar).unwrap().height > 28.0);
    let strip = find(&ui, Finder::Key("dock_strip"));
    assert!(ui.tree.scroll_limit(strip)[0] > 0.0);
    let first = Finder::Role(SemanticsRole::Tab).and(Finder::Label("Scene overview"));
    ui.click(&first, true).unwrap();
    key_down(&mut ui, KeyCode::End);
    ui.pump(Duration::ZERO).unwrap();
    let last = find(
        &ui,
        Finder::Role(SemanticsRole::Tab).and(Finder::Label("Animation")),
    );
    assert_eq!(ui.tree.focused(), Some(last));
    assert!(ui.tree.scroll_offset(strip)[0] > 0.0);
    let graph = find(&ui, Finder::Key("graph-canvas"));
    key_down(&mut ui, KeyCode::Tab);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(graph));
    assert!(
        ui.tree
            .pseudo_state(graph)
            .contains(PseudoState::FOCUS_VISIBLE)
    );

    let color_trigger = find(
        &ui,
        Finder::Label("Tint").and(Finder::Role(SemanticsRole::Button)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), color_trigger));
    ui.dispatch(InputEvent::Navigate {
        seat: SeatId::PRIMARY,
        direction: NavDirection::Up,
        device: ActiveInputDevice::Gamepad,
    });
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(graph));
    let feedback = ui
        .tree
        .find_by_key(ui.root(), "graph-feedback")
        .expect("decorative graph-feedback overlay");
    assert_eq!(ui.tree.bounds(feedback), ui.tree.bounds(graph));
    let status = find(
        &ui,
        Finder::Role(SemanticsRole::Status).and(Finder::Label("Ports use different types")),
    );
    assert_graph_feedback_over_host_canvas(&mut ui, graph, status);
    let rejected =
        assert_gpu_and_cpu_parity("dynamic_studio_editor_chrome_2x", &mut ui, STATE_TOLERANCE);
    let valid_connection = ui.store.path("valid_connection");
    assert!(ui.store.set(valid_connection, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    find(
        &ui,
        Finder::Role(SemanticsRole::Status).and(Finder::Label("Valid connection")),
    );
    let valid = assert_gpu_and_cpu_parity(
        "dynamic_studio_graph_connection_valid",
        &mut ui,
        STATE_TOLERANCE,
    );
    assert_ne!(valid.bytes(), rejected.bytes());

    let show_assets = ui.store.path("show_assets");
    assert!(ui.store.set(show_assets, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let search = find(&ui, Finder::Label("Search assets"));
    assert!(ui.tree.bounds(search).unwrap().height >= 35.0);
    assert_gpu_and_cpu_parity("dynamic_studio_asset_picker_2x", &mut ui, STATE_TOLERANCE);

    assert!(ui.store.set(show_assets, false.into()));
    let show_color = ui.store.path("show_color");
    assert!(ui.store.set(show_color, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let hex = find(
        &ui,
        Finder::Role(SemanticsRole::TextInput).within(Finder::Key("color-picker-panel")),
    );
    assert!(ui.tree.bounds(hex).unwrap().height >= 35.0);
    assert_gpu_and_cpu_parity("dynamic_studio_color_picker_2x", &mut ui, STATE_TOLERANCE);
}

#[test]
fn gpu_dynamic_studio_mixed_and_validation_error() {
    let studio_source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes/dark.fret"

import "@fret_ui/studio/components/scrub_number.fret" as scrub

export component Scene() {
    state mixed_x: Number? = null
    state active_y: Number? = 42.5
    state active_z: Number? = -18.0
    col(w: 420px, h: 110px, bg: $StudioTokens.surface.base, pad: 16px, gap: 12px) {
        text("Transform (3 Selected — Mixed X)", color: $StudioTokens.text.secondary, font_size: 12px)
        row(w: 100%, gap: 8px) {
            scrub::ScrubNumber(
                value <=> mixed_x,
                label: "X",
                axis: .X,
                accessible_name: "Position X",
                min: -100,
                max: 100,
                w: 1fr,
            )
            scrub::ScrubNumber(
                value <=> active_y,
                label: "Y",
                axis: .Y,
                accessible_name: "Position Y",
                min: -100,
                max: 100,
                w: 1fr,
            )
            scrub::ScrubNumber(
                value <=> active_z,
                label: "Z",
                axis: .Z,
                accessible_name: "Position Z",
                min: -100,
                max: 100,
                w: 1fr,
            )
        }
    }
}
"#;
    let mut studio = mount_dynamic_scene(studio_source, [420, 110], 1.0, Direction::Ltr, |_| {});
    let _ = studio.dispatch(InputEvent::WindowFocus(true));
    let _ = studio.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    });
    studio.pump(Duration::ZERO).unwrap();

    let studio_img = assert_gpu_and_cpu_parity(
        "dynamic_studio_mixed_xyz",
        &mut studio,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 950,
        },
    );
    assert_eq!(studio_img.size(), [420, 110]);

    let error_source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import "@fret_ui/app/components/field.fret" as fields

export component Scene() {
    state bad_name: String = "!!"
    col(w: 360px, h: 120px, bg: $AppTokens.surface.base, pad: 16px) {
        fields::Input(
            label: "Asset Slug",
            value <=> bad_name,
            error: "Only lowercase letters, digits, and dashes are allowed",
            required: true,
        )
    }
}
"#;
    let mut err_ui = mount_dynamic_scene(error_source, [360, 120], 1.0, Direction::Ltr, |_| {});
    let _ = err_ui.dispatch(InputEvent::WindowFocus(true));
    let _ = err_ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    });
    err_ui.pump(Duration::ZERO).unwrap();

    let err_img = assert_gpu_and_cpu_parity(
        "dynamic_field_validation_error",
        &mut err_ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 950,
        },
    );
    assert_eq!(err_img.size(), [360, 120]);
}
