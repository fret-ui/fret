use std::{
    env,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use fret_core::{
    NodeId, PointerId,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::Color;
use fret_test::{
    FretTester,
    golden::{Capture, CpuGoldenRenderer, GoldenError, GoldenRenderer, GoldenTolerance, RgbaImage},
};
use fret_tooling::standard_tags;

use crate::craft_harness::{INTER, MONO, pin_fonts, save_capture, set_fixture_locale};

const CJK: &[u8] = include_bytes!("../../../../crates/fret-wgpu/tests/fixtures/atlas_cjk.otf");

pub(super) fn maybe_save_artifact(name: &str, image: &RgbaImage) {
    let Ok(dir) = env::var("FRET_SAVE_T2_ARTIFACTS") else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let dir = if dir == "1" {
        env::var_os("FRET_GOLDEN_ARTIFACT_DIR").map_or_else(
            || env::temp_dir().join("fret-dynamic-goldens"),
            PathBuf::from,
        )
    } else {
        Path::new(&dir).to_path_buf()
    };
    std::fs::create_dir_all(&dir).expect("create dynamic golden artifact directory");
    let path: PathBuf = dir.join(format!("{name}.png"));
    save_capture(image, &path);
}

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

pub(super) fn mount_dynamic_scene_with_store(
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
        &tags,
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

// libtest runs this binary's tests in one process. Keep the GPU warm there as well
// as across successive captures in a single nextest test process.
pub(super) fn gpu_renderer() -> MutexGuard<'static, GoldenRenderer> {
    static RENDERER: OnceLock<Mutex<GoldenRenderer>> = OnceLock::new();
    RENDERER
        .get_or_init(|| {
            Mutex::new(GoldenRenderer::new().expect("dynamic goldens require a GPU adapter"))
        })
        .lock()
        .expect("lock the dynamic golden renderer")
}

pub(super) fn capture_gpu(ui: &FretTester, size: [u32; 2]) -> Result<Capture, GoldenError> {
    gpu_renderer().capture(ui, size)
}

pub(super) fn assert_gpu_and_cpu_parity(
    name: &str,
    ui: &mut FretTester,
    tolerance: GoldenTolerance,
) -> RgbaImage {
    ui.pump(Duration::ZERO).unwrap();
    let cpu = CpuGoldenRenderer::default().capture(ui).unwrap();
    let gpu = capture_gpu(ui, cpu.image.size()).unwrap();
    maybe_save_artifact(name, &gpu.image);
    gpu.assert_cpu_parity(name, &cpu, tolerance).unwrap();
    gpu.image
}

#[track_caller]
pub(super) fn assert_pixel_color(image: &RgbaImage, point: [f32; 2], expected: Color) {
    let [r, g, b, a] = image.pixel(point[0] as u32, point[1] as u32).unwrap();
    let actual = Color::from_srgb8(r, g, b, a);
    for (actual, expected) in [actual.r, actual.g, actual.b, actual.a]
        .into_iter()
        .zip([expected.r, expected.g, expected.b, expected.a])
    {
        assert!(
            (actual - expected).abs() <= 0.025,
            "pixel at {point:?}: {actual} vs {expected}"
        );
    }
}

pub(super) const STATE_TOLERANCE: GoldenTolerance = GoldenTolerance {
    max_channel_delta: 4,
    max_differing_pixels: 1000,
};
