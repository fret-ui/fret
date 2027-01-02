use std::time::Duration;

use crate::{FretTester, TestError};

/// Measures steady-state retained paint heap allocations across `frames` frames after warming
/// the paint cache and draw list for two frames.
pub fn measure_warmed_paint_allocations(ui: &mut FretTester, frames: usize) -> u64 {
    use fret_core::paint::{PaintCache, extract_draw_list_unobserved};
    use fret_render::DrawList;

    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let mut paint = || {
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
    };
    paint();
    paint();
    let (_, allocations) = crate::measure_allocations(|| {
        for _ in 0..frames {
            paint();
        }
    });
    allocations
}

/// Measures production `FretTester::pump(16ms)` heap allocations across `measured_frames` steady
/// frames after running `warmup_frames` warmup pumps (strictly separating warmup from measurement,
/// and disabling the test-only `UiSnapshot` observer so only production runtime allocations count).
pub fn measure_warmed_pump_allocations(
    ui: &mut FretTester,
    warmup_frames: usize,
    measured_frames: usize,
) -> Result<u64, TestError> {
    let dt = Duration::from_millis(16);
    ui.with_test_observer_disabled(|ui| {
        for _ in 0..warmup_frames {
            ui.pump(dt)?;
        }
        let (result, allocations) = crate::measure_allocations(|| -> Result<(), TestError> {
            for _ in 0..measured_frames {
                ui.pump(dt)?;
            }
            Ok(())
        });
        result?;
        Ok(allocations)
    })
}

/// Measures heap allocations across a caller-defined steady-state interaction/scroll step after
/// an explicit pre-measurement warmup phase (never re-warming after the target interaction, and
/// disabling the test-only `UiSnapshot` observer so only production runtime allocations count).
pub fn measure_warmed_interaction_allocations(
    ui: &mut FretTester,
    mut warmup: impl FnMut(&mut FretTester) -> Result<(), TestError>,
    mut measured: impl FnMut(&mut FretTester) -> Result<(), TestError>,
) -> Result<u64, TestError> {
    ui.with_test_observer_disabled(|ui| {
        warmup(ui)?;
        let (result, allocations) = crate::measure_allocations(|| measured(ui));
        result?;
        Ok(allocations)
    })
}
