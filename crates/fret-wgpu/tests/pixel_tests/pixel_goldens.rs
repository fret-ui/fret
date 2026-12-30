#![cfg(not(target_arch = "wasm32"))]

#[path = "../support/reclamation.rs"]
mod reclamation;

use crate::gpu_harness::{
    self, GpuContext, OffscreenTarget, headless_gpu, read_pixels, record_offscreen,
};
use fret_render::{
    Color, DrawList, FontSource, GlyphKey, PositionedGlyph, UiSurface, font_resolver,
};
use fret_wgpu::{
    BatchBreakReason, FrameStats, PassTargetKey, RecordStats, UiPassState, WgpuUiRenderer,
};
use skrifa::{FontRef, MetadataProvider};

const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const CJK: &[u8] = include_bytes!("../fixtures/atlas_cjk.otf");

fn font(id: u32) -> FontSource<'static> {
    FontSource {
        data: match id {
            0..=3 => font_test_data::AHEM,
            4 => CJK,
            5 => font_test_data::CBDT,
            6 => font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS,
            _ => ttf_noto_sans::REGULAR,
        },
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    }
}

fn glyph(font_id: u32, ch: char, size: u16, x: f32, y: f32) -> PositionedGlyph {
    let face = FontRef::from_index(font(font_id).data, 0).unwrap();
    PositionedGlyph {
        key: GlyphKey {
            font_id,
            glyph_id: face.charmap().map(ch).unwrap().to_u32() as u16,
            size_px_q4: size * 16,
        },
        x,
        y,
    }
}

fn prepare(
    renderer: &mut WgpuUiRenderer,
    state: &mut UiPassState,
    queue: &wgpu::Queue,
    list: &DrawList,
    [width, height]: [u32; 2],
    scale_factor: f32,
) -> FrameStats {
    let surface = UiSurface::Offscreen {
        width: width as f32 / scale_factor,
        height: height as f32 / scale_factor,
        scale_factor,
    };
    renderer
        .prepare_with_resolver(
            state,
            queue,
            list,
            TARGET,
            surface,
            &font_resolver(|id| Some(font(id))),
        )
        .unwrap()
}

fn render(
    gpu: &GpuContext,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    size: [u32; 2],
) -> (Vec<[u8; 4]>, RecordStats) {
    let (_, device, queue) = gpu;
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut stats = RecordStats::default();
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(size, TARGET),
        |pass| {
            let mut ui = fret_wgpu::UiRenderPass::new(pass, size);
            renderer.render_screen(state, &mut ui)?;
            stats = ui.stats();
            Ok::<_, fret_wgpu::RenderError>(())
        },
    )
    .unwrap();
    (
        read_pixels(device, queue.submit([encoder.finish()]), &readback),
        stats,
    )
}

fn assert_pixels(actual: &[[u8; 4]], expected: &[[u8; 4]]) {
    assert_eq!(actual.len(), expected.len());
    assert!(actual.iter().any(|pixel| pixel[3] > 0));
    if let Some(index) = actual.iter().zip(expected).position(|(a, b)| a != b) {
        panic!(
            "pixel {index}: {:?} != {:?}",
            actual[index], expected[index]
        );
    }
}

