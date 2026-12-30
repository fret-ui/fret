//! Fixed bitmap, SDF, and MTSDF atlas representations during a perspective camera dolly.
//! Set FRET_RENDER_CALIBRATION_DIR to export the bitmap/SDF/MTSDF rows in checkpoint order.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

#[path = "../support/worldspace_dolly_bitmap.rs"]
mod bitmap;

use std::{fs, io::BufWriter, iter, path::Path};

use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{
    Affine2d, Color, DrawList, FontSource, GlyphKey, Homography2d, PositionedGlyph, Rect,
    UiSurface, font_resolver, test_support::linear_to_rgba8,
};
use fret_wgpu::{
    DistanceFieldMode, PassTargetKey, UiPassState, UiRenderPass, WgpuUiRenderer,
    test_support::{
        GpuContext, OffscreenTarget, headless_gpu, read_pixels, record_offscreen, write_rgba_png,
    },
};
use glam::{Mat4, Vec3};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
};

type Pixel = [u8; 4];
type Matrix = [[f32; 4]; 4];

const SIZE: [u32; 2] = [576, 256];
const WIDTH: usize = SIZE[0] as usize;
const HEIGHT: usize = SIZE[1] as usize;
const PANEL: [f32; 2] = [88.0, 50.0];
const PIXELS_PER_UNIT: f32 = 64.0;
const PPEM: u8 = 48;
const REFERENCE_SCALE: u16 = 8;
const FONT: &[u8] = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");
const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
// Center projected pixels per logical pixel, and camera yaw in degrees.
const TIERS: [[f32; 2]; 7] = [
    [0.35, 0.0],
    [0.75, 0.0],
    [1.0, 0.0],
    [2.0, 0.0],
    [4.0, 0.0],
    [6.0, 0.0],
    [6.0, 45.0],
];
const STEPS: usize = 8;
const MODES: [&str; 3] = ["bitmap", "sdf", "mtsdf"];

fn font(data: &[u8]) -> FontSource<'_> {
    FontSource {
        data,
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    }
}

fn world(raster_scale: u16) -> UiSurface {
    UiSurface::WorldSpace3D {
        width: PANEL[0],
        height: PANEL[1],
        pixels_per_unit: PIXELS_PER_UNIT,
        raster_scale: f32::from(raster_scale),
        model_matrix: Mat4::IDENTITY.to_cols_array_2d(),
    }
}

fn projection([density, yaw]: [f32; 2]) -> Matrix {
    let focal = 1.0 / 7.5_f32.to_radians().tan();
    let aspect = SIZE[0] as f32 / SIZE[1] as f32;
    let near = 0.1;
    let far = 100.0;
    let depth = far / (near - far);
    let lens = Mat4::from_cols_array_2d(&[
        [focal / aspect, 0.0, 0.0, 0.0],
        [0.0, focal, 0.0, 0.0],
        [0.0, 0.0, depth, -1.0],
        [0.0, 0.0, near * depth, 0.0],
    ]);
    let focal_pixels = focal * SIZE[1] as f32 / 2.0;
    let distance = focal_pixels / (density * PIXELS_PER_UNIT);
    let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -distance))
        * Mat4::from_rotation_y(yaw.to_radians());
    (lens * view).to_cols_array_2d()
}

fn dolly_frames() -> impl Iterator<Item = ([f32; 2], Option<usize>)> {
    iter::once((TIERS[0], Some(0))).chain(TIERS.windows(2).enumerate().flat_map(|(index, pair)| {
        let [start, end] = [pair[0], pair[1]];
        (1..=STEPS).map(move |step| {
            if step == STEPS {
                return (end, Some(index + 1));
            }
            let fraction = step as f32 / STEPS as f32;
            let pose =
                std::array::from_fn(|axis| start[axis] + fraction * (end[axis] - start[axis]));
            (pose, None)
        })
    }))
}

