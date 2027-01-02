use super::*;
use fret_core::{
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_profiled},
};
use fret_render::{
    DrawList,
    ProfileEvent::{Enter, Exit},
    ProfileGuard,
    ProfileSpan::{self, *},
    ProfilerSink, RecordingProfiler, SurfaceMapping,
};
use fret_wgpu::{PassTargetKey, RenderError, UiRenderPass, WgpuUiRenderer};
use std::sync::{Arc, Mutex};

struct Shared(Arc<Mutex<RecordingProfiler>>);
impl ProfilerSink for Shared {
    fn enter(&mut self, span: ProfileSpan) {
        self.0.lock().unwrap().enter(span);
    }
    fn exit(&mut self, span: ProfileSpan) {
        self.0.lock().unwrap().exit(span);
    }
}

const SIZE: [f32; 2] = [128., 64.];
fn frame(
    ui: &mut HostedSurface,
    mount: &mut MountedBundle,
    text: &mut TextLayoutCache,
    paint: &mut PaintCache,
    list: &mut DrawList,
    mut sink: Option<&mut dyn ProfilerSink>,
) {
    {
        // An embedded host owns its flush boundary, including controller settlement.
        let _guard = ProfileGuard::new(
            sink.as_mut().map(|s| &mut **s as &mut dyn ProfilerSink),
            Flush,
        );
        ui.flush_with_mount_deltas(text, [mount], |_, _, _, _| {})
            .unwrap();
    }
    ui.tree.layout_profiled(
        LayoutPass::new(ViewportMetrics::new(SIZE))
            .for_root(ui.root, fret_core::layout::RootSizing::Surface),
        sink.as_mut().map(|s| &mut **s as &mut dyn ProfilerSink),
    );
    extract_profiled(&ui.tree, ui.root, text, paint, 1., list, sink);
}

