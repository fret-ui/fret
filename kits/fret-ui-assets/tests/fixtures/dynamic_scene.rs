use std::time::Duration;

use fret_core::{
    NodeId, PointerId,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    patch::{EnvironmentScope, MountOptions},
};
use fret_test::FretTester;

use crate::{
    craft_harness::{INTER, MONO, pin_fonts, set_fixture_locale},
    package_fixtures::standard_tags,
    pixel_fixture::CJK,
};

pub(super) fn mount_dynamic_scene(
    source: &str,
    viewport: [u32; 2],
    dpi: f32,
    direction: Direction,
    configure_env: impl FnOnce(&mut SurfaceEnvironment),
) -> FretTester {
    mount_dynamic_scene_with_store(
        source,
        viewport,
        dpi,
        direction,
        DataStore::new(),
        configure_env,
    )
}

pub(crate) fn mount_dynamic_scene_with_store(
    source: &str,
    viewport: [u32; 2],
    dpi: f32,
    direction: Direction,
    mut store: DataStore,
    configure_env: impl FnOnce(&mut SurfaceEnvironment),
) -> FretTester {
    let blueprint = crate::package_fixtures::fixture(source);
    set_fixture_locale(&mut store, direction);
    let size = (viewport[0] as f32, viewport[1] as f32);
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new(size.into()), dpi, 1.0);
    environment.reduced_motion = Some(true);
    configure_env(&mut environment);
    let tags = standard_tags();
    let mut ui = FretTester::mount_with_options(
        blueprint,
        "Scene",
        size,
        tags,
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(environment),
            ..MountOptions::default()
        },
    )
    .unwrap();
    ui.set_viewport(environment.viewport);
    ui.tree
        .set_reduced_motion(environment.reduced_motion == Some(true));
    pin_fonts(&mut ui, &[INTER, MONO, CJK]);
    ui.set_scale_factor(dpi).unwrap();
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();
    ui
}

pub(super) fn mouse(ui: &mut FretTester, phase: PointerPhase, node: NodeId) {
    let bounds = ui.tree.visual_bounds(node).unwrap();
    let point = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    ui.dispatch(phase.at(PointerId::Mouse, point));
}
