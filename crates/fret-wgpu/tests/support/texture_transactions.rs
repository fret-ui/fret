use fret_render::{AlphaMode, Color, ColorTransfer, DrawList, Rect, TextureId, UiSurface, UvRect};
use fret_wgpu::{
    BackdropSource, ExternalTextureDesc, PassTargetKey, RenderError, TextureSamplerDesc,
    UiPassState, WgpuUiRenderer,
};

use crate::gpu_harness::noop_gpu;

const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const SURFACE: UiSurface = UiSurface::Offscreen {
    width: 4.0,
    height: 4.0,
    scale_factor: 1.0,
};

fn sampleable_texture(device: &wgpu::Device, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn linear_desc(texture: wgpu::Texture) -> ExternalTextureDesc {
    ExternalTextureDesc::from_texture(
        texture,
        ColorTransfer::Linear,
        AlphaMode::Premultiplied,
        TextureSamplerDesc::default(),
    )
}

fn textured_quad(id: TextureId) -> DrawList {
    let mut list = DrawList::new();
    list.push_external_texture(
        Rect::new(0.0, 0.0, 4.0, 4.0),
        id,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list
}

#[test]
fn superseded_and_rolled_back_texture_candidates_invalidate_prepared_passes() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut record = |renderer: &WgpuUiRenderer, state: &mut UiPassState| {
        renderer.prepare_layers(
            state,
            &mut encoder,
            [4; 2],
            BackdropSource::Clear(wgpu::Color::BLACK),
        )
    };
    let existing = TextureId(1);
    let added = TextureId(2);
    let existing_draw = textured_quad(existing);
    let added_draw = textured_quad(added);
    let desc = |label| linear_desc(sampleable_texture(&device, label));
    renderer
        .register_external_texture(existing, desc("original"))
        .unwrap();
    let mut original = renderer.create_pass_state();
    renderer
        .prepare(&mut original, &queue, &existing_draw, TARGET, SURFACE)
        .unwrap();
    let mut new_id = renderer.create_pass_state();
    let mut mode_change = renderer.create_pass_state();
    {
        let mut transaction = renderer.texture_transaction();
        transaction
            .stage(added, Some(desc("first candidate")))
            .unwrap();
        transaction
            .prepare(&mut new_id, &queue, &added_draw, TARGET, SURFACE)
            .unwrap();
        record(&transaction, &mut new_id).unwrap();

        transaction
            .stage(added, Some(desc("second candidate")))
            .unwrap();
        assert!(matches!(
            record(&transaction, &mut new_id),
            Err(RenderError::InvalidatedTextureCandidate)
        ));
        let stats = transaction
            .prepare(&mut new_id, &queue, &added_draw, TARGET, SURFACE)
            .unwrap();
        assert_eq!(stats.instance_upload_bytes, 0);
        record(&transaction, &mut new_id).unwrap();
        transaction
            .stage(
                existing,
                Some(desc("new mode").with(|desc| desc.alpha = AlphaMode::Straight)),
            )
            .unwrap();
        transaction
            .prepare(&mut mode_change, &queue, &existing_draw, TARGET, SURFACE)
            .unwrap();
        record(&transaction, &mut mode_change).unwrap();
        record(&transaction, &mut original).unwrap();
    }

    for state in [&mut new_id, &mut mode_change] {
        assert!(matches!(
            record(&renderer, state),
            Err(RenderError::InvalidatedTextureCandidate)
        ));
    }
    record(&renderer, &mut original).unwrap();
    assert_eq!(
        renderer
            .prepare(&mut original, &queue, &existing_draw, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes,
        0
    );
    assert!(
        renderer
            .prepare(&mut mode_change, &queue, &existing_draw, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes
            > 0
    );
    record(&renderer, &mut mode_change).unwrap();
}
