//! Real GPU checks for MTSDF text. Set `FRET_PLAN40_DUMP_DIR` to capture comparison PNGs.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::{fs, io::BufWriter, path::Path};

use font_test_data::bebuffer::BeBuffer;
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{
    Affine2d, Color, DrawList, FontResolver, FontSource, GlyphKey, Homography2d, PositionedGlyph,
    Rect, UiSurface, font_resolver,
    raster::{GlyphRasterizer, GlyphVariant, RasterImage},
    test_support::linear_to_rgba8,
};
use fret_wgpu::{
    DistanceFieldMode, FrameStats, GlyphAtlasPressure, PassTargetKey, RenderError,
    SandboxRenderQuota, UiPassState, UiRenderPass, WgpuUiRenderer,
    atlas::GlyphAtlasBudget,
    test_support::{
        GpuContext, OffscreenTarget, headless_gpu, read_pixels, record_offscreen, write_rgba_png,
    },
};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
};

type Matrix = [[f32; 4]; 4];
type Pixel = [u8; 4];

const SIZE: [u32; 2] = [2160, 864];
const PANEL: [f32; 2] = [344.0, 132.0];
const PIXELS_PER_UNIT: f32 = 512.0;
const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const LATIN: &[u8] = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");
const CJK: &[u8] =
    include_bytes!("../../../../site/demos/three-kingdoms/fonts/NotoSansSC-Menu.ttf");

fn surface(raster_scale: f32, tilt: f32) -> UiSurface {
    let (sin, cos) = tilt.sin_cos();
    let mut model_matrix = Affine2d::IDENTITY.matrix();
    model_matrix[0] = [cos, 0.0, sin, 0.0];
    model_matrix[2] = [-sin, 0.0, cos, 0.0];
    UiSurface::WorldSpace3D {
        width: PANEL[0],
        height: PANEL[1],
        pixels_per_unit: PIXELS_PER_UNIT,
        raster_scale,
        model_matrix,
    }
}

fn camera(density: f32) -> Matrix {
    let [x, y] = SIZE.map(|extent| 2.0 * PIXELS_PER_UNIT * density / extent as f32);
    [
        [x, 0.0, 0.0, 0.0],
        [0.0, y, 0.0, 0.0],
        [0.0, 0.0, 0.25, 1.0],
        [0.0, 0.0, 0.5, 1.0],
    ]
}

fn source(data: &[u8]) -> FontSource<'_> {
    FontSource {
        data,
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    }
}

fn glyph(data: &[u8], id: u32, ch: char, ppem: u16, x: f32, y: f32) -> PositionedGlyph {
    let face = FontRef::from_index(data, 0).unwrap();
    let glyph_id = face
        .charmap()
        .map(ch)
        .unwrap_or_else(|| panic!("fixture lacks {ch}"));
    PositionedGlyph {
        key: GlyphKey {
            font_id: id,
            glyph_id: glyph_id.to_u32() as u16,
            size_px_q4: ppem * 16,
        },
        x,
        y,
    }
}

fn prepare(
    gpu: &GpuContext,
    renderer: &mut WgpuUiRenderer,
    state: &mut UiPassState,
    list: &DrawList,
    surface: UiSurface,
    fonts: &impl FontResolver,
    mode: DistanceFieldMode,
) -> FrameStats {
    let stats = renderer
        .prepare_with(
            state,
            &gpu.2,
            list,
            TARGET,
            surface,
            fret_wgpu::PrepareConfig::new()
                .with_fonts(fonts)
                .with_distance_field_mode(mode),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances as usize, list.glyphs().len());
    assert_eq!(stats.deferred_glyph_rasters, 0);
    stats
}

fn render_gpu(
    gpu: &GpuContext,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    camera: Matrix,
) -> Vec<Pixel> {
    let (_, device, queue) = gpu;
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.test.plan40_world_mtsdf"),
    });
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(SIZE, TARGET),
        |raw| renderer.render_with_projection(state, &mut UiRenderPass::new(raw, SIZE), camera),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

