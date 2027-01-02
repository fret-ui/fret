use fret_render::{FontSource, font_resolver};
use std::{
    env,
    error::Error,
    ffi::OsStr,
    fs::{self, File},
    io::{BufReader, BufWriter},
    path::Path,
    process,
};

use fret_core::text::GlyphFont;
use fret_render::{DrawList, UiSurface};
use fret_wgpu::{PassTargetKey, WgpuUiRenderer, ortho_projection};

use super::gpu_harness::{
    OffscreenTarget, channel_deltas, headless_gpu, read_pixels, record_offscreen, write_rgba_png,
};

type GoldenResult<T> = Result<T, Box<dyn Error>>;

#[derive(Debug, Clone, Copy)]
pub(super) struct GoldenTolerance {
    /// Pixels exceeding this byte delta in any RGBA channel count as different.
    pub(super) max_channel_delta: u8,
    /// Allowed percentage of different pixels for images with matching dimensions.
    pub(super) max_diff_percent: f32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct RgbaImage {
    size: [u32; 2],
    pixels: Vec<[u8; 4]>,
}

impl RgbaImage {
    fn read_png(path: &Path) -> GoldenResult<Self> {
        let mut reader = png::Decoder::new(BufReader::new(File::open(path)?)).read_info()?;
        let mut bytes = vec![
            0;
            reader
                .output_buffer_size()
                .ok_or("PNG is too large to decode")?
        ];
        let frame = reader.next_frame(&mut bytes)?;
        if (frame.color_type, frame.bit_depth) != (png::ColorType::Rgba, png::BitDepth::Eight) {
            return Err("expected an RGBA8 PNG".into());
        }
        Ok(Self {
            size: [frame.width, frame.height],
            pixels: bytemuck::cast_slice(&bytes[..frame.buffer_size()]).to_vec(),
        })
    }

    fn write_png(&self, file: File) -> GoldenResult<()> {
        write_rgba_png(BufWriter::new(file), self.size, &self.pixels, true)?;
        Ok(())
    }

    pub(super) fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let [width, height] = self.size;
        (x < width && y < height).then(|| self.pixels[y as usize * width as usize + x as usize])
    }
}

/// Captures a draw list and its shaped glyphs on a native offscreen sRGB target.
pub(super) fn render_offscreen<'a>(
    list: &DrawList,
    size: [u32; 2],
    font: impl Fn(u32) -> Option<&'a GlyphFont>,
) -> RgbaImage {
    let [width, height] = size;
    let (adapter, device, queue) = headless_gpu();
    let key = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
    let surface = UiSurface::Offscreen {
        width: width as f32,
        height: height as f32,
        scale_factor: 1.0,
    };
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    if key.color_format().has_srgb_suffix() {
        state.set_glyph_display_transfer(fret_render::ColorTransfer::Srgb);
    }
    renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            list,
            key,
            surface,
            &font_resolver(|id| {
                font(id).map(|font| {
                    FontSource::new(
                        font.face.data.data(),
                        font.face.index,
                        &font.normalized_coords,
                        font.synthesis.embolden(),
                        font.synthesis.skew(),
                    )
                })
            }),
        )
        .expect("prepare golden frame");

    let mut encoder = device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            [width, height],
            fret_wgpu::BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    let readback = record_offscreen(
        &device,
        &mut encoder,
        OffscreenTarget::new(size, key),
        |pass| {
            renderer.render_with_projection(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, size),
                ortho_projection(width as f32, height as f32),
            )
        },
    )
    .unwrap();
    let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    RgbaImage { size, pixels }
}

/// Compares sRGB readback bytes or updates the fixture explicitly.
pub(super) fn match_golden(
    path: &Path,
    actual: &RgbaImage,
    tolerance: GoldenTolerance,
) -> GoldenResult<()> {
    let failures = env::temp_dir()
        .join(format!("fret-golden-failures-{}", process::id()))
        .join(path.file_stem().expect("golden fixture filename"));
    let update = env::var_os("FRET_UPDATE_GOLDENS").as_deref() == Some(OsStr::new("1"));
    compare_or_update(path, actual, tolerance, &failures, update)
}

fn compare_or_update(
    path: &Path,
    actual: &RgbaImage,
    tolerance: GoldenTolerance,
    failures: &Path,
    update: bool,
) -> GoldenResult<()> {
    if update {
        fs::create_dir_all(path.parent().expect("golden fixture directory"))?;
        let draft = path.with_extension(format!("png.{}.tmp", process::id()));
        let file = File::create_new(&draft)?;
        let result = actual
            .write_png(file)
            .and_then(|()| Ok(fs::rename(&draft, path)?));
        if result.is_err() {
            let _ = fs::remove_file(draft);
        }
        return result;
    }
    let expected = RgbaImage::read_png(path).map_err(|err| {
        format!(
            "reading golden {} failed ({err}). Set FRET_UPDATE_GOLDENS=1 to capture it",
            path.display()
        )
    })?;
    let GoldenTolerance {
        max_channel_delta,
        max_diff_percent,
    } = tolerance;
    if !(0.0..=100.0).contains(&max_diff_percent) {
        return Err("max_diff_percent must be between 0 and 100".into());
    }
    let difference = Difference::between(&expected, actual, max_channel_delta);
    let diff_percent = 100.0 * difference.pixels_over as f32 / difference.diff.pixels.len() as f32;
    if expected.size == actual.size && diff_percent <= max_diff_percent {
        return Ok(());
    }
    fs::create_dir_all(failures)?;
    for (name, image) in [
        ("expected.png", &expected),
        ("actual.png", actual),
        ("diff.png", &difference.diff),
        ("threshold-mask.png", &difference.mask),
    ] {
        image.write_png(File::create(failures.join(name))?)?;
    }
    Err(format!(
        "golden {} differs (expected {:?}, actual {:?}, {} pixels ({diff_percent:.3}%) exceeded channel delta {max_channel_delta}, allowed {max_diff_percent:.3}%, largest channel delta {}). See {}",
        path.display(), expected.size, actual.size, difference.pixels_over, difference.max_delta, failures.display(),
    ).into())
}

