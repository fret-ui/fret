use fret_render::{BlendMode, Color, Corners, DrawCmd, DrawList, Rect, UiSurface};

use super::*;
use crate::UiRenderPass;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const SAMPLE_STRIDE: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
const GRAY: wgpu::Color = wgpu::Color {
    r: 0.5,
    g: 0.5,
    b: 0.5,
    a: 1.0,
};

fn headless_renderer() -> Option<(WgpuUiRenderer, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("Skipping fret-wgpu backdrop test: no GPU adapter");
        return None;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    Some((WgpuUiRenderer::new(&device, &adapter).unwrap(), queue))
}

fn prepare(
    renderer: &mut WgpuUiRenderer,
    state: &mut UiPassState,
    queue: &wgpu::Queue,
    list: &DrawList,
    [width, height]: [u32; 2],
) {
    renderer
        .prepare(
            state,
            queue,
            list,
            PassTargetKey::new(FORMAT),
            UiSurface::ScreenOverlay {
                width: width as f32,
                height: height as f32,
                scale_factor: 1.0,
            },
        )
        .unwrap();
}

fn record_samples(
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    encoder: &mut wgpu::CommandEncoder,
    size: [u32; 2],
    clear: wgpu::Color,
    samples: &[[u32; 2]],
) -> wgpu::Buffer {
    let texture = attachment_texture(
        renderer,
        "Backdrop test output",
        FORMAT,
        attachment_extent(size),
        Usage::RENDER_ATTACHMENT | Usage::COPY_SRC,
    );
    let view = texture.create_view(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer
            .render_screen(state, &mut UiRenderPass::new(&mut pass, size))
            .unwrap();
    }
    copy_samples(renderer, encoder, &texture, samples)
}

fn copy_samples(
    renderer: &WgpuUiRenderer,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    samples: &[[u32; 2]],
) -> wgpu::Buffer {
    let buffer = renderer.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Backdrop test readback"),
        size: samples.len() as u64 * u64::from(SAMPLE_STRIDE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for (index, &[x, y]) in samples.iter().enumerate() {
        let mut source = texture.as_image_copy();
        source.origin = wgpu::Origin3d { x, y, z: 0 };
        encoder.copy_texture_to_buffer(
            source,
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: index as u64 * u64::from(SAMPLE_STRIDE),
                    bytes_per_row: Some(SAMPLE_STRIDE),
                    rows_per_image: None,
                },
            },
            attachment_extent([1; 2]),
        );
    }
    buffer
}

fn wait(device: &wgpu::Device, submit: Option<wgpu::SubmissionIndex>) {
    device
        .poll(wgpu::PollType::Wait {
            submission_index: submit,
            timeout: None,
        })
        .unwrap();
}

fn read_samples(
    device: &wgpu::Device,
    submit: Option<wgpu::SubmissionIndex>,
    buffer: &wgpu::Buffer,
) -> Vec<[u8; 4]> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        sender.send(result).unwrap();
    });
    wait(device, submit);
    receiver.recv().unwrap().unwrap();
    buffer
        .get_mapped_range(..)
        .unwrap()
        .as_chunks::<{ SAMPLE_STRIDE as usize }>()
        .0
        .iter()
        .map(|row| row[..4].try_into().unwrap())
        .collect()
}

fn blur(bounds: Rect, radius: f32) -> DrawCmd {
    DrawCmd::BackdropBlur {
        bounds,
        corners: Corners::default(),
        radius,
        opacity: 0.5,
        saturation: 1.0,
    }
}

fn push_layer(list: &mut DrawList, bounds: Rect) {
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: None,
    });
}

