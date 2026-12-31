use std::{sync::Arc, time::Duration};

use fret_base::{
    VirtualAdapterError, VirtualAdapters, VirtualAxisSize, VirtualAxisWindow, VirtualItemKey,
    VirtualKeyOracle, VirtualRevision, VirtualWindowAxis as Axis, VirtualWindowItem,
    VirtualWindowSnapshot,
};
use fret_core::{
    FocusMode, KeyCode, NodeId, SeatId,
    input::{PointerId, PointerPhase},
    layout::Direction,
};
use fret_data::{
    DataStore, ValueKey,
    patch::{EnvironmentScope, MountOptions},
};
use fret_test::{FretTester, measure_allocations};

use crate::craft_harness::{
    APP_FONTS, capture_fixture, compile_scene, key_down, keyed, pin_fonts, required_text,
    set_fixture_locale, surface_environment,
};

const SOURCE: &str = "sheet.cells";
const ROWS: usize = 1_000;
const COLS: usize = 20;
const SCENE: &str = r#"@fret(1)
import { AppTokens, VirtualGrid, light } from "@fret_ui/app"
extern readonly cells: VirtualAdapter<String>? = "sheet.cells"
export component Scene() {
    col(w: 544px, h: 272px, pad: 16px, bg: $AppTokens.surface.base) @theme(apply: light) {
        VirtualGrid::<String>(
            adapter: cells,
            label: "Warehouse locations",
            w: 512px,
            h: 240px,
            row_extent: 2.5rem,
            col_extent: 128px,
        ) {
            fill cell(item: entry, row: r, col: c) {
                row(
                    size: 100%,
                    align_y: .center,
                    pad_x: 12px,
                    gap: 8px,
                    bg: r % 2 == 0 ? $AppTokens.surface.elevated : $AppTokens.surface.base,
                    border_end: { width: 1px, color: $AppTokens.border.subtle },
                ) {
                    text(entry, color: $AppTokens.text.primary, font_size: 0.875rem)
                    text(f"{r}/{c}", color: $AppTokens.text.secondary, font_size: 0.75rem)
                }
            }
        }
    }
}
"#;

#[derive(Debug)]
struct Keys(VirtualRevision);

impl VirtualKeyOracle for Keys {
    fn revision(&self) -> VirtualRevision {
        self.0
    }
    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: Axis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!(revision, self.0);
        let count = if axis == Axis::Row { ROWS } else { COLS };
        Ok((index < count).then_some(ValueKey::U64(index as u64)))
    }
    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: Axis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        let ValueKey::U64(n) = key else {
            return Ok(None);
        };
        let index = *n as usize;
        Ok(self.key_at(revision, axis, index)?.map(|_| index))
    }
}

fn window(revision: u64, top: usize, left: usize) -> VirtualWindowSnapshot {
    grid_window(revision, top, left, [6, 4], VirtualAxisSize::Fixed(40.))
}

fn grid_window(
    revision: u64,
    top: usize,
    left: usize,
    [rows, cols]: [usize; 2],
    heights: VirtualAxisSize,
) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation: 1,
        revision,
    };
    let axis = |count, visible, sizes| VirtualAxisWindow {
        count,
        visible,
        sizes,
        sticky: vec![],
        pinned: vec![],
    };
    let cells = (top.saturating_sub(1)..(top + rows + 1).min(ROWS)).flat_map(|row| {
        (left.saturating_sub(1)..(left + cols + 1).min(COLS)).map(move |column| VirtualWindowItem {
            row,
            column: Some(column),
            value: format!("{:05}", row * COLS + column).into(),
            fields: vec![],
        })
    });
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(Keys(revision)),
        axis(ROWS, top..top + rows, heights),
        Some(axis(COLS, left..left + cols, VirtualAxisSize::Fixed(128.))),
        cells,
    )
    .unwrap()
    .with_order_revision(1)
}

fn mount(source: &str) -> FretTester {
    mount_grid(source, window(1, 0, 0), [544., 272.], Direction::Ltr, 1.)
}

fn mount_grid(
    source: &str,
    snapshot: VirtualWindowSnapshot,
    size: [f32; 2],
    direction: Direction,
    scale: f32,
) -> FretTester {
    let module = compile_scene(source, "VirtualGrid");
    let mut adapters = VirtualAdapters::default();
    adapters.insert(SOURCE, snapshot).unwrap();
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, direction);
    let env = surface_environment(size)
        .with_font_scale(scale)
        .with(|env| {
            env.reduced_motion = Some(true);
        });
    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        size.into(),
        store,
        MountOptions::default().with(|options| {
            options.virtual_adapters = Some(adapters);
            options.environment = EnvironmentScope::Initial(env);
            options.track_changes = true;
        }),
    )
    .unwrap();
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_environment(env);
    ui.pump_until_settled().unwrap();
    ui
}

