use super::*;
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::DamageRegion;
pub(super) fn render(
    name: &str,
    width: u32,
    height: u32,
    list: &DrawList,
    cache: &TextLayoutCache,
) -> (Vec<u8>, fret_cpu::CpuFrameStats) {
    assert!(list.is_balanced());
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    let stats = CpuUiRenderer::default()
        .render(
            list,
            CpuTarget {
                pixels: &mut pixels,
                width,
                height,
                stride,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.,
            },
            DamageRegion::FULL,
            cache,
        )
        .unwrap();
    let artifact_dir = std::env::var_os("FRET_PEEK_ARTIFACT_DIR")
        .or_else(|| std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR"));
    if !name.is_empty()
        && let Some(dir) = artifact_dir
    {
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::File::create(std::path::PathBuf::from(dir).join(name)).unwrap();
        let mut png = png::Encoder::new(file, width, height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    (pixels, stats)
}
fn name(light: bool) -> &'static str {
    if light {
        "inline_peek_light.png"
    } else {
        "inline_peek_dark.png"
    }
}
#[test]
fn cpu_inline_peek() {
    for light in [false, true] {
        let mut scene = Scene::new(false, light, SettlementMode::Standalone);
        let r = scene.rect();
        let list = scene.draw();
        let (pixels, _) = render(name(light), SIZE[0], SIZE[1], &list, &scene.cache);
        let x = r.x.round() as usize;
        let y = r.y.round() as usize;
        let bottom = (r.y + r.height).round() as usize;
        let pixel = |x: usize, y: usize| {
            let i = (y * SIZE[0] as usize + x) * 4;
            &pixels[i..i + 3]
        };
        let accent = if light { [49, 95, 189] } else { [53, 116, 240] };
        for row in y - 28..y - 26 {
            assert_eq!(pixel(x + 5, row), accent);
        }
        assert_ne!(pixel(x - 1, y + 5), pixel(x, y + 5));
        assert_ne!(pixel(x + 4, y - 10), pixel(x + 4, y + 5));
        for (a, b) in [
            (0, y - 33),
            (y - 24, y - 2),
            (y + 2, bottom - 3),
            (bottom + 6, SIZE[1] as usize),
        ] {
            let ink = (a..b)
                .flat_map(|row| (x + 75..650).map(move |col| (col, row)))
                .filter(|&(col, row)| {
                    pixel(col, row)
                        .iter()
                        .zip(pixel(675, row))
                        .any(|(&a, &b)| a.abs_diff(b) > 45)
                })
                .count();
            assert!(ink > 100, "missing text {a}..{b}");
        }
    }
}
#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_inline_peek_parity() {
    use fret_test::golden::{CpuCapture, GoldenRenderer, GoldenTolerance, RgbaImage};
    let mut renderer = GoldenRenderer::new().unwrap();
    for light in [false, true] {
        let mut scene = Scene::new(false, light, SettlementMode::Standalone);
        let list = scene.draw();
        let cache = scene.cache;
        let name = name(light);
        let (pixels, stats) = render("", SIZE[0], SIZE[1], &list, &cache);
        let cpu = CpuCapture {
            image: RgbaImage::from_rgba8(SIZE, pixels).unwrap(),
            stats,
        };
        let gpu = renderer
            .capture_draw_list_with_resolver(&list, SIZE, 1., &cache)
            .unwrap();
        gpu.assert_cpu_parity(
            name,
            &cpu,
            GoldenTolerance {
                max_channel_delta: 24,
                max_differing_pixels: SIZE[0] as usize * SIZE[1] as usize / 100,
            },
        )
        .unwrap();
    }
}
