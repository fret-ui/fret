#![cfg(all(feature = "vello", not(target_arch = "wasm32")))]

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use fret_cpu::{CpuFrameStats, CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{
    Color, DamageRegion, DrawCmd, DrawList, GlyphRunSource, Icon, IconPath, IconStyle, Rect,
    TextureId, UiSurface, font_resolver,
};
use fret_wgpu::{
    FrameStats, PassTargetKey, UiPassState, UiRenderPass, VelloLayerId, VelloLayerOptions,
    VelloLayerRenderer, WgpuUiRenderer,
    test_support::{
        GpuContext, channel_deltas, copy_pixels, headless_gpu, read_pixels, texture,
        wait_for_submission,
    },
    vello_layer::vello_gpu::{
        Scene, TextureBindings,
        color::{AlphaColor, LinearSrgb, Srgb},
        kurbo::{Affine, BezPath},
        peniko::Fill,
    },
};

const SIZE: [u32; 2] = [512, 256];
const PIXEL_COUNT: usize = (SIZE[0] * SIZE[1]) as usize;
const CELL: u32 = 64;
const ICON_COUNT: usize = PIXEL_COUNT / (CELL * CELL) as usize;
const MARKS: [(&str, IconStyle, [u8; 4]); 2] = [
    (
        "M8 8H56V56H8Z M20 20H44V44H20Z",
        IconStyle::EvenOddFill,
        [224, 96, 64, 255],
    ),
    (
        "M32 8C45 8 56 19 56 32S45 56 32 56 8 45 8 32 19 8 32 8Z",
        IconStyle::Fill,
        [64, 176, 240, 255],
    ),
];
const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
const LAYER: VelloLayerId = VelloLayerId(1);
const LAYER_TEXTURE: TextureId = TextureId(1);
const WARMUP_FRAMES: u64 = 4;
const SAMPLES: usize = 21;

fn cells() -> impl Iterator<Item = (u32, u32, usize)> {
    (0..SIZE[1] / CELL).flat_map(|row| {
        (0..SIZE[0] / CELL)
            .map(move |column| (column * CELL, row * CELL, ((column + row) % 2) as usize))
    })
}

fn vector_draw_list() -> DrawList {
    let view_box = Rect::new(0.0, 0.0, CELL as f32, CELL as f32);
    let icons = MARKS.map(|(data, style, [r, g, b, a])| {
        let icon = Icon::new([IconPath::new(data, style)]).with_view_box(view_box);
        (icon, Color::from_srgb8(r, g, b, a))
    });
    let mut list = DrawList::new();
    for (x, y, index) in cells() {
        let (icon, color) = &icons[index];
        list.push_icon(icon, view_box.translated([x as f32, y as f32]), *color);
    }
    list
}

fn parse_paths(list: &DrawList) -> HashMap<&str, BezPath> {
    let mut paths = HashMap::new();
    for path in list.icons().iter().flat_map(Icon::paths) {
        paths.entry(path.data.as_ref()).or_insert_with(|| {
            BezPath::from_svg(&path.data).expect("fixture contains valid SVG path data")
        });
    }
    paths
}

// The fixture uses translated, single-path fills. Prepare Vello from the same
// command stream and icon assets that fret-cpu replays.
fn encode_scene(scene: &mut Scene, list: &DrawList, paths: &HashMap<&str, BezPath>) {
    scene.reset();
    for command in list.commands() {
        let DrawCmd::GlyphRun {
            source: GlyphRunSource::Icon { index, bounds },
            color,
            ..
        } = command
        else {
            panic!("expected an icon command, got {command:?}");
        };
        let icon = &list.icons()[*index as usize];
        let path = &icon.paths()[0];
        scene.set_transform(Affine::translate((
            f64::from(bounds.x),
            f64::from(bounds.y),
        )));
        scene.set_fill_rule(match path.style {
            IconStyle::Fill => Fill::NonZero,
            IconStyle::EvenOddFill => Fill::EvenOdd,
            IconStyle::Stroke { .. } => panic!("expected a filled path"),
        });
        scene.set_paint(AlphaColor::<LinearSrgb>::new(color.to_array()).convert::<Srgb>());
        scene.fill_path(&paths[path.data.as_ref()]);
    }
}

fn render_cpu(
    renderer: &mut CpuUiRenderer,
    list: &DrawList,
    pixels: &mut [[u8; 4]],
) -> CpuFrameStats {
    renderer
        .render(
            list,
            CpuTarget {
                pixels: pixels.as_flattened_mut(),
                width: SIZE[0],
                height: SIZE[1],
                stride: SIZE[0] as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .expect("render vector DrawList with fret-cpu")
}

#[derive(Debug)]
struct VelloOffscreen<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    layers: VelloLayerRenderer,
    scene: Scene,
    bindings: TextureBindings,
    ui: WgpuUiRenderer,
    state: UiPassState,
    composite: DrawList,
    target: wgpu::Texture,
    view: wgpu::TextureView,
}

impl<'a> VelloOffscreen<'a> {
    fn new((adapter, device, queue): &'a GpuContext) -> Self {
        let target = texture(
            device,
            SIZE[0],
            SIZE[1],
            TARGET.color_format(),
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let ui = WgpuUiRenderer::new(device, adapter).expect("create offscreen UI renderer");
        Self {
            device,
            queue,
            layers: VelloLayerRenderer::new(device, queue),
            scene: Scene::new(SIZE[0] as u16, SIZE[1] as u16),
            bindings: TextureBindings::new(),
            state: ui.create_pass_state(),
            ui,
            composite: DrawList::new(),
            view: target.create_view(&Default::default()),
            target,
        }
    }

    fn render(
        &mut self,
        list: &DrawList,
        paths: &HashMap<&str, BezPath>,
        revision: u64,
    ) -> FrameStats {
        encode_scene(&mut self.scene, list, paths);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Vector calibration frame"),
            });
        let mut prepass = self.layers.begin_prepass();
        let resized = prepass
            .render(
                &mut encoder,
                LAYER,
                revision,
                &self.scene,
                &self.bindings,
                VelloLayerOptions::default(),
            )
            .expect("encode sparse-strip Vello layer");
        let [width, height] = SIZE.map(|side| side as f32);
        if resized {
            self.composite.clear();
            self.composite.push_external_texture(
                Rect::new(0.0, 0.0, width, height),
                LAYER_TEXTURE,
                prepass.uv_rect(LAYER).expect("Vello layer UV rectangle"),
                Color::WHITE,
                Default::default(),
            );
        }
        let mut registry = self.ui.texture_transaction();
        let staged = prepass
            .stage_registry(|_, desc| registry.stage(LAYER_TEXTURE, desc))
            .expect("stage the Vello layer's sampled view");
        let stats = registry
            .prepare(
                &mut self.state,
                self.queue,
                &self.composite,
                TARGET,
                UiSurface::Offscreen {
                    width,
                    height,
                    scale_factor: 1.0,
                },
            )
            .expect("prepare Vello layer composition");
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Vector calibration composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            registry
                .render_screen(&self.state, &mut UiRenderPass::new(&mut pass, SIZE))
                .expect("draw Vello layer into the offscreen target");
        }
        let submission = self.queue.submit([encoder.finish()]);
        staged.submitted(&submission);
        registry
            .submitted(&submission)
            .expect("publish the submitted layer view");
        wait_for_submission(self.device, submission);
        stats
    }

    fn read_pixels(&self) -> Vec<[u8; 4]> {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Vector calibration readback"),
            });
        let readback = copy_pixels(self.device, &mut encoder, &self.target);
        read_pixels(
            self.device,
            self.queue.submit([encoder.finish()]),
            &readback,
        )
    }
}