fn cells(ui: &FretTester, viewport: NodeId) -> Vec<(usize, usize, NodeId)> {
    let mount = ui.mounted().unwrap();
    ui.tree
        .children(viewport)
        .iter()
        .map(|&node| {
            let Some(VirtualItemKey::Cell {
                row: ValueKey::U64(row),
                column: ValueKey::U64(column),
            }) = mount.virtual_item_key(&ui.tree, node)
            else {
                panic!("missing cell binding")
            };
            (*row as usize, *column as usize, node)
        })
        .collect()
}

#[test]
fn virtual_grid_is_canonical() {
    let source = include_str!("../../assets/fret-ui-app/src/components/virtual_grid.fret")
        .replace("\r\n", "\n");
    assert_eq!(fret_compiler::format_source(&source).unwrap(), source);
}

#[test]
fn virtual_grid_scrolls_both_axes_and_recycles_a_bounded_window() {
    let mut ui = mount(SCENE);
    let viewport = keyed(&ui, "virtual_grid_viewport");
    assert_eq!(ui.tree.scroll_limit(viewport), [2048., 39760.]);
    let first = cells(&ui, viewport);
    assert_eq!(first.len(), 35);
    let old = ui.tree.occupant_id(first[0].2).unwrap();
    required_text(&ui, "00000");
    for (revision, top, left) in [(2, 742, 8), (3, 743, 9), (4, 994, 16)] {
        let offset = [left as f32 * 128., top as f32 * 40.];
        assert!(ui.tree.set_scroll_offset(viewport, offset));
        ui.with_mount(|_, _, _, mount| {
            mount
                .stage_virtual_adapter(SOURCE, window(revision, top, left))
                .unwrap()
        })
        .unwrap();
        ui.pump_until_settled().unwrap();
        let current = cells(&ui, viewport);
        assert!(!old.is_live_in(&ui.tree));
        assert_eq!(current.len(), if top == 994 { 35 } else { 48 });
        let mut summaries = 0;
        ui.mounted()
            .unwrap()
            .visit_virtual_viewports(&ui.tree, |view| {
                summaries += 1;
                assert!(view.is_two_dimensional());
                assert_eq!(view.container(), viewport);
                assert_eq!(view.snapshot_revision(), revision);
                assert_eq!(view.mounted_row_count(), current.len());
            });
        assert_eq!(summaries, 1);
        assert_eq!(ui.tree.scroll_offset(viewport), offset);
        let origin = ui.tree.visual_bounds(viewport).unwrap();
        for row in top..top + 6 {
            for col in left..left + 4 {
                let (_, _, node) = current
                    .iter()
                    .find(|&&(r, c, _)| (r, c) == (row, col))
                    .unwrap();
                let bounds = ui.tree.visual_bounds(*node).unwrap();
                assert_eq!(
                    [
                        bounds.x - origin.x,
                        bounds.y - origin.y,
                        bounds.width,
                        bounds.height
                    ],
                    [
                        (col - left) as f32 * 128.,
                        (row - top) as f32 * 40.,
                        128.,
                        40.
                    ]
                );
            }
        }
        required_text(&ui, &format!("{top}/{left}"));
        if revision == 2 {
            capture_fixture(&mut ui, "virtual-grid.png");
        }
    }
    required_text(&ui, "19999");
}

#[test]
fn virtual_grid_steady_scroll_and_snapshot_publication_do_not_allocate() {
    let mut ui = mount(SCENE);
    let viewport = keyed(&ui, "virtual_grid_viewport");
    ui.with_mount(|tree, store, _, mount| {
        // A changed resident set requires structural admission for the cell slot.
        // Measure publication separately on each side of a diagonal window slide.
        let mut revision = 1;
        for (top, left) in [(742, 8), (743, 9)] {
            let x = left as f32 * 128.;
            let y = top as f32 * 40.;
            assert!(tree.set_scroll_offset(viewport, [x, y]));
            revision += 1;
            mount
                .set_virtual_adapter(tree, store, SOURCE, window(revision, top, left))
                .unwrap();
            mount.flush(tree, store).unwrap();
            for tick in 1..=9 {
                revision += 1;
                // Snapshot construction belongs to the provider.
                let next = window(revision, top, left);
                let (_, allocations) = measure_allocations(|| {
                    tree.begin_frame();
                    assert!(tree.set_scroll_offset(viewport, [x + tick as f32, y + tick as f32]));
                    mount
                        .set_virtual_adapter(tree, store, SOURCE, next)
                        .unwrap();
                    mount.flush(tree, store).unwrap();
                    mount.visit_virtual_viewports(tree, |view| {
                        assert_eq!(view.snapshot_revision(), revision);
                        assert_eq!(view.mounted_row_count(), 48);
                    });
                });
                if tick > 2 {
                    assert_eq!(allocations, 0, "steady window revision {revision}");
                }
            }
        }
    })
    .unwrap();
}

