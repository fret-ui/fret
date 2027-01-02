#![cfg(not(target_arch = "wasm32"))]

//! Public bridge coverage on headless wgpu, with a validation fallback.

use std::{
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
};

use fret_bevy::{BevyViewport, FretBevyBridge};
use fret_core::{
    NodeKind, NodeStyle, UiScalePolicy, UiScaleSnap, UiTree,
    layout::{LayoutPass, Length, RootSizing, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_render::{Color, DrawList, Icon, IconPath, IconStyle, Rect, TextRenderMode, UiSurface};
use fret_wgpu::{PassTargetKey, PrepareConfig, RenderError, WgpuUiRenderer};
use wgpu::TextureFormat;

const SIZE: [u32; 2] = [64, 48];
const WORK_TIMEOUT: Duration = Duration::from_secs(30);

#[test]
fn records_fret_and_host_draws_in_sdr_and_hdr_msaa_passes() {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends.remove(wgpu::Backends::NOOP);
    let instance = wgpu::Instance::new(descriptor);
    let adapter = block_on(instance.request_adapter(&Default::default())).unwrap_or_else(|error| {
        assert!(
            std::env::var_os("FRET_BEVY_REQUIRE_GPU").is_none(),
            "a real headless wgpu adapter is required: {error}"
        );
        eprintln!("Headless GPU unavailable ({error}); running command validation on NOOP");
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::NOOP;
        descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        block_on(wgpu::Instance::new(descriptor).request_adapter(&Default::default()))
            .expect("NOOP validation adapter")
    });
    let info = adapter.get_info();
    eprintln!("Headless adapter: {} ({:?})", info.name, info.backend);
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: fret_wgpu::RendererRequirements::for_adapter(&adapter).required_limits(),
        required_features: WgpuUiRenderer::required_features(),
        ..Default::default()
    }))
    .unwrap();
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut bridge = FretBevyBridge::new(&device, &queue, &adapter).unwrap();

    for (format, samples, depth_format) in [
        (TextureFormat::Rgba8UnormSrgb, 1, None),
        (
            TextureFormat::Rgba16Float,
            4,
            Some(TextureFormat::Depth32Float),
        ),
    ] {
        let color = attachment_view(&device, format, samples);
        let resolve = (samples > 1).then(|| attachment_view(&device, format, 1));
        let depth = depth_format.map(|format| attachment_view(&device, format, samples));
        let mut viewport = BevyViewport::new(SIZE, 2.0);
        viewport.content = Rect::new(8.0, 4.0, 48.0, 36.0);
        viewport.sdr_white_scale = 2.0;
        viewport.hdr_headroom = 4.0;
        let mut key = PassTargetKey::new(format);
        if let Some(format) = depth_format {
            key = key
                .with_depth_format(format)
                .with_depth_compare(wgpu::CompareFunction::GreaterEqual);
        }
        let target = bridge.view_target(&color, key, viewport).unwrap();
        assert_eq!(target.key().sample_count(), samples);
        assert_eq!(target.key().depth_format(), depth_format);
        assert_eq!(target.key().color_format(), format);
        assert_eq!(target.attachment_size(), SIZE);
        assert_eq!(target.mapping().logical_size(), [24.0, 18.0]);
        assert_eq!(target.mapping().hit_point([12.0, 14.0]), Some([2.0, 5.0]));
        assert!(matches!(
            bridge.view_target(&color, key, BevyViewport::new([0, SIZE[1]], 2.0)),
            Err(RenderError::InvalidAttachmentExtent)
        ));
        assert!(matches!(
            bridge.view_target(&color, key, BevyViewport::new([SIZE[0] + 1, SIZE[1]], 2.0)),
            Err(RenderError::InvalidAttachmentExtent)
        ));
        let wrong_format = if format == TextureFormat::Rgba16Float {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba16Float
        };
        assert!(matches!(
            bridge.view_target(&color, key.with_color_format(wrong_format), viewport),
            Err(RenderError::UnsupportedColorFormat(format)) if format == wrong_format
        ));

        let mapping = target.mapping();
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.background = Color::WHITE;
            }),
        );
        let icon = Icon::new([IconPath::new("M3 21L12 3L21 21Z", IconStyle::Fill)]);
        tree.spawn_child(
            root,
            NodeKind::Icon(icon),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(8.0);
                style.height = Length::Px(8.0);
                style.text_color = Color::from_linear(0.0, 0.0, 0.0, 1.0);
            }),
        )
        .unwrap();
        tree.layout(
            LayoutPass::new(ViewportMetrics::from(mapping))
                .for_root(root, RootSizing::Surface)
                .with_mapping(mapping),
        );
        let mut fonts = TextLayoutCache::default();
        let mut draws = DrawList::new();
        extract_draw_list(
            &tree,
            root,
            &mut fonts,
            &mut PaintCache::default(),
            mapping.scale(),
            &mut draws,
        );

        let mut state = bridge.create_pass_state();
        let host_pipeline = host_pipeline(&device, target.key());
        for (frame, white_scale) in [2.0, 3.0].into_iter().enumerate() {
            viewport.sdr_white_scale = white_scale;
            let target = bridge.view_target(&color, key, viewport).unwrap();
            let stats = bridge.prepare(&mut state, &draws, target, &fonts).unwrap();
            assert!(stats.draw_calls > 0);
            if frame == 0 {
                assert!(stats.instance_upload_bytes > 0);
                assert!(stats.atlas_upload_bytes > 0);
            } else {
                assert_eq!(stats.instance_upload_bytes, 0);
                assert_eq!(stats.atlas_upload_bytes, 0);
            }

            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color,
                        resolve_target: resolve.as_ref(),
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: depth.as_ref().map(|view| {
                        wgpu::RenderPassDepthStencilAttachment {
                            view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(0.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(&host_pipeline);
                pass.draw(0..3, 0..1);
                bridge
                    .record(&state, &mut target.wrap_pass(&mut pass))
                    .unwrap();
                pass.set_pipeline(&host_pipeline);
                pass.draw(0..3, 0..1);
            }
            let submission = queue.submit([encoder.finish()]);
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: submission,
                    timeout: Some(WORK_TIMEOUT),
                })
                .unwrap();
        }
        eprintln!("Submitted {format:?} at {samples}x with depth format {depth_format:?}");
    }
    let error = block_on(validation.pop());
    assert!(
        error.is_none(),
        "unexpected wgpu validation error: {error:?}"
    );
}

