//! Thin native-host adapter over [`fret_dockspace::DrawListDockPainter`].

use fret_core::text::TextLayoutCache;
use fret_dockspace::PanePlacement;
use fret_render::{ClipShape, DrawCmd, DrawList, Rect};

use super::super::HostError;

#[cfg(test)]
pub(super) use super::super::docking::DockChromeTheme as DockPalette;
pub(super) type Painter<'a, F> = fret_dockspace::DrawListDockPainter<'a, HostError, F>;

pub(super) use fret_dockspace::compose_surface;

/// Native CPU, GPU, and offscreen rendering share the same clips and paint order.
pub(super) fn paint_window<F>(
    surface: &super::super::docking::SolvedWindow,
    painter: &mut Painter<'_, F>,
) -> Result<(), HostError>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), HostError>,
{
    if let Some(top) = surface.bars[0] {
        painter.paint_content(top)?;
    }
    let work = Rect::new(
        surface.layout().bounds.x() as f32,
        surface.layout().bounds.y() as f32,
        surface.layout().bounds.width() as f32,
        surface.layout().bounds.height() as f32,
    );
    if surface.has_work_area() {
        let clip = surface.bars.iter().any(Option::is_some);
        if clip {
            painter
                .list
                .push(DrawCmd::PushClip(ClipShape::host_rect(work)));
        }
        let result = painter.paint_dock_surface(surface);
        if clip {
            painter.list.push(DrawCmd::PopClip);
        }
        result?;
    }
    if let Some(bottom) = surface.bars[1] {
        painter.paint_content(bottom)?;
    }
    Ok(())
}

pub(super) fn compose_pane(
    destination: &mut DrawList,
    source: &DrawList,
    pane: PanePlacement,
    place_slot: impl FnMut(u32) -> u32,
) -> Result<(), HostError> {
    fret_dockspace::compose_pane(destination, source, pane, place_slot)
        .map_err(|_| HostError::InvalidDockDrawList)
}

#[cfg(test)]
#[path = "dock_paint_tests.rs"]
mod tests;
