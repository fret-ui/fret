pub use fret_wgpu::test_support::*;

pub fn capture_artifact(name: &str, size: [u32; 2], pixels: &[[u8; 4]]) {
    let Some(directory) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") else {
        return;
    };
    let directory = std::path::Path::new(&directory);
    std::fs::create_dir_all(directory).unwrap();
    let file = std::fs::File::create(directory.join(name)).unwrap();
    write_rgba_png(std::io::BufWriter::new(file), size, pixels, false).unwrap();
}

pub fn capture_parity_artifacts(
    size: [u32; 2],
    name: &str,
    gpu: &[[u8; 4]],
    cpu: &[[u8; 4]],
    diff: &[[u8; 4]],
) {
    for (label, pixels) in [("metal", gpu), ("cpu", cpu), ("diff", diff)] {
        capture_artifact(&format!("{name}-{label}.png"), size, pixels);
    }
}
