use crate::{
    Affine2d, BorderColors, BorderWidths, ClipShape, Color, Corners, DrawCmd, DrawList,
    GpuBgImagePayload, GpuGradientPayload, Gradient, GradientColorSpace, GradientStop,
    IndexedGradientInterpolation, NineSliceInsets, QuadDecoration, QuadPaint, Rect, SnapMode,
    TextureFit, TextureId, TexturePaint, TextureSampling, UvRect, oklab_to_linear_srgb,
    premultiply_linear_rgba,
};

use super::{Case, SIZE, Scene, TEXTURE_ID, Texture};

const BASE_TEXELS: [u8; 32] = [
    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0,
    255, 255, 0, 255, 0, 255, 255, 0, 0, 255,
];

fn indexed_paints() -> DrawList {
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

const MIP_BASE_SIZE: [u32; 2] = [16, 16];

fn mip_base_texels() -> [[u8; 4]; 16 * 16] {
    // Distinct edge colors expose filtering across the repeat sampler's seam.
    std::array::from_fn(|index| {
        if index.is_multiple_of(MIP_BASE_SIZE[0] as usize) {
            [255, 0, 0, 255]
        } else {
            [0, 255, 0, 255]
        }
    })
}

fn minified_background() -> DrawList {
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

fn oklab_over_color() -> DrawList {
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

const MIP_COLORS: &[[u8; 4]] = &[
    [0, 0, 255, 255],
    [255, 255, 0, 255],
    [255, 0, 255, 255],
    [0, 255, 255, 255],
];

const SLICE_TEXELS: [[u8; 4]; 9] = [
    [255, 0, 0, 255],
    [0, 255, 255, 255],
    [0, 255, 0, 255],
    [255, 0, 255, 255],
    [255; 4],
    [255, 255, 0, 255],
    [0, 0, 255, 255],
    [128, 128, 128, 255],
    [0, 0, 0, 255],
];

pub(super) fn build(case: Case) -> Scene {
    let base_image = || Texture {
        extent: [4, 2],
        base: BASE_TEXELS.as_chunks::<4>().0.to_vec(),
        higher_mips: &[],
        repeats: false,
    };
    let (draw_list, texture, instance_count) = match case {
        Case::IndexedPaints => (indexed_paints(), Some(base_image()), 6),
        Case::Gradient(space) => (gradient(case, space), None, 1),
        Case::OklchNearWhite
        | Case::OklchBelowCutoff
        | Case::OklchAboveCutoff
        | Case::OklchGray
        | Case::OklchNeutrals
        | Case::OklchTransparent
        | Case::OklchWrap => (gradient(case, IndexedGradientInterpolation::Oklch), None, 1),
        Case::OklabOverColor => (oklab_over_color(), None, 3),
        Case::MinifiedBackground => (
            minified_background(),
            Some(Texture {
                extent: MIP_BASE_SIZE,
                base: mip_base_texels().to_vec(),
                higher_mips: MIP_COLORS,
                repeats: true,
            }),
            1,
        ),
        Case::TransformedBackground => (transformed_background(), Some(base_image()), 1),
        Case::NineSlice => (
            nine_slice(),
            Some(Texture {
                extent: [3, 3],
                base: SLICE_TEXELS.to_vec(),
                higher_mips: &[],
                repeats: false,
            }),
            2,
        ),
        Case::SpriteClamp => (
            sprite_clamp(),
            Some(Texture {
                extent: MIP_BASE_SIZE,
                base: mip_base_texels().to_vec(),
                higher_mips: MIP_COLORS,
                repeats: false,
            }),
            1,
        ),
        Case::RoundedComposite => (rounded_composite(), None, 2),
        Case::HdrTones => (hdr_tones(), None, HDR_LIGHT_LEVELS.len() as u32),
    };
    Scene {
        case,
        draw_list,
        texture,
        instance_count,
    }
}

fn gradient(case: Case, interpolation: IndexedGradientInterpolation) -> DrawList {
    let mut list = DrawList::new();
    let red = Color::from_linear(1.0, 0.0, 0.0, 1.0);
    let gray = Color::from_linear(0.125, 0.125, 0.125, 1.0);
    let near_white = |bits| Color::from_linear(f32::from_bits(bits), 1.0, 1.0, 1.0);
    let polar = |chroma: f64, angles: [f64; 2]| {
        angles.map(|angle| {
            let (sin, cos) = angle.to_radians().sin_cos();
            let [r, g, b] = oklab_to_linear_srgb([0.65, chroma * cos, chroma * sin]);
            Color::from_linear(r as f32, g as f32, b as f32, 1.0)
        })
    };
    let colors = match case {
        Case::OklchNearWhite => [near_white(0x3f7fff80), red],
        Case::OklchBelowCutoff => [near_white(0x3f7fc8d7), red],
        Case::OklchAboveCutoff => [near_white(0x3f7fc8d6), red],
        Case::OklchGray => [gray, red],
        Case::OklchNeutrals => [gray, Color::WHITE],
        Case::OklchTransparent => [Color::from_linear(0.0, 0.0, 1.0, 0.0), red],
        Case::OklchWrap => polar(0.1, [170.0, -170.0]),
        Case::Gradient(IndexedGradientInterpolation::Oklch) => polar(0.16, [350.0, 30.0]),
        _ => [red, Color::from_linear(0.0, 0.0, 1.0, 1.0)],
    };
    let mut gradient = GpuGradientPayload {
        header_packed: 2 << 8 | u32::from(interpolation as u16) << 16,
        ..Default::default()
    };
    for (i, color) in colors.into_iter().enumerate() {
        gradient.stop_colors[i] = premultiply_linear_rgba(color.to_array());
        gradient.stop_positions[i] = i as f32;
    }
    let index = list
        .paint_payloads_mut()
        .push_dynamic_gradient(gradient)
        .unwrap();
    list.push_gradient_quad(
        Rect::new(4.0, 4.0, 41.0, 26.0),
        index,
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    list
}

fn transformed_background() -> DrawList {
    let mut list = DrawList::new();
    list.push_transform(Affine2d::from_cols([2.0, 0.0], [0.0, 2.0], [14.0, 8.0]).matrix());
    let index = list
        .paint_payloads_mut()
        .push_dynamic_bg_image(GpuBgImagePayload {
            asset_id: TEXTURE_ID.0,
            tint_rgba: premultiply_linear_rgba([0.25, 0.5, 1.0, 0.5]),
            ..Default::default()
        })
        .unwrap();
    assert!(list.push_bg_image(
        Rect::new(0.0, 0.0, 8.0, 6.0),
        index,
        Corners::default(),
        0.5,
        false
    ));
    list.push(DrawCmd::PopTransform);
    list
}

fn nine_slice() -> DrawList {
    let mut list = DrawList::new();
    for (bounds, inset_scale) in [
        (Rect::new(3.0, 5.0, 13.0, 12.0), 1.0),
        (Rect::new(19.0, 5.0, 24.0, 24.0), 0.5),
    ] {
        list.push_sprite(
            bounds,
            TEXTURE_ID,
            UvRect::FULL,
            Color::WHITE,
            TexturePaint {
                nine_slice: Some(NineSliceInsets {
                    inset_scale,
                    ..NineSliceInsets::all(1.0)
                }),
                sampling: TextureSampling::Nearest,
                ..TexturePaint::default()
            },
        );
    }
    list
}

fn sprite_clamp() -> DrawList {
    let mut list = DrawList::new();
    list.push_sprite(
        Rect::new(8.0, 10.0, 32.0, 22.0),
        TEXTURE_ID,
        UvRect {
            u0: -0.25,
            u1: 1.25,
            ..UvRect::FULL
        },
        Color::WHITE,
        TexturePaint::default(),
    );
    list
}

fn rounded_composite() -> DrawList {
    let mut list = DrawList::new();
    let rect = Rect::new(6.0, 4.0, 36.0, 28.0);
    let clip = Rect::new(10.0, 6.0, 28.0, 24.0);
    let quad = |list: &mut DrawList, color| {
        list.push_quad(
            rect,
            color,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    };
    quad(&mut list, Color::from_linear(1.0, 0.0, 0.0, 0.5));
    list.push(DrawCmd::PushClip(ClipShape::new(clip, Corners::all(6.0))));
    quad(&mut list, Color::from_linear(0.0, 0.0, 1.0, 0.5));
    list.push(DrawCmd::PopClip);
    list
}

const HDR_LIGHT_LEVELS: [f32; 6] = [0.0, 0.04, 0.21, 0.5, 0.875, 1.75];
const SWATCH_WIDTH: u32 = SIZE[0] / HDR_LIGHT_LEVELS.len() as u32;

fn hdr_color(level: f32) -> Color {
    Color::from_linear(level, level * 0.5, 0.08, 1.0)
}

fn hdr_tones() -> DrawList {
    let mut list = DrawList::new();
    for (i, level) in HDR_LIGHT_LEVELS.into_iter().enumerate() {
        list.push_quad(
            Rect::new(
                (i as u32 * SWATCH_WIDTH) as f32,
                0.0,
                SWATCH_WIDTH as f32,
                SIZE[1] as f32,
            ),
            hdr_color(level),
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    }
    list
}

/// Linear reference for the opaque swatches, including their above-white values.
/// The CPU's sRGB capture is checked against the SDR projection of these swatches.
pub fn hdr_reference_pixels() -> impl Iterator<Item = [f32; 4]> {
    (0..SIZE[0] * SIZE[1])
        .map(|i| hdr_color(HDR_LIGHT_LEVELS[(i % SIZE[0] / SWATCH_WIDTH) as usize]).to_array())
}
