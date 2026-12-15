use fret_cpu::{CpuTarget, CpuTexture, CpuUiRenderer};
use fret_render::{Affine2d, ClipShape, DrawCmd, DrawList, Rect};
use fret_render::{
    BorderColors, BorderWidths, Color, Corners, DamageRegion, GpuBgImagePayload,
    GpuGradientPayload, Gradient, GradientColorSpace, GradientStop, QuadDecoration, QuadPaint,
    SnapMode, TextureFit, TextureId, TexturePaint, TextureSampling, UvRect, font_resolver,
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

pub const MIP_BASE_SIZE: [u32; 2] = [16, 16];

pub fn mip_base_texels() -> [[u8; 4]; 16 * 16] {
    // Distinct edge colors expose filtering across the repeat sampler's seam.
    std::array::from_fn(|index| {
        if index.is_multiple_of(MIP_BASE_SIZE[0] as usize) {
            [255, 0, 0, 255]
        } else {
            [0, 255, 0, 255]
        }
    })
}

pub fn minified_background() -> DrawList {
    let mut list = DrawList::new();
    let index = list
        .paint_payloads_mut()
        .push_dynamic_bg_image(GpuBgImagePayload {
            asset_id: 1,
            tint_rgba: [1.; 4],
            ..Default::default()
        })
        .unwrap();
    // Minify vertically to select a lower mip under implicit sampling. Magnify
    // horizontally so the first and last fragments hit the base-level edge texels.
    assert!(list.push_bg_image(
        Rect::new(8., 10., 32., 2.),
        index,
        Corners::default(),
        1.,
        false
    ));
    list
}

pub fn oklab_over_color() -> DrawList {
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0., 0., 48., 36.),
        Color::from_linear(0.18, 0.12, 0.08, 1.),
        BorderWidths::default(),
        1.,
        QuadPaint::default(),
    );
    let mut gradient = GpuGradientPayload {
        header_packed: 2 << 8 | 1 << 16,
        ..Default::default()
    };
    gradient.stop_colors[0] = [0., 0.5, 0., 0.5];
    gradient.stop_colors[1] = [0., 0., 0.5, 0.5];
    gradient.stop_positions[1] = 1.;
    let index = list
        .paint_payloads_mut()
        .push_dynamic_gradient(gradient)
        .unwrap();
    let decoration = list.push_decoration(&QuadDecoration::default().with(|quad| {
        quad.gradient = Some(Gradient::Linear {
            angle: 0.,
            color_space: GradientColorSpace::Oklab,
            stops: [
                GradientStop {
                    offset: 0.,
                    color: Color::from_linear(0., 1., 0., 0.5),
                },
                GradientStop {
                    offset: 1.,
                    color: Color::from_linear(0., 0., 1., 0.5),
                },
            ]
            .into_iter()
            .collect(),
        });
    }));
    list.push_gradient_quad(
        Rect::new(4., 2., 40., 14.),
        index,
        BorderWidths::default(),
        1.,
        QuadPaint::default(),
    );
    list.push_quad(
        Rect::new(4., 20., 40., 14.),
        Color::TRANSPARENT,
        BorderWidths::default(),
        1.,
        QuadPaint {
            decoration: Some(decoration),
            ..Default::default()
        },
    );
    list
}

pub fn cpu_pixels(list: &DrawList, [width, height]: [u32; 2], texels: &[u8]) -> [u8; 48 * 36 * 4] {
    let fonts = font_resolver(|_| None);
    let mut cpu = CpuUiRenderer::new();
    cpu.register_texture(
        TextureId(1),
        CpuTexture::from_rgba8(width, height, texels).unwrap(),
    );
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
