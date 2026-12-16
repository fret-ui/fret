use super::*;
use fret_core::{
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_profiled},
};
use fret_host::{HostSession, SurfaceId};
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
    mount: &mut MountedBlueprint,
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
    let (mut ui, mut mount) = surface(&compile(HUD), SIZE);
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
    let mut session = HostSession::new(Default::default(), ui);
    let log = Arc::new(Mutex::new(RecordingProfiler::default()));
    session.set_profiler(Some(Box::new(Shared(log.clone()))));
    // Borrow the installed sink for the caller-driven frame and return it on completion.
    let mut sink = session.take_profiler().unwrap();
    let ui = session.surface_mut(SurfaceId::ROOT).unwrap();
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
        let texture = device.create_texture(&wgpu::TextureDescriptor {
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
        });
        let view = texture.create_view(&Default::default());
        frame(
            ui,
            &mut mount,
            &mut text,
            &mut paint,
            &mut list,
            Some(sink.as_mut()),
        );
        for warm in [false, true] {
            let stats = renderer
                .prepare_profiled(
                    &mut state,
                    &queue,
                    &list,
                    target,
                    surface,
                    Some(sink.as_mut()),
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
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                if matches!(load, wgpu::LoadOp::Load) {
                    renderer
                        .record_profiled(
                            &state,
                            &mut UiRenderPass::new(&mut pass, [128, 64]),
                            Some(sink.as_mut()),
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
                .prepare_profiled(
                    &mut state,
                    &queue,
                    &list,
                    target,
                    surface,
                    std::hint::black_box(None),
                )
                .unwrap();
            assert_eq!(stats.instance_upload_bytes, 0);
        });
        assert_eq!(disabled.count_total, 0);
        let invalid = UiSurface::Offscreen {
            width: 0.,
            height: SIZE[1],
            scale_factor: 1.,
        };
        assert!(matches!(
            renderer.prepare_profiled(
                &mut state,
                &queue,
                &list,
                target,
                invalid,
                Some(sink.as_mut())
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
            .prepare_profiled(&mut state, &queue, &list, target, world, None)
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
                Some(sink.as_mut())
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
    session.set_profiler(Some(sink));
}