fn render_gpu(
    gpu: &GpuContext,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    camera: Matrix,
) -> Vec<Pixel> {
    let (_, device, queue) = gpu;
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.test.worldspace_dolly"),
    });
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(SIZE, TARGET),
        |pass| renderer.render_with_projection(state, &mut UiRenderPass::new(pass, SIZE), camera),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

fn render_reference(cpu: &mut CpuUiRenderer, list: &DrawList, camera: Matrix) -> Vec<u8> {
    // Sample the 384 ppem world raster four times per output pixel. Compare linear alpha.
    let [width, height] = SIZE.map(|side| side * 2);
    let mut pixels = vec![[0; 4]; (width * height) as usize];
    let stats = cpu
        .render_world(
            list,
            CpuTarget {
                pixels: pixels.as_flattened_mut(),
                width,
                height,
                stride: width as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            world(REFERENCE_SCALE),
            camera,
            &font_resolver(|_| Some(font(FONT))),
        )
        .unwrap();
    assert_eq!(stats.missing_glyphs + stats.unsupported_transforms, 0);
    pixels
        .chunks_exact(2 * width as usize)
        .flat_map(|rows| {
            let (top, bottom) = rows.split_at(width as usize);
            top.as_chunks::<2>()
                .0
                .iter()
                .zip(bottom.as_chunks::<2>().0)
                .map(|(top, bottom)| {
                    let alpha_sum: u16 = top
                        .iter()
                        .chain(bottom)
                        .map(|pixel| u16::from(pixel[3]))
                        .sum();
                    ((alpha_sum + 2) / 4) as u8
                })
        })
        .collect()
}

fn screen_projection(camera: Matrix) -> Homography2d {
    let [half_w, half_h] = SIZE.map(|side| side as f32 / 2.0);
    let ndc_to_pixels = Affine2d::from_cols([half_w, 0.0], [0.0, -half_h], [half_w, half_h]);
    Homography2d::from_affine(ndc_to_pixels).compose(Homography2d::from_mat4_z0(
        world(1).world_clip_matrix(camera).unwrap(),
    ))
}

struct GlyphProbe {
    letter: char,
    corners: [[f32; 2]; 2],
    stem_band: Rect,
}

impl GlyphProbe {
    fn new(letter: char, glyph: PositionedGlyph, face: &FontRef<'_>) -> Self {
        let bounds = face
            .glyph_metrics(Size::new(f32::from(PPEM)), LocationRef::default())
            .bounds(GlyphId::from(glyph.key.glyph_id))
            .unwrap();
        let left = glyph.x + bounds.x_min;
        let right = glyph.x + bounds.x_max;
        let top = glyph.y - bounds.y_max;
        let height = bounds.y_max - bounds.y_min;
        Self {
            letter,
            corners: [[left, top], [right, top]],
            stem_band: Rect::new(
                left - 1.0,
                top + 0.6 * height,
                right - left + 2.0,
                0.3 * height,
            ),
        }
    }

    fn measure(&self, pixels: &[Pixel], reference: &[u8], screen: Homography2d) -> (f64, f64, f64) {
        let mut corner_delta = 0_u32;
        let mut corner_samples = 0_u32;
        for corner in self.corners {
            let [x, y] = screen.point(corner).unwrap();
            let rect = Rect::new(x - 3.0, y - 3.0, 6.0, 6.0);
            for index in pixel_indices(rect) {
                corner_delta += u32::from(pixels[index][3].abs_diff(reference[index]));
                corner_samples += 1;
            }
        }
        let mut overlap = 0_u32;
        let mut union = 0_u32;
        let mut solid_reference = 0_u32;
        let mut preserved = 0_u32;
        for index in pixel_indices(screen.bounds(self.stem_band).unwrap()) {
            let actual = pixels[index][3];
            let expected = reference[index];
            overlap += u32::from(actual >= 128 && expected >= 128);
            union += u32::from(actual >= 128 || expected >= 128);
            solid_reference += u32::from(expected >= 192);
            preserved += u32::from(actual >= 128 && expected >= 192);
        }
        assert!(
            solid_reference > 0 && corner_samples > 0,
            "empty {} reference",
            self.letter
        );
        (
            f64::from(corner_delta) / f64::from(corner_samples),
            f64::from(overlap) / f64::from(union),
            f64::from(preserved) / f64::from(solid_reference),
        )
    }
}

fn pixel_indices(rect: Rect) -> impl Iterator<Item = usize> {
    let x = rect.x.floor() as usize..(rect.x + rect.width).ceil() as usize;
    let y = rect.y.floor() as usize..(rect.y + rect.height).ceil() as usize;
    assert!(
        x.end <= WIDTH && y.end <= HEIGHT,
        "probe off the viewport: {rect:?}"
    );
    y.flat_map(move |row| x.clone().map(move |column| row * WIDTH + column))
}

fn write_strip(directory: &Path, frames: &[Vec<Pixel>]) {
    fs::create_dir_all(directory).unwrap();
    assert_eq!(frames.len(), MODES.len() * TIERS.len());
    let gap = 3;
    let width = TIERS.len() * (WIDTH + gap) - gap;
    let height = MODES.len() * (HEIGHT + gap) - gap;
    let mut pixels = vec![[55, 57, 63, 255]; width * height];
    let palette: [Pixel; 256] = std::array::from_fn(|alpha| {
        let a = alpha as f32 / 255.0;
        linear_to_rgba8([0.009 + 0.991 * a, 0.009 + 0.991 * a, 0.011 + 0.989 * a, 1.0])
    });
    for (index, frame) in frames.iter().enumerate() {
        let x = index % TIERS.len() * (WIDTH + gap);
        let y = index / TIERS.len() * (HEIGHT + gap);
        for (row, source) in frame.as_chunks::<WIDTH>().0.iter().enumerate() {
            let start = (y + row) * width + x;
            for (dest, pixel) in pixels[start..start + WIDTH].iter_mut().zip(source) {
                *dest = palette[usize::from(pixel[3])];
            }
        }
    }
    let output =
        BufWriter::new(fs::File::create(directory.join("worldspace-dolly-tiers.png")).unwrap());
    write_rgba_png(output, [width as u32, height as u32], &pixels, true).unwrap();
}

#[test]
fn worldspace_dolly_compares_bitmap_sdf_and_mtsdf_without_reuploads() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let face = FontRef::from_index(FONT, 0).unwrap();
    let samples = [('T', 10.25), ('H', 47.25)];
    let glyphs = samples.map(|(letter, x)| PositionedGlyph {
        key: GlyphKey {
            font_id: 0,
            glyph_id: face.charmap().map(letter).unwrap().to_u32() as u16,
            size_px_q4: u16::from(PPEM) * 16,
        },
        x,
        y: 43.25,
    });
    let probes =
        std::array::from_fn::<_, 2, _>(|i| GlyphProbe::new(samples[i].0, glyphs[i], &face));
    let mut outline_list = DrawList::new();
    outline_list.push_glyph_run(&glyphs, Color::WHITE);
    let mut high_res_list = outline_list.clone();
    for glyph in high_res_list.glyphs_mut() {
        glyph.key.size_px_q4 *= REFERENCE_SCALE;
    }
    let mut cpu = CpuUiRenderer::new();
    let references = TIERS.map(|pose| render_reference(&mut cpu, &high_res_list, projection(pose)));

    let bitmap_face = bitmap::bitmap_face(outline_list.font_scope(), font(FONT), &glyphs, PPEM);
    let mut bitmap_list = DrawList::new();
    let mut bitmap_glyphs = glyphs;
    for (index, glyph) in bitmap_glyphs.iter_mut().enumerate() {
        glyph.key.glyph_id = (index + 1) as u16;
    }
    bitmap_list.push_glyph_run(&bitmap_glyphs, Color::WHITE);

    let artifact_dir = std::env::var_os("FRET_RENDER_CALIBRATION_DIR");
    let mut captures = Vec::new();
    let mut cold_uploads = Vec::new();
    let layers = u64::from(4.min(device.limits().max_texture_array_layers));
    for (label, mode, list, data, resident_bytes) in [
        (
            MODES[0],
            DistanceFieldMode::Sdf,
            &bitmap_list,
            bitmap_face.as_slice(),
            1024_u64.pow(2),
        ),
        (
            MODES[1],
            DistanceFieldMode::Sdf,
            &outline_list,
            FONT,
            layers * 512_u64.pow(2),
        ),
        (
            MODES[2],
            DistanceFieldMode::Mtsdf,
            &outline_list,
            FONT,
            4 * layers * 512_u64.pow(2),
        ),
    ] {
        let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();

        let mut state = renderer.create_pass_state();
        let fonts = font_resolver(|_| Some(font(data)));
        let warm = renderer
            .prepare_with(
                &mut state,
                queue,
                list,
                TARGET,
                world(1),
                fret_wgpu::PrepareConfig::new()
                    .with_fonts(&fonts)
                    .with_distance_field_mode(mode),
            )
            .unwrap();
        assert_eq!(
            (
                warm.glyph_instances,
                warm.atlas_rasterizations,
                warm.deferred_glyph_rasters
            ),
            (2, 2, 0),
            "{label} warmup"
        );
        assert_eq!(
            (warm.atlas_pages, warm.atlas_bytes),
            (1, resident_bytes),
            "{label}"
        );
        assert!(
            warm.atlas_upload_bytes > 0 && warm.atlas_uploads > 0,
            "{label} must fill its atlas on warmup"
        );
        cold_uploads.push(warm.atlas_upload_bytes);
        println!(
            "dolly warmup mode={label} atlas_upload_bytes={} atlas_resident_bytes={resident_bytes}",
            warm.atlas_upload_bytes
        );

        for (pose @ [density, yaw], checkpoint) in dolly_frames() {
            let stats = renderer
                .prepare_with(
                    &mut state,
                    queue,
                    list,
                    TARGET,
                    world(1),
                    fret_wgpu::PrepareConfig::new()
                        .with_fonts(&fonts)
                        .with_distance_field_mode(mode),
                )
                .unwrap();
            assert_eq!(
                (
                    stats.glyph_instances,
                    stats.atlas_upload_bytes,
                    stats.atlas_uploads,
                    stats.atlas_rasterizations,
                    stats.deferred_glyph_rasters,
                    stats.instance_upload_bytes,
                    stats.atlas_pages,
                    stats.atlas_bytes
                ),
                (2, 0, 0, 0, 0, 0, 1, resident_bytes),
                "{label} at {density:.3}x and {yaw:.1} degrees",
            );
            let camera = projection(pose);
            let pixels = render_gpu(&gpu, &renderer, &state, camera);
            assert!(
                pixels.iter().any(|pixel| pixel[3] >= 192),
                "empty {label} at {pose:?}"
            );
            if let Some(tier) = checkpoint {
                let screen = screen_projection(camera);
                for probe in &probes {
                    let (corner_mae, stem_iou, stem_recall) =
                        probe.measure(&pixels, &references[tier], screen);
                    println!(
                        "dolly mode={label} density={density:.2} yaw_deg={yaw:.0} glyph={} corner_mae_lsb={corner_mae:.2} stem_iou={stem_iou:.3} solid_stem_recall={stem_recall:.3} atlas_upload_bytes={} atlas_resident_bytes={}",
                        probe.letter, stats.atlas_upload_bytes, stats.atlas_bytes,
                    );
                    assert!(
                        stem_recall >= 0.75,
                        "lost {} stem in {label} at {pose:?}: {stem_recall:.3}",
                        probe.letter
                    );
                }
                if artifact_dir.is_some() {
                    captures.push(pixels);
                }
            }
        }
    }
    assert!(
        cold_uploads[0] < cold_uploads[1] && cold_uploads[1] < cold_uploads[2],
        "{cold_uploads:?}"
    );
    if let Some(directory) = artifact_dir {
        write_strip(Path::new(&directory), &captures);
    }
}