#[test]
fn clipped_nested_blur_does_not_capture_the_visible_parent_scene() {
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let bounds = Rect::new(0., 0., 64.5, 64.);
    let edge = Rect::new(64., 0., 1., 64.);
    push_layer(&mut list, bounds);
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    // Clip the blur's sampling halo as well as the visible bounds.
    list.push(DrawCmd::PushClip(fret_render::ClipShape::Box(
        fret_render::ClipBox::new(edge, Corners::default()),
    )));
    push_layer(&mut list, edge);
    list.push(blur(edge, 4.));
    list.push(DrawCmd::PopLayer);
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopLayer);
    let left = Rect::new(0., 0., 32., 64.);
    list.push(DrawCmd::PushLayer {
        bounds: left,
        blend_mode: BlendMode::Difference,
        opacity: 1.,
        effect: None,
    });
    list.push_quad(
        left,
        Color::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            PassTargetKey::new(FORMAT),
            UiSurface::ScreenOverlay {
                width: 64.5,
                height: 64.,
                scale_factor: 1.,
            },
            crate::PrepareConfig::new().with_attachment_extent([64; 2]),
        )
        .unwrap();
    assert_eq!(state.backdrop_count(), 0);
    let layers = &state.geometry.layers.draws;
    assert!(layers[1].pixels.is_none());
    assert!(!layers[0].requires_capture && !layers[0].composites_scene());
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            [64; 2],
            BackdropSource::Clear(GRAY),
        )
        .unwrap();
    let buffer = record_samples(
        &renderer,
        &state,
        &mut encoder,
        [64; 2],
        GRAY,
        &[[8, 8], [48, 8]],
    );
    let pixels = read_samples(&renderer.device, queue.submit([encoder.finish()]), &buffer);
    assert_eq!(pixels, [[0, 0, 0, 255], [255; 4]]);
}

#[test]
fn prepare_creates_only_the_filter_stages_used_by_the_visible_plan() {
    use fret_render::DropShadow;
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let mut state = renderer.create_pass_state();
    let count = || {
        renderer
            .device
            .get_internal_counters()
            .hal
            .render_pipelines
            .read()
    };
    let before = count();
    renderer.ensure_filter_layouts(None);
    assert_eq!(
        renderer
            .device
            .get_internal_counters()
            .hal
            .render_pipelines
            .read(),
        before
    );
    let bounds = Rect::new(8., 8., 40., 40.);
    let stages = |renderer: &WgpuUiRenderer| {
        renderer
            .backdrop_pipelines
            .as_ref()
            .unwrap()
            .initialized_stages()
    };
    assert_eq!(stages(&renderer), [false; 6]);
    let mut list = DrawList::new();
    list.push(blur(bounds, 4.));
    prepare(&mut renderer, &mut state, &queue, &list, [64; 2]);
    assert_eq!(stages(&renderer), [false, false, true, false, false, false]);
    list.push(blur(bounds, 24.));
    prepare(&mut renderer, &mut state, &queue, &list, [64; 2]);
    assert_eq!(stages(&renderer), [false, true, true, false, false, false]);
    let mut list = DrawList::new();
    let effect = list.push_layer_effect(LayerEffect::default().with_drop_shadow(DropShadow::new(
        [1., 2.],
        0.,
        Color::BLACK,
    )));
    list.push(DrawCmd::PushLayer {
        opacity: 1.,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: Some(effect),
    });
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    prepare(&mut renderer, &mut state, &queue, &list, [64; 2]);
    assert_eq!(stages(&renderer), [false, true, true, false, true, false]);
    let mut list = DrawList::new();
    let effect = list.push_layer_effect(LayerEffect::default().with_blur(3.));
    list.push(DrawCmd::PushLayer {
        opacity: 1.,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: Some(effect),
    });
    list.push(blur(bounds, 4.));
    list.push(DrawCmd::PopLayer);
    prepare(&mut renderer, &mut state, &queue, &list, [64; 2]);
    assert_eq!(stages(&renderer), [true; 6]);
    let before = renderer
        .device
        .get_internal_counters()
        .hal
        .render_pipelines
        .read();
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            [64; 2],
            BackdropSource::Clear(GRAY),
        )
        .unwrap();
    let _ = record_samples(&renderer, &state, &mut encoder, [64; 2], GRAY, &[[8, 8]]);
    assert_eq!(
        renderer
            .device
            .get_internal_counters()
            .hal
            .render_pipelines
            .read(),
        before
    );
}

