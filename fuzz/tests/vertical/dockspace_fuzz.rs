use std::time::Duration;

use fret_core::{
    PointerButton,
    layout::Direction,
    text::{TextLayoutCache, TextStyle},
};
use fret_data::DataStore;
use fret_dockspace::{
    DefaultMenuHostPolicy, DockA11yProjection, DockChromeState, DockChromeTheme,
    DockInputController, DockPainter, DockTabBarMount, DockTabBarSchema, DockTabBarTab, DockTitles,
    DrawListDockPainter, MenuOptions, MenuSection, MenuTarget, PanePlacement, PanelArchive,
    PanelArchiveLimits, PointerClearance, RowKey, SolvedSurface, TabLabelMeasurer, TabSpringLoad,
    TabTextNodes, WorkspaceManager, activate_tab, build_context_menu,
    dockspace::{
        Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
        DragModifiers, DragSource, ItemId, LayoutDirection, LogicalPoint, LogicalRect, RootId,
        SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay, SolvedSplitter, SolvedTabs,
        SurfaceId, TabKey,
    },
    execute_dock_action, paint_surface,
};
use fret_render::{DrawCmd, DrawList};

const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const INSPECTOR: ItemId = ItemId::const_new::<1>();
const OUTLINER: ItemId = ItemId::const_new::<2>();
const VIEWPORT: ItemId = ItemId::const_new::<3>();
const TIMELINE: ItemId = ItemId::const_new::<4>();
const CONSOLE: ItemId = ItemId::const_new::<5>();
const ASSETS: ItemId = ItemId::const_new::<6>();

#[derive(Default)]
struct InvariantPainter {
    panes: usize,
    splitters: usize,
    junctions: usize,
    tabs: usize,
    popups: usize,
}

fn assert_finite_rect(rect: LogicalRect) {
    assert!(
        rect.x().is_finite()
            && rect.y().is_finite()
            && rect.width().is_finite()
            && rect.height().is_finite()
            && rect.width() >= 0.0
            && rect.height() >= 0.0,
        "dockspace emitted invalid rect: {rect:?}"
    );
}

impl DockPainter for InvariantPainter {
    type Error = ();

    fn paint_edge_dock(&mut self, _: SurfaceId, dock: &SolvedEdgeDock) -> Result<(), Self::Error> {
        assert_finite_rect(dock.bounds);
        Ok(())
    }

    fn paint_floating_frame(
        &mut self,
        _: SurfaceId,
        floating: &SolvedFloating,
    ) -> Result<(), Self::Error> {
        if let Some(bounds) = floating.tree.bounds {
            assert_finite_rect(bounds);
        }
        Ok(())
    }

    fn paint_tabs_chrome(
        &mut self,
        _: SurfaceId,
        tabs: &SolvedTabs,
        _: Option<&fret_dockspace::dockspace_chrome::SolvedTabStrip>,
    ) -> Result<(), Self::Error> {
        assert_finite_rect(tabs.bounds);
        self.tabs += 1;
        Ok(())
    }

    fn paint_splitter(
        &mut self,
        _: SurfaceId,
        splitter: &SolvedSplitter,
    ) -> Result<(), Self::Error> {
        assert_finite_rect(splitter.draw_bounds);
        self.splitters += 1;
        Ok(())
    }

    fn paint_junction(
        &mut self,
        _: SurfaceId,
        junction: &SolvedJunction,
    ) -> Result<(), Self::Error> {
        assert_finite_rect(junction.hit_bounds);
        self.junctions += 1;
        Ok(())
    }

    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), Self::Error> {
        let bounds = placement.layout_bounds();
        assert!(
            bounds.x.is_finite()
                && bounds.y.is_finite()
                && bounds.width.is_finite()
                && bounds.height.is_finite()
                && bounds.width >= 0.0
                && bounds.height >= 0.0
        );
        self.panes += 1;
        Ok(())
    }

    fn paint_overlay(&mut self, _: SurfaceId, _: &SolvedOverlay) -> Result<(), Self::Error> {
        Ok(())
    }

    fn paint_popup(
        &mut self,
        _: SurfaceId,
        popup: &fret_dockspace::SolvedOpenPopup,
    ) -> Result<(), Self::Error> {
        assert_finite_rect(popup.menu().bounds);
        self.popups += 1;
        Ok(())
    }
}

fn make_dock() -> Dockspace {
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::tabs([INSPECTOR, OUTLINER, ASSETS]), 0.30),
                    (
                        DockNode::split(
                            Axis::Vertical,
                            [
                                (DockNode::pane(VIEWPORT), 0.68),
                                (DockNode::tabs([TIMELINE, CONSOLE]), 0.32),
                            ],
                        )
                        .unwrap(),
                        0.70,
                    ),
                ],
            )
            .unwrap(),
        ),
    )])
    .unwrap();
    let policy = DockPolicy {
        allow_contained_floating: true,
        ..DockPolicy::default()
    };
    Dockspace::from_layout(layout, policy).unwrap()
}