fn render_reference(
    list: &DrawList,
    fonts: &impl FontResolver,
    tilt: f32,
    camera: Matrix,
) -> Vec<Pixel> {
    let mut list = list.clone();
    // CPU coverage at 480 ppem and the same logical pen positions and camera.
    for glyph in list.glyphs_mut() {
        glyph.key.size_px_q4 *= 10;
    }
    let [width, height] = SIZE;
    let mut pixels = vec![[0; 4]; (width * height) as usize];
    let stats = CpuUiRenderer::new()
        .render_world(
            &list,
            CpuTarget {
                pixels: pixels.as_flattened_mut(),
                width,
                height,
                stride: (width * 4) as usize,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            surface(10.0, tilt),
            camera,
            fonts,
        )
        .unwrap();
    assert_eq!(stats.missing_glyphs + stats.unsupported_transforms, 0);
    pixels
}

fn capture(name: &str, pixels: &[Pixel]) {
    let Some(directory) = std::env::var_os("FRET_PLAN40_DUMP_DIR") else {
        return;
    };
    let directory = Path::new(&directory);
    fs::create_dir_all(directory).unwrap();
    let straight = pixels
        .iter()
        .map(|&[r, g, b, a]| {
            if a == 0 {
                return [0; 4];
            }
            let [r, g, b] = [r, g, b].map(|channel| f32::from(channel) / f32::from(a));
            linear_to_rgba8([r, g, b, f32::from(a) / 255.0])
        })
        .collect::<Vec<_>>();
    let output = BufWriter::new(fs::File::create(directory.join(name)).unwrap());
    write_rgba_png(output, SIZE, &straight, true).unwrap();
}

fn project(clip: Homography2d, point: [f32; 2]) -> [f32; 2] {
    let [x, y] = clip.point(point).unwrap();
    [
        (x + 1.0) * SIZE[0] as f32 * 0.5,
        (1.0 - y) * SIZE[1] as f32 * 0.5,
    ]
}

fn alpha_at(image: &[Pixel], x: usize, y: usize) -> u8 {
    image[y * SIZE[0] as usize + x][3]
}

fn corner_error(
    image: &[Pixel],
    reference: &[Pixel],
    clip: Homography2d,
    corners: &[[f32; 2]],
) -> u64 {
    corners
        .iter()
        .map(|&corner| {
            let [x, y] = project(clip, corner).map(|coordinate| coordinate as usize);
            (y - 5..=y + 5)
                .flat_map(|row| {
                    (x - 5..=x + 5).map(move |column| {
                        u64::from(
                            alpha_at(image, column, row).abs_diff(alpha_at(reference, column, row)),
                        )
                    })
                })
                .sum::<u64>()
        })
        .sum()
}

#[track_caller]
fn assert_glyph_ink(
    image: &[Pixel],
    reference: &[Pixel],
    clip: Homography2d,
    glyph: PositionedGlyph,
) {
    let bounds = Rect::new(glyph.x, glyph.y - 48.0, 48.0, 54.0);
    let points = [
        [bounds.x, bounds.y],
        [bounds.x + bounds.width, bounds.y],
        [bounds.x, bounds.y + bounds.height],
        [bounds.x + bounds.width, bounds.y + bounds.height],
    ]
    .map(|point| project(clip, point));
    let span = |axis: usize| {
        let lo = points.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
        let hi = points.iter().map(|p| p[axis]).fold(0.0, f32::max);
        (lo as usize)..(hi.ceil() as usize).min(SIZE[axis] as usize)
    };
    let mut solid = 0;
    let mut matched = 0;
    let mut fringe = 0;
    for y in span(1) {
        for x in span(0) {
            let expected = alpha_at(reference, x, y) >= 224;
            let alpha = alpha_at(image, x, y);
            solid += usize::from(expected);
            matched += usize::from(expected && alpha >= 192);
            fringe += usize::from((24..192).contains(&alpha));
        }
    }
    assert!(
        solid > 500 && matched * 10 >= solid * 9 && fringe > 20,
        "{glyph:?}: {matched}/{solid} solid pixels, {fringe} fringe pixels"
    );
}

#[test]
fn world_mtsdf_preserves_sharp_latin_and_cjk_corners_at_six_times_zoom() {
    let gpu = headless_gpu();
    let (adapter, device, _) = &gpu;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let yong = yong_fixture();
    let fonts = font_resolver(|id| match id {
        0 => Some(source(LATIN)),
        1 => Some(source(&yong)),
        2 => Some(source(CJK)),
        _ => None,
    });
    let mut list = DrawList::new();
    let latin: Vec<_> = "TEMWK#"
        .chars()
        .enumerate()
        .map(|(index, ch)| glyph(LATIN, 0, ch, 48, 20.0 + index as f32 * 50.0, 58.0))
        .collect();
    let cjk = [
        glyph(&yong, 1, '永', 48, 111.0, 116.0),
        glyph(CJK, 2, '国', 48, 180.0, 116.0),
    ];
    list.push_glyph_run(&latin, Color::WHITE);
    list.push_glyph_run(&cjk, Color::WHITE);

    let mut rasterizer = GlyphRasterizer::default();
    let mut raster = RasterImage::new();
    for glyph in cjk {
        let font = fonts.resolve_font(glyph.key.font_id).unwrap();
        let variant = GlyphVariant {
            glyph: glyph.key,
            stroke_q4: 0,
            subpixel_x: 0,
            hint_mode: false,
        };
        rasterizer
            .scale(list.font_scope(), font, variant, 512)
            .unwrap()
            .rasterize_mtsdf(6, 512, &mut raster)
            .unwrap();
        assert!(
            raster
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] != pixel[1] || pixel[1] != pixel[2])
        );
    }

    let top_corners = |glyph: PositionedGlyph| {
        let font = fonts.resolve_font(glyph.key.font_id).unwrap();
        let face = FontRef::from_index(font.data, font.index).unwrap();
        let bounds = face
            .glyph_metrics(Size::new(48.0), LocationRef::default())
            .bounds(GlyphId::from(glyph.key.glyph_id))
            .unwrap();
        [bounds.x_min, bounds.x_max].map(|x| [glyph.x + x, glyph.y - bounds.y_max])
    };
    let latin_corners = [top_corners(latin[0]), top_corners(latin[1])].concat();
    let cjk_corners = top_corners(cjk[1]);
    let camera = camera(6.0);
    for tilt in [0.0, 0.48] {
        let world = surface(1.0, tilt);
        let clip = Homography2d::from_mat4_z0(world.world_clip_matrix(camera).unwrap());
        let reference = render_reference(&list, &fonts, tilt, camera);
        let [sdf, mtsdf] = [DistanceFieldMode::Sdf, DistanceFieldMode::Mtsdf].map(|mode| {
            prepare(&gpu, &mut renderer, &mut state, &list, world, &fonts, mode);
            let image = render_gpu(&gpu, &renderer, &state, camera);
            for &glyph in list.glyphs() {
                assert_glyph_ink(&image, &reference, clip, glyph);
            }
            image
        });
        if tilt == 0.0 {
            capture("mtsdf_closeup_sdf.png", &sdf);
            capture("mtsdf_closeup_mtsdf.png", &mtsdf);
        } else {
            capture("mtsdf_oblique_mtsdf.png", &mtsdf);
        }
        for (name, corners) in [
            ("Latin", latin_corners.as_slice()),
            ("CJK", &cjk_corners[..]),
        ] {
            let sdf_error = corner_error(&sdf, &reference, clip, corners);
            let mtsdf_error = corner_error(&mtsdf, &reference, clip, corners);
            assert!(
                mtsdf_error < sdf_error,
                "{name} at tilt {tilt}: MTSDF {mtsdf_error}, SDF {sdf_error}"
            );
        }
        // Guard against MSDF overlapping-stroke blisters and bilinear interior hairlines
        // (>= 1.5 atlas texels = 9 screen pixels deep inside solid ink or empty space at 6x zoom).
        let [w, h] = [SIZE[0] as usize, SIZE[1] as usize];
        let mut interior_holes = 0usize;
        let mut exterior_specks = 0usize;
        for y in 9..(h - 9) {
            for x in 9..(w - 9) {
                let mut min_ref = u8::MAX;
                let mut max_ref = 0u8;
                for dy in -9_isize..=9 {
                    for dx in -9_isize..=9 {
                        let a = reference
                            [(y as isize + dy) as usize * w + (x as isize + dx) as usize][3];
                        min_ref = min_ref.min(a);
                        max_ref = max_ref.max(a);
                    }
                }
                let actual = mtsdf[y * w + x][3];
                if min_ref >= 250 && actual < 200 {
                    interior_holes += 1;
                } else if max_ref <= 5 && actual > 55 {
                    exterior_specks += 1;
                }
            }
        }
        assert_eq!(
            (interior_holes, exterior_specks),
            (0, 0),
            "tilt {tilt}: MTSDF interior holes={interior_holes}, exterior specks={exterior_specks}"
        );
    }
    let error = pollster::block_on(validation.pop());
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn runtime_switch_preserves_prepared_draws_and_accounts_for_rgba_pages() {
    let gpu = headless_gpu();
    let (adapter, device, _) = &gpu;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let layers = u64::from(4.min(device.limits().max_texture_array_layers));
    let sdf_bytes = layers * 512 * 512;
    let budget = GlyphAtlasBudget::new(1, 4 * sdf_bytes);
    renderer.set_glyph_atlas_budget(budget);
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(LATIN, 0, 'T', 48, 150.0, 82.0)], Color::WHITE);
    let fonts = font_resolver(|_| Some(source(LATIN)));
    let world = surface(1.0, 0.0);
    let camera = camera(6.0);

    let sdf = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Sdf,
    );
    assert_eq!((sdf.atlas_pages, sdf.atlas_bytes), (1, sdf_bytes));
    let first = render_gpu(&gpu, &renderer, &state, camera);
    assert!(first.iter().any(|pixel| pixel[3] == 255));
    let mut peer = renderer.create_pass_state();
    prepare(
        &gpu,
        &mut renderer,
        &mut peer,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Sdf,
    );

    assert_eq!(render_gpu(&gpu, &renderer, &state, camera), first);
    let deferred = renderer
        .prepare_with(
            &mut state,
            &gpu.2,
            &list,
            TARGET,
            world,
            fret_wgpu::PrepareConfig::new()
                .with_fonts(&fonts)
                .with_distance_field_mode(DistanceFieldMode::Mtsdf),
        )
        .unwrap();
    assert_eq!(
        (
            deferred.atlas_pages,
            deferred.atlas_bytes,
            deferred.deferred_glyph_rasters
        ),
        (1, sdf_bytes, 1)
    );
    assert_eq!(
        state.glyph_atlas_pressure(),
        GlyphAtlasPressure::PinnedByPeer
    );
    assert_eq!(render_gpu(&gpu, &renderer, &peer, camera), first);
    drop(peer);

    let mtsdf = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Mtsdf,
    );
    assert_eq!((mtsdf.atlas_pages, mtsdf.atlas_bytes), (1, 4 * sdf_bytes));
    assert!(mtsdf.atlas_bytes <= budget.max_bytes);
    assert_eq!(mtsdf.atlas_upload_bytes, 4 * sdf.atlas_upload_bytes);
    assert_eq!(mtsdf.atlas_rasterizations, 1);
    let multi = render_gpu(&gpu, &renderer, &state, camera);
    assert!(multi.iter().any(|pixel| pixel[3] == 255));
    assert_ne!(multi, first);

    let restored = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Sdf,
    );
    assert_eq!((restored.atlas_pages, restored.atlas_bytes), (1, sdf_bytes));
    assert_eq!(restored.atlas_rasterizations, 1);
    assert_eq!(render_gpu(&gpu, &renderer, &state, camera), first);
    let error = pollster::block_on(validation.pop());
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn sandbox_single_page_peerless_distance_field_mode_round_trip() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let layers = u64::from(4.min(device.limits().max_texture_array_layers));
    let sdf_bytes = layers * 512 * 512;
    let mut quota = SandboxRenderQuota::default();
    quota.glyph_atlas = GlyphAtlasBudget::new(1, 4 * sdf_bytes);
    let mut state = renderer.create_sandbox_pass_state(quota);
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(LATIN, 0, 'T', 48, 150.0, 82.0)], Color::WHITE);
    let fonts = font_resolver(|id| match id {
        0 => Some(source(LATIN)),
        _ => None,
    });
    let world = surface(1.0, 0.0);
    let extent = [PANEL[0] as u32, PANEL[1] as u32];
    let density = 3.0_f32;
    let [cx, cy] = extent.map(|side| 2.0 * PIXELS_PER_UNIT * density / side as f32);
    let projection: Matrix = [
        [cx, 0.0, 0.0, 0.0],
        [0.0, cy, 0.0, 0.0],
        [0.0, 0.0, 0.25, 1.0],
        [0.0, 0.0, 0.5, 1.0],
    ];
    let render_sandbox = |renderer: &WgpuUiRenderer, state: &UiPassState| -> Vec<Pixel> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("fret.test.plan40_sandbox_mtsdf"),
        });
        let readback = record_offscreen(
            device,
            &mut encoder,
            OffscreenTarget::new(extent, TARGET),
            |raw| {
                renderer.render_with_projection(
                    state,
                    &mut UiRenderPass::new(raw, extent),
                    projection,
                )
            },
        )
        .unwrap();
        read_pixels(device, queue.submit([encoder.finish()]), &readback)
    };

    let sdf = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Sdf,
    );
    assert_eq!((sdf.atlas_pages, sdf.atlas_bytes), (1, sdf_bytes));
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    let first = render_sandbox(&renderer, &state);
    assert!(first.iter().filter(|pixel| pixel[3] == 255).count() > 500);

    // Switching Sdf -> Mtsdf on a peerless single-page sandbox must roll back cleanly on
    // preflight failure, then succeed on the very first valid frame with zero deferrals.
    assert_eq!(render_sandbox(&renderer, &state), first);
    let mut failing = DrawList::new();
    failing.push_glyph_run(
        &[
            glyph(LATIN, 0, 'T', 48, 150.0, 82.0),
            glyph(LATIN, 99, 'E', 48, 180.0, 82.0),
        ],
        Color::WHITE,
    );
    assert!(matches!(
        renderer.prepare_with(
            &mut state,
            queue,
            &failing,
            TARGET,
            world,
            fret_wgpu::PrepareConfig::new()
                .with_fonts(&fonts)
                .with_distance_field_mode(DistanceFieldMode::Mtsdf)
        ),
        Err(RenderError::MissingFont(99))
    ));
    assert_eq!(render_sandbox(&renderer, &state), first);

    let mtsdf = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Mtsdf,
    );
    assert_eq!(
        (
            mtsdf.atlas_pages,
            mtsdf.atlas_bytes,
            mtsdf.deferred_glyph_rasters,
            mtsdf.atlas_rasterizations
        ),
        (1, 4 * sdf_bytes, 0, 1)
    );
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    let multi = render_sandbox(&renderer, &state);
    assert!(multi.iter().filter(|pixel| pixel[3] == 255).count() > 500);
    assert_ne!(multi, first);

    // Switching back Mtsdf -> Sdf on the same peerless sandbox must also complete on frame 1.
    assert_eq!(render_sandbox(&renderer, &state), multi);
    let restored = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Sdf,
    );
    assert_eq!(
        (
            restored.atlas_pages,
            restored.atlas_bytes,
            restored.deferred_glyph_rasters,
            restored.atlas_rasterizations
        ),
        (1, sdf_bytes, 0, 1)
    );
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    assert_eq!(render_sandbox(&renderer, &state), first);

    // An active unsubmitted GPU recording still holds the retired page under AwaitingSubmit
    // (never PinnedByPeer) until submission completes, then recovers on the next frame.
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.test.plan40_sandbox_inflight"),
    });
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(extent, TARGET),
        |raw| {
            renderer.render_with_projection(&state, &mut UiRenderPass::new(raw, extent), projection)
        },
    )
    .unwrap();
    let blocked = renderer
        .prepare_with(
            &mut state,
            queue,
            &list,
            TARGET,
            world,
            fret_wgpu::PrepareConfig::new()
                .with_fonts(&fonts)
                .with_distance_field_mode(DistanceFieldMode::Mtsdf),
        )
        .unwrap();
    assert_eq!(
        (
            blocked.atlas_pages,
            blocked.atlas_bytes,
            blocked.deferred_glyph_rasters
        ),
        (1, sdf_bytes, 1)
    );
    assert_eq!(
        state.glyph_atlas_pressure(),
        GlyphAtlasPressure::AwaitingSubmit
    );
    let inflight_pixels: Vec<Pixel> =
        read_pixels(device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(inflight_pixels, first);

    let recovered = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Mtsdf,
    );
    assert_eq!(
        (
            recovered.atlas_pages,
            recovered.atlas_bytes,
            recovered.deferred_glyph_rasters,
            recovered.atlas_rasterizations
        ),
        (1, 4 * sdf_bytes, 0, 1)
    );
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    assert_eq!(render_sandbox(&renderer, &state), multi);

    let error = pollster::block_on(validation.pop());
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn mtsdf_uses_analytic_stroke_and_retains_bold_and_bitmap_fallbacks() {
    let gpu = headless_gpu();
    let (adapter, device, _) = &gpu;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let emoji = font_test_data::CBDT;
    let fonts = font_resolver(|id| match id {
        0 => Some(source(LATIN)),
        1 => Some(FontSource {
            embolden: true,
            ..source(LATIN)
        }),
        2 => Some(source(emoji)),
        3 => Some(source(font_test_data::EMBEDDED_BITMAPS)),
        _ => None,
    });
    let mut list = DrawList::new();
    let stroked = list.append_glyphs_at(&[glyph(LATIN, 0, 'E', 48, 42.0, 80.0)], [0.0; 2]);
    list.push_glyph_pass(stroked, Color::WHITE, [0.0; 2], 2.0);
    list.push_glyph_run(
        &[
            glyph(LATIN, 1, 'H', 48, 103.0, 80.0),
            glyph(emoji, 2, '😀', 36, 167.0, 80.0),
            PositionedGlyph {
                key: GlyphKey {
                    font_id: 3,
                    glyph_id: 1,
                    size_px_q4: 28 * 16,
                },
                x: 227.0,
                y: 80.0,
            },
        ],
        Color::WHITE,
    );
    let world = surface(1.0, 0.35);
    let camera = camera(5.0);
    prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Sdf,
    );
    let baseline = render_gpu(&gpu, &renderer, &state, camera);
    let stats = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Mtsdf,
    );
    assert_eq!(
        stats.atlas_pages, 4,
        "both distances, color strike and mask strike"
    );
    let fallback = render_gpu(&gpu, &renderer, &state, camera);
    // Only the stroked E moves from raster stroke to an analytic outer ring.
    let projected = Homography2d::from_mat4_z0(world.world_clip_matrix(camera).unwrap());
    let boundary = project(projected, [95.0, 65.0])[0] as usize;
    let changed = fallback
        .iter()
        .zip(&baseline)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i % SIZE[0] as usize)
        .collect::<Vec<_>>();
    assert!(
        !changed.is_empty() && changed.iter().all(|&x| x < boundary),
        "only the analytic stroke may differ"
    );
    assert!(
        fallback
            .iter()
            .any(|&[r, g, b, a]| a > 200 && r.max(g).max(b) - r.min(g).min(b) > 40)
    );
    let clip = Homography2d::from_mat4_z0(world.world_clip_matrix(camera).unwrap());
    for pair in [40.0, 95.0, 154.0, 217.0, 300.0].windows(2) {
        let [start, end] = [pair[0], pair[1]].map(|x| project(clip, [x, 65.0])[0] as usize);
        assert!(
            fallback
                .as_chunks::<{ SIZE[0] as usize }>()
                .0
                .iter()
                .any(|row| row[start..end].iter().any(|pixel| pixel[3] >= 192)),
            "no ink in {pair:?}"
        );
    }
    state.purge_vram();
    let max_bytes = u64::from(4.min(device.limits().max_texture_array_layers)) * 4 * 14 * 14;
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, max_bytes));
    list.clear();
    list.push_glyph_run(&[glyph(LATIN, 0, 'T', 48, 121.0, 80.0)], Color::WHITE);
    let coverage = prepare(
        &gpu,
        &mut renderer,
        &mut state,
        &list,
        world,
        &fonts,
        DistanceFieldMode::Mtsdf,
    );
    assert_eq!(coverage.atlas_pages, 1);
    assert!(coverage.atlas_bytes <= max_bytes);
    let image = render_gpu(&gpu, &renderer, &state, camera);
    assert!(image.iter().filter(|pixel| pixel[3] >= 192).count() > 2000);
    let error = pollster::block_on(validation.pop());
    assert!(error.is_none(), "{error:?}");
}