#[test]
fn only_root_scene_readers_allocate_a_full_attachment() {
    const SIZE: [u32; 2] = [64, 48];
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let mut state = renderer.create_pass_state();
    let bounds = Rect::new(16.0, 12.0, 32.0, 24.0);
    let mut list = DrawList::new();
    list.push(blur(bounds, 4.0));
    prepare(&mut renderer, &mut state, &queue, &list, SIZE);
    let unused_scene = attachment_texture(
        &renderer,
        "Unused root scene",
        FORMAT,
        attachment_extent([1; 2]),
        Usage::COPY_SRC,
    );
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    assert!(matches!(
        renderer.prepare_layers(
            &mut state,
            &mut encoder,
            SIZE,
            BackdropSource::Copy(&unused_scene)
        ),
        Err(RenderError::InvalidBackdropSource)
    ));
    renderer
        .prepare_layers(&mut state, &mut encoder, SIZE, BackdropSource::Clear(GRAY))
        .unwrap();
    assert_eq!(
        state
            .backdrop
            .as_ref()
            .unwrap()
            .scratch
            .as_ref()
            .unwrap()
            .texture()
            .size(),
        attachment_extent(SIZE)
    );
    wait(&renderer.device, queue.submit([encoder.finish()]));

    list.clear();
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::Multiply,
        bounds,
        effect: None,
    });
    list.push_quad(
        bounds,
        Color::from_linear(0.5, 0.5, 0.5, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(blur(bounds, 4.0));
    list.push(DrawCmd::PopLayer);
    prepare(&mut renderer, &mut state, &queue, &list, SIZE);
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            SIZE,
            BackdropSource::Copy(&unused_scene),
        )
        .unwrap();
    let backdrop = state.backdrop.as_ref().unwrap();
    assert!(backdrop.scratch.is_none());
    assert!(backdrop.seeds.is_empty());
    assert!(backdrop.captures[0].is_some());
    let buffer = record_samples(
        &renderer,
        &state,
        &mut encoder,
        SIZE,
        GRAY,
        &[[0, 0], [32, 24]],
    );
    let samples = read_samples(&renderer.device, queue.submit([encoder.finish()]), &buffer);
    // 0.5 * 255 = 127.5 rounds to 128 on Metal and 127 on NVIDIA DX12/Vulkan UNORM8 ROPs.
    assert!(
        samples[0][..3].iter().all(|&c| c.abs_diff(128) <= 1) && samples[0][3] == 255,
        "unexpected half-gray sample: {:?}",
        samples[0]
    );
    assert_eq!(samples[1], [64, 64, 64, 255]);
}

#[test]
fn unsupported_root_prefix_releases_the_backdrop_state() {
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let mut state = renderer.create_pass_state();
    let bounds = Rect::new(0.0, 0.0, 32.0, 32.0);
    let mut list = DrawList::new();
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(blur(bounds, 4.0));
    let target = PassTargetKey::new(FORMAT)
        .with_depth_format(wgpu::TextureFormat::Depth32Float)
        .with_depth_compare(wgpu::CompareFunction::Greater);
    for surface in [
        UiSurface::ScreenOverlay {
            width: 32.0,
            height: 32.0,
            scale_factor: 1.0,
        },
        UiSurface::Offscreen {
            width: 32.0,
            height: 32.0,
            scale_factor: 1.0,
        },
    ] {
        assert!(matches!(
            renderer.prepare(&mut state, &queue, &list, target, surface),
            Err(RenderError::UnsupportedBackdropDepthStencil)
        ));
        assert!(state.backdrop.is_none());
        assert!(state.resources.is_empty());
    }
    prepare(&mut renderer, &mut state, &queue, &list, [32; 2]);
    assert_eq!(state.backdrop_count(), 1);
}