#[test]
fn prepares_with_config_and_records_world_space_3d_panels() {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::NOOP;
    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    let adapter = block_on(wgpu::Instance::new(descriptor).request_adapter(&Default::default()))
        .expect("NOOP validation adapter");
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: fret_wgpu::RendererRequirements::for_adapter(&adapter).required_limits(),
        required_features: WgpuUiRenderer::required_features(),
        ..Default::default()
    }))
    .unwrap();
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut bridge = FretBevyBridge::new(&device, &queue, &adapter).unwrap();

    let color = attachment_view(&device, TextureFormat::Rgba8UnormSrgb, 1);
    let depth = attachment_view(&device, TextureFormat::Depth32Float, 1);
    let viewport = BevyViewport::from_scale_policy(
        SIZE,
        1.0,
        1.0,
        UiScalePolicy::ContainAspect {
            reference: [32.0, 24.0],
        },
        UiScaleSnap::Integer,
        [0.0; 4],
    );
    let key = PassTargetKey::new(TextureFormat::Rgba8UnormSrgb)
        .with_depth_format(TextureFormat::Depth32Float)
        .with_depth_compare(wgpu::CompareFunction::GreaterEqual);
    let target = bridge.view_target(&color, key, viewport).unwrap();

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Percent(100.0);
            style.background = Color::WHITE;
        }),
    );
    let mapping = target.mapping();
    tree.layout(
        LayoutPass::new(ViewportMetrics::from(mapping))
            .for_root(root, RootSizing::Surface)
            .with_mapping(mapping),
    );
    let mut fonts = TextLayoutCache::default();
    let mut draws = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut fonts,
        &mut PaintCache::default(),
        mapping.scale(),
        &mut draws,
    );

    // Custom PrepareConfig screen-space path (PixelCrisp + host clock).
    let mut screen_state = bridge.create_pass_state();
    let config = PrepareConfig::new()
        .with_fonts(&fonts)
        .with_text_render_mode(TextRenderMode::PixelCrisp {
            base_ppem: 8,
            world_aa: true,
        })
        .with_time_seconds(1.25);
    let screen_stats = bridge
        .prepare_with_config(&mut screen_state, &draws, target, config)
        .unwrap();
    assert!(screen_stats.draw_calls > 0);

    // WorldSpace3D panel positioned at z = -2.0 and viewed with a real right-handed
    // orthographic projection covering [-2, 2] x [-2, 2] x [-4, 0] -> WebGPU z in [0, 1].
    let mut world_state = bridge.create_pass_state();
    assert!(matches!(
        bridge.prepare_world(
            &mut world_state,
            &draws,
            target,
            target.mapping().render_surface(),
            &fonts,
        ),
        Err(RenderError::InvalidSurface)
    ));
    let world_surface = UiSurface::WorldSpace3D {
        width: 32.0,
        height: 24.0,
        pixels_per_unit: 32.0,
        model_matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, -2.0, 1.0],
        ],
        raster_scale: 2.0,
    };
    let world_stats = bridge
        .prepare_world(&mut world_state, &draws, target, world_surface, &fonts)
        .unwrap();
    assert!(world_stats.draw_calls > 0);
    assert!(world_state.is_world_space());
    assert!(!screen_state.is_world_space());

    // Column-major orthographic view-projection mapping z in [-4, 0] -> WebGPU NDC z in [1, 0]
    // (Reverse-Z: z = -2.0 maps to ndc_z = 0.5, passing DepthCompare::GreaterEqual against 0.0).
    let view_proj = [
        [0.5, 0.0, 0.0, 0.0],
        [0.0, 0.5, 0.0, 0.0],
        [0.0, 0.0, 0.25, 0.0],
        [0.0, 0.0, 1.0, 1.0],
    ];
    let clip = world_surface.world_clip_matrix(view_proj).unwrap();
    for [lx, ly] in [
        [0.0f32, 0.0],
        [32.0, 0.0],
        [0.0, 24.0],
        [32.0, 24.0],
        [16.0, 12.0],
    ] {
        let x = clip[0][0] * lx + clip[1][0] * ly + clip[3][0];
        let y = clip[0][1] * lx + clip[1][1] * ly + clip[3][1];
        let z = clip[0][2] * lx + clip[1][2] * ly + clip[3][2];
        let w = clip[0][3] * lx + clip[1][3] * ly + clip[3][3];
        assert!(w > 0.0);
        let (ndc_x, ndc_y, ndc_z) = (x / w, y / w, z / w);
        assert!((-1.0..=1.0).contains(&ndc_x), "ndc_x={ndc_x}");
        assert!((-1.0..=1.0).contains(&ndc_y), "ndc_y={ndc_y}");
        assert!((0.0..=1.0).contains(&ndc_z), "ndc_z={ndc_z}");
    }

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let mut ui_pass = target.wrap_pass(&mut pass);
        bridge.record(&screen_state, &mut ui_pass).unwrap();

        // Reject non-finite camera projection and screen-prepared states in record_world.
        let mut nan_proj = view_proj;
        nan_proj[0][0] = f32::NAN;
        assert!(matches!(
            bridge.record_world(&world_state, &mut ui_pass, nan_proj),
            Err(RenderError::InvalidSurface)
        ));
        let mut inf_proj = view_proj;
        inf_proj[3][2] = f32::INFINITY;
        assert!(matches!(
            bridge.record_world(&world_state, &mut ui_pass, inf_proj),
            Err(RenderError::InvalidSurface)
        ));
        assert!(matches!(
            bridge.record_world(&screen_state, &mut ui_pass, view_proj),
            Err(RenderError::InvalidSurface)
        ));

        bridge
            .record_world(&world_state, &mut ui_pass, view_proj)
            .unwrap();
    }
    let submission = queue.submit([encoder.finish()]);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(WORK_TIMEOUT),
        })
        .unwrap();

    // Fractional DPI attachment extent check: 900 / 1.2 * 1.2 must not overshoot [900, 600].
    let frac_size = [900u32, 600u32];
    let frac_color = attachment_view_sized(&device, TextureFormat::Rgba8UnormSrgb, 1, frac_size);
    let frac_viewport = BevyViewport::new(frac_size, 1.2);
    let frac_target = bridge
        .view_target(
            &frac_color,
            PassTargetKey::new(TextureFormat::Rgba8UnormSrgb),
            frac_viewport,
        )
        .unwrap();
    let mut frac_state = bridge.create_pass_state();
    bridge
        .prepare_with_config(
            &mut frac_state,
            &draws,
            frac_target,
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();

    let error = block_on(validation.pop());
    assert!(
        error.is_none(),
        "unexpected wgpu validation error: {error:?}"
    );
}

fn attachment_view(
    device: &wgpu::Device,
    format: TextureFormat,
    samples: u32,
) -> wgpu::TextureView {
    attachment_view_sized(device, format, samples, SIZE)
}

fn attachment_view_sized(
    device: &wgpu::Device,
    format: TextureFormat,
    samples: u32,
    [width, height]: [u32; 2],
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Host attachment"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

fn host_pipeline(device: &wgpu::Device, key: PassTargetKey) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Host triangle"),
        source: wgpu::ShaderSource::Wgsl(
            r#"
            @vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                let points = array(vec2f(-1.0, -1.0), vec2f(0.0, -1.0), vec2f(-1.0, 0.0));
                return vec4f(points[i], 0.5, 1.0);
            }
            @fragment fn fragment() -> @location(0) vec4f {
                return vec4f(0.0, 0.0, 1.0, 1.0);
            }
        "#
            .into(),
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Host triangle"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(key.color_format().into())],
        }),
        primitive: Default::default(),
        depth_stencil: key.depth_stencil(),
        multisample: wgpu::MultisampleState {
            count: key.sample_count(),
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

fn block_on<F: Future>(future: F) -> F::Output {
    struct ThreadWake(thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => return result,
            Poll::Pending => thread::park(),
        }
    }
}