// The bundled CJK subset supplies 国. Define the five strokes of 永 as a portable
// TrueType fixture for the same atlas and software rendering paths.
fn yong_fixture() -> Vec<u8> {
    let contours: [&[[i16; 2]]; 5] = [
        &[[438, 810], [471, 868], [610, 804], [579, 746]],
        &[
            [334, 721],
            [595, 721],
            [595, 181],
            [574, 109],
            [526, 63],
            [375, 64],
            [356, 145],
            [476, 143],
            [505, 169],
            [505, 641],
            [334, 641],
        ],
        &[
            [139, 540],
            [407, 540],
            [402, 482],
            [305, 300],
            [223, 212],
            [116, 142],
            [65, 213],
            [170, 286],
            [254, 378],
            [302, 461],
            [139, 461],
        ],
        &[
            [565, 465],
            [695, 550],
            [784, 625],
            [837, 562],
            [755, 478],
            [609, 389],
        ],
        &[
            [571, 501],
            [631, 345],
            [759, 218],
            [931, 151],
            [880, 63],
            [742, 134],
            [616, 234],
            [555, 350],
            [516, 460],
        ],
    ];
    let bounds = [65_i16, 63, 931, 868];
    let mut outline = BeBuffer::new().push(contours.len() as i16).extend(bounds);
    let mut points = 0;
    for contour in contours {
        points += contour.len();
        outline = outline.push((points - 1) as u16);
    }
    outline = outline
        .push(0_u16)
        .extend(std::iter::repeat_n(1_u8, points));
    for axis in 0..2 {
        let mut previous = 0;
        for point in contours.into_iter().flatten() {
            let coordinate = point[axis];
            outline = outline.push(coordinate - previous);
            previous = coordinate;
        }
    }
    let mut glyf = outline.as_slice().to_vec();
    glyf.resize(glyf.len().next_multiple_of(2), 0);
    let loca = BeBuffer::new().extend([0_u16, 0, (glyf.len() / 2) as u16]);
    let cmap = BeBuffer::new()
        .extend([0_u16, 1, 3, 10])
        .push(12_u32)
        .extend([12_u16, 0])
        .extend([28_u32, 0, 1, u32::from('永'), u32::from('永'), 1]);
    let head = BeBuffer::new()
        .extend([0x0001_0000_u32, 0, 0, 0x5f0f_3cf5])
        .extend([0_u16, 1000])
        .extend([0_u32; 4])
        .extend(bounds)
        .extend([0_u16, 8, 2, 0, 0]);
    let hhea = BeBuffer::new()
        .push(0x0001_0000_u32)
        .extend([900_i16, -100, 0, 1000, 0, 0, 931, 1])
        .extend([0_u16; 7])
        .push(2_u16);
    let hmtx = BeBuffer::new().extend([1000_u16, 0, 1000, 65]);
    let maxp = BeBuffer::new()
        .push(0x0001_0000_u32)
        .extend([2_u16, points as u16, contours.len() as u16])
        .extend([0_u16; 11]);

    let tables = [
        (b"cmap", cmap.as_slice()),
        (b"glyf", glyf.as_slice()),
        (b"head", head.as_slice()),
        (b"hhea", hhea.as_slice()),
        (b"hmtx", hmtx.as_slice()),
        (b"loca", loca.as_slice()),
        (b"maxp", maxp.as_slice()),
    ];
    let mut directory =
        BeBuffer::new()
            .push(0x0001_0000_u32)
            .extend([tables.len() as u16, 64, 2, 48]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in tables {
        directory = directory
            .extend(*tag)
            .extend([0_u32, offset as u32, data.len() as u32]);
        offset += data.len().next_multiple_of(4);
    }
    let mut font = directory.as_slice().to_vec();
    for (_, data) in tables {
        font.extend_from_slice(data);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    font
}
