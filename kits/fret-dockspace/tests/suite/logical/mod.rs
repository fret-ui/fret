#![forbid(unsafe_code)]

use std::{convert::Infallible, time::Duration};

use fret_core::{
    Direction, InputDeviceId, KeyCode, NavDirection, PointerButton, PointerId, SeatId,
    text::{TextLayoutCache, TextStyle},
};
use fret_dockspace::{
    DockChromeState, DockInputController, DockPainter, DockPointerButton, DockPress, PanePlacement,
    PointerClearance, PointerRoute, SolvedOpenPopup, SolvedSurface, SurfaceHit, TabLabelMeasurer,
    TabSpringLoad, TabTextNodes,
    dockspace::{
        Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
        DragModifiers, FloatingId, FloatingSpec, ItemId, LayoutDirection, LogicalPoint,
        LogicalRect, RootId, SolvedFloating, SolvedOverlay, SolvedTabs, SurfaceId, TabKey,
    },
    dockspace_chrome::{SolvedTabStrip, TabStripHit},
    paint_surface,
};

const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const MAIN: ItemId = ItemId::const_new::<1>();
const FLOAT: ItemId = ItemId::const_new::<20>();
const FRONT: ItemId = ItemId::const_new::<21>();
const CLEAR: PointerClearance = PointerClearance::Unobstructed;

fn make_dock(contained: impl IntoIterator<Item = FloatingSpec>) -> Dockspace {
    let mut surface = DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs((1..=8).map(|id| ItemId::try_new(id).unwrap())),
        ),
    );
    for frame in contained {
        surface = surface.with_floating(frame);
    }
    Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap()
}

fn solve(
    dock: &Dockspace,
    chrome: &mut DockChromeState,
    titles: &mut TabTextNodes,
    text: &mut TextLayoutCache,
    width: f64,
) -> SolvedSurface {
    let authored = TextStyle::default();
    let style = authored.resolve(Direction::Ltr, None, 13.0);
    let mut measurer = TabLabelMeasurer::new(text, titles, style, 1.0);
    chrome
        .solve(
            dock,
            SURFACE,
            LogicalRect::new(0.0, 0.0, width, 300.0).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut measurer,
        )
        .unwrap()
}

fn center(rect: LogicalRect) -> LogicalPoint {
    LogicalPoint::new(
        rect.x() + rect.width() * 0.5,
        rect.y() + rect.height() * 0.5,
    )
    .unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PaintOp {
    Tabs,
    Pane(ItemId),
    Floating(FloatingId),
    Overlay,
    Popup,
}

#[derive(Debug, Default)]
struct Recorder(Vec<PaintOp>);

impl DockPainter for Recorder {
    type Error = Infallible;

    fn paint_floating_frame(
        &mut self,
        _: SurfaceId,
        floating: &SolvedFloating,
    ) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Floating(floating.id));
        Ok(())
    }

    fn paint_tabs_chrome(
        &mut self,
        _: SurfaceId,
        _: &SolvedTabs,
        _: Option<&SolvedTabStrip>,
    ) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Tabs);
        Ok(())
    }

    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Pane(placement.item()));
        Ok(())
    }

    fn paint_overlay(&mut self, _: SurfaceId, _: &SolvedOverlay) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Overlay);
        Ok(())
    }

    fn paint_popup(&mut self, _: SurfaceId, _: &SolvedOpenPopup) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Popup);
        Ok(())
    }
}

fn tab_center(surface: &SolvedSurface, item: ItemId) -> LogicalPoint {
    let bounds = surface
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(item))
        .unwrap()
        .bounds();
    LogicalPoint::new(
        f64::from(bounds.x + bounds.width * 0.5),
        f64::from(bounds.y + bounds.height * 0.5),
    )
    .unwrap()
}

mod close;
mod floating;
mod splitters;
mod tabs;
mod workspace;
