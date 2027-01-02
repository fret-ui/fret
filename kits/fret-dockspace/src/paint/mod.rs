//! Ordered back-to-front composition of application panes, hostless `DrawList` chrome painting,
//! incremental chrome damage tracking, and `PaintOverlay` integration.

use dockspace::{
    SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay, SolvedSplitter, SolvedTabs,
    SolvedTree, SurfaceHitOwner, SurfaceId,
};
use dockspace_chrome::SolvedTabStrip;

use crate::{PanePlacement, SolvedOpenPopup, SolvedSurface};

pub mod damage;
pub mod draw_list;
pub mod overlay;

pub use damage::{ChromeFrame, ChromePaint};
pub use draw_list::{
    DragPillOverlay, DrawListComposeError, DrawListDockPainter, compose_pane, compose_surface,
    default_action_icon,
};
pub use overlay::{DOCKSPACE_TAG, DOCKSPACE_TAGS, DockspaceOverlay};

/// Composes a [`SolvedSurface`] in canonical back-to-front Z-order.
/// The caller supplies pane rendering, chrome styling, and destination draw list.
pub trait DockPainter {
    /// Failure reported by the destination painter.
    type Error;

    /// Paints a collapsible edge dock frame or collapsed strip before its inner tree.
    fn paint_edge_dock(
        &mut self,
        _surface: SurfaceId,
        _dock: &SolvedEdgeDock,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints collapsed drawer controls over the edge background.
    fn paint_edge_strip(
        &mut self,
        _dock: &SolvedEdgeDock,
        _strip: &crate::SolvedEdgeStrip,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints title content before composing the inner tree.
    fn paint_floating_header(
        &mut self,
        _frame: &SolvedFloating,
        _title: &crate::surface::FloatingHeader,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints a contained floating frame's background, border, and title bar before its inner tree.
    fn paint_floating_frame(
        &mut self,
        _surface: SurfaceId,
        _floating: &SolvedFloating,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints a `Tabs` container's background and horizontal tab strip header.
    fn paint_tabs_chrome(
        &mut self,
        _surface: SurfaceId,
        _tabs: &SolvedTabs,
        _strip: Option<&SolvedTabStrip>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints a resizable split or grid divider line.
    fn paint_splitter(
        &mut self,
        _surface: SurfaceId,
        _splitter: &SolvedSplitter,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints a multi-arm splitter junction intersection.
    fn paint_junction(
        &mut self,
        _surface: SurfaceId,
        _junction: &SolvedJunction,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints pane-local content at `placement.layout_bounds` with `placement.clip`
    /// in surface coordinates. Preserve each pane's draw resources when composing.
    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), Self::Error>;

    /// Paints drag guides and previews immediately above the target layer.
    /// Feedback with no target owner appears above all dock layers.
    fn paint_overlay(
        &mut self,
        _surface: SurfaceId,
        _overlay: &SolvedOverlay,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Paints an open overflow tab-list popup menu and its backdrop above all panes and overlays.
    fn paint_popup(
        &mut self,
        _surface: SurfaceId,
        _popup: &SolvedOpenPopup,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Paints a [`SolvedSurface`] from back to front, stopping on the first painter error.
pub fn paint_surface<P: DockPainter>(
    surface: &SolvedSurface,
    painter: &mut P,
) -> Result<(), P::Error> {
    let sid = surface.surface();
    let layout = surface.layout();

    let paint_feedback = |painter: &mut P, owner| -> Result<(), P::Error> {
        if let Some(overlay) = &layout.overlay
            && overlay.target_owner == owner
        {
            painter.paint_overlay(sid, overlay)?;
        }
        Ok(())
    };
    let paint_drawers = |painter: &mut P, island: bool| -> Result<(), P::Error> {
        for edge in layout
            .edge_docks
            .iter()
            .filter(|edge| edge.is_island() == island)
        {
            painter.paint_edge_dock(sid, edge)?;
            if let Some(strip) = surface.edge_strip(edge.side) {
                painter.paint_edge_strip(edge, &strip)?;
            }
            if let Some(tree) = &edge.tree {
                paint_tree(surface, tree, painter)?;
            }
            paint_feedback(painter, Some(edge.owner()))?;
        }
        Ok(())
    };
    paint_drawers(painter, false)?;
    if let Some(main) = &layout.main {
        paint_tree(surface, main, painter)?;
    }
    paint_feedback(painter, Some(SurfaceHitOwner::Main))?;
    paint_drawers(painter, true)?;
    for fl in &layout.contained {
        painter.paint_floating_frame(sid, fl)?;
        if let Some(title) = surface.floating_header(fl.id) {
            painter.paint_floating_header(fl, title)?;
        }
        paint_tree(surface, &fl.tree, painter)?;
        paint_feedback(painter, Some(SurfaceHitOwner::Floating(fl.id)))?;
    }
    paint_feedback(painter, None)?;

    if let Some(popup) = surface.popup() {
        painter.paint_popup(sid, popup)?;
    }

    Ok(())
}

fn paint_tree<P: DockPainter>(
    surface: &SolvedSurface,
    tree: &SolvedTree,
    painter: &mut P,
) -> Result<(), P::Error> {
    let sid = surface.surface();
    for tabs in &tree.tabs {
        painter.paint_tabs_chrome(sid, tabs, surface.strip(tabs.node))?;
    }
    for pane in &tree.panes {
        let placement = PanePlacement::from_solved(sid, pane);
        if placement.visible_bounds().is_some() {
            painter.paint_pane(placement)?;
        }
    }
    for splitter in &tree.splitters {
        painter.paint_splitter(sid, splitter)?;
    }
    for junction in &tree.junctions {
        painter.paint_junction(sid, junction)?;
    }
    Ok(())
}