#[test]
fn virtual_grid_status_replaces_cells() {
    for (state, label) in [
        ("adapter: null,", "No locations"),
        ("adapter: cells, empty: true,", "No locations"),
        ("adapter: cells, loading: true,", "Updating locations"),
        ("adapter: null, loading: true,", "Updating locations"),
    ] {
        let source = SCENE.replace(
            "adapter: cells,",
            &format!(
                r#"{state}
            empty_label: "No locations",
            loading_label: "Updating locations","#
            ),
        );
        let ui = mount(&source);
        required_text(&ui, label);
        assert!(!ui.mounted().unwrap().live_nodes().any(|node| {
            ui.mounted()
                .unwrap()
                .virtual_item_key(&ui.tree, node)
                .is_some()
        }));
    }
}

#[test]
fn virtual_grid_admits_full_hd_and_overscan_with_the_static_cell_budget() {
    let scene = SCENE
        .replace("w: 544px, h: 272px, pad: 16px", "w: 100vw, h: 100vh")
        .replace("512px", "100vw")
        .replace("240px", "100vh");
    for (size, visible) in [
        ([1280., 720.], [18, 10]),
        ([1920., 1080.], [27, 15]),
        ([1920., 1240.], [31, 15]),
    ] {
        let snapshot = grid_window(1, 0, 0, visible, VirtualAxisSize::Fixed(40.));
        let ui = mount_grid(&scene, snapshot, size, Direction::Ltr, 1.);
        let viewport = keyed(&ui, "virtual_grid_viewport");
        let bounds = ui.tree.bounds(viewport).unwrap();
        assert_eq!([bounds.width, bounds.height], size);
        assert_eq!(
            cells(&ui, viewport).len(),
            (visible[0] + 1) * (visible[1] + 1)
        );
    }
}

#[test]
fn virtual_grid_keeps_keyboard_focus_and_mirrors_scroll_tracks() {
    for (theme, direction, name) in [
        ("light", Direction::Ltr, "virtual-grid-focus.png"),
        ("dark", Direction::Rtl, "virtual-grid-rtl.png"),
        ("high_contrast", Direction::Ltr, "virtual-grid-contrast.png"),
    ] {
        let scene = SCENE.replace("light", theme);
        let mut ui = mount_grid(&scene, window(1, 0, 0), [544., 272.], direction, 1.);
        let viewport = keyed(&ui, "virtual_grid_viewport");
        let vertical = keyed(&ui, "virtual_grid_track");
        let horizontal = keyed(&ui, "virtual_grid_horizontal_track");
        // High contrast keeps scrollable axes discoverable even after the fade timeout.
        let idle_opacity = if theme == "high_contrast" { 1. } else { 0. };
        for track in [vertical, horizontal] {
            assert_eq!(ui.tree.style(track).unwrap().opacity, idle_opacity);
        }
        let view = ui.tree.bounds(viewport).unwrap();
        let v = ui.tree.bounds(vertical).unwrap();
        let h = ui.tree.bounds(horizontal).unwrap();
        assert_eq!(
            v.x,
            if direction == Direction::Rtl {
                view.x
            } else {
                view.x + view.width - v.width
            }
        );
        let first = ui.tree.visual_bounds(cells(&ui, viewport)[0].2).unwrap();
        assert_eq!(
            first.x,
            if direction == Direction::Rtl {
                view.x + view.width - first.width
            } else {
                view.x
            }
        );
        assert_eq!(v.y + v.height, h.y);
        assert_eq!(h.width + v.width, view.width);
        key_down(&mut ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(viewport));
        assert!(ui.tree.focus_visible());
        assert_eq!(
            ui.tree
                .style(viewport)
                .unwrap()
                .decoration
                .unwrap()
                .ring_width,
            2.
        );
        capture_fixture(&mut ui, name);
        let dx = ui.tree.scroll_limit(viewport)[0].signum() * 128.;
        assert!(ui.tree.set_scroll_offset(viewport, [dx, 40.]));
        ui.pump(Duration::ZERO).unwrap();
        for track in [vertical, horizontal] {
            assert!(ui.tree.style(track).unwrap().opacity > 0.);
        }
        capture_fixture(&mut ui, &format!("virtual-grid-{theme}-scroll.png"));
        let hover = [v.x + v.width * 0.5, v.y + v.height * 0.5];
        assert_eq!(ui.tree.hit_test(ui.root(), hover), Some(vertical));
        // Move from the center of the grid so keyboard modality yields to the mouse.
        let delta = [hover[0] - (view.x + view.width * 0.5), 0.];
        ui.dispatch(PointerPhase::Move(delta).at(PointerId::Mouse, hover));
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.tree.pointer_hovers(PointerId::Mouse, vertical));
        ui.pump(Duration::from_secs(1)).unwrap();
        assert!(ui.tree.style(vertical).unwrap().opacity > 0.);
        assert_eq!(ui.tree.style(horizontal).unwrap().opacity, idle_opacity);
    }
}