#[derive(Debug)]
struct Difference {
    pixels_over: usize,
    max_delta: u8,
    diff: RgbaImage,
    mask: RgbaImage,
}

impl Difference {
    fn between(expected: &RgbaImage, actual: &RgbaImage, max_channel_delta: u8) -> Self {
        let [width, height] = std::array::from_fn(|i| expected.size[i].max(actual.size[i]));
        let size = [width, height];
        let count = width as usize * height as usize;
        let mut diff = Vec::with_capacity(count);
        let mut mask = Vec::with_capacity(count);
        let mut pixels_over = 0;
        let mut max_delta = 0;
        for y in 0..height {
            for x in 0..width {
                let ([r, g, b, a], missing) = match (expected.pixel(x, y), actual.pixel(x, y)) {
                    (Some(left), Some(right)) => (channel_deltas(left, right), false),
                    (None, None) => ([0; 4], false),
                    _ => ([255, 0, 255, 0], true),
                };
                let delta = r.max(g).max(b).max(a);
                max_delta = max_delta.max(delta);
                let over = missing || delta > max_channel_delta;
                pixels_over += usize::from(over);
                // Amplify byte differences eightfold and show alpha differences in all channels.
                let [r, g, b] = [r.max(a), g.max(a), b.max(a)].map(|delta| delta.saturating_mul(8));
                diff.push([r, g, b, 255]);
                mask.push(if over { [255; 4] } else { [0, 0, 0, 255] });
            }
        }
        Self {
            pixels_over,
            max_delta,
            diff: RgbaImage { size, pixels: diff },
            mask: RgbaImage { size, pixels: mask },
        }
    }
}

#[test]
fn golden_tolerance_failure_images_and_explicit_updates() {
    let tolerance = GoldenTolerance {
        max_channel_delta: 2,
        max_diff_percent: 25.0,
    };
    let dir = env::temp_dir().join(format!("fret-golden-test-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture = dir.join("reference.png");
    let failures = dir.join("failure");
    let expected = RgbaImage {
        size: [4, 1],
        pixels: vec![[10, 20, 30, 40]; 4],
    };
    assert!(compare_or_update(&fixture, &expected, tolerance, &failures, false).is_err());
    assert!(!fixture.exists());
    compare_or_update(&fixture, &expected, tolerance, &failures, true).unwrap();

    let mut actual = RgbaImage {
        size: expected.size,
        pixels: vec![
            [12, 20, 30, 40],
            [10, 20, 30, 47],
            [10, 20, 30, 42],
            [10, 20, 30, 40],
        ],
    };
    compare_or_update(&fixture, &actual, tolerance, &failures, false).unwrap();
    assert!(!failures.exists());

    actual.pixels[3][1] = 255;
    let message = compare_or_update(&fixture, &actual, tolerance, &failures, false).unwrap_err();
    assert!(
        message
            .to_string()
            .contains("2 pixels (50.000%) exceeded channel delta 2")
    );
    let read = |name| RgbaImage::read_png(&failures.join(name)).unwrap();
    assert_eq!(read("expected.png"), expected);
    assert_eq!(read("actual.png"), actual);
    assert_eq!(
        read("diff.png").pixels,
        [
            [16, 0, 0, 255],
            [56, 56, 56, 255],
            [16, 16, 16, 255],
            [0, 255, 0, 255]
        ]
    );
    assert_eq!(
        read("threshold-mask.png").pixels,
        [[0, 0, 0, 255], [255; 4], [0, 0, 0, 255], [255; 4]]
    );
    assert_eq!(RgbaImage::read_png(&fixture).unwrap(), expected);
    let resized = RgbaImage {
        size: [1, 4],
        pixels: expected.pixels,
    };
    let permissive = GoldenTolerance {
        max_diff_percent: 100.0,
        max_channel_delta: u8::MAX,
    };
    assert!(compare_or_update(&fixture, &resized, permissive, &failures, false).is_err());

    compare_or_update(&fixture, &actual, tolerance, &failures, true).unwrap();
    assert_eq!(RgbaImage::read_png(&fixture).unwrap(), actual);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn differently_sized_goldens_mask_missing_pixels_even_at_maximum_tolerance() {
    let expected = RgbaImage {
        size: [2, 1],
        pixels: vec![[0; 4]; 2],
    };
    let actual = RgbaImage {
        size: [1, 2],
        pixels: vec![[0; 4]; 2],
    };
    let difference = Difference::between(&expected, &actual, u8::MAX);
    assert_eq!(difference.pixels_over, 2);
    assert_eq!(difference.mask.size, [2, 2]);
    assert_eq!(
        difference.mask.pixels,
        [[0, 0, 0, 255], [255; 4], [255; 4], [0, 0, 0, 255]]
    );
}