#[test]
fn capture_releases_seed_for_a_layer_that_stops_using_the_scene() {
    const SIZE: [u32; 2] = [96, 64];
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let first = Rect::new(12.0, 24.0, 16.0, 16.0);
    push_layer(&mut list, first);
    list.push(blur(first, 4.0));
    list.push(DrawCmd::PopLayer);
    let second = Rect::new(68.0, 24.0, 16.0, 16.0);
    push_layer(&mut list, second);
    let replaced = list.commands().len();
    list.push(blur(second, 4.0));
    list.push(DrawCmd::PopLayer);
    prepare(&mut renderer, &mut state, &queue, &list, SIZE);
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(&mut state, &mut encoder, SIZE, BackdropSource::Clear(GRAY))
        .unwrap();
    let backdrop = state.backdrop.as_ref().unwrap();
    let active = backdrop.seeds[&0].bindings.current().group.clone();
    let unused = Arc::downgrade(&backdrop.seeds[&1].bindings.current().pin);
    wait(&renderer.device, queue.submit([encoder.finish()]));

    list.commands_mut()[replaced] = DrawCmd::SdfQuad {
        bounds: second,
        fill: Color::WHITE,
        border_width: Default::default(),
        paint: None,
        opacity: 1.0,
    };
    prepare(&mut renderer, &mut state, &queue, &list, SIZE);
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(&mut state, &mut encoder, SIZE, BackdropSource::Clear(GRAY))
        .unwrap();
    assert!(
        unused.upgrade().is_none(),
        "the former seed still owns resources"
    );
    let backdrop = state.backdrop.as_ref().unwrap();
    assert_eq!(backdrop.seeds[&0].bindings.current().group, active);
    let readback = record_samples(&renderer, &state, &mut encoder, SIZE, GRAY, &[[76, 32]]);
    let pixels = read_samples(
        &renderer.device,
        queue.submit([encoder.finish()]),
        &readback,
    );
    assert_eq!(pixels, [[255; 4]]);
}

