use std::num::NonZeroU32;

use fret_render::{Color, DrawList, Icon, Rect, UiSurface};
use fret_wgpu::atlas::GlyphAtlasBudget;
use fret_wgpu::{GlyphAtlasPressure, PassTargetKey, RenderError, UiPassState, WgpuUiRenderer};

use crate::gpu_harness::noop_gpu;

const IDENTITY: [[f32; 4]; 4] = glam::Mat4::IDENTITY.to_cols_array_2d();

#[test]
fn icon_raster_quota_converges_past_the_empty_cache_capacity() {
    use fret_render::{Color, Icon, IconPath, IconStyle, Rect};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_max_new_glyphs_per_frame(NonZeroU32::new(1).unwrap());
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let mut state = renderer.create_pass_state();
    let surface = UiSurface::Offscreen {
        width: 24.0,
        height: 24.0,
        scale_factor: 1.0,
    };
    let bounds = Rect::new(0.0, 0.0, 24.0, 24.0);
    let mut list = DrawList::new();
    for _ in 0..257 {
        list.push_icon(
            &Icon::new([IconPath::new("M48 48H52V52H48Z", IconStyle::Fill)]),
            bounds,
            Color::WHITE,
        );
    }
    list.push_icon(
        &Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]),
        bounds,
        Color::WHITE,
    );

    for _ in 0..258 {
        let stats = renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        assert!(stats.atlas_rasterizations <= 1);
        if stats.glyph_instances == 1 {
            assert_eq!(stats.deferred_glyph_rasters, 0);
            assert!(!state.has_deferred_glyphs());
            let reused = renderer
                .prepare(&mut state, &queue, &list, target, surface)
                .unwrap();
            assert_eq!(
                (reused.glyph_instances, reused.atlas_rasterizations),
                (1, 0)
            );
            return;
        }
    }
    panic!("the trailing visible icon did not reach the atlas");
}

#[test]
fn changed_icon_prefix_retries_when_the_resumed_suffix_is_cached() {
    use fret_render::{Color, Icon, IconPath, IconStyle, Rect};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let mut state = renderer.create_pass_state();
    let surface = UiSurface::Offscreen {
        width: 24.0,
        height: 24.0,
        scale_factor: 1.0,
    };
    let bounds = Rect::new(0.0, 0.0, 24.0, 24.0);
    let mut list = DrawList::new();
    let filled = || Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    let cached_suffix = filled();
    renderer.set_max_new_glyphs_per_frame(NonZeroU32::new(257).unwrap());
    for _ in 0..256 {
        list.push_icon(
            &Icon::new([IconPath::new("M48 48H52V52H48Z", IconStyle::Fill)]),
            bounds,
            Color::WHITE,
        );
    }
    list.push_icon(&cached_suffix, bounds, Color::WHITE);
    let warm = renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    assert_eq!((warm.atlas_rasterizations, warm.glyph_instances), (257, 1));

    renderer.set_max_new_glyphs_per_frame(NonZeroU32::new(1).unwrap());
    list.clear();
    list.push_icon(&filled(), bounds, Color::WHITE);
    list.push_icon(&filled(), bounds, Color::WHITE);
    let limited = renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    assert_eq!(
        (limited.glyph_instances, limited.deferred_glyph_rasters),
        (1, 1)
    );

    list.clear();
    list.push_icon(&filled(), bounds, Color::WHITE);
    list.push_icon(&cached_suffix, bounds, Color::WHITE);
    let resumed = renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    assert_eq!(
        (
            resumed.atlas_rasterizations,
            resumed.glyph_instances,
            resumed.deferred_glyph_rasters
        ),
        (0, 1, 1)
    );
    assert!(state.has_deferred_glyphs());
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::WorkQuota);

    let complete = renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    assert_eq!(
        (complete.glyph_instances, complete.deferred_glyph_rasters),
        (2, 0)
    );
    assert!(!state.has_deferred_glyphs());
    let reused = renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    assert_eq!(
        (reused.glyph_instances, reused.atlas_rasterizations),
        (2, 0)
    );
}