#[test]
fn virtual_grid_estimated_rows_grow_with_intrinsic_content_at_double_text_scale() {
    let scene = r#"@fret(1)
import { AppTokens, VirtualGrid, dark } from "@fret_ui/app"
extern readonly cells: VirtualAdapter<String>? = "sheet.cells"
export component Scene() {
    col(w: 544px, h: 272px, pad: 16px, bg: $AppTokens.surface.base) @theme(apply: dark) {
        VirtualGrid::<String>(adapter: cells, label: "Warehouse locations", w: 512px, h: 240px, col_extent: 128px) {
            fill cell(item: entry, row: r, col: c) {
                col(w: 100%, h: .fit, pad: 8px) {
                    text(entry, font_size: 0.875rem, color: $AppTokens.text.primary)
                    if r % 2 == 0 {
                        text(f"{r}/{c}", font_size: 0.75rem, color: $AppTokens.text.secondary)
                    }
                }
            }
        }
    }
}
"#;
    let snapshot = grid_window(
        1,
        0,
        0,
        [6, 4],
        VirtualAxisSize::Estimated {
            estimate: 40.,
            measured: Default::default(),
        },
    );
    let mut ui = mount_grid(scene, snapshot, [544., 272.], Direction::Ltr, 2.);
    let viewport = keyed(&ui, "virtual_grid_viewport");
    let rows = cells(&ui, viewport);
    let bounds = |r| {
        ui.tree
            .visual_bounds(
                rows.iter()
                    .find(|&&(row, col, _)| row == r && col == 0)
                    .unwrap()
                    .2,
            )
            .unwrap()
    };
    let first = bounds(0);
    let second = bounds(1);
    assert!(
        first.height > second.height && second.height > 40.,
        "{first:?} {second:?}"
    );
    assert!((first.y + first.height - second.y).abs() < 1.);
    assert!((second.y + second.height - bounds(2).y).abs() < 1.);
    let label = ui.tree.visual_bounds(required_text(&ui, "0/0")).unwrap();
    assert!(label.y + label.height <= first.y + first.height);
    capture_fixture(&mut ui, "virtual-grid-estimated-2x.png");
}

#[test]
fn virtual_grid_completes_a_far_jump_only_after_rebinding_and_layout() {
    let mut ui = mount(SCENE);
    let surface = ui.root();
    let viewport = keyed(&ui, "virtual_grid_viewport");
    let from = cells(&ui, viewport)[0].2;
    let old = ui.tree.occupant_id(from).unwrap();
    let seat = SeatId::PRIMARY;
    ui.tree.set_control_focus_mode(from, Some(FocusMode::All));
    assert!(ui.tree.set_focus_in(surface, from));
    let jump = ui
        .tree
        .request_logical_focus(surface, seat, viewport, "742/8".into())
        .unwrap();
    assert!(ui.tree.set_scroll_offset(viewport, [1024., 29680.]));
    ui.with_mount(|_, _, _, mount| {
        mount
            .stage_virtual_adapter(SOURCE, window(2, 742, 8))
            .unwrap()
    })
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert!(!old.is_live_in(&ui.tree));
    assert_eq!(
        ui.tree.pending_logical_focus(surface, seat, viewport),
        Some((jump, "742/8"))
    );
    assert!(!ui.tree.complete_logical_focus(surface, seat, jump, old));
    let target = cells(&ui, viewport)
        .into_iter()
        .find(|&(r, c, _)| (r, c) == (742, 8))
        .unwrap()
        .2;
    ui.tree.set_control_focus_mode(target, Some(FocusMode::All));
    ui.tree
        .set_logical_focus_item(target, viewport, "742/8".into(), 742);
    let occupant = ui.tree.occupant_id(target).unwrap();
    assert!(
        ui.tree
            .complete_logical_focus(surface, seat, jump, occupant)
    );
    assert_eq!(ui.tree.focused(), Some(target));
}
