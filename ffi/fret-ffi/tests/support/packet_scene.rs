use fret_cpu::{CpuTarget, CpuTexture, CpuUiRenderer};
use fret_render::{Affine2d, ClipShape, DrawCmd, DrawList, Rect};
use fret_render::{
    BorderColors, BorderWidths, Color, Corners, DamageRegion, GpuBgImagePayload,
    GpuGradientPayload, QuadDecoration, QuadPaint, SnapMode, TextureFit, TextureId, TexturePaint,
    TextureSampling, UvRect, font_resolver,
};
pub const TEXELS: [u8; 32] = [
    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0,
    255, 255, 0, 255, 0, 255, 255, 0, 0, 255,
];

pub fn scene() -> DrawList {
    let mut list = DrawList::new();
    list.push_transform_with_snap(Affine2d::IDENTITY.matrix(), SnapMode::Preserve);
    list.push_transform(Affine2d::IDENTITY.matrix());
    let bounds = Rect::new(2.25, 2.25, 20., 20.);
    list.push(DrawCmd::PushClip(ClipShape::host_rect(Rect::new(
        1.25, 1.25, 48., 30.,
    ))));
    list.push(DrawCmd::PushClip(ClipShape::rect(bounds)));
    let mut gradient = GpuGradientPayload {
        header_packed: 2 << 8,
        ..Default::default()
    };
    gradient.stop_colors[0] = [1., 0., 0., 1.];
    gradient.stop_colors[1] = [0., 0., 1., 1.];
    gradient.stop_positions[1] = 1.;
    let index = list
        .paint_payloads_mut()
        .push_dynamic_gradient(gradient)
        .unwrap();
    let decoration = list.push_decoration(&QuadDecoration::default().with(|d| {
        d.ring_width = 2.;
        d.ring_offset = -1.;
        d.ring_color = Color::WHITE;
        d.border_colors = Some(BorderColors {
            left: Color::from_linear(0., 1., 0., 1.),
            ..BorderColors::uniform(Color::WHITE)
        });
    }));
    list.push_gradient_quad(
        bounds,
        index,
        BorderWidths::all(3.),
        1.,
        QuadPaint {
            decoration: Some(decoration),
            ..Default::default()
        },
    );
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopClip);
    let bg = list
        .paint_payloads_mut()
        .push_dynamic_bg_image(GpuBgImagePayload {
            asset_id: 1,
            modes_packed: u32::from_le_bytes([0, 3, 1, 0]),
            tint_rgba: [0., 0.5, 0., 0.5],
            slice_insets: [0., 0., 1., 2.],
            ..Default::default()
        })
        .unwrap();
    assert!(list.push_bg_image(
        Rect::new(25.25, 2., 12., 12.),
        bg,
        Corners::default(),
        0.5,
        true
    ));
    for (i, fit) in [
        TextureFit::Fill,
        TextureFit::Contain,
        TextureFit::Cover,
        TextureFit::ScaleDown,
    ]
    .into_iter()
    .enumerate()
    {
        list.push_fitted_sprite(
            Rect::new(0.25 + 12. * i as f32, 25., 10., 8.),
            TextureId(1),
            UvRect::FULL,
            Color::WHITE,
            TexturePaint {
                sampling: TextureSampling::Nearest,
                ..Default::default()
            },
            fit,
        );
    }
    list.push(DrawCmd::PopTransform);
    list.push(DrawCmd::PopTransform);
    list
}

pub fn cpu_pixels(list: &DrawList) -> [u8; 48 * 36 * 4] {
    let fonts = font_resolver(|_| None);
    let mut cpu = CpuUiRenderer::new();
    cpu.register_texture(TextureId(1), CpuTexture::from_rgba8(4, 2, &TEXELS).unwrap());
    let mut pixels = [0; 48 * 36 * 4];
    cpu.render(
        list,
        CpuTarget {
            pixels: &mut pixels,
            width: 48,
            height: 36,
            stride: 48 * 4,
            scale_factor: 1.,
            format: Default::default(),
        },
        DamageRegion::FULL,
        &fonts,
    )
    .unwrap();
    pixels
}
