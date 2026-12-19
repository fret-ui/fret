//! Deterministic editor trace using public headless dock scheduling, TreeView, Grid, and store APIs.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use fret_base::{BaseRuntime, RowKey as TreeRowKey, TreeRow};
use fret_bench::{Report, measure, sample, scroll_offset};
use fret_core::{Modifiers, NodeKind, UiTree, behaviors::KeepLifecycle, layout::Length};
use fret_data::{SharedReadStore, UiValue, ValueStep, parse_blueprint};
use fret_grid::{Grid, GridItem, GridLayout, GridSection, RowKey};
use fret_host::{
    HostApp, HostSession, PaneScheduling, SurfaceId,
    session::{Axis, DockLayout, DockNode, HostedSurface, ItemId, SurfaceCoordinates},
};
use serde_json::json;
use smol_str::format_smolstr;

const ENTITIES: usize = 10_000;
const PANES: usize = 8;
const DOCK_PIXELS: [u32; 2] = [1920, 1080];
const GRID_VIEWPORT: [f64; 2] = [480., 520.];
const ROW: f64 = 20.;

const ACTIVE_PANE_SOURCE: &str = r#"@fret(1)
component Outline() wraps headless::TreeView {
    col &outline(key: "outline", row_template: "Row", row_height: 20, row_capacity: 48, row_overscan: 2, selection_mode: "multiple", w: 240px, h: 480px) {
        scroll_view &viewport(key: "viewport", w: 240px, h: 480px, axis: .y) {
            host_slot(key: "content", w: .fill, h: .fit) as part content
        }
    }
}
export component Main() {
    row(w: 100%, h: 100%) {
        Outline {}
        host_slot &grid_host(key: "grid-host", w: 240px, h: 480px)
    }
}
export component Row() {
    state row_key: String = ""
    state label: String = ""
    row(w: 240px, h: 20px) as export part item {
        text(label)
    }
}
"#;

struct Editor {
    active_mount: fret_data::patch::MountedBlueprint,
}

impl HostApp for Editor {
    fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
        PaneScheduling::OnDirty
    }

    fn frame_mounts(
        &mut self,
        id: SurfaceId,
    ) -> impl Iterator<Item = &mut fret_data::patch::MountedBlueprint> {
        (id == SurfaceId::ROOT)
            .then_some(&mut self.active_mount)
            .into_iter()
    }
}

fn idle_pane() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fret_core::NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
        }),
    );
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn eight_pane_dock_layout(panes: [SurfaceId; PANES]) -> DockLayout {
    let item = |id: SurfaceId| DockNode::pane(ItemId::try_new(id.0).unwrap());
    let pair = |a, b| DockNode::equal_split(Axis::Horizontal, [item(a), item(b)]).unwrap();
    let col = |top, bottom| DockNode::equal_split(Axis::Vertical, [top, bottom]).unwrap();
    let left = col(pair(panes[0], panes[1]), pair(panes[2], panes[3]));
    let right = col(pair(panes[4], panes[5]), pair(panes[6], panes[7]));
    DockLayout::single(DockNode::equal_split(Axis::Horizontal, [left, right]).unwrap())
}