#[test]
fn disabled_instrumentation_allocates_nothing_after_warmup() {
    let (mut ui, mut mount) = surface(&compile(HUD), SIZE);
    let (mut text, mut paint, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let mut step = || {
        frame(
            &mut ui,
            &mut mount,
            &mut text,
            &mut paint,
            &mut list,
            std::hint::black_box(None),
        )
    };
    step();
    step();
    let counts = allocation_counter::measure(|| {
        for _ in 0..100 {
            step()
        }
    });
    assert_eq!(counts.count_total, 0);
}

#[test]
fn caller_composites_two_seats_in_sdr_and_hdr_with_balanced_frame_spans() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
        Ok(a) => a,
        Err(wgpu::RequestAdapterError::NotFound { .. })
            if std::env::var_os("FRET_REQUIRE_GPU").is_none() =>
        {
            eprintln!("No GPU adapter available");
            return;
        }
        Err(e) => panic!("GPU adapter required: {e}"),
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let (mut ui, mut mount) = surface(&compile(&HUD.replace("100vh", "75vh")), SIZE);
    for (name, id) in [("left", 1), ("right", 2)] {
        confirm(
            &mut ui,
            mount.named_node(name).unwrap(),
            SeatId(id),
            ActionId(id),
        );
    }
    for (name, id) in [("left", 1), ("right", 2)] {
        assert_eq!(ui.tree.focused_for_seat(SeatId(id)), mount.named_node(name));
        assert!(ui.tree.gamepad_engaged_for_seat(SeatId(id)));
    }
    assert_eq!(ui.tree.pending_actions().len(), 2);
    ui.tree.drain_actions().for_each(drop);
    let log = Arc::new(Mutex::new(RecordingProfiler::default()));
    let mut sink = Shared(log.clone());
    let (mut text, mut paint, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let surface = UiSurface::Offscreen {
        width: 128.,
        height: 64.,
        scale_factor: 1.,
    };
    for format in [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Rgba16Float,
    ] {
        let mut state = renderer.create_pass_state();
        let target = PassTargetKey::new(format);
        if format == wgpu::TextureFormat::Rgba16Float {
            state.set_surface_calibration(
                SurfaceMapping::new(SIZE, Rect::new(0., 0., 128., 64.), 1., 1., [0.; 4])
                    .with_hdr_calibration(2., 4.),
            );
        }
        // Attachment-only usage rules out copying the scene back to the CPU.
        let descriptor = wgpu::TextureDescriptor {
            label: Some("engine color"),
            size: wgpu::Extent3d {
                width: 128,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        };
        let texture = device.create_texture(&descriptor);
        let view = texture.create_view(&Default::default());
        frame(
            &mut ui,
            &mut mount,
            &mut text,
            &mut paint,
            &mut list,
            Some(&mut sink),
        );
        for warm in [false, true] {
            let stats = renderer
                .prepare_with(
                    &mut state,
                    &queue,
                    &list,
                    target,
                    surface,
                    fret_wgpu::PrepareConfig::new().with_profiler(&mut sink),
                )
                .unwrap();
            assert!(
                stats.quad_instances >= 2,
                "{stats:?} list {:?}",
                list.commands()
            );
            if warm {
                assert_eq!(stats.instance_upload_bytes, 0);
            }
            let mut encoder = device.create_command_encoder(&Default::default());
            for load in [wgpu::LoadOp::Clear(wgpu::Color::BLUE), wgpu::LoadOp::Load] {
                let mut pass = color_pass(&mut encoder, &view, load);
                if matches!(load, wgpu::LoadOp::Load) {
                    renderer
                        .record_profiled(
                            &state,
                            &mut UiRenderPass::new(&mut pass, [128, 64]),
                            Some(&mut sink),
                        )
                        .unwrap();
                }
            }
            queue.submit([encoder.finish()]);
        }
        let mut events = log.lock().unwrap();
        assert_eq!(
            events.events(),
            [
                Enter(Flush),
                Exit(Flush),
                Enter(Layout),
                Exit(Layout),
                Enter(Extract),
                Exit(Extract),
                Enter(Prepare),
                Exit(Prepare),
                Enter(Record),
                Exit(Record),
                Enter(Prepare),
                Exit(Prepare),
                Enter(Record),
                Exit(Record)
            ]
        );
        events.clear();
        drop(events);
        let disabled = allocation_counter::measure(|| {
            let stats = renderer
                .prepare_with(
                    &mut state,
                    &queue,
                    &list,
                    target,
                    surface,
                    std::hint::black_box(fret_wgpu::PrepareConfig::new()),
                )
                .unwrap();
            assert_eq!(stats.instance_upload_bytes, 0);
        });
        assert_eq!(disabled.count_total, 0);
        // Each measurement starts with a fresh pass so wgpu command storage has
        // identical initial capacity. render_screen delegates to the private record.
        let measure = |profiled| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut pass = color_pass(&mut encoder, &view, wgpu::LoadOp::Load);
            let mut pass_ui = UiRenderPass::new(&mut pass, [128, 64]);
            let counts = allocation_counter::measure(|| {
                if profiled {
                    renderer
                        .record_profiled(&state, &mut pass_ui, std::hint::black_box(None))
                        .unwrap();
                } else {
                    renderer.render_screen(&state, &mut pass_ui).unwrap();
                }
            });
            drop(pass_ui);
            drop(pass);
            queue.submit([encoder.finish()]);
            (counts.count_total, counts.bytes_total)
        };
        let baseline = measure(false);
        assert_eq!(measure(true), baseline);
        verify_pixels(&device, &queue, &renderer, &state, descriptor);
        let invalid = UiSurface::Offscreen {
            width: 0.,
            height: SIZE[1],
            scale_factor: 1.,
        };
        assert!(matches!(
            renderer.prepare_with(
                &mut state,
                &queue,
                &list,
                target,
                invalid,
                fret_wgpu::PrepareConfig::new().with_profiler(&mut sink)
            ),
            Err(RenderError::InvalidSurface)
        ));
        let world = UiSurface::WorldSpace3D {
            width: 128.,
            height: 64.,
            pixels_per_unit: 1.,
            raster_scale: 1.,
            model_matrix: IDENTITY,
        };
        renderer
            .prepare(&mut state, &queue, &list, target, world)
            .unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: Default::default(),
            })],
            ..Default::default()
        });
        assert!(matches!(
            renderer.record_profiled(
                &state,
                &mut UiRenderPass::new(&mut pass, [128, 64]),
                Some(&mut sink)
            ),
            Err(RenderError::ProjectionRequired)
        ));
        // Stop before wgpu allocates space for commands on the caller's encoder.
        let disabled = allocation_counter::measure(|| {
            assert!(matches!(
                renderer.record_profiled(
                    &state,
                    &mut UiRenderPass::new(&mut pass, [128, 64]),
                    std::hint::black_box(None)
                ),
                Err(RenderError::ProjectionRequired)
            ));
        });
        assert_eq!(disabled.count_total, 0);
        let mut recording = log.lock().unwrap();
        assert_eq!(
            recording.events(),
            [Enter(Prepare), Exit(Prepare), Enter(Record), Exit(Record)]
        );
        recording.clear();
    }
}

