use fret_core::{
    NodeId, UiTree,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_render::{DrawList, Rect};

/// Node-local overlay dispatch during a single surface extraction. Eight slots fit inline.
#[derive(Default)]
pub struct PaintOverlayMux<'a> {
    slots: [Option<(NodeId, &'a mut dyn PaintOverlay)>; PaintOverlayMux::INLINE_CAPACITY],
    fallback: Option<&'a mut dyn PaintOverlay>,
}
impl std::fmt::Debug for PaintOverlayMux<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.entries().map(|e| e.0)).finish()
    }
}
impl<'a> PaintOverlayMux<'a> {
    /// Maximum number of individually registered nodes per extraction.
    pub const INLINE_CAPACITY: usize = 8;

    /// Empty surface dispatch table.
    pub fn new() -> Self {
        Self::default()
    }
    /// True when no application node requested an overlay.
    pub fn is_empty(&self) -> bool {
        self.slots[0].is_none() && self.fallback.is_none()
    }
    fn entries(&self) -> impl Iterator<Item = &(NodeId, &'a mut dyn PaintOverlay)> {
        self.slots.iter().flatten()
    }
    /// Route unmatched nodes to an application-owned dispatcher. Only one can be registered.
    pub fn set_fallback(&mut self, overlay: &'a mut dyn PaintOverlay) -> bool {
        if self.fallback.is_some() {
            return false;
        }
        self.fallback = Some(overlay);
        true
    }
    /// Register a single owner. Returns false for duplicate nodes or a full table.
    pub fn push(&mut self, node: NodeId, overlay: &'a mut dyn PaintOverlay) -> bool {
        if self.entries().any(|e| e.0 == node) {
            return false;
        }
        if let Some(slot) = self.slots.iter_mut().find(|s| s.is_none()) {
            *slot = Some((node, overlay));
        } else {
            return false;
        }
        true
    }
}
impl PaintOverlay for PaintOverlayMux<'_> {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        if let Some((_, overlay)) = self.entries().find(|e| e.0 == node) {
            overlay.bounds(node, bounds)
        } else {
            self.fallback.as_ref()?.bounds(node, bounds)
        }
    }
    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if let Some((_, overlay)) = self
            .slots
            .iter_mut()
            .flatten()
            .find(|e| e.0 == context.node)
        {
            overlay.paint(tree, context, out);
        } else if let Some(fallback) = &mut self.fallback {
            fallback.paint(tree, context, out);
        }
    }
    fn paint_with_text(
        &mut self,
        tree: &UiTree,
        context: PaintOverlayContext,
        text_cache: &mut fret_core::text::TextLayoutCache,
        out: &mut DrawList,
    ) {
        if let Some((_, overlay)) = self
            .slots
            .iter_mut()
            .flatten()
            .find(|e| e.0 == context.node)
        {
            overlay.paint_with_text(tree, context, text_cache, out);
        } else if let Some(fallback) = &mut self.fallback {
            fallback.paint_with_text(tree, context, text_cache, out);
        }
    }
}