fn solve(
    dock: &Dockspace,
    chrome: &mut DockChromeState,
    size: (f64, f64),
    dir: LayoutDirection,
) -> SolvedSurface {
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let authored = TextStyle::default();
    let text_dir = match dir {
        LayoutDirection::Ltr => Direction::Ltr,
        LayoutDirection::Rtl => Direction::Rtl,
    };
    let style = authored.resolve(text_dir, None, 13.0);
    let mut measurer = TabLabelMeasurer::new(&mut text, &mut titles, style, 1.0);
    chrome
        .solve(
            dock,
            SURFACE,
            LogicalRect::new(0.0, 0.0, size.0, size.1).unwrap(),
            dir,
            &DefaultMetrics,
            &mut measurer,
        )
        .unwrap()
}

fn assert_draw_list_balanced(list: &DrawList) {
    let mut clip_depth = 0usize;
    let mut transform_depth = 0usize;
    for cmd in list.commands() {
        match cmd {
            DrawCmd::PushClip(_) => clip_depth += 1,
            DrawCmd::PopClip => {
                assert!(clip_depth > 0, "unbalanced PopClip in DrawListDockPainter");
                clip_depth -= 1;
            }
            DrawCmd::PushTransform(_) => transform_depth += 1,
            DrawCmd::PopTransform => {
                assert!(
                    transform_depth > 0,
                    "unbalanced PopTransform in DrawListDockPainter"
                );
                transform_depth -= 1;
            }
            _ => {}
        }
    }
    assert_eq!(clip_depth, 0, "unclosed PushClip in DrawListDockPainter");
    assert_eq!(
        transform_depth, 0,
        "unclosed PushTransform in DrawListDockPainter"
    );
}

