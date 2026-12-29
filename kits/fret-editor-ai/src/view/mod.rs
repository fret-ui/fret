use super::*;
use fret_editor::*;
use fret_render::Rect;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
mod ghost_diff;
mod inline_prompt;
pub use ghost_diff::*;
pub use inline_prompt::*;

fn fully_visible(r: Rect, clip: Rect) -> bool {
    const EPS: f32 = 1e-3;
    r.width > 0.
        && r.height > 0.
        && r.x >= clip.x - EPS
        && r.y >= clip.y - EPS
        && r.x + r.width <= clip.x + clip.width + EPS
        && r.y + r.height <= clip.y + clip.height + EPS
}

struct Actions<T> {
    binding: Option<EditorAttachment>,
    hits: Vec<(OverlayHitRegion, T)>,
}
impl<T: Copy> Actions<T> {
    fn new() -> Self {
        Self {
            binding: None,
            hits: Vec::new(),
        }
    }
    fn clear(&mut self) {
        self.binding = None;
        self.hits.clear()
    }
    fn publish(&mut self, base: u64, r: Rect, value: T) {
        let a = fresh_publication_action(base);
        self.hits.push((
            OverlayHitRegion::new(OverlayHitId::new(a.get()), r, a, 10),
            value,
        ));
    }
    fn resolve(&self, hit: &OverlayHitRegion, layer: LayerHandle) -> Option<T> {
        if hit.layer() != Some(layer) || !self.binding.as_ref()?.is_current() {
            return None;
        }
        self.hits
            .iter()
            .find(|(h, _)| h.action() == hit.action() && h.bounds() == hit.bounds())
            .map(|(_, v)| *v)
    }
}
fn pill(
    ctx: &mut EditorPaintContext<'_>,
    r: Rect,
    label: &LayerLabel,
    colors: fret_editor_diff::ActionColors,
) {
    ctx.rounded_rect(r, 5., colors.fill);
    ctx.stroke_rounded_rect(r, 5., 1., colors.border);
    let x = (r.width - label.width()) * 0.5;
    label.paint(
        ctx,
        Rect::new((r.x + x).round(), r.y, r.width - x, r.height),
        colors.text,
    );
}