#[test]
fn moving_glass_reuses_all_capture_textures_and_seed_bindings() {
    const SIZE: [u32; 2] = [160, 96];
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut snapshot = None;
    // The blur's 8px padding yields capture widths of 65px and 64px at the left edge.
    for (x, capture_width) in [(8.0, 65), (7.0, 64), (8.0, 65)] {
        list.clear();
        list.push_quad(
            Rect::new(0.0, 0.0, 56.0, 96.0),
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        let bounds = Rect::new(x, 32.0, 49.0, 20.0);
        list.push(DrawCmd::PushLayer {
            opacity: 0.8,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: None,
        });
        list.push(DrawCmd::BackdropBlur {
            bounds,
            corners: Corners::all(4.0),
            radius: 3.0,
            opacity: 1.0,
            saturation: 1.0,
        });
        list.push(DrawCmd::PopLayer);
        prepare(&mut renderer, &mut state, &queue, &list, SIZE);
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        renderer
            .prepare_layers(
                &mut state,
                &mut encoder,
                SIZE,
                BackdropSource::Clear(wgpu::Color::BLACK),
            )
            .unwrap();
        let backdrop = state.backdrop.as_ref().unwrap();
        let capture = backdrop.captures[0].as_ref().unwrap();
        let composite = backdrop.binding(0);
        assert_eq!(composite.params.extent[0], capture_width);
        assert_eq!(capture.sharp.width(), 128);
        let seed = backdrop.seeds[&0].bindings.current();
        let current = (
            backdrop.scratch.clone().unwrap(),
            state.layers.as_ref().unwrap().textures[0]
                .as_ref()
                .unwrap()
                .view
                .clone(),
            capture.sharp.clone(),
            capture
                .passes
                .as_ref()
                .unwrap()
                .0
                .iter()
                .map(|pass| {
                    let binding = pass.bindings.current();
                    (
                        pass.view.clone(),
                        binding.uniform.clone(),
                        binding.group.clone(),
                    )
                })
                .collect::<Vec<_>>(),
            composite.uniform.clone(),
            composite.group.clone(),
            seed.uniform.clone(),
            seed.group.clone(),
        );
        if let Some(prior) = &snapshot {
            assert_eq!(prior, &current);
        }
        snapshot = Some(current);
        let readback = record_samples(
            &renderer,
            &state,
            &mut encoder,
            SIZE,
            wgpu::Color::BLACK,
            &[[56, 42]],
        );
        let pixels = read_samples(
            &renderer.device,
            queue.submit([encoder.finish()]),
            &readback,
        );
        if x == 8.0 {
            assert!(
                pixels[0][0] > 32,
                "expected blur beyond the white edge: {pixels:?}"
            );
        } else {
            assert_eq!(pixels[0], [0, 0, 0, 255]);
        }
    }
}

#[test]
fn compact_filter_work_accounts_for_the_wider_resolve() {
    let mut key = LayerFilterKey {
        foreground: Some(0),
        shadow_blur: None,
        shadow: false,
        isolate: false,
    };
    assert_eq!(key.work([32, 16], false), key.work([32, 16], true));
    for reductions in 1..=3 {
        key.foreground = Some(reductions);
        let (passes, work) = key.work([32, 16], false);
        assert_eq!(key.work([32, 16], true), (passes, work + 4 * 32 * 16));
    }
}

#[test]
fn compact_kawase_taps_zero_extend_the_used_extent_inside_a_larger_attachment() {
    let Some((mut renderer, queue)) = headless_renderer() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    renderer.ensure_filter_stages(
        Some(PassTargetKey::new(format)),
        FilterStages {
            reduce: true,
            resolve: true,
            gaussian: true,
            ..Default::default()
        },
        None,
    );
    let pipelines = renderer
        .backdrop_pipelines
        .as_ref()
        .unwrap()
        .for_format(format);
    let texture = |usage| {
        attachment_texture(
            &renderer,
            "Kawase test",
            format,
            attachment_extent([40; 2]),
            Usage::RENDER_ATTACHMENT | usage,
        )
    };
    let input = texture(Usage::TEXTURE_BINDING);
    let output = texture(Usage::COPY_SRC);
    let source = input.create_view(&Default::default());
    let destination = output.create_view(&Default::default());
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    // Leave the entire backing, including slack beyond 17x17, opaque white.
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &source,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: LoadOp::Clear(wgpu::Color::WHITE),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    }));
    let params = FilterParams {
        step: [2., 0.],
        flags: 2 | 8,
        extent: [17; 2],
        ..Default::default()
    };
    let binding = renderer.filter_binding(&source, &source, params);
    queue.write_buffer(&binding.uniform, 0, bytemuck::bytes_of(&params));
    record_filter_pass(
        &mut encoder,
        pipelines.reduce.get().unwrap(),
        &destination,
        &binding.group,
        [9; 2],
    );
    let down = copy_samples(&renderer, &mut encoder, &output, &[[0, 0], [4, 4], [8, 8]]);
    record_filter_pass(
        &mut encoder,
        pipelines.layer_resolve.get().unwrap(),
        &destination,
        &binding.group,
        [34; 2],
    );
    let up = copy_samples(
        &renderer,
        &mut encoder,
        &output,
        &[[0, 0], [16, 16], [33, 33]],
    );
    let submit = queue.submit([encoder.finish()]);
    // Down at (1,1) has 6.25/8 of its weight in bounds, at (17,17) only
    // 2/8. The upsample diamond at (0.25,0.25) retains 4.625/12.
    for (buffer, expected) in [(down, [199u8, 255, 64]), (up, [98, 255, 98])] {
        let pixels = read_samples(&renderer.device, submit.clone(), &buffer);
        for (p, a) in pixels.iter().zip(expected) {
            assert!(p[3].abs_diff(a) <= 1, "{p:?} expected alpha {a}");
        }
    }
}
