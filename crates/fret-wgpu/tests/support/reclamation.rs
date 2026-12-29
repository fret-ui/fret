use super::*;
use fret_render::{DrawCmd, Icon, IconPath, IconStyle, Rect};
use fret_wgpu::{BatchBreakCounts, atlas::GlyphAtlasBudget};

#[test]
fn icon_reclamation_and_fragmented_reset_match_a_fresh_atlas() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget {
        max_pages: 1,
        max_bytes: 64 * 64,
    });
    let mut state = renderer.create_pass_state();
    let size = [64; 2];
    let mut list = DrawList::new();
    let icons = [
        "M0 0H24V24H0Z",
        "M0 0H24L0 24Z",
        "M0 24H24L24 0Z",
        "M0 0H24L24 24Z",
        "M0 0L24 24H0Z",
    ]
    .map(|path| Icon::new([IconPath::new(path, IconStyle::Fill)]));
    let cells = |list: &mut DrawList, order: &[usize]| {
        list.clear();
        for (i, &id) in order.iter().enumerate() {
            let rect = Rect::new((i % 2 * 32) as f32, (i / 2 * 32) as f32, 30.0, 30.0);
            list.push_icon(&icons[id], rect, Color::WHITE);
        }
    };
    for order in [&[0][..], &[0, 1, 2, 3], &[0, 1]] {
        cells(&mut list, order);
        let stats = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
        assert_eq!(stats.glyph_evictions, 0);
    }
    // Reclaim both stale slots. Request an evicted icon again immediately.
    cells(&mut list, &[4, 2, 0, 1]);
    let partial = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
    assert_eq!(
        (
            partial.glyph_evictions,
            partial.reclaimed_tiles,
            partial.atlas_rasterizations
        ),
        (1, 2, 2)
    );
    let recycled = render(&gpu, &renderer, &state, size).0;
    let mut cold = renderer.create_sandbox_pass_state(Default::default());
    prepare(&mut renderer, &mut cold, &gpu.2, &list, size, 1.0);
    assert_pixels(&recycled, &render(&gpu, &renderer, &cold, size).0);

    list.clear();
    list.push_icon(&icons[3], Rect::new(1.0, 1.0, 62.0, 62.0), Color::WHITE);
    let reset = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
    assert_eq!(
        (
            reset.glyph_evictions,
            reset.reclaimed_tiles,
            reset.atlas_rasterizations
        ),
        (1, 0, 1)
    );
    let mut cold = renderer.create_sandbox_pass_state(Default::default());
    prepare(&mut renderer, &mut cold, &gpu.2, &list, size, 1.0);
    assert_pixels(
        &render(&gpu, &renderer, &state, size).0,
        &render(&gpu, &renderer, &cold, size).0,
    );
    cells(&mut list, &[4, 2, 0, 1]);
    let rebuilt = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
    assert_eq!(rebuilt.atlas_rasterizations, 4);
    assert_pixels(&render(&gpu, &renderer, &state, size).0, &recycled);
}

#[test]
fn new_masks_follow_the_run_across_a_color_glyph() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget {
        max_pages: 3,
        max_bytes: 3 * 64 * 64,
    });
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let size = [128, 64];
    let large = glyph(0, 'A', 34, 2.0, 40.0);
    for seed in [glyph(0, 'B', 30, 2.0, 40.0), large] {
        list.clear();
        list.push_glyph_run(&[seed], Color::WHITE);
        prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
    }
    // The first coverage page has room for both small masks, but placing them
    // there would split the run between three pages instead of two.
    list.clear();
    list.push_glyph_run(
        &[
            large,
            glyph(5, '😀', 20, 42.0, 40.0),
            glyph(4, '中', 14, 70.0, 40.0),
            glyph(7, 'F', 14, 100.0, 40.0),
        ],
        Color::WHITE,
    );
    let stats = prepare(&mut renderer, &mut state, &gpu.2, &list, size, 1.0);
    assert_eq!((stats.atlas_pages, stats.glyph_instances), (3, 4));
    assert_eq!(
        stats
            .batch_breaks
            .count(BatchBreakReason::TextureOrAtlasPage),
        1
    );
    let (actual, record) = render(&gpu, &renderer, &state, size);
    assert_eq!((record.draw_calls, record.bind_group_updates[1]), (2, 2));
    let mut cold = renderer.create_sandbox_pass_state(Default::default());
    prepare(&mut renderer, &mut cold, &gpu.2, &list, size, 1.0);
    assert_pixels(&actual, &render(&gpu, &renderer, &cold, size).0);
}

#[test]
fn transform_boundary_matches_the_trace_and_dynamic_offsets() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let size = [64; 2];
    let quad = |list: &mut DrawList| {
        list.push_quad(
            Rect::new(2.0, 2.0, 24.0, 24.0),
            Color::WHITE,
            Default::default(),
            0.5,
            Default::default(),
        )
    };
    list.push_transform(
        glam::Mat4::from_scale_rotation_translation(
            glam::vec3(1.0, 1.25, 1.0),
            glam::Quat::IDENTITY,
            glam::vec3(1.0, 1.0, 0.0),
        )
        .to_cols_array_2d(),
    );
    quad(&mut list);
    list.push(DrawCmd::PopTransform);
    list.push_transform(
        glam::Mat4::from_scale_rotation_translation(
            glam::vec3(1.25, 1.0, 1.0),
            glam::Quat::IDENTITY,
            glam::vec3(8.0, 8.0, 0.0),
        )
        .to_cols_array_2d(),
    );
    quad(&mut list);
    list.push(DrawCmd::PopTransform);
    let surface = UiSurface::Offscreen {
        width: 64.0,
        height: 64.0,
        scale_factor: 1.0,
    };
    let (stats, trace) = renderer
        .prepare_with_trace(
            &mut state,
            &gpu.2,
            &list,
            TARGET,
            surface,
            &font_resolver(|_| None),
        )
        .unwrap();
    let mut counted = BatchBreakCounts::default();
    for boundary in trace {
        counted.record(boundary.reason);
    }
    assert_eq!(stats.batch_breaks, counted);
    assert_eq!(counted.count(BatchBreakReason::TransformChange), 1);
    let (pixels, record) = render(&gpu, &renderer, &state, size);
    assert_eq!(record.draw_calls, 2);
    assert_eq!(record.bind_group_updates, [2, 0, 0, 0]);
    assert_eq!(record.pipeline_updates, 1);
    assert!(pixels[12 * 64 + 12][3] > pixels[4 * 64 + 4][3]);
}