#[test]
fn alternating_font_sets_keep_the_recent_tiles_on_each_page() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_sandbox_pass_state(Default::default());
    let mut list = DrawList::new();
    let size = [1024; 2];
    let square = |index: u32| {
        glyph(
            index / 16,
            char::from(b'A' + (index % 16) as u8),
            120,
            (index % 8 * 128) as f32,
            (index / 8 * 128 + 102) as f32,
        )
    };
    // Publish each page before filling its 4x4 grid of padded 122px cells. Two shared faces stay visible while
    // the other two alternate, each with twelve hot letters and four changing cells.
    for start in [0, 16, 32, 48] {
        list.clear();
        list.push_glyph_run(&[square(start)], Color::WHITE);
        prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
        list.clear();
        list.push_glyph_run(
            &(start..start + 16).map(square).collect::<Vec<_>>(),
            Color::WHITE,
        );
        let seed = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
        assert_eq!(seed.glyph_evictions, 0);
        assert_eq!(seed.glyph_instances, 16);
    }
    for frame in 0..10 {
        list.clear();
        let start = (frame % 2) * 16;
        let mut run = Vec::new();
        if frame >= 2 {
            for offset in 0..4 {
                let ch = char::from_u32(0x5100 + frame * 4 + offset).unwrap();
                let cell = square(start + 12 + offset);
                run.push(glyph(4, ch, 110, cell.x, cell.y + 6.0));
            }
        }
        run.extend((start..start + 12).chain(32..64).map(square));
        list.push_glyph_run(&run, Color::WHITE);
        let stats = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
        eprintln!(
            "switch {frame} rasters {} uploads {} evictions {} deferred {} draws {}",
            stats.atlas_rasterizations,
            stats.atlas_upload_bytes,
            stats.glyph_evictions,
            stats.deferred_glyph_rasters,
            stats.draw_calls
        );
        assert_eq!(stats.glyph_instances as usize, run.len());
        assert_eq!(stats.atlas_pages, 4);
        assert!(stats.atlas_bytes <= 4 * 1024 * 1024);
        assert_eq!(stats.deferred_glyph_rasters, 0);
        let (pixels, record) = render(&gpu, &renderer, &state, size);
        assert_eq!(record.draw_calls, 3);
        assert_eq!(record.bind_group_updates, [1, 3, 0, 0, 0, 0, 0, 0]);
        assert_eq!(record.pipeline_updates, 1);
        assert_eq!(
            stats
                .batch_breaks
                .count(BatchBreakReason::TextureOrAtlasPage),
            2
        );
        if frame < 2 {
            assert_eq!(stats.atlas_rasterizations, 0);
            continue;
        }
        // Whole-page recycling measured 16 rasters and over 222,000 bytes
        // per switch. Only the four changing glyphs should cost work.
        assert_eq!((stats.glyph_evictions, stats.reclaimed_tiles), (1, 4));
        assert_eq!(stats.atlas_rasterizations, 4);
        assert!((1..=4 * 122 * 122).contains(&stats.atlas_upload_bytes));
        renderer.clear_glyph_atlas();
        let mut cold = renderer.create_pass_state();
        let reference = prepare(&mut renderer, &mut cold, &gpu.2, &list, size, 1.0);
        assert_eq!(reference.glyph_instances, stats.glyph_instances);
        assert_eq!(reference.atlas_rasterizations, stats.glyph_instances);
        let expected = render(&gpu, &renderer, &cold, size).0;
        assert_pixels(&pixels, &expected);
        if frame == 9 {
            gpu_harness::capture_artifact("switch.png", size, &pixels);
            gpu_harness::capture_artifact("cold.png", size, &expected);
            let diff: Vec<_> = pixels
                .iter()
                .zip(&expected)
                .map(|(a, b)| {
                    let delta = gpu_harness::channel_deltas(*a, *b)
                        .into_iter()
                        .max()
                        .unwrap();
                    [delta, delta, delta, 255]
                })
                .collect();
            gpu_harness::capture_artifact("diff.png", size, &diff);
        }
    }
}

fn inset_clip(list: &mut DrawList, width: f32, height: f32) {
    use fret_render::{ClipBox, ClipShape, DrawCmd, Rect};
    list.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::new(
        Rect::new(1.0, 1.0, width - 2.0, height - 2.0),
        Default::default(),
    ))));
}