#[test]
fn clipped_out_space_never_becomes_an_empty_atlas_entry() {
    use fret_render::{ClipShape, DrawCmd, FontSource, GlyphKey, PositionedGlyph, font_resolver};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|_| {
        Some(FontSource {
            data: font,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        })
    });
    use skrifa::MetadataProvider;
    let space = skrifa::FontRef::from_index(font, 0)
        .unwrap()
        .charmap()
        .map(' ')
        .unwrap_or_default()
        .to_u32() as u16;
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0, 0.0, 32.0, 24.0,
    ))));
    let mut shifted = IDENTITY;
    shifted[3][0] = 112.0;
    list.push_transform(shifted);
    list.push_glyph_run(
        &[PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id: space,
                size_px_q4: 16 * 16,
            },
            x: 8.0,
            y: 30.0,
        }],
        Color::WHITE,
    );
    list.push(DrawCmd::PopTransform);
    list.push(DrawCmd::PopClip);
    let DrawCmd::PushTransform(transform) = list.commands()[1] else {
        unreachable!()
    };
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 128.0,
        height: 128.0,
        scale_factor: 1.0,
    };
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &list, target, surface, &fonts)
        .unwrap();
    assert_eq!(
        (
            stats.glyph_instances,
            stats.atlas_rasterizations,
            stats.atlas_upload_bytes
        ),
        (0, 0, 0)
    );

    *list.transform_mut(transform).unwrap() = IDENTITY;
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, target, surface),
        Err(RenderError::MissingFont(0))
    ));

    // Once a visible pen is resolved, its empty raster may be reused without a resolver.
    list.glyphs_mut()[0].y = 20.0;
    renderer
        .prepare_with_resolver(&mut state, &queue, &list, target, surface, &fonts)
        .unwrap();
    list.glyphs_mut()[0].x = 10.0;
    assert_eq!(
        renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap()
            .glyph_instances,
        0
    );
}

#[test]
fn recycling_one_atlas_page_forgets_its_glyphs_and_icons_and_keeps_pinned_tiles() {
    use fret_render::{FontSource, GlyphKey, IconPath, IconStyle, PositionedGlyph, font_resolver};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget {
        max_pages: 2,
        max_bytes: 2 * 32 * 32,
    });
    let surface = UiSurface::Offscreen {
        width: 64.0,
        height: 64.0,
        scale_factor: 1.0,
    };
    let data = font_test_data::AHEM;
    use skrifa::MetadataProvider;
    let font = skrifa::FontRef::from_index(data, 0).unwrap();
    let mut pinned = renderer.create_pass_state();
    let mut work = renderer.create_pass_state();
    let fonts = font_resolver(|_| {
        Some(FontSource {
            data,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        })
    });
    let first = DrawList::new();
    let scope = first.font_scope();
    let text = |glyph: char, size: u16| {
        let mut list = DrawList::new();
        list.set_font_scope(scope);
        list.push_glyph_run(
            &[PositionedGlyph {
                key: GlyphKey {
                    font_id: 0,
                    glyph_id: font.charmap().map(glyph).unwrap_or_default().to_u32() as u16,
                    size_px_q4: size * 16,
                },
                x: 8.0,
                y: 32.0,
            }],
            Color::WHITE,
        );
        list
    };
    let pinned_text = text('A', 28);
    let mut old = text('B', 12);
    let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    old.push_icon(&icon, Rect::new(40.0, 20.0, 8.0, 8.0), Color::WHITE);
    let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList| {
        renderer
            .prepare_with_resolver(state, &queue, list, target, surface, &fonts)
            .unwrap()
    };
    assert_eq!(
        prepare(&mut renderer, &mut pinned, &pinned_text).glyph_instances,
        1
    );
    assert_eq!(prepare(&mut renderer, &mut work, &old).glyph_instances, 2);
    assert_eq!(renderer.glyph_atlas_page_count(), 2);
    assert_eq!(
        prepare(&mut renderer, &mut work, &text('C', 28)).glyph_evictions,
        1
    );

    let mut probe = renderer.create_pass_state();
    assert_eq!(
        renderer
            .prepare(&mut probe, &queue, &pinned_text, target, surface)
            .unwrap()
            .atlas_rasterizations,
        0
    );
    assert!(matches!(
        renderer.prepare(&mut work, &queue, &old, target, surface),
        Err(RenderError::MissingFont(0))
    ));
    let replaced = prepare(&mut renderer, &mut work, &old);
    assert_eq!(
        (replaced.glyph_instances, replaced.atlas_rasterizations),
        (2, 2)
    );
    assert_eq!(renderer.glyph_atlas_page_count(), 2);
}
