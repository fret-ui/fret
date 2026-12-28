//! Retained Fret bindings for Jellyflow's hostless canvas engine.
#![forbid(unsafe_code)]
#![warn(unused_crate_dependencies)]

pub mod jellyflow_adapter;
pub use jellyflow;
pub use jellyflow::LayoutCoordinatePolicy;
pub use jellyflow_adapter::{
    CardSlot, EdgeInk, EdgeStyleFn, GRAPH_CANVAS_TAG, GraphBinding, GraphIntent, GraphPaint,
    GraphPastePlacement, GraphProjection, JellyflowFretBridge, NodeAccentFn, RetainedCards,
};

#[cfg(test)]
mod test_dependencies {
    use {fret_cpu as _, fret_game as _, fret_test as _};
}
