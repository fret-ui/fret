use fret_render::{
    AlphaMode, BlendMode, ClipShape, Color as UiColor, ColorTransfer, Corners, DrawCmd, DrawList,
    GlyphRunSource, Rect, TextureId, TexturePaint, UiSurface, UvRect,
};
use fret_wgpu::{
    ExternalTextureDesc, GpuAdmissionLimits, GpuAdmissionResource, PassTargetKey, RenderError,
    TextureSamplerDesc, WgpuUiRenderer,
};

use crate::gpu_harness::{noop_gpu, texture};

fn surface(side: f32) -> UiSurface {
    UiSurface::Offscreen {
        width: side,
        height: side,
        scale_factor: 1.0,
    }
}

#[test]
fn implicit_texture_clips_share_admission_with_explicit_clips() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba16Float);
    let mut state = renderer.create_pass_state();
    let texture = texture(
        &device,
        32,
        32,
        target.color_format(),
        wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let id = TextureId(9);
    renderer
        .register_external_texture(
            id,
            ExternalTextureDesc::from_texture(
                texture,
                ColorTransfer::Linear,
                AlphaMode::Straight,
                TextureSamplerDesc::LINEAR,
            ),
        )
        .unwrap();
    let mut list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 32.0, 32.0);
    let corners = Corners::all(4.0);
    list.push_sprite(
        bounds,
        id,
        UvRect::FULL,
        UiColor::WHITE,
        TexturePaint::default(),
    );
    let admitted = renderer
        .prepare(&mut state, &queue, &list, target, surface(64.0))
        .unwrap();
    for (max_clip_paths, nested) in [(0, false), (1, true)] {
        let mut limits = GpuAdmissionLimits::default();
        limits.max_clip_paths = max_clip_paths;
        renderer.set_gpu_admission_limits(limits);
        list.clear();
        if nested {
            list.push(DrawCmd::PushClip(ClipShape::new(bounds, corners)));
            list.push_external_texture(bounds, id, UvRect::FULL, UiColor::WHITE, corners);
            list.push(DrawCmd::PopClip);
        } else {
            list.push_sprite(
                bounds,
                id,
                UvRect::FULL,
                UiColor::WHITE,
                TexturePaint {
                    corners,
                    ..Default::default()
                },
            );
        }
        assert!(matches!(
            renderer.prepare(&mut state, &queue, &list, target, surface(64.0)),
            Err(RenderError::GpuAdmissionExceeded { resource: GpuAdmissionResource::ClipPaths, requested, limit })
                if limit == u64::from(max_clip_paths) && requested == limit + 1
        ));
        assert_eq!(state.last_stats(), admitted);
    }
}

#[test]
fn reusable_empty_payload_validates_glyph_ranges_and_skips_empty_runs() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba16Float);
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 32.0, 32.0);
    list.push(DrawCmd::PushClip(ClipShape::rect(bounds)));
    list.push_glyph_pass(
        GlyphRunSource::Text { start: 0, count: 1 },
        UiColor::WHITE,
        [0.0; 2],
        0.0,
    );
    list.push(DrawCmd::PopClip);
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, target, surface(64.0)),
        Err(RenderError::InvalidGlyphRange)
    ));

    list.clear();
    list.push(DrawCmd::PushLayer {
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        bounds,
        color_matrix: None,
    });
    list.push_glyph_pass(
        GlyphRunSource::Text { start: 0, count: 0 },
        UiColor::WHITE,
        [0.0; 2],
        0.0,
    );
    list.push(DrawCmd::PopLayer);
    let stats = renderer
        .prepare(&mut state, &queue, &list, target, surface(64.0))
        .unwrap();
    assert_eq!(stats.glyph_instances, 0);
    assert_eq!(state.layer_count(), 0);
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
}

#[test]
fn w2a_slot_inside_even_a_hidden_layer_is_an_error() {
    use fret_render::{BlendMode, DrawCmd, Rect};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = surface(10.0);
    let bounds = Rect::new(0.0, 0.0, 10.0, 10.0);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushLayer {
        opacity: 0.0,
        blend_mode: BlendMode::SrcOver,
        bounds,
        color_matrix: None,
    });
    list.push(DrawCmd::RenderSlot { id: 4, bounds });
    list.push(DrawCmd::PopLayer);
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, target, surface),
        Err(RenderError::RenderSlotInIsolatedLayer)
    ));
}
