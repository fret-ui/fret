use super::*;
/// Paint pass relative to the document's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichLayerStage {
    /// Above the surface fill, below block content.
    Underlay,
    /// After selection, text and caret.
    Overlay,
}
/// Host extension with read-only access to the prepared frame.
pub trait RichEditorLayer {
    /// Pass in which this layer participates.
    fn stage(&self) -> RichLayerStage;
    /// Emit clipped draw commands.
    fn paint(&self, query: &RichLayoutQuery<'_>, paint: &mut EditorPaintContext<'_>);
}
/// Viewport-local geometry. No layout or new allocation is initiated by a query.
#[derive(Debug, Clone, Copy)]
pub struct RichLayoutQuery<'a>(pub(super) &'a RichEditorView);
impl RichLayoutQuery<'_> {
    /// Mounted host widgets in the prepared window, including overscan.
    /// Returns each widget's own measured rectangle, excluding adjacent IME gap preedit.
    pub fn host_blocks(&self) -> impl Iterator<Item = (Id, Rect)> + '_ {
        self.0.flow.items.iter().filter_map(|i| {
            let receipt = self.0.flow.hosts.get(&i.id)?;
            let h = receipt.height_px;
            let y = if i.gap == Some(0) {
                i.rect.y + (i.rect.height - h).max(0.)
            } else {
                i.rect.y
            };
            Some((i.id, Rect::new(i.rect.x, y, i.rect.width, h)))
        })
    }
    /// Prepared leaf or shared grid row bounds.
    pub fn block_rect(&self, id: Id) -> Option<Rect> {
        let i = self
            .0
            .flow
            .items
            .iter()
            .find(|i| i.id == id || i.row_id == id)?;
        Some(if i.id == id { i.rect } else { i.row_rect })
    }
    /// Cell bounds including padding.
    pub fn table_cell_rect(&self, id: Id) -> Option<Rect> {
        self.0
            .flow
            .items
            .iter()
            .find(|i| i.id == id && i.row_id != id)
            .map(|i| i.rect)
    }
    /// Borrow prepared glyph and cluster geometry for public content.
    pub fn paragraph(&self, id: Id) -> Option<&fret_core::text::ShapedParagraph> {
        if self.0.protected || self.0.uses_code(id) || !self.0.flow.items.iter().any(|i| i.id == id)
        {
            return None;
        }
        Some(&self.0.shapes.entries.get(&id)?.paragraph)
    }
    /// Active insertion point.
    pub fn caret_rect(&self) -> Option<Rect> {
        self.0.flow.caret
    }
    /// Highlight fragments in reading order.
    pub fn selection_rects(&self) -> &[Rect] {
        &self.0.flow.selection
    }
    /// Visit object offsets and their exact boxes.
    pub fn inline_boxes(&self, id: Id, mut emit: impl FnMut(usize, Rect)) {
        if let Some(i) = self.0.flow.items.iter().find(|i| i.id == id) {
            self.0.shapes.entries[&id]
                .paragraph
                .inline_boxes(|byte, r| emit(byte as usize, r.translated(i.origin)))
        }
    }
}
/// Measurement ticket bound to one live widget, content version and layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostBlockHeightReceipt {
    pub(super) doc_id: doc::DocumentId,
    pub(super) view_id: u64,
    pub(super) block_id: Id,
    pub(super) mount_lease_id: u64,
    pub(super) block_content_stamp: u64,
    pub(super) width_q: u32,
    pub(super) layout_gen: u64,
    pub(super) request_seq: u64,
    pub(super) height_px: f32,
}
impl HostBlockHeightReceipt {
    /// Attach the host measurement to its ticket.
    pub fn with_height(mut self, height_px: f32) -> Self {
        self.height_px = height_px;
        self
    }
    /// Width to use for this request.
    pub fn width(&self) -> f32 {
        f32::from_bits(self.width_q)
    }
    /// Mount identity for host-side resource retirement.
    pub fn mount_lease_id(&self) -> u64 {
        self.mount_lease_id
    }
}
impl RichEditorView {
    /// Register a layer, retaining insertion order within a stage.
    pub fn add_layer(&mut self, layer: impl RichEditorLayer + 'static) {
        self.layers.push(Box::new(layer))
    }
    /// Start a new measurement, superseding any earlier request.
    pub fn request_height(&mut self, id: Id) -> Option<HostBlockHeightReceipt> {
        let t = self.flow.hosts.get_mut(&id)?;
        t.request_seq = unique();
        Some(*t)
    }
    /// Accept the latest matching receipt once. Retry after preparation if the frame budget is spent.
    pub fn accept_height(&mut self, r: HostBlockHeightReceipt) -> bool {
        if !r.height_px.is_finite()
            || r.height_px <= 0.
            || r.request_seq == 0
            || self.flow.rounds >= self.config.max_height_backfill_rounds_per_frame
        {
            return false;
        }
        let Some(ticket) = self.flow.hosts.get_mut(&r.block_id) else {
            return false;
        };
        if ticket.with_height(r.height_px) != r
            || r.layout_gen != self.flow.layout_gen
            || row(self.doc.state(), r.block_id).is_none()
            || layout::effective_width(
                self.doc.state(),
                r.block_id,
                self.flow.bounds,
                self.config.indent,
            )
            .to_bits()
                != r.width_q
            || !self
                .doc
                .state()
                .block_by_id(r.block_id)
                .is_ok_and(|n| n.content_stamp() == r.block_content_stamp)
        {
            return false;
        }
        ticket.height_px = r.height_px;
        ticket.request_seq = 0;
        self.flow.rounds += 1;
        true
    }
}
