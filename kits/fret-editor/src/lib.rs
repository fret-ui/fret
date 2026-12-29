//! Hostless editor views over persistent documents and standalone shaped paragraphs.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub use fret_editor_core;
pub use fret_editor_core::*;
pub mod ide_overlays;
pub mod mounted_leaf;
pub use ide_overlays::*;
mod prefix_tree;
mod viewport;
pub use viewport::*;
mod minimap;
pub use minimap::*;
mod projection;
pub use projection::*;
mod config;
pub use config::*;
mod theme;
pub use theme::*;
mod display_map;
pub use display_map::*;
mod inline_peek;
/// Drawing and text types needed by independent editor layers.
pub use fret_core::{paint::EditorPaintContext, text::TextLayoutCache};
pub use inline_peek::*;
mod sticky_scroll;
pub use sticky_scroll::*;
mod layers;
pub use layers::*;
mod keymap;
pub use keymap::*;
mod view;
pub use view::*;

fn snap_grapheme_floor_rope(rope: &Rope, byte: usize) -> usize {
    rope.snap_grapheme_floor(byte)
}
fn snap_grapheme_ceil_rope(rope: &Rope, byte: usize) -> usize {
    let at = snap_grapheme_floor_rope(rope, byte);
    if at < byte {
        next_grapheme_boundary_rope(rope, at)
    } else {
        at
    }
}
fn is_word_char(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}
fn tagged_selection(rope: &Rope, items: Vec<(SelectionRange, bool)>) -> SelectionSet {
    let mut selection = SelectionSet::default();
    let mut items = items;
    selection.replace_from_tagged_in_place(&mut items, rope);
    selection
}
