#![forbid(unsafe_code)]

use allocation_counter::measure;
use dockspace::{
    Axis, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace, ItemId,
    LayoutDirection, LogicalRect, RootId, SurfaceId,
};
use fret_core::layout::Direction;
use fret_core::text::{TextLayoutCache, TextStyle};
use fret_dockspace::{
    DockA11yProjection, DockChromeState, DockChromeTheme, DockTitles, DrawListDockPainter,
    PanePlacement, StaticMetrics, TabLabelMeasurer,
};
use fret_render::DrawList;

const SURFACE: SurfaceId = SurfaceId::const_new::<1>();

fn sample_dock() -> Dockspace {
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::split(
                Axis::Horizontal,
                [
                    (
                        DockNode::tabs([ItemId::const_new::<1>(), ItemId::const_new::<2>()]),
                        0.4,
                    ),
                    (
                        DockNode::split(
                            Axis::Vertical,
                            [
                                (DockNode::pane(ItemId::const_new::<3>()), 0.6),
                                (
                                    DockNode::tabs([
                                        ItemId::const_new::<4>(),
                                        ItemId::const_new::<5>(),
                                    ]),
                                    0.4,
                                ),
                            ],
                        )
                        .unwrap(),
                        0.6,
                    ),
                ],
            )
            .unwrap(),
        ),
    )])
    .unwrap();
    Dockspace::from_layout(layout, DockPolicy::default()).unwrap()
}

#[test]
fn steady_state_a11y_projection_allocates_zero_bytes() {
    let mut dock = sample_dock();
    let mut chrome = DockChromeState::new();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    for (idx, name) in ["Scene", "Assets", "Viewport", "Timeline", "Console"]
        .into_iter()
        .enumerate()
    {
        titles
            .nodes
            .set_title(ItemId::try_new(idx as u64 + 1).unwrap(), name);
    }
    let base_style = TextStyle::default();
    let style = base_style.resolve(Direction::Ltr, None, 13.0);
    let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 720.0).unwrap();
    let solved = chrome
        .solve_frame(
            &mut dock,
            SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &StaticMetrics::default(),
            &mut TabLabelMeasurer::new(&mut text, &mut titles.nodes, style, 1.0),
        )
        .unwrap();

    let mut a11y = DockA11yProjection::new();
    // Warm up arena capacity.
    a11y.update(&dock, &solved, None);
    a11y.update(&dock, &solved, None);

    let stats = measure(|| {
        a11y.update(&dock, &solved, None);
    });
    assert_eq!(
        stats.bytes_total, 0,
        "warm DockA11yProjection::update allocated {} bytes ({} allocs)",
        stats.bytes_total, stats.count_total
    );
}

#[test]
fn steady_state_draw_list_dock_painter_allocates_zero_bytes() {
    let mut dock = sample_dock();
    let mut chrome = DockChromeState::new();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    for (idx, name) in ["Scene", "Assets", "Viewport", "Timeline", "Console"]
        .into_iter()
        .enumerate()
    {
        titles
            .nodes
            .set_title(ItemId::try_new(idx as u64 + 1).unwrap(), name);
    }
    let base_style = TextStyle::default();
    let style = base_style.resolve(Direction::Ltr, None, 13.0);
    let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 720.0).unwrap();
    let solved = chrome
        .solve_frame(
            &mut dock,
            SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &StaticMetrics::default(),
            &mut TabLabelMeasurer::new(&mut text, &mut titles.nodes, style, 1.0),
        )
        .unwrap();
    let palette = DockChromeTheme::studio_dark();
    let mut list = DrawList::new();

    let mut paint_once = || {
        list.clear();
        let mut painter = DrawListDockPainter::new(
            &mut list,
            &mut text,
            &mut titles,
            solved.strips(),
            Some(solved.layout()),
            1.0,
            palette,
            |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| {
                Ok::<(), std::convert::Infallible>(())
            },
        );
        painter.paint_dock_surface(&solved).unwrap();
    };

    // Warm up lazy icons, glyph cache, card_bounds map, and DrawList buffers.
    paint_once();
    paint_once();

    let stats = measure(paint_once);
    assert_eq!(
        stats.bytes_total, 0,
        "warm DrawListDockPainter::paint_dock_surface allocated {} bytes ({} allocs)",
        stats.bytes_total, stats.count_total
    );
}

#[test]
fn steady_state_solve_frame_reuses_scratch_with_bounded_allocations() {
    let mut dock = sample_dock();
    let mut chrome = DockChromeState::new();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    for (idx, name) in ["Scene", "Assets", "Viewport", "Timeline", "Console"]
        .into_iter()
        .enumerate()
    {
        titles
            .nodes
            .set_title(ItemId::try_new(idx as u64 + 1).unwrap(), name);
    }
    let base_style = TextStyle::default();
    let style = base_style.resolve(Direction::Ltr, None, 13.0);
    let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 720.0).unwrap();
    let metrics = StaticMetrics::default();

    // Warm up both frame slots and text cache.
    for _ in 0..4 {
        let _ = chrome
            .solve_frame(
                &mut dock,
                SURFACE,
                bounds,
                LayoutDirection::Ltr,
                &metrics,
                &mut TabLabelMeasurer::new(&mut text, &mut titles.nodes, style, 1.0),
            )
            .unwrap();
    }

    let stats = measure(|| {
        let solved = chrome
            .solve_frame(
                &mut dock,
                SURFACE,
                bounds,
                LayoutDirection::Ltr,
                &metrics,
                &mut TabLabelMeasurer::new(&mut text, &mut titles.nodes, style, 1.0),
            )
            .unwrap();
        drop(solved);
    });
    // Only the Arc<SurfaceSnapshot> header itself (plus any tiny fixed BTreeMap/Arc bookkeeping)
    // should allocate once scratch buffers are warm.
    assert!(
        stats.bytes_total <= 2048,
        "warm DockChromeState::solve_frame exceeded steady-state budget: {} bytes ({} allocs)",
        stats.bytes_total,
        stats.count_total
    );
}
