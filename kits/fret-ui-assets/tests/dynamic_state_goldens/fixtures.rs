use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};

use fret_render::Color;
use fret_test::{
    FretTester,
    golden::{CpuGoldenRenderer, GoldenTolerance, RgbaImage},
};

use crate::craft_harness::save_capture;
pub(super) use crate::dynamic_scene::{mount_dynamic_scene, mount_dynamic_scene_with_store, mouse};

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

pub(super) use crate::capture_gpu;

pub(super) fn assert_gpu_and_cpu_parity(
    name: &str,
    ui: &mut FretTester,
    tolerance: GoldenTolerance,
) -> RgbaImage {
    ui.pump(Duration::ZERO).unwrap();
    assert_frame_gpu_and_cpu_parity(name, ui, tolerance)
}

pub(super) fn assert_frame_gpu_and_cpu_parity(
    name: &str,
    ui: &FretTester,
    tolerance: GoldenTolerance,
) -> RgbaImage {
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
