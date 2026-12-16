//! Surface-local paint extraction with retained scroll ranges.

use crate::{NodeId, UiTree, extraction::paint as walk, text::TextLayoutCache};
use fret_render::{DamageRegion, DrawList, UiSurface};

pub use walk::*;

/// Extracts and observes the frame inside an optional profiling scope.
pub fn extract_profiled(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &mut PaintCache,
    scale: f32,
    out: &mut DrawList,
    profiler: Option<&mut dyn fret_render::ProfilerSink>,
) {
    cache.with_visible_order(tree, root, true, |cache| {
        walk::extract_profiled(tree, root, text, cache, scale, out, profiler);
    });
}

/// Extracts the visible stream in paint order and observes the frame.
pub fn extract_draw_list(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &mut PaintCache,
    scale: f32,
    out: &mut DrawList,
) {
    cache.with_visible_order(tree, root, true, |cache| {
        walk::extract_draw_list(tree, root, text, cache, scale, out);
    });
}

/// Extracts the visible stream without draining observations.
pub fn extract_draw_list_unobserved(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &mut PaintCache,
    scale: f32,
    out: &mut DrawList,
) {
    cache.with_visible_order(tree, root, true, |cache| {
        walk::extract_draw_list_unobserved(tree, root, text, cache, scale, out);
    });
}

/// Tracks logical damage across frames and observes this extraction.
pub fn extract_draw_list_with_damage(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &mut PaintCache,
    scale: f32,
    out: &mut DrawList,
) -> DamageRegion {
    cache.with_visible_order(tree, root, true, |cache| {
        walk::extract_draw_list_with_damage(tree, root, text, cache, scale, out);
    });
    cache.damage_region()
}

/// Reuses a static scene within its scroll overscan. Request a rebuild for any
/// non-scroll change. Decorated quads use a live transform in the ordinary stream,
/// as the GPU offset buffer only accepts undecorated quads. Both report a hit.
pub fn extract_scroll_draw_list<'a>(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &'a mut PaintCache,
    surface: UiSurface,
    out: &'a mut DrawList,
    update: ScrollPaintUpdate,
) -> ScrollDrawList<'a> {
    cache.extract_scroll(tree, root, text, surface, out, update)
}

/// Extracts with a borrowed overlay. Overlay footprints may extend beyond indexed ink.
pub fn extract_draw_list_with_overlay(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &mut PaintCache,
    scale: f32,
    out: &mut DrawList,
    overlay: &mut dyn PaintOverlay,
) {
    cache.with_visible_order(tree, root, false, |cache| {
        walk::extract_draw_list_with_overlay(tree, root, text, cache, scale, out, overlay);
    });
}

/// Extracts a public capture without secret text or private overlays.
/// Use a separate paint cache and draw list from the live surface.
pub fn extract_public_draw_list(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    cache: &mut PaintCache,
    scale: f32,
    out: &mut DrawList,
) {
    cache.with_visible_order(tree, root, false, |cache| {
        walk::extract_public_draw_list(tree, root, text, cache, scale, out);
    });
}