#[test]
fn mixed_scripts_at_four_scales_match_explicit_scissors() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_sandbox_pass_state(Default::default());
    let mut list = DrawList::new();
    // Positioned Hebrew glyphs run right to left, interleaved with color and mask glyphs.
    let run = [
        glyph(7, 'A', 24, 8.0, 36.0),
        glyph(5, '😀', 24, 40.0, 36.0),
        glyph(4, '中', 24, 80.0, 36.0),
        glyph(6, 'ב', 24, 156.0, 36.0),
        glyph(6, 'ד', 24, 128.0, 36.0),
        glyph(5, '😀', 24, 188.0, 36.0),
        glyph(7, 'F', 24, 228.0, 36.0),
    ];
    for percent in [100, 125, 150, 200] {
        let scale = percent as f32 / 100.0;
        let size = [256, 64].map(|axis| axis * percent / 100);
        let scaled = run.map(|mut glyph| {
            glyph.key.size_px_q4 = (24 * 16 * percent / 100) as u16;
            glyph
        });
        list.clear();
        list.push_glyph_run(&scaled, Color::WHITE);
        let mut clipped = DrawList::new();
        inset_clip(&mut clipped, 256.0, 64.0);
        clipped.push_glyph_run(&scaled, Color::WHITE);
        clipped.push(fret_render::DrawCmd::PopClip);
        let stats = prepare(&mut renderer, &mut state, &gpu.2, &list, size, scale);
        let (pixels, record) = render(&gpu, &renderer, &state, size);
        let mut baseline = renderer.create_sandbox_pass_state(Default::default());
        let control = prepare(&mut renderer, &mut baseline, &gpu.2, &clipped, size, scale);
        let (expected, before) = render(&gpu, &renderer, &baseline, size);
        eprintln!("{percent}% {stats:?} {record:?} explicit scissors {before:?}");
        assert_eq!(stats.glyph_instances, run.len() as u32);
        assert_eq!(stats.atlas_pages, 2);
        assert!(stats.atlas_bytes <= 4 * 1024 * 1024);
        assert!(stats.atlas_rasterizations > 0 && stats.atlas_upload_bytes > 0);
        assert_eq!(
            (stats.glyph_evictions, stats.deferred_glyph_rasters),
            (0, 0)
        );
        assert_eq!(
            control
                .batch_breaks
                .count(BatchBreakReason::HardwareScissor),
            6
        );
        assert!(record.draw_calls < before.draw_calls);
        assert!(record.bind_group_updates[1] < before.bind_group_updates[1]);
        assert_eq!(record.pipeline_updates, 1);
        assert_pixels(&pixels, &expected);
        gpu_harness::capture_artifact(&format!("mixed-{percent}.png"), size, &pixels);
        let warm = || {
            let hit = prepare(&mut renderer, &mut state, &gpu.2, &list, size, scale);
            assert_eq!(
                (
                    hit.atlas_rasterizations,
                    hit.atlas_upload_bytes,
                    hit.reclaimed_tiles
                ),
                (0, 0, 0)
            );
        };
        let allocations = allocation_counter::measure(warm);
        assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
    }
}

#[test]
fn sprite_atlases_preserve_blending_and_reuse_the_bound_texture() {
    use fret_render::{DrawCmd, Rect, TextureId, UvRect};
    use fret_wgpu::{TextureSamplerDesc, upload_srgb_sprite};
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    for (id, color) in [(1, [200, 0, 0, 160]), (2, [0, 200, 80, 192])] {
        let desc = upload_srgb_sprite(
            &gpu.1,
            &gpu.2,
            None,
            [1, 1],
            &[&color],
            TextureSamplerDesc::LINEAR,
        )
        .unwrap();
        renderer
            .register_external_texture(TextureId(id), desc)
            .unwrap();
    }
    let scene = |clipped| {
        let mut list = DrawList::new();
        if clipped {
            inset_clip(&mut list, 256.0, 64.0);
        }
        for i in 0..8 {
            let rect = Rect::new(4.0 + 30.0 * i as f32, 6.0, 24.0, 24.0);
            list.push_sprite(
                rect,
                TextureId(1 + i % 2),
                UvRect::FULL,
                Color::WHITE,
                Default::default(),
            );
        }
        // Overlap forces both pipelines to consume the same texture consecutively.
        let bounds = Rect::new(214.0, 6.0, 24.0, 24.0);
        list.push_external_texture(
            bounds,
            TextureId(2),
            UvRect::FULL,
            Color::WHITE,
            Default::default(),
        );
        if clipped {
            list.push(DrawCmd::PopClip);
        }
        list
    };
    let mut state = renderer.create_sandbox_pass_state(Default::default());
    let size = [256, 64];
    let control = prepare(&mut renderer, &mut state, &gpu.2, &scene(true), size, 1.0);
    let (expected, before) = render(&gpu, &renderer, &state, size);
    let stats = prepare(&mut renderer, &mut state, &gpu.2, &scene(false), size, 1.0);
    let (pixels, after) = render(&gpu, &renderer, &state, size);
    eprintln!("sprites {before:?} -> {after:?}");
    assert_pixels(&pixels, &expected);
    assert_eq!(
        control
            .batch_breaks
            .count(BatchBreakReason::HardwareScissor),
        7
    );
    assert_eq!(
        stats.batch_breaks.count(BatchBreakReason::HardwareScissor),
        0
    );
    assert_eq!(
        stats
            .batch_breaks
            .count(BatchBreakReason::TextureOrAtlasPage),
        1
    );
    assert_eq!(stats.batch_breaks.count(BatchBreakReason::PipelineKind), 1);
    assert_eq!((before.draw_calls, after.draw_calls), (9, 3));
    assert_eq!(after.bind_group_updates, [1, 2, 0, 0, 0, 0, 0, 0]);
    assert_eq!((after.pipeline_updates, after.scissor_updates), (2, 0));
    gpu_harness::capture_artifact("sprites.png", size, &pixels);
}