fn assert_fixture_pixels(label: &str, pixels: &[[u8; 4]]) {
    for (x, y, index) in cells() {
        let samples = if index == 0 {
            [(12, 12, MARKS[index].2), (32, 32, [0; 4])]
        } else {
            [(32, 32, MARKS[index].2), (12, 12, [0; 4])]
        };
        for (dx, dy, expected) in samples {
            let actual = pixels[((y + dy) * SIZE[0] + x + dx) as usize];
            assert!(
                channel_deltas(actual, expected)
                    .into_iter()
                    .all(|delta| delta <= 2),
                "{label} at ({}, {}): {actual:?}, expected {expected:?}",
                x + dx,
                y + dy,
            );
        }
    }
}

fn median_us(samples: &mut [Duration; SAMPLES]) -> f64 {
    samples.sort_unstable();
    samples[SAMPLES / 2].as_secs_f64() * 1e6
}

#[test]
fn vector_backend_calibration() {
    let list = vector_draw_list();
    let paths = parse_paths(&list);
    assert_eq!(list.commands().len(), ICON_COUNT);
    assert_eq!(paths.len(), MARKS.len());
    let context = headless_gpu();
    let mut vello = VelloOffscreen::new(&context);
    let mut cpu = CpuUiRenderer::new();
    let mut cpu_pixels = vec![[0; 4]; PIXEL_COUNT];

    let cpu_stats = render_cpu(&mut cpu, &list, &mut cpu_pixels);
    let vello_stats = vello.render(&list, &paths, 1);
    let gpu_pixels = vello.read_pixels();
    assert_eq!(cpu_stats.commands_drawn, ICON_COUNT);
    assert_eq!(cpu_stats.pixels_touched, PIXEL_COUNT);
    assert_eq!(cpu_stats.missing_glyphs, 0);
    assert_eq!(vello_stats.external_textures, 1);
    assert_eq!(vello_stats.draw_calls, 1);
    assert_fixture_pixels("fret-cpu", &cpu_pixels);
    assert_fixture_pixels("vello_gpu", &gpu_pixels);
    let alpha_delta_sum: u64 = cpu_pixels
        .iter()
        .zip(&gpu_pixels)
        .map(|(cpu, gpu)| u64::from(cpu[3].abs_diff(gpu[3])))
        .sum();
    let alpha_mae = alpha_delta_sum as f64 / PIXEL_COUNT as f64;
    // Allow different edge coverage from the two path rasterizers.
    assert!(alpha_mae <= 2.0, "mean alpha delta was {alpha_mae:.4} LSB");

    let first_cpu_pixels = cpu_pixels.clone();
    assert_eq!(render_cpu(&mut cpu, &list, &mut cpu_pixels), cpu_stats);
    assert!(
        cpu_pixels == first_cpu_pixels,
        "CPU pixels changed on redraw"
    );
    vello.render(&list, &paths, 2);
    assert!(
        vello.read_pixels() == gpu_pixels,
        "GPU pixels changed on redraw"
    );

    let layer = vello
        .layers
        .external_texture(LAYER)
        .expect("submitted Vello layer");
    let [layer_width, layer_height] = [layer.texture().width(), layer.texture().height()];
    let layer_bytes = u64::from(layer_width) * u64::from(layer_height) * 4;
    eprintln!(
        "vector_backend_calibration size={}x{} path_draws={ICON_COUNT} unique_paths={} cpu_pixels_touched={} vello_composite_draws={} vello_output_bytes={layer_bytes} alpha_mae_lsb={alpha_mae:.4}",
        SIZE[0],
        SIZE[1],
        paths.len(),
        cpu_stats.pixels_touched,
        vello_stats.draw_calls,
    );

    // Time complete redraws on warm renderers. Change the Vello revision each
    // frame to rerun sparse strips. Scene encoding, composition, submission and
    // queue completion are timed, while pixel readback and SVG parsing are excluded.
    for revision in 3..(3 + WARMUP_FRAMES) {
        render_cpu(&mut cpu, &list, &mut cpu_pixels);
        vello.render(&list, &paths, revision);
    }
    let mut cpu_samples = [Duration::ZERO; SAMPLES];
    let mut vello_samples = [Duration::ZERO; SAMPLES];
    for (sample, (cpu_time, vello_time)) in
        cpu_samples.iter_mut().zip(&mut vello_samples).enumerate()
    {
        let start = Instant::now();
        std::hint::black_box(render_cpu(&mut cpu, &list, &mut cpu_pixels));
        *cpu_time = start.elapsed();
        let start = Instant::now();
        std::hint::black_box(vello.render(&list, &paths, 3 + WARMUP_FRAMES + sample as u64));
        *vello_time = start.elapsed();
    }
    eprintln!(
        "vector_backend_benchmark samples={SAMPLES} warmup_frames={WARMUP_FRAMES} cpu_threads=1 cpu_full_redraw_median_us={:.2} vello_composited_redraw_median_us={:.2}",
        median_us(&mut cpu_samples),
        median_us(&mut vello_samples),
    );
}
