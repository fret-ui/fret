//! Pillar 3: Automated CPU craft-oracle sweep across official App, Studio, and Game registries.
//!
//! Runs without a GPU feature gate so layout overlaps, shrinkable scroll children, resting
//! invalid borders, default selection states, dialog alignment, and RTL geometry regressions
//! fail immediately in standard `cargo test --manifest-path kits/Cargo.toml --workspace`.

mod code_editor;

use std::{sync::Arc, time::Duration};

use fret_base::{RowKey, TreeRow, WriteOutcome};
use fret_core::{
    CursorIcon, EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, NodeKind,
    PointerFilter, PointerId, PseudoState, SeatId, UiAction, UiValue,
    input::NavDirection,
    layout::{Direction, Display, Edges, ViewportMetrics},
    runtime::AxisSizing,
    semantics::{SemanticsFlags, SemanticsRole},
    text::TextContent,
};
use fret_data::{DataStore, PathId};
use fret_render::{DrawCmd, GlyphRunSource};
use fret_test::{Finder, FretTester, Role, golden::CpuGoldenRenderer};

use crate::craft_harness::{
    self, CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder, assert_drawlist_text_contrast,
    assert_layout_clean, assert_layout_with_clip_exceptions, capture_fixture, contrast_ratio,
    find_plain_text, keyed, only, pixel_luminance, rects_overlap, required_bounds, required_text,
    save_fixture_capture,
};

use crate::package_fixtures;

fn key_down(ui: &mut FretTester, key: KeyCode) {
    craft_harness::key_down(ui, key);
    ui.pump(Duration::ZERO).unwrap();
}

#[track_caller]
fn assert_action(ui: &mut FretTester, name: &str, value: Option<UiValue>) {
    let output = ui.take_output();
    assert!(
        matches!(output.actions.as_slice(), [UiAction::Trigger { action, payload, .. }]
            if ui.store.action_interner().resolve(*action) == Some(name) && *payload == value),
        "expected {name} {value:?}, got {:?}",
        output.actions
    );
}

include!("layout.rs");
include!("app.rs");
include!("studio.rs");
include!("hud.rs");
include!("galleries.rs");
include!("studio_narrow_panes.rs");

mod app_interaction;
mod app_paint;
mod app_shell;
mod button_geometry;
mod collection_feedback;
mod compound_studio_s1;
mod compound_studio_s2;
mod game_menu;
mod scroll_feedback;
mod universal_ux_sweep;

mod enterprise_dashboard;
