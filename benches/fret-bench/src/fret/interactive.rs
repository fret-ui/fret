//! Deterministic editor trace using public headless surface and store APIs.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use fret_bench::{Report, measure, sample, scroll_offset};
use fret_core::{
    Modifiers, NodeKind, UiTree, behaviors::KeepLifecycle, layout::ViewportMetrics,
    text::TextLayoutCache,
};
use fret_data::{SharedReadStore, UiValue, ValueStep, frame::SurfaceFrameInput};
use fret_grid::{Grid, GridItem, GridLayout, GridSection, RowKey};
use fret_host::{HostApp, HostSession, PaneScheduling, SurfaceId, session::HostedSurface};
use serde_json::json;

const ENTITIES: usize = 10_000;
const PANES: usize = 8;
const SIZE: [f64; 2] = [480., 640.];
const ROW: f64 = 20.;

struct Editor;

impl HostApp for Editor {
    fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
        PaneScheduling::OnDirty
    }
}

fn pane() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn step(ui: &mut HostedSurface, id: SurfaceId, text: &mut TextLayoutCache, app: &mut Editor) {
    let input = SurfaceFrameInput::new(
        ui.root,
        ViewportMetrics::new(SIZE.map(|value| value as f32)),
        1.,
        1. / 60.,
    );
    ui.step_with_app(id, input, text, app).unwrap();
}

pub(super) fn run(id: &'static str) -> Report {
    let mut app = Editor;
    let mut text = TextLayoutCache::new();
    let shared = SharedReadStore::new();
    let mut host = HostSession::new(Default::default(), pane());
    host.set_shared_store(Some(&shared));
    let panes = std::array::from_fn::<_, PANES, _>(|index| SurfaceId(index as u64 + 1));
    let wakes = panes.map(|surface| {
        if surface != SurfaceId::ROOT {
            assert!(host.add_tab(surface, pane(), KeepLifecycle::Keep));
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
        step(ui, surface, &mut text, &mut app);
        count
    });
    let active = host.surface_mut(SurfaceId::ROOT).unwrap();
    let rows = active.store.path("rows");
    assert!(
        active
            .store
            .set(rows, UiValue::from(vec![UiValue::U64(0); ENTITIES]))
    );
    let mut revisions = panes.map(|surface| host.surface(surface).unwrap().store.value_revision());
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: SIZE[0],
        tile_height: ROW,
        header_height: ROW,
    })
    .unwrap();
    grid.set_viewport(SIZE).unwrap();
    let names: Vec<_> = (0..ENTITIES)
        .map(|index| format!("Entity {index:04}"))
        .collect();
    let mut matches = Vec::with_capacity(ENTITIES);
    let mut selection = fret_grid::GridSelectionExpr::explicit(0, []);
    let mut steps = [0_usize; PANES];
    let mut queries = 0;
    let report = sample(
        id,
        "10,000 entities, virtual grid scrolling, live search, range and all-except selection, targeted store publication and headless surface steps",
        |frame| {
            measure(|| {
                if frame % 8 == 0 {
                    let query = ["", "1", "12", "1"][queries % 4];
                    queries += 1;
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
                let y = scroll_offset(frame, 57., grid.content_size()[1] - SIZE[1]);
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
                let active = host.surface_mut(SurfaceId::ROOT).unwrap();
                assert!(active.store.update_in_place(
                    rows,
                    &[ValueStep::Index(matches[start])],
                    tick.clone()
                ));
                assert!(grid.update_item(&key(0), tick));
                let plan = grid
                    .sync_nodes_borrowed(&mut active.tree, active.root, &[], |_, _| {})
                    .unwrap();
                assert!(plan.tiles.len() <= 35);

                // Drive the public headless step only for dirty stores. The native
                // compositor additionally admits geometry, timers and input.
                for (index, surface) in panes.into_iter().enumerate() {
                    let ui = host.surface_mut(surface).unwrap();
                    if app.pane_scheduling(surface) == PaneScheduling::OnDirty
                        && ui.store.value_revision() == revisions[index]
                        && !ui.store.has_pending_publication(&ui.tree)
                    {
                        continue;
                    }
                    step(ui, surface, &mut text, &mut app);
                    revisions[index] = ui.store.value_revision();
                    steps[index] += 1;
                }
                assert_eq!(steps[0], frame + 1);
                assert_eq!(wakes[0].load(Ordering::Relaxed), frame + 1);
                assert!(steps[1..].iter().all(|&count| count == 0));
                assert!(
                    wakes[1..]
                        .iter()
                        .all(|count| count.load(Ordering::Relaxed) == 0)
                );
                None
            })
        },
    );
    report.with_details(json!({
        "entities": ENTITIES, "queries_including_warmup": queries,
        "pane_steps_including_warmup": steps,
        "publication_wakes_including_warmup": wakes.map(|count| count.load(Ordering::Relaxed)),
    }))
}