#[test]
fn translated_rows_and_status_labels_preserve_batches() {
    use fret_render::{Affine2d, DrawCmd, Rect};
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_pass_state();
    let mut check = |name, list: &DrawList, size, quads, glyphs, limit| {
        let stats = prepare(&mut renderer, &mut state, &gpu.2, list, size, 1.);
        assert_eq!(
            (stats.quad_instances, stats.glyph_instances),
            (quads, glyphs)
        );
        assert_eq!(
            stats.batch_breaks.count(BatchBreakReason::TransformChange),
            0
        );
        assert!(
            stats.draw_calls <= limit,
            "{name} prepared {} draws",
            stats.draw_calls
        );
        let (pixels, record) = render(&gpu, &renderer, &state, size);
        assert!((1..=u64::from(limit)).contains(&record.draw_calls));
        assert!(pixels.iter().any(|pixel| pixel[0] == 255));
        gpu_harness::capture_artifact(name, size, &pixels);
        pixels
    };
    let mut list = DrawList::new();
    let row_text =
        [('I', 12.), ('D', 18.), ('4', 34.), ('2', 44.)].map(|(ch, x)| glyph(7, ch, 14, x, 17.));
    for i in 0..40 {
        list.push_transform(Affine2d::translation([0., i as f32 * 24.]).matrix());
        list.push_quad(
            Rect::new(0., 0., 200., 23.),
            Color::from_linear(0.04, 0.1, 0.18, 1.),
            Default::default(),
            1.,
            Default::default(),
        );
        list.push_glyph_run(&row_text, Color::WHITE);
        list.push(DrawCmd::PopTransform);
    }
    let rows = check("translated-rows.png", &list, [200, 960], 40, 160, 2);
    let last = &rows[936 * 200..];
    assert_ne!(last[10 * 200 + 100], last[23 * 200 + 100]);
    assert!(last.iter().any(|pixel| pixel[0] == 255));

    let damage = [
        glyph(7, '-', 16, 0., 18.),
        glyph(7, '2', 16, 7., 18.),
        glyph(7, '4', 16, 17., 18.),
    ];
    let mut previous = None;
    for tick in 0..2 {
        list.clear();
        for i in 0..40 {
            let y = 6. + i as f32 * 12.;
            for (width, color) in [
                (120., Color::from_linear(0.04, 0.1, 0.18, 1.)),
                (
                    30. + (i * 17 % 90) as f32,
                    Color::from_linear(0.05, 0.65, 0.38, 1.),
                ),
            ] {
                list.push_quad(
                    Rect::new(6., y, width, 8.),
                    color,
                    Default::default(),
                    1.,
                    Default::default(),
                );
            }
        }
        let seconds = tick as f32 / 120.;
        for i in 0..128 {
            let x = 150. + (i % 8) as f32 * 48.;
            let y = 6. + (i / 8) as f32 * 30. - seconds * 120.;
            list.push_transform(Affine2d::translation([x, y]).matrix());
            list.push_glyph_run(&damage, Color::WHITE);
            list.push(DrawCmd::PopTransform);
        }
        let pixels = check("status-and-damage.png", &list, [534, 488], 80, 384, 3);
        if let Some(first) = previous {
            assert!(first != pixels, "damage labels did not move");
        }
        previous = Some(pixels);
    }
}