/// Fuzzes `fret-dockspace` across multi-pane split resizes, tab drags, pinned tabs, floating frames,
/// overflow popups, context menus, `LayoutHistory` undo/redo, `DockTabBarMount` (Studio & App),
/// `DockA11yProjection`, `DrawListDockPainter` stack balance, and untrusted `PanelArchive` decode.
pub(super) fn fuzz_dockspace(stream: &[u8]) {
    // Untrusted archive decode must never panic.
    let mut de = serde_json::Deserializer::from_slice(stream);
    let _ = PanelArchive::decode(&mut de, PanelArchiveLimits::default());

    let mut dock = make_dock();
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut workspace = WorkspaceManager::with_history_capacity(16);
    let mut spring = TabSpringLoad::new(Duration::from_millis(300));
    let mut a11y = DockA11yProjection::new();
    let mut store = DataStore::new();
    let mut titles = DockTitles::default();
    let mut text = TextLayoutCache::new();
    let mut draw_list = DrawList::new();

    workspace.save_preset("default", &dock);
    workspace.record_history(&dock);
    let mut size = (900.0, 600.0);
    let mut dir = LayoutDirection::Ltr;
    let mut now = Duration::ZERO;
    let all_items = [INSPECTOR, OUTLINER, VIEWPORT, TIMELINE, CONSOLE, ASSETS];

    for chunk in stream.chunks(4).take(28) {
        let op = chunk[0] % 13;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        let c = chunk.get(3).copied().unwrap_or(0);
        now += Duration::from_millis(u64::from(c) + 16);

        let surface = solve(&dock, &mut chrome, size, dir);
        match op {
            0 => {
                size = match a % 5 {
                    0 => (40.0, 40.0),
                    1 => (180.0, 120.0),
                    2 => (640.0, 480.0),
                    3 => (1280.0, 720.0),
                    _ => (320.0 + f64::from(b) * 4.0, 200.0 + f64::from(c) * 2.0),
                };
            }
            1 => {
                dir = if a & 1 == 0 {
                    LayoutDirection::Ltr
                } else {
                    LayoutDirection::Rtl
                };
            }
            2 => {
                let item = all_items[usize::from(a) % all_items.len()];
                let _ = activate_tab(&mut dock, item);
            }
            3 => {
                let item = all_items[usize::from(a) % all_items.len()];
                let _ = workspace.toggle_maximize(&mut dock, SURFACE, item);
                if b & 1 == 1 {
                    let _ = workspace.restore_maximized(&mut dock, SURFACE);
                    assert!(!WorkspaceManager::is_maximized(&dock, SURFACE, item));
                }
            }
            4 => {
                if let Some(splitter) = surface.layout().all_splitters().next() {
                    let start_x = splitter.hit_bounds.x() + splitter.hit_bounds.width() * 0.5;
                    let start_y = splitter.hit_bounds.y() + splitter.hit_bounds.height() * 0.5;
                    if let (Ok(start), Ok(mid), Ok(end)) = (
                        LogicalPoint::new(start_x, start_y),
                        LogicalPoint::new(
                            (start_x + f64::from(a as i8)).clamp(0.0, size.0),
                            (start_y + f64::from(b as i8)).clamp(0.0, size.1),
                        ),
                        LogicalPoint::new(
                            (start_x + f64::from(c as i8)).clamp(0.0, size.0),
                            (start_y - f64::from(a as i8)).clamp(0.0, size.1),
                        ),
                    ) {
                        let _ = input.pointer_down(
                            &mut dock,
                            &mut chrome,
                            &surface,
                            start,
                            PointerButton::Primary,
                            PointerClearance::Unobstructed,
                            &DefaultMetrics,
                        );
                        let _ = input.pointer_move(
                            &mut dock,
                            &mut chrome,
                            &surface,
                            mid,
                            DragModifiers::default(),
                            now,
                            &DefaultMetrics,
                        );
                        if c & 1 == 0 {
                            let _ = input.pointer_up(
                                &mut dock,
                                &mut chrome,
                                &surface,
                                end,
                                PointerButton::Primary,
                                &DefaultMetrics,
                            );
                        } else {
                            let _ = input.cancel(&mut dock, &mut chrome);
                        }
                        assert!(
                            !input.has_active_gesture(&dock),
                            "dock splitter gesture must release after pointer_up/cancel"
                        );
                    }
                }
            }
            5 => {
                if let Some(tab) = surface
                    .tabs()
                    .get(usize::from(a) % surface.tabs().len().max(1))
                {
                    let bounds = tab.bounds();
                    let start_x = f64::from(bounds.x + bounds.width * 0.5);
                    let start_y = f64::from(bounds.y + bounds.height * 0.5);
                    let dest_x = (f64::from(b) / 255.0) * size.0;
                    let dest_y = (f64::from(c) / 255.0) * size.1;
                    if let (Ok(start), Ok(dest)) = (
                        LogicalPoint::new(start_x, start_y),
                        LogicalPoint::new(dest_x, dest_y),
                    ) {
                        let _ = input.pointer_down(
                            &mut dock,
                            &mut chrome,
                            &surface,
                            start,
                            PointerButton::Primary,
                            PointerClearance::Unobstructed,
                            &DefaultMetrics,
                        );
                        let _ = input.pointer_move(
                            &mut dock,
                            &mut chrome,
                            &surface,
                            dest,
                            DragModifiers::default(),
                            now,
                            &DefaultMetrics,
                        );
                        if a & 1 == 0 {
                            let _ = input.pointer_up(
                                &mut dock,
                                &mut chrome,
                                &surface,
                                dest,
                                PointerButton::Primary,
                                &DefaultMetrics,
                            );
                        } else {
                            let _ = input.cancel(&mut dock, &mut chrome);
                        }
                        assert!(
                            !input.has_active_gesture(&dock),
                            "dock tab drag must release after pointer_up/cancel"
                        );
                    }
                }
            }
            6 => {
                if let Some(tab) = surface.tabs().iter().find(|t| !t.selected()) {
                    let bounds = tab.bounds();
                    let pt = [
                        bounds.x + bounds.width * 0.5,
                        bounds.y + bounds.height * 0.5,
                    ];
                    let dwell = Duration::from_millis(u64::from(b) * 2);
                    if let Some(item) = spring.update(&surface, true, Some(pt), dwell) {
                        let _ = activate_tab(&mut dock, item);
                    }
                } else {
                    let _ = spring.update(&surface, false, None, Duration::from_millis(50));
                }
            }
            7 => {
                let _ = input.cancel(&mut dock, &mut chrome);
                if a & 1 == 0 {
                    workspace.save_preset("alt", &dock);
                } else {
                    let target = if b & 1 == 0 { "default" } else { "alt" };
                    let _ = workspace.apply_preset(target, &mut dock);
                }
            }
            8 => {
                // Toggle pin / float / context-menu action + record LayoutHistory.
                let item = all_items[usize::from(a) % all_items.len()];
                if let Some(loc) = dock.item_location(item) {
                    if b & 1 == 0 {
                        let pinned = dock.is_tab_pinned(loc.node, TabKey::Item(item));
                        let _ = dock.set_tab_pinned(loc.node, TabKey::Item(item), !pinned);
                    } else if let Ok(float_rect) = LogicalRect::new(24.0, 24.0, 240.0, 180.0) {
                        let _ = dock.float_source(
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(item),
                            },
                            SURFACE,
                            float_rect,
                            Some("Float".into()),
                        );
                    }
                    workspace.record_history(&dock);
                }
            }
            9 => {
                // Exercise build_context_menu & execute_dock_action + LayoutHistory undo/redo.
                if let Some(tabs) = surface.layout().all_tabs().next()
                    && let Some(member) = tabs.members.first()
                {
                    let sections = build_context_menu(
                        &dock,
                        &surface,
                        MenuTarget::TabContext {
                            tabs: tabs.node,
                            key: member.key,
                        },
                        MenuOptions::default(),
                        &DefaultMenuHostPolicy,
                    );
                    if let Some(action) = sections.iter().find_map(|s| match s {
                        MenuSection::Layout(items) | MenuSection::Window(items) => items
                            .iter()
                            .find(|item| item.enabled)
                            .map(|item| item.action),
                        _ => None,
                    }) {
                        let _ = execute_dock_action(&mut dock, &mut chrome, &surface, action);
                        workspace.record_history(&dock);
                    }
                }
                if c & 1 == 0 {
                    let _ = workspace.undo(&mut dock);
                } else {
                    let _ = workspace.redo(&mut dock);
                }
            }
            10 => {
                // Exercise overflow popup open + key navigation + dismiss.
                if let Some((&tabs_node, strip)) = surface.strips().iter().next() {
                    chrome.open_popup(tabs_node, strip.header_bounds);
                    let pop_surface = solve(&dock, &mut chrome, size, dir);
                    let _ = input.handle_key(
                        &mut dock,
                        &mut chrome,
                        &pop_surface,
                        fret_core::SeatId::PRIMARY,
                        &fret_core::KeyCode::Arrow(fret_core::NavDirection::Down),
                    );
                    let _ = input.handle_key(
                        &mut dock,
                        &mut chrome,
                        &pop_surface,
                        fret_core::SeatId::PRIMARY,
                        &fret_core::KeyCode::Escape,
                    );
                    assert!(!chrome.has_open_popup());
                }
            }
            11 => {
                // Exercise DockTabBarMount (Studio & App) + DockA11yProjection + DrawListDockPainter balance.
                if let Some(tabs) = surface.layout().all_tabs().next() {
                    let schema = if a & 1 == 0 {
                        DockTabBarSchema::StudioDockTabBar
                    } else {
                        DockTabBarSchema::AppWorkspaceTabBar
                    };
                    let mut mount = DockTabBarMount::new(&mut store, "fuzz", tabs.node, schema);
                    let _ = mount.sync(&dock, &mut store, true, |m| {
                        let key = match m.key {
                            TabKey::Item(id) => RowKey::from(id.get()),
                            TabKey::Layout(id) => RowKey::from(format!("layout-{}", id.get())),
                        };
                        DockTabBarTab::new(key, "Tab").with_badge("1")
                    });
                }
                a11y.update(&dock, &surface, None);
                assert!(a11y.root().is_some());
                draw_list.clear();
                titles.metrics.direction = dir;
                let mut painter = DrawListDockPainter::new(
                    &mut draw_list,
                    &mut text,
                    &mut titles,
                    surface.strips(),
                    Some(surface.layout()),
                    1.0,
                    DockChromeTheme::studio_dark(),
                    |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| {
                        Ok::<(), std::convert::Infallible>(())
                    },
                );
                painter.paint_dock_surface(&surface).unwrap();
                assert_draw_list_balanced(&draw_list);
            }
            _ => {
                if let Ok(pt) = LogicalPoint::new(size.0 * 0.5, size.1 * 0.5) {
                    let (route, _) = input
                        .pointer_down(
                            &mut dock,
                            &mut chrome,
                            &surface,
                            pt,
                            PointerButton::Primary,
                            PointerClearance::Blocked,
                            &DefaultMetrics,
                        )
                        .unwrap();
                    assert_eq!(route, fret_dockspace::PointerRoute::Blocked);
                }
                let mut painter = InvariantPainter::default();
                paint_surface(&surface, &mut painter).unwrap();
                let layout = surface.layout();
                assert_eq!(painter.panes, surface.panes().len());
                assert_eq!(painter.tabs, layout.all_tabs().count());
                assert_eq!(painter.splitters, layout.all_splitters().count());
                assert_eq!(painter.junctions, layout.all_junctions().count());
            }
        }
    }

    let _ = input.cancel(&mut dock, &mut chrome);
    assert!(workspace.apply_preset("default", &mut dock).unwrap());
    let final_surface = solve(&dock, &mut chrome, (900.0, 600.0), LayoutDirection::Ltr);
    let mut painter = InvariantPainter::default();
    paint_surface(&final_surface, &mut painter).unwrap();
    assert!(painter.panes >= 1);
}
