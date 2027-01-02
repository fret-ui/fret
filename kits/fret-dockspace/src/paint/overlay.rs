//! `PaintOverlay` integration allowing any `.fret` surface to host a live `dockspace_viewport`.

use std::fmt;

use fret_core::paint::{PaintOverlay, PaintOverlayContext};
use fret_core::semantics::SemanticsRole;
use fret_core::text::TextLayoutCache;
use fret_core::{NodeId, PseudoState, UiTree};
use fret_data::patch::CustomTagSpec;
use fret_data::schema::ProjectionSpec;
use fret_render::{ClipShape, DrawCmd, DrawList, Rect};

use crate::chrome::DockTitles;
use crate::paint::draw_list::{DragPillOverlay, DrawListDockPainter};
use crate::pane::PanePlacement;
use crate::surface::SolvedSurface;
use crate::theme::DockChromeTheme;

/// Declarative custom tag specification for mounting an embedded dockspace viewport in `.fret`.
pub const DOCKSPACE_TAG: CustomTagSpec = CustomTagSpec::new("dockspace_viewport", &[])
    .with_parts(&[])
    .with_control_metadata(
        &[],
        &[ProjectionSpec::new(
            None,
            SemanticsRole::Group,
            PseudoState::empty(),
            &[
                "data-dockspace-dragging",
                "data-dockspace-popup",
                "data-dockspace-zoomed",
            ],
        )],
    )
    .with_projected_contract("fret-dockspace", 1);

/// All custom tag specifications exported by `fret-dockspace`.
pub const DOCKSPACE_TAGS: &[CustomTagSpec] = &[DOCKSPACE_TAG];

/// `PaintOverlay` mounting a [`SolvedSurface`] inside one retained `NodeId` of a `.fret` tree.
///
/// Works on both native hosts and `wasm32-unknown-unknown` via [`PaintOverlay::paint_with_text`].
pub struct DockspaceOverlay<'a, F> {
    node: NodeId,
    surface: &'a SolvedSurface,
    titles: &'a mut DockTitles,
    palette: DockChromeTheme,
    drag_pill: Option<&'a DragPillOverlay>,
    pane: F,
}

impl<F> fmt::Debug for DockspaceOverlay<'_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DockspaceOverlay")
            .field("node", &self.node)
            .field("palette", &self.palette)
            .field("has_drag_pill", &self.drag_pill.is_some())
            .finish()
    }
}

impl<'a, F> DockspaceOverlay<'a, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache),
{
    /// Binds a solved dock surface to `node` using `titles`, `palette`, and a per-pane painter.
    pub fn new(
        node: NodeId,
        surface: &'a SolvedSurface,
        titles: &'a mut DockTitles,
        palette: DockChromeTheme,
        pane: F,
    ) -> Self {
        Self {
            node,
            surface,
            titles,
            palette,
            drag_pill: None,
            pane,
        }
    }

    /// Attaches an optional floating drag pill drawn above drop overlays.
    #[must_use]
    pub fn with_drag_pill(mut self, pill: Option<&'a DragPillOverlay>) -> Self {
        self.drag_pill = pill;
        self
    }
}

impl<F> PaintOverlay for DockspaceOverlay<'_, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache),
{
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.node).then_some(bounds)
    }

    fn paint(&mut self, _tree: &UiTree, _context: PaintOverlayContext, _out: &mut DrawList) {
        // Requires a TextLayoutCache; use `extract_with_overlay` / `paint_with_text`.
    }

    fn paint_with_text(
        &mut self,
        _tree: &UiTree,
        context: PaintOverlayContext,
        text_cache: &mut TextLayoutCache,
        out: &mut DrawList,
    ) {
        if context.node != self.node || context.bounds.width <= 0.0 || context.bounds.height <= 0.0
        {
            return;
        }
        let scale = if context.scale_factor.is_finite() && context.scale_factor > 0.0 {
            context.scale_factor
        } else {
            1.0
        };
        let origin = [context.bounds.x, context.bounds.y];
        let needs_translate = origin[0] != 0.0 || origin[1] != 0.0;
        out.push(DrawCmd::PushClip(ClipShape::rect(context.bounds)));
        if needs_translate {
            out.push_transform([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [origin[0], origin[1], 0.0, 1.0],
            ]);
        }
        let mut painter = DrawListDockPainter::new(
            out,
            text_cache,
            self.titles,
            self.surface.strips(),
            Some(self.surface.layout()),
            scale,
            self.palette,
            |placement: PanePlacement,
             list: &mut DrawList,
             text: &mut TextLayoutCache|
             -> Result<(), std::convert::Infallible> {
                (self.pane)(placement, list, text);
                Ok(())
            },
        )
        .with_drag_pill(self.drag_pill);
        let _ = painter.paint_dock_surface(self.surface);
        if needs_translate {
            out.push(DrawCmd::PopTransform);
        }
        out.push(DrawCmd::PopClip);
    }
}