pub(super) fn run(id: &'static str) -> Report {
    let mut active_tree = UiTree::new();
    let mut active_store = fret_data::DataStore::new();
    let mut active_controls = BaseRuntime::default();
    let active_mount = active_controls
        .mount(
            &mut active_tree,
            &mut active_store,
            parse_blueprint(ACTIVE_PANE_SOURCE).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let active_root = active_mount.root();
    let outline_node = active_tree.find_by_key(active_root, "outline").unwrap();
    let tree_viewport = active_tree.find_by_key(active_root, "viewport").unwrap();
    let grid_host = active_mount.host_slot("grid-host").unwrap();
    let tree_control = active_controls.control(outline_node).unwrap();

    let names: Vec<_> = (0..ENTITIES)
        .map(|index| format!("Entity {index:04}"))
        .collect();

    let active_surface =
        HostedSurface::new(active_tree, active_store, active_controls, active_root);
    let mut app = Editor { active_mount };
    let shared = SharedReadStore::new();
    let mut host = HostSession::new(Default::default(), active_surface);
    host.text_cache_mut()
        .register_font_bytes(ttf_noto_sans::REGULAR);
    host.set_shared_store(Some(&shared));
    let panes = std::array::from_fn::<_, PANES, _>(|index| SurfaceId(index as u64 + 1));
    let wakes = panes.map(|surface| {
        if surface != SurfaceId::ROOT {
            assert!(host.add_tab(surface, idle_pane(), KeepLifecycle::Keep));
        }
        let ui = host.surface_mut(surface).unwrap();
        let subscription = if surface == SurfaceId::ROOT {
            "viewport.frame"
        } else {
            "document.title"
        };
        ui.store.path(subscription);
        let count = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&count);
        ui.store.set_fallback_waker(move || {
            observed.fetch_add(1, Ordering::Relaxed);
        });
        count
    });
    host.set_dockspace(eight_pane_dock_layout(panes)).unwrap();

    let active = host.surface_mut(SurfaceId::ROOT).unwrap();
    let rows = active.store.path("rows");
    assert!(
        active
            .store
            .set(rows, UiValue::from(vec![UiValue::U64(0); ENTITIES]))
    );
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: GRID_VIEWPORT[0],
        tile_height: ROW,
        header_height: ROW,
    })
    .unwrap();
    grid.set_viewport(GRID_VIEWPORT).unwrap();

    let coordinates = SurfaceCoordinates::new(DOCK_PIXELS, 1., 1.);
    // Settle initial dock geometry so the TreeView viewport has live layout bounds, populate the
    // 10,000-row TreeView, settle one more frame, then reset counters for measured frames.
    host.step_dock_frame(&mut app, coordinates).unwrap();
    {
        let active = host.surface_mut(SurfaceId::ROOT).unwrap();
        active
            .controls
            .set_tree_view_rows_by_key(
                &mut active.tree,
                &mut active.store,
                tree_control,
                names.iter().enumerate().map(|(index, name)| {
                    TreeRow::new_typed(TreeRowKey::Uint(index as u64), name.as_str())
                }),
            )
            .unwrap();
    }
    host.step_dock_frame(&mut app, coordinates).unwrap();
    for surface in panes {
        let initial = host.reset_pane_wake_stats(surface).unwrap();
        assert!(initial.wake_count() >= 1);
    }

    let mut matches = Vec::with_capacity(ENTITIES);
    let mut selection = fret_grid::GridSelectionExpr::explicit(0, []);
    let mut queries = 0;
    let mut tree_updates = 0usize;
    let report = sample(
        id,
        "10,000 entities across TreeView and virtual Grid with scrolling, live filtering, range and all-except selection, single-row updates, targeted SharedReadStore publication, and 8-pane production HostSession OnDirty dock scheduling",
        |frame| {
            measure(|| {
                let mut filter_query = None;
                if frame % 8 == 0 {
                    let query = ["", "1", "12", "1"][queries % 4];
                    queries += 1;
                    filter_query = Some(query);
                    selection.reconcile(queries as u64, []);
                    matches.clear();
                    matches.extend(
                        names
                            .iter()
                            .enumerate()
                            .filter_map(|(index, name)| name.contains(query).then_some(index)),
                    );
                    grid.set_sections(vec![GridSection {
                        items: matches
                            .iter()
                            .map(|&index| GridItem {
                                key: RowKey::Uint(index as u64),
                                value: UiValue::Null,
                            })
                            .collect(),
                        ..Default::default()
                    }])
                    .unwrap();
                }

                let y = scroll_offset(frame, 57., grid.content_size()[1] - GRID_VIEWPORT[1]);
                grid.scroll_to([0., y]);
                let start = (y / ROW) as usize;
                let key = |offset: usize| RowKey::Uint(matches[start + offset] as u64);
                if frame % 2 == 0 {
                    selection.select_all();
                    selection.subtract([key(1), key(3), key(5)]);
                    assert!(grid.set_selection_expr(&selection));
                    assert_eq!(selection.selected_count(matches.len()), matches.len() - 3);
                    assert!(!grid.selected_view().contains(&key(3)));
                } else {
                    assert!(grid.select_item(&key(0), Modifiers::default()));
                    assert!(grid.select_item(
                        &key(7),
                        Modifiers {
                            shift: true,
                            ..Default::default()
                        }
                    ));
                    assert_eq!(grid.selected_view().len(), 8);
                }

                let tick = UiValue::U64(frame as u64 + 1);
                assert!(shared.set("viewport.frame", tick.clone()));
                {
                    let active = host.surface_mut(SurfaceId::ROOT).unwrap();
                    if let Some(query) = filter_query {
                        active
                            .controls
                            .set_tree_view_filter(
                                &mut active.tree,
                                &mut active.store,
                                tree_control,
                                query,
                            )
                            .unwrap();
                    }
                    let visible_rows = active
                        .controls
                        .tree_view(tree_control)
                        .unwrap()
                        .visible_typed_keys()
                        .len();
                    assert!(visible_rows > 0);
                    let tree_limit = ((visible_rows as f64) * ROW - GRID_VIEWPORT[1]).max(ROW);
                    let tree_y = scroll_offset(frame, 57., tree_limit);
                    let _ = active
                        .tree
                        .set_scroll_offset(tree_viewport, [0., tree_y as f32]);
                    active
                        .controls
                        .refresh_tree_view(&mut active.tree, &mut active.store, tree_control)
                        .unwrap();

                    let row_entity = matches[start];
                    let suffix = if frame % 2 == 0 { 'a' } else { 'b' };
                    let label = format_smolstr!("Entity {row_entity:04} {suffix}");
                    let delta = active
                        .controls
                        .update_row_label(
                            &mut active.tree,
                            &mut active.store,
                            tree_control,
                            TreeRowKey::Uint(row_entity as u64),
                            label,
                        )
                        .unwrap();
                    assert_eq!(delta.touched(), 1);
                    tree_updates += 1;

                    assert!(active.store.update_in_place(
                        rows,
                        &[ValueStep::Index(row_entity)],
                        tick.clone()
                    ));
                    assert!(grid.update_item(&key(0), tick));
                    let plan = grid
                        .sync_nodes_borrowed(&mut active.tree, grid_host, &[], |_, _| {})
                        .unwrap();
                    assert!(plan.tiles.len() <= 35);
                }

                // Drive all 8 visible dock panes through fret-host's production OnDirty
                // compositor scheduling and PaneWakeStats instrumentation.
                host.step_dock_frame(&mut app, coordinates).unwrap();

                let active_stats = host.pane_wake_stats(panes[0]).unwrap();
                assert_eq!(active_stats.wake_count(), frame as u64 + 1);
                assert_eq!(wakes[0].load(Ordering::Relaxed), frame + 1);
                for index in 1..PANES {
                    let idle_stats = host.pane_wake_stats(panes[index]).unwrap();
                    assert_eq!(idle_stats.wake_count(), 0);
                    assert_eq!(idle_stats.skipped_frames(), frame as u64 + 1);
                    assert_eq!(idle_stats.rebuilt_slots(), 0);
                    assert_eq!(wakes[index].load(Ordering::Relaxed), 0);
                }
                None
            })
        },
    );
    let wake_counts = panes.map(|surface| host.pane_wake_stats(surface).unwrap().wake_count());
    let skipped_frames =
        panes.map(|surface| host.pane_wake_stats(surface).unwrap().skipped_frames());
    let rebuilt_slots = panes.map(|surface| host.pane_wake_stats(surface).unwrap().rebuilt_slots());
    let tree_view = host
        .surface(SurfaceId::ROOT)
        .unwrap()
        .controls
        .tree_view(tree_control)
        .unwrap();
    report.with_details(json!({
        "entities": ENTITIES,
        "queries_including_warmup": queries,
        "tree_view_updates_including_warmup": tree_updates,
        "tree_view_visible_rows": tree_view.visible_typed_keys().len(),
        "tree_view_resident_slots": tree_view.resident_slots(),
        "pane_wake_counts_including_warmup": wake_counts,
        "pane_skipped_frames_including_warmup": skipped_frames,
        "pane_rebuilt_slots_including_warmup": rebuilt_slots,
        "publication_wakes_including_warmup": wakes.map(|count| count.load(Ordering::Relaxed)),
    }))
}