fn color_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

fn verify_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &fret_wgpu::UiPassState,
    mut descriptor: wgpu::TextureDescriptor<'_>,
) {
    descriptor.usage |= wgpu::TextureUsages::COPY_SRC;
    let texture = device.create_texture(&descriptor);
    let view = texture.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    drop(color_pass(
        &mut encoder,
        &view,
        wgpu::LoadOp::Clear(wgpu::Color::BLUE),
    ));
    {
        let mut pass = color_pass(&mut encoder, &view, wgpu::LoadOp::Load);
        let mut log = RecordingProfiler::default();
        renderer
            .record_profiled(
                state,
                &mut UiRenderPass::new(&mut pass, [128, 64]),
                Some(&mut log),
            )
            .unwrap();
        assert_eq!(log.events(), [Enter(Record), Exit(Record)]);
    }
    let stride = texture.width() * texture.format().block_copy_size(None).unwrap();
    assert!(stride.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("HUD composite verification"),
        size: u64::from(stride * texture.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                bytes_per_row: Some(stride),
                ..Default::default()
            },
        },
        texture.size(),
    );
    let index = queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |result| {
        tx.send(result).unwrap()
    });
    let timeout = std::time::Duration::from_secs(30);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: index,
            timeout: Some(timeout),
        })
        .unwrap();
    rx.recv_timeout(timeout).unwrap().unwrap();
    let bytes = readback.get_mapped_range(..).unwrap();
    let [left, right, background] = [24 * 128 + 32, 24 * 128 + 96, 56 * 128 + 64];
    if descriptor.format == wgpu::TextureFormat::Rgba16Float {
        // IEEE binary16 for calibrated paper white (2.0) and unit intensity (1.0).
        let pixels: &[[u16; 4]] = bytemuck::cast_slice(&bytes);
        assert_eq!(pixels[left], [0x4000, 0, 0, 0x3c00]);
        assert_eq!(pixels[right], [0, 0x4000, 0, 0x3c00]);
        assert_eq!(pixels[background], [0, 0, 0x3c00, 0x3c00]);
    } else {
        let pixels: &[[u8; 4]] = bytemuck::cast_slice(&bytes);
        assert_eq!(pixels[left], [255, 0, 0, 255]);
        assert_eq!(pixels[right], [0, 255, 0, 255]);
        assert_eq!(pixels[background], [0, 0, 255, 255]);
        if let Some(dir) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            let file = std::fs::File::create(std::path::Path::new(&dir).join("embedding-hud.png"))
                .unwrap();
            let mut png = png::Encoder::new(file, texture.width(), texture.height());
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()
                .unwrap()
                .write_image_data(&bytes)
                .unwrap();
        }
    }
}
