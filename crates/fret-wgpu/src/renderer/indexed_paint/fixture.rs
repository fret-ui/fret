use super::{ExternalTextureDesc, PassTargetKey, TextureSamplerDesc, WgpuUiRenderer};
use fret_render::{
    AlphaMode, ColorTransfer, Corners, DrawList, GpuBgImagePayload, GpuGradientPayload, Rect,
    TextureId, UiSurface,
};

pub(super) const SIZE: [u32; 2] = [64, 64];
pub(super) const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 1.0,
};
pub(super) const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
pub(super) const ASSET: TextureId = TextureId(7);
pub(super) const QUAD: Rect = Rect::new(4.0, 4.0, 12.0, 12.0);
pub(super) const IMAGE: Rect = Rect::new(20.0, 4.0, 12.0, 12.0);

pub(super) fn setup(device: &wgpu::Device, adapter: &wgpu::Adapter) -> WgpuUiRenderer {
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 8,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TARGET.color_format(),
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    renderer
        .register_external_texture(
            ASSET,
            ExternalTextureDesc::from_texture(
                texture,
                ColorTransfer::Linear,
                AlphaMode::Straight,
                TextureSamplerDesc::default().with(|sampler| {
                    sampler.address_mode_u = wgpu::AddressMode::Repeat;
                }),
            ),
        )
        .unwrap();
    renderer
}

pub(super) fn gradient(red: f32) -> GpuGradientPayload {
    let mut row = GpuGradientPayload {
        header_packed: (2 << 8) | (1 << 16),
        ..Default::default()
    };
    row.stop_colors[0] = [red, 0.0, 0.0, 0.5];
    row.stop_colors[1] = [0.0, 0.0, 1.0, 1.0];
    row.stop_positions[1] = 1.0;
    row
}

pub(super) fn image(red: f32) -> GpuBgImagePayload {
    GpuBgImagePayload {
        asset_id: ASSET.0,
        modes_packed: u32::from_le_bytes([3, 1, 1, 0]),
        tint_rgba: [red, 0.5, 0.5, 0.5],
        slice_insets: [1.0, 2.0, 3.0, 4.0],
        ..Default::default()
    }
}

pub(super) fn extract(list: &mut DrawList, quad: Rect, colors: [f32; 2], gradient_count: usize) {
    list.clear();
    let paints = list.paint_payloads_mut();
    let bg = paints.push_dynamic_bg_image(image(colors[1])).unwrap();
    let first = paints.push_dynamic_gradient(gradient(colors[0])).unwrap();
    for _ in 1..gradient_count {
        paints.push_dynamic_gradient(gradient(colors[0])).unwrap();
    }
    list.push_gradient_quad(quad, first, Default::default(), 1.0, Default::default());
    assert!(list.push_bg_image(IMAGE, bg, Corners::default(), 0.5, true));
}
