use fret_render::{BlendMode, Color, ColorTransfer, Corners, DrawCmd, DrawList, Rect, UiSurface};
use fret_wgpu::{BackdropSource, PassTargetKey, UiRenderPass, WgpuUiRenderer};

use crate::gpu_harness::{
    OffscreenColor, OffscreenTarget, TextureReadback, headless_gpu, read_pixels, record_offscreen,
};
use crate::pixel_fixtures::{FORMAT, IDENTITY};

const GRAY: wgpu::Color = wgpu::Color {
    r: 0.5,
    g: 0.5,
    b: 0.5,
    a: 1.0,
};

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
        color_matrix: None,
    });
}

#[test]
fn distinct_backdrop_prepares_preserve_pixels_in_one_submission() {
    const SIZE: [u32; 2] = [96, 128];
    const SAMPLES: [[u32; 2]; 4] = [[48, 16], [48, 56], [48, 100], [12, 16]];
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut transform = IDENTITY;
    transform[3][2] = 2.0;
    list.push_transform(transform);
    list.push_quad(
        Rect::new(0.0, 0.0, 48.0, 128.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopTransform);
    // Sample a direct Gaussian, a reduced Gaussian, and a layer seeded from the scene.
    list.push(blur(Rect::new(32.0, 8.0, 32.0, 16.0), 4.0));
    let layer = Rect::new(32.0, 92.0, 32.0, 16.0);
    push_layer(&mut list, layer);
    list.push(blur(layer, 4.0));
    list.push(DrawCmd::PopLayer);
    // The final backdrop's composite is first used by the main pass.
    list.push(blur(Rect::new(32.0, 48.0, 32.0, 16.0), 16.0));
    let [width, height] = SIZE.map(|value| value as f32);
    let key = PassTargetKey::new(FORMAT);
    renderer
        .prepare(
            &mut state,
            &queue,
            &list,
            key,
            UiSurface::ScreenOverlay {
                width,
                height,
                scale_factor: 1.0,
            },
        )
        .unwrap();
    let samples = |submission, readback: &TextureReadback| {
        let pixels: Vec<[u8; 4]> = read_pixels(&device, submission, readback);
        SAMPLES.map(|[x, y]| pixels[(y * SIZE[0] + x) as usize])
    };

    let mut record = |encoding| {
        state.set_target_encoding(encoding);
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer
            .prepare_layers(&mut state, &mut encoder, SIZE, BackdropSource::Clear(GRAY))
            .unwrap();
        let mut target = OffscreenTarget::new(SIZE, key);
        target.color = OffscreenColor::Clear(GRAY);
        let buffer = record_offscreen(&device, &mut encoder, target, |pass| {
            renderer.render_screen(&state, &mut UiRenderPass::new(pass, SIZE))
        })
        .unwrap();
        (encoder.finish(), buffer)
    };
    let encodings = [ColorTransfer::Linear, ColorTransfer::Srgb];
    let [linear, srgb] = encodings.map(|encoding| {
        let (commands, buffer) = record(encoding);
        samples(queue.submit([commands]), &buffer)
    });
    for (linear, srgb) in linear.iter().zip(&srgb).take(3) {
        assert!(
            linear[0] > 140,
            "blur should reach across the white edge: {linear:?}"
        );
        assert!(
            srgb[0].saturating_sub(linear[0]) > 5,
            "expected distinct color transfers: {linear:?}, {srgb:?}"
        );
    }
    assert_eq!(linear[3], [255; 4]);
    assert_eq!(srgb[3], [255; 4]);

    // Both encoder recordings use the same draw list, textures, and layer geometry.
    let [(first, first_samples), (second, second_samples)] = encodings.map(record);
    let submit = queue.submit([first, second]);
    assert_eq!(samples(submit.clone(), &first_samples), linear);
    assert_eq!(samples(submit, &second_samples), srgb);
}
