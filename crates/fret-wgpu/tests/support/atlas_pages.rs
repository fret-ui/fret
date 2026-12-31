use std::collections::HashSet;
use std::num::NonZeroU32;

use fret_render::{
    ClipShape, Color, DrawCmd, DrawList, FontScope, GlyphKey, GlyphRunSource, Icon, IconPath,
    IconStyle, PositionedGlyph, Rect, UiSurface, font_resolver, next_font_namespace,
};
use fret_wgpu::{
    FrameRingUpload, GlyphAtlasPressure, PrepareFallbackReason, PrepareReuseOutcome, RenderError,
    StagingRing, UiPassState, WgpuUiRenderer, atlas::GlyphAtlasBudget,
};
use skrifa::{FontRef, MetadataProvider};

use super::{
    IDENTITY, SIDE, TARGET, assert_no_upload, at, headless_gpu, positioned_glyph, projection,
    read_pixels, record_pixels, regular_font, render_pixels,
};

// Noto Sans CJK SC 2.004 subset U+4E00–U+53FB. See the adjacent OFL notice.
const CJK: &[u8] = include_bytes!("../fixtures/atlas_cjk.otf");
const EMOJI: &[u8] = font_test_data::CBDT;
const SURFACE_COUNT: usize = 4;
const COLUMNS: usize = 16;
const ROWS: usize = 24;
const CELL: usize = 80;
const CJK_PER_SURFACE: usize = COLUMNS * ROWS - 1;
const WIDTH: usize = COLUMNS * CELL;
const HEIGHT: usize = ROWS * CELL;
const SCALE: f32 = 2.0;
const SURFACE: UiSurface = UiSurface::Offscreen {
    width: WIDTH as f32 / SCALE,
    height: HEIGHT as f32 / SCALE,
    scale_factor: SCALE,
};

fn assert_budget_exhausted(state: &UiPassState) {
    assert_eq!(
        state.glyph_atlas_pressure(),
        GlyphAtlasPressure::BudgetExhausted
    );
    assert!(!state.has_deferred_glyphs());
    assert!(state.has_budget_dropped_glyphs());
}

fn filled_icon(side: f32, color: Color) -> DrawList {
    let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    let mut list = DrawList::new();
    list.push_icon(&icon, Rect::new(0.0, 0.0, side, side), color);
    list
}

fn text_with_chrome(private: bool) -> DrawList {
    let mut list = DrawList::new();
    list.push(super::quad(Rect::new(0., 0., 128., 128.), super::BLUE));
    let glyphs = [positioned_glyph(font_test_data::AHEM, 'A', 24, 8., 48.)];
    if private {
        list.append_glyphs_at(&glyphs, [0.; 2]);
        list.push_glyph_pass(
            GlyphRunSource::PrivateText { start: 0, count: 1 },
            Color::WHITE,
            [0.; 2],
            0.,
        );
    } else {
        list.push_glyph_run(&glyphs, Color::WHITE);
    }
    list
}

#[test]
fn exhausted_atlas_keeps_chrome_and_recovers_the_same_draw_list() {
    let (adapter, device, queue) = headless_gpu();
    let fonts = font_resolver(|_| Some(regular_font(font_test_data::AHEM)));
    let list = text_with_chrome(false);
    for budget in [
        GlyphAtlasBudget::new(0, 0),
        GlyphAtlasBudget::new(0, 1 << 20),
        GlyphAtlasBudget::new(1, 0),
        GlyphAtlasBudget::new(1, 128),
    ] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        renderer.set_glyph_atlas_budget(budget);
        let warm = renderer
            .prewarm_glyphs(
                &queue,
                fret_wgpu::GlyphPrewarmRequest::new(
                    list.font_scope(),
                    (super::SURFACE, IDENTITY),
                    list.glyphs(),
                    GlyphRunSource::Text { start: 0, count: 1 },
                ),
                &fonts,
            )
            .unwrap();
        assert_eq!(warm.pressure, GlyphAtlasPressure::BudgetExhausted);
        assert_eq!((warm.deferred, warm.newly_rasterized), (1, 0));
        for recovered in [false, true] {
            if recovered {
                renderer.set_glyph_atlas_budget(Default::default());
            }
            let stats = renderer
                .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
                .unwrap();
            assert_eq!(stats.quad_instances, 1);
            assert_eq!(stats.glyph_instances, u32::from(recovered));
            assert_eq!(stats.budget_dropped_glyphs, u32::from(!recovered));
            assert_eq!(stats.deferred_glyph_rasters, 0);
            let pixels = render_pixels(
                &device,
                &queue,
                &renderer,
                &state,
                [projection()],
                (TARGET, None),
            );
            let blue = [0, 0, 255, 255];
            assert_eq!(at(&pixels, 100, 100), blue);
            let name = if recovered {
                assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
                assert!(!state.has_budget_dropped_glyphs());
                assert_eq!(at(&pixels, 16, 40), [255; 4]);
                "atlas-recovered.png"
            } else {
                assert_budget_exhausted(&state);
                assert_eq!(stats.atlas_bytes, 0);
                assert!(pixels.iter().all(|pixel| *pixel == blue));
                "atlas-exhausted.png"
            };
            if budget.max_bytes == 128 {
                super::gpu_harness::capture_artifact(name, [SIDE; 2], &pixels);
            }
        }
    }
}

#[test]
fn zero_budget_keeps_resident_glyphs_and_icons_but_blocks_new_tiles() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let fonts = font_resolver(|_| Some(regular_font(font_test_data::AHEM)));
    let mut state = renderer.create_pass_state();
    let mut list = text_with_chrome(false);
    let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList| {
        renderer
            .prepare_with_resolver(state, &queue, list, TARGET, super::SURFACE, &fonts)
            .unwrap()
    };
    assert_eq!(prepare(&mut renderer, &mut state, &list).glyph_instances, 1);
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(0, 0));
    list.push_glyph_run(
        &[positioned_glyph(font_test_data::AHEM, 'B', 24, 56., 48.)],
        Color::WHITE,
    );
    let stats = prepare(&mut renderer, &mut state, &list);
    assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (1, 1));
    assert_budget_exhausted(&state);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 16, 40), [255; 4]);
    assert_eq!(at(&pixels, 64, 40), [0, 0, 255, 255]);

    renderer.set_glyph_atlas_budget(Default::default());
    let mut icons = filled_icon(24., super::RED);
    renderer
        .prepare(&mut state, &queue, &icons, TARGET, super::SURFACE)
        .unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, 128));
    let new_icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    icons.push_icon(&new_icon, Rect::new(32., 0., 24., 24.), Color::WHITE);
    let stats = renderer
        .prepare(&mut state, &queue, &icons, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (1, 1));
    assert_budget_exhausted(&state);
    renderer.set_glyph_atlas_budget(Default::default());
    let stats = renderer
        .prepare(&mut state, &queue, &icons, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (2, 0));
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
}

#[test]
fn private_budget_drops_do_not_mask_public_work_quota() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_private_glyph_atlas_budget(GlyphAtlasBudget::new(0, 0));
    renderer.set_max_new_glyphs_per_frame(NonZeroU32::new(1).unwrap());
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|_| Some(regular_font(font)));
    let mut list = text_with_chrome(true);
    list.push_glyph_run(
        &[
            positioned_glyph(font, 'A', 24, 40., 48.),
            positioned_glyph(font, 'B', 24, 72., 48.),
        ],
        Color::WHITE,
    );
    let mut state = renderer.create_pass_state();
    for (visible, deferred) in [(1, true), (2, false), (2, false)] {
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_eq!(stats.glyph_instances, visible);
        assert_eq!(stats.budget_dropped_glyphs, 0);
        assert_eq!(stats.deferred_glyph_rasters, u32::from(deferred));
        assert!(state.has_budget_dropped_glyphs());
        if deferred {
            assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::WorkQuota);
            assert!(state.has_deferred_glyphs());
        } else {
            assert_budget_exhausted(&state);
        }
    }
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );
}

#[test]
fn public_budget_drops_do_not_mask_work_quota_in_prepare_or_warmup() {
    let (adapter, device, queue) = headless_gpu();
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|id| {
        [font, EMOJI]
            .get(id as usize)
            .map(|&font| regular_font(font))
    });
    let mut emoji = positioned_glyph(EMOJI, '😀', 24, 40., 48.);
    emoji.key.font_id = 1;
    let mut list = DrawList::new();
    list.push_glyph_run(
        &[
            positioned_glyph(font, 'A', 24, 8., 48.),
            emoji,
            positioned_glyph(font, 'B', 24, 72., 48.),
        ],
        Color::WHITE,
    );
    let renderer = || {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, 1 << 20));
        renderer.set_max_new_glyphs_per_frame(NonZeroU32::new(2).unwrap());
        renderer
    };
    let mut draw = renderer();
    let mut warm = renderer();
    let mut state = draw.create_pass_state();
    for (visible, pressure) in [
        (1, GlyphAtlasPressure::WorkQuota),
        (2, GlyphAtlasPressure::BudgetExhausted),
    ] {
        let stats = draw
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_eq!(
            (stats.glyph_instances, stats.budget_dropped_glyphs),
            (visible, 1)
        );
        assert_eq!(state.glyph_atlas_pressure(), pressure);
        assert!(state.has_budget_dropped_glyphs());
        assert_eq!(state.has_deferred_glyphs(), visible == 1);

        let progress = warm
            .prewarm_glyphs(
                &queue,
                fret_wgpu::GlyphPrewarmRequest::new(
                    list.font_scope(),
                    (super::SURFACE, IDENTITY),
                    list.glyphs(),
                    GlyphRunSource::Text { start: 0, count: 3 },
                ),
                &fonts,
            )
            .unwrap();
        assert_eq!(progress.pressure, pressure);
        assert_eq!(progress.already_resident, visible - 1);
        assert_eq!(progress.newly_rasterized, 1);
        assert_eq!(progress.deferred, 3 - visible);
    }
}

#[test]
fn private_limits_apply_before_and_after_lazy_initialization_including_sandbox() {
    let (adapter, device, queue) = headless_gpu();
    let fonts = font_resolver(|_| Some(regular_font(font_test_data::AHEM)));
    for restricted in [false, true] {
        let mut list = text_with_chrome(true);
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        assert_eq!(
            renderer.private_glyph_atlas_budget(),
            fret_wgpu::RenderBudgetPreset::recommended_for(&adapter).private_glyph_atlas_budget()
        );
        let mut state = if restricted {
            renderer.create_sandbox_pass_state(Default::default())
        } else {
            renderer.create_pass_state()
        };
        let enabled = if restricted {
            GlyphAtlasBudget::new(8, 16 << 20)
        } else {
            GlyphAtlasBudget::new(1, 256 << 10)
        };
        for visible in [false, true, true] {
            let budget = if visible {
                enabled
            } else {
                GlyphAtlasBudget::new(0, 0)
            };
            renderer.set_private_glyph_atlas_budget(budget);
            assert_eq!(renderer.private_glyph_atlas_budget(), budget);
            let stats = renderer
                .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
                .unwrap();
            assert_eq!(
                (
                    stats.atlas_pages,
                    stats.atlas_bytes,
                    renderer.glyph_atlas_page_count()
                ),
                (0, 0, 0)
            );
            assert_eq!(
                (
                    stats.glyph_instances,
                    stats.budget_dropped_glyphs,
                    stats.deferred_glyph_rasters,
                    stats.atlas_rasterizations,
                    stats.atlas_upload_bytes
                ),
                (0, 0, 0, 0, 0)
            );
            assert!(stats.private_atlas_pages <= 1 && stats.private_atlas_bytes <= 256 * 1024);
            assert!(stats.peak_vram_estimate_bytes >= stats.private_atlas_bytes);
            let pixels =
                super::read_layers::<[u8; 4]>(&device, &queue, &renderer, &mut state, TARGET);
            assert_eq!(at(&pixels, 100, 100), [0, 0, 255, 255]);
            if visible {
                assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
                assert_eq!(stats.private_atlas_pages, 1);
                assert!(stats.private_atlas_bytes > 0);
                assert_eq!(at(&pixels, 16, 40), [255; 4]);
            } else {
                assert_budget_exhausted(&state);
                assert_eq!(at(&pixels, 16, 40), [0, 0, 255, 255]);
            }
        }
        list.append_glyphs_at(
            &[positioned_glyph(font_test_data::AHEM, 'B', 24, 56., 48.)],
            [0.; 2],
        );
        list.push_glyph_pass(
            GlyphRunSource::PrivateText { start: 1, count: 1 },
            Color::WHITE,
            [0.; 2],
            0.,
        );
        renderer.set_private_glyph_atlas_budget(GlyphAtlasBudget::new(0, 0));
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_budget_exhausted(&state);
        assert_eq!((stats.budget_dropped_glyphs, stats.glyph_instances), (0, 0));
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None),
        );
        assert_eq!(at(&pixels, 16, 40), [255; 4]);
        assert_eq!(at(&pixels, 64, 40), [0, 0, 255, 255]);
        renderer.set_private_glyph_atlas_budget(enabled);
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
        assert_eq!((stats.budget_dropped_glyphs, stats.glyph_instances), (0, 0));
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None),
        );
        assert_eq!(at(&pixels, 64, 40), [255; 4]);
    }
}

#[test]
fn private_budget_getter_reports_enforced_geometry() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let list = text_with_chrome(true);
    let mut state = renderer.create_pass_state();
    let fonts = font_resolver(|_| Some(regular_font(font_test_data::AHEM)));
    let mut budget = GlyphAtlasBudget::new(0, 0);
    for (extent, layers) in [(4096, 8), (8192, 16)] {
        budget.max_page_extent = extent;
        budget.distance_array_layers = layers;
        renderer.set_private_glyph_atlas_budget(budget);
        let effective = renderer.private_glyph_atlas_budget();
        assert_eq!(
            (effective.max_page_extent, effective.distance_array_layers),
            (2048, 4)
        );
        renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_budget_exhausted(&state);
    }
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );
}

#[test]
fn mixed_frame_recovers_after_private_growth_or_trim() {
    let (adapter, device, queue) = headless_gpu();
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|_| Some(regular_font(font)));
    let mut list = DrawList::new();
    list.push_glyph_run(&[positioned_glyph(font, 'A', 24, 8., 48.)], Color::WHITE);
    list.append_glyphs_at(&[positioned_glyph(font, 'B', 24, 56., 48.)], [0.; 2]);
    list.push_glyph_pass(
        GlyphRunSource::PrivateText { start: 1, count: 1 },
        Color::WHITE,
        [0.; 2],
        0.,
    );
    let budget = GlyphAtlasBudget::new(1, 26 * 26);
    let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList| {
        renderer
            .prepare_with_resolver(state, &queue, list, TARGET, super::SURFACE, &fonts)
            .unwrap()
    };
    for trim in [false, true] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut limits = fret_wgpu::GpuAdmissionLimits::default();
        limits.max_glyph_evictions_per_frame = 0;
        renderer.set_gpu_admission_limits(limits);
        let mut state = renderer.create_pass_state();
        if trim {
            renderer.set_private_glyph_atlas_budget(budget);
            assert_eq!(
                prepare(&mut renderer, &mut state, &text_with_chrome(true)).private_atlas_pages,
                1
            );
        } else {
            renderer.set_private_glyph_atlas_budget(GlyphAtlasBudget::new(0, 0));
        }
        for _ in 0..2 {
            assert_eq!(prepare(&mut renderer, &mut state, &list).glyph_instances, 1);
            assert_budget_exhausted(&state);
        }
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Hit)
        );
        let pixels = |renderer: &WgpuUiRenderer, state: &UiPassState| {
            render_pixels(
                &device,
                &queue,
                renderer,
                state,
                [projection()],
                (TARGET, None),
            )
        };
        assert_eq!(at(&pixels(&renderer, &state), 64, 40), [0; 4]);

        if trim {
            assert_eq!(renderer.trim_idle_private_glyph_pages(0, 0), 1);
        } else {
            renderer.set_private_glyph_atlas_budget(budget);
        }
        let recovered = prepare(&mut renderer, &mut state, &list);
        assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Miss(
                PrepareFallbackReason::AtlasChanged
            ))
        );
        assert_eq!(
            (recovered.glyph_instances, recovered.private_atlas_pages),
            (1, 1)
        );
        let pixels = pixels(&renderer, &state);
        assert_eq!(at(&pixels, 16, 40), [255; 4]);
        assert_eq!(at(&pixels, 64, 40), [255; 4]);
    }
}

#[test]
fn clipped_sandbox_private_glyphs_have_run_level_batch_telemetry() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|_| Some(regular_font(font)));
    let sample = |renderer: &mut WgpuUiRenderer, count| {
        let mut state = renderer.create_sandbox_pass_state(Default::default());
        let mut list = DrawList::new();
        list.push(DrawCmd::PushLayer {
            bounds: Rect::new(0., 0., 128., 128.),
            opacity: 1.,
            blend_mode: fret_render::BlendMode::SrcOver,
            effect: None,
        });
        list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
            10., 40., 90., 4.,
        ))));
        let mut transform = IDENTITY;
        transform[3][0] = 4.;
        list.push_transform(transform);
        let glyphs: Vec<_> = (0..count)
            .map(|index| positioned_glyph(font, 'A', 12, 4. + 12. * index as f32, 46.))
            .collect();
        list.append_glyphs_at(&glyphs, [0.; 2]);
        list.push_glyph_pass(
            GlyphRunSource::PrivateText { start: 0, count },
            Color::WHITE,
            [0.; 2],
            0.,
        );
        list.push(DrawCmd::PopTransform);
        list.push(DrawCmd::PopClip);
        list.push(DrawCmd::PopLayer);
        let prepared = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
        assert_eq!(prepared.glyph_instances, 0);
        let pixels = super::read_layers::<[u8; 4]>(&device, &queue, renderer, &mut state, TARGET);
        assert_eq!(at(&pixels, 12, 41), [255; 4]);
        assert_eq!(
            at(&pixels, 96, 41),
            if count == 8 { [255; 4] } else { [0; 4] }
        );
        assert_eq!(at(&pixels, 9, 41), [0; 4]);
        assert_eq!(at(&pixels, 12, 39), [0; 4]);
        super::gpu_harness::capture_artifact(
            &format!("private-sandbox-clipped-{count}.png"),
            [SIDE; 2],
            &pixels,
        );
        let completed = state.last_stats();
        (
            prepared.draw_calls,
            prepared.batch_breaks,
            completed.draw_calls,
            completed.batch_breaks,
        )
    };
    assert_eq!(sample(&mut renderer, 1), sample(&mut renderer, 8));
}

#[test]
fn private_run_length_is_absent_from_frame_counters_and_batch_traces() {
    let (adapter, device, queue) = headless_gpu();
    let fonts = font_resolver(|_| Some(regular_font(font_test_data::AHEM)));
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let sample = |renderer: &mut WgpuUiRenderer, count| {
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        let glyphs =
            [8., 36., 64., 92.].map(|x| positioned_glyph(font_test_data::AHEM, 'A', 24, x, 48.));
        list.append_glyphs_at(&glyphs[..count], [0.; 2]);
        list.push_glyph_pass(
            GlyphRunSource::PrivateText {
                start: 0,
                count: count as u32,
            },
            Color::WHITE,
            [0.; 2],
            0.,
        );
        list.push(super::quad(Rect::new(0., 0., 128., 12.), super::BLUE));
        let prepared = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_eq!(prepared.glyph_instances, 0);
        assert_eq!(state.batch_trace().count(), 0);
        let pixels = super::read_layers::<[u8; 4]>(&device, &queue, renderer, &mut state, TARGET);
        assert_eq!(
            at(&pixels, 100, 40),
            if count == 4 { [255; 4] } else { [0; 4] }
        );
        let completed = state.last_stats();
        assert_eq!(
            completed.peak_vram_estimate_bytes,
            completed.private_atlas_bytes + completed.instance_upload_bytes
        );
        (prepared, completed)
    };
    assert_eq!(sample(&mut renderer, 1), sample(&mut renderer, 4));
}

#[test]
fn private_residency_tracks_retired_leases_idle_age_and_explicit_reclamation() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    assert_eq!(renderer.trim_idle_private_glyph_pages(0, 0), 0);
    let fonts = font_resolver(|_| Some(regular_font(font_test_data::AHEM)));
    let mut state = renderer.create_pass_state();
    let mut observer = renderer.create_pass_state();
    let list = text_with_chrome(true);
    let empty = DrawList::new();
    let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList| {
        renderer
            .prepare_with_resolver(state, &queue, list, TARGET, super::SURFACE, &fonts)
            .unwrap()
    };
    let bytes = prepare(&mut renderer, &mut state, &list).private_atlas_bytes;
    assert!(bytes > 0);
    assert_eq!(renderer.trim_idle_private_glyph_pages(0, 0), 0);
    assert_eq!(renderer.reclaim_unused_glyph_pages(), 0);
    renderer.clear_glyph_atlas();
    let retired = prepare(&mut renderer, &mut observer, &empty);
    assert_eq!(
        (retired.private_atlas_pages, retired.private_atlas_bytes),
        (1, bytes)
    );
    state.release_prepared_atlas_pins();
    assert_eq!(
        prepare(&mut renderer, &mut observer, &empty).private_atlas_bytes,
        0
    );
    prepare(&mut renderer, &mut state, &list);
    prepare(&mut renderer, &mut state, &empty);
    assert_eq!(renderer.trim_idle_private_glyph_pages(2, 0), 0);
    assert_eq!(renderer.trim_idle_private_glyph_pages(1, bytes), 0);
    assert_eq!(renderer.trim_idle_private_glyph_pages(1, 0), 1);
    prepare(&mut renderer, &mut state, &list);
    state.release_prepared_atlas_pins();
    assert_eq!(renderer.reclaim_unused_glyph_pages(), 1);
    assert_eq!(renderer.reclaim_unused_glyph_pages(), 0);
}

#[test]
fn two_icons_fit_separate_pages_when_growth_exceeds_the_byte_budget() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(2, 1352));
    let mut list = DrawList::new();
    for (x, path) in [(4.0, "M0 0H24V24H0Z"), (36.0, "M0 0H24L0 24Z")] {
        let icon = Icon::new([IconPath::new(path, IconStyle::Fill)]);
        list.push_icon(&icon, Rect::new(x, 4.0, 24.0, 24.0), Color::WHITE);
    }
    let mut state = renderer.create_pass_state();
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(stats.glyph_instances, 2);
    assert_eq!(stats.deferred_glyph_rasters, 0);
    assert_eq!(stats.glyph_evictions, 0);
    assert_eq!(renderer.glyph_atlas_page_count(), 2);
    assert_eq!(stats.atlas_upload_bytes, 1352);
}

#[test]
fn one_page_cannot_fit_coverage_and_color_in_the_same_frame() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(
        1,
        fret_wgpu::GlyphAtlasBudget::default().max_bytes,
    ));
    let ahem = font_test_data::AHEM;
    let mask = positioned_glyph(ahem, 'A', 24, 8.0, 48.0);
    let space = positioned_glyph(ahem, ' ', 24, 8.0, 48.0);
    let mut emoji = positioned_glyph(EMOJI, '😀', 24, 56.0, 48.0);
    emoji.key.font_id = 1;
    let fonts = font_resolver(|id| match id {
        0 => Some(regular_font(ahem)),
        1 => Some(regular_font(EMOJI)),
        _ => None,
    });
    let mut list = DrawList::new();
    list.push_glyph_run(&[mask, emoji], Color::WHITE);
    let mut state = renderer.create_pass_state();
    for _ in 0..2 {
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_budget_exhausted(&state);
        assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (1, 1));
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None),
        );
        assert_eq!(at(&pixels, 16, 40), [255; 4]);
        assert_eq!(at(&pixels, 64, 40), [0; 4]);
    }

    list.clear();
    list.push_glyph_run(&[mask], Color::WHITE);
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    let prewarm = |renderer: &mut WgpuUiRenderer, glyphs: [PositionedGlyph; 2]| {
        let progress = renderer
            .prewarm_glyphs(
                &queue,
                fret_wgpu::GlyphPrewarmRequest::new(
                    list.font_scope(),
                    (super::SURFACE, IDENTITY),
                    &glyphs,
                    GlyphRunSource::Text { start: 0, count: 2 },
                ),
                &fonts,
            )
            .unwrap();
        progress.already_resident + progress.newly_rasterized
    };
    assert_eq!(prewarm(&mut renderer, [mask, space]), 1);
    assert_eq!(prewarm(&mut renderer, [emoji, space]), 0);
    drop(state);
    assert_eq!(prewarm(&mut renderer, [emoji, space]), 1);
}

#[test]
fn zero_eviction_recovers_same_draw_list_after_capacity_is_freed() {
    let (adapter, device, queue) = headless_gpu();
    let mut limits = fret_wgpu::GpuAdmissionLimits::default();
    limits.max_glyph_evictions_per_frame = 0;
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|_| Some(regular_font(font)));
    let [cold, waiting] = ['A', 'B'].map(|ch| {
        let mut list = DrawList::new();
        list.push_glyph_run(&[positioned_glyph(font, ch, 24, 8., 48.)], Color::WHITE);
        list
    });
    let prepare = |list: &DrawList, state: &mut UiPassState, renderer: &mut WgpuUiRenderer| {
        renderer
            .prepare_with_resolver(state, &queue, list, TARGET, super::SURFACE, &fonts)
            .unwrap()
    };
    let free_capacity: [fn(&mut WgpuUiRenderer); 3] = [
        WgpuUiRenderer::clear_glyph_atlas,
        |renderer| assert_eq!(renderer.reclaim_unused_glyph_pages(), 1),
        |renderer| assert_eq!(renderer.trim_idle_glyph_pages(0, 0), 1),
    ];
    for free in free_capacity {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        renderer.set_gpu_admission_limits(limits);
        renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, 26 * 26));
        let mut state = renderer.create_pass_state();
        assert_eq!(prepare(&cold, &mut state, &mut renderer).glyph_instances, 1);
        for _ in 0..2 {
            let stats = prepare(&waiting, &mut state, &mut renderer);
            assert_budget_exhausted(&state);
            assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (0, 1));
        }
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Hit)
        );
        free(&mut renderer);
        let stats = prepare(&waiting, &mut state, &mut renderer);
        assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (1, 0));
        assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Miss(
                PrepareFallbackReason::AtlasChanged
            ))
        );
    }
}

#[test]
fn restricted_private_atlas_cannot_defer_a_permanently_blocked_type_switch() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_sandbox_pass_state(Default::default());
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|id| {
        [font, EMOJI]
            .get(id as usize)
            .map(|&font| regular_font(font))
    });
    let mut list = DrawList::new();
    let make_list = |list: &mut DrawList, glyph| {
        list.clear();
        list.append_glyphs_at(&[glyph], [0.0; 2]);
        list.push_glyph_pass(
            GlyphRunSource::PrivateText { start: 0, count: 1 },
            Color::WHITE,
            [0.0; 2],
            0.0,
        );
    };
    let coverage = positioned_glyph(font, 'A', 24, 8.0, 48.0);
    let mut color = positioned_glyph(EMOJI, '😀', 24, 8.0, 48.0);
    color.key.font_id = 1;
    make_list(&mut list, coverage);
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
        .unwrap();
    assert_eq!(stats.glyph_instances, 0);
    assert_eq!(stats.private_atlas_pages, 1);
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    make_list(&mut list, color);
    for _ in 0..2 {
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, super::SURFACE, &fonts)
            .unwrap();
        assert_budget_exhausted(&state);
        assert_eq!((stats.glyph_instances, stats.budget_dropped_glyphs), (0, 0));
    }
}

#[test]
fn dropping_a_ring_candidate_leaves_its_page_evictable_by_another_pass() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(
        1,
        fret_wgpu::GlyphAtlasBudget::default().max_bytes,
    ));
    let mut abandoned = renderer.create_pass_state();
    let mut replacement = renderer.create_pass_state();
    let mut ring = StagingRing::new(&device);
    let mut encoder = device.create_command_encoder(&Default::default());
    ring.begin_frame().unwrap();
    let token = renderer
        .prepare_with_ring(
            &mut abandoned,
            &filled_icon(24.0, super::BLUE),
            TARGET,
            super::SURFACE,
            &font_resolver(|_| None),
            FrameRingUpload {
                encoder: &mut encoder,
                ring: &mut ring,
            },
        )
        .unwrap();
    assert_eq!(token.stats().glyph_instances, 1);
    drop(token);
    drop(encoder);
    ring.abort_unsubmitted();

    let mut emoji = DrawList::new();
    emoji.push_glyph_run(
        &[positioned_glyph(EMOJI, '😀', 24, 8.0, 48.0)],
        Color::WHITE,
    );
    let stats = renderer
        .prepare_with_resolver(
            &mut replacement,
            &queue,
            &emoji,
            TARGET,
            super::SURFACE,
            &font_resolver(|_| Some(regular_font(EMOJI))),
        )
        .unwrap();
    assert_eq!(
        (
            stats.glyph_instances,
            stats.glyph_evictions,
            stats.deferred_glyph_rasters
        ),
        (1, 1, 0)
    );
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    drop(abandoned);
}

#[test]
fn idle_prepare_reclaims_over_budget_pages_after_cpu_or_gpu_pins_release() {
    let (adapter, device, queue) = headless_gpu();
    let empty = DrawList::new();
    let icon = filled_icon(24.0, super::BLUE);
    let mut emoji = DrawList::new();
    emoji.push_glyph_run(
        &[positioned_glyph(EMOJI, '😀', 24, 8.0, 48.0)],
        Color::WHITE,
    );
    for record in [false, true] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut retired = renderer.create_pass_state();
        let mut retained = renderer.create_pass_state();
        let mut idle = renderer.create_pass_state();
        let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list| {
            renderer
                .prepare(state, &queue, list, TARGET, super::SURFACE)
                .unwrap()
        };
        prepare(&mut renderer, &mut retired, &icon);
        renderer
            .prepare_with_resolver(
                &mut retained,
                &queue,
                &emoji,
                TARGET,
                super::SURFACE,
                &font_resolver(|_| Some(regular_font(EMOJI))),
            )
            .unwrap();
        prepare(&mut renderer, &mut idle, &empty);
        renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(
            if record { 2 } else { 1 },
            fret_wgpu::GlyphAtlasBudget::default().max_bytes,
        ));
        assert_eq!(renderer.glyph_atlas_page_count(), 2);

        let recorded = record.then(|| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
                renderer
                    .render_screen(&retired, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
                    .unwrap();
            });
            (encoder, readback)
        });
        if record {
            prepare(&mut renderer, &mut retired, &empty);
        } else {
            let invalid = UiSurface::Offscreen {
                width: 0.0,
                height: 128.0,
                scale_factor: 1.0,
            };
            assert!(matches!(
                renderer.prepare(&mut retired, &queue, &empty, TARGET, invalid),
                Err(RenderError::InvalidSurface)
            ));
        }
        assert_eq!(renderer.glyph_atlas_page_count(), 2);
        if let Some((encoder, readback)) = recorded {
            assert_eq!(prepare(&mut renderer, &mut idle, &empty).glyph_evictions, 0);
            let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
            assert_eq!(at(&pixels, 16, 16), [0, 0, 255, 255]);
        }
        let stats = prepare(&mut renderer, &mut idle, &empty);
        assert_no_upload(stats);
        assert_eq!(stats.glyph_evictions, 1, "record={record}, stats={stats:?}");
        assert_eq!(renderer.glyph_atlas_page_count(), 1);
        assert_no_upload(prepare(&mut renderer, &mut retained, &emoji));
    }
}

#[test]
fn private_evictions_do_not_change_public_eviction_deferral_or_pixels() {
    let (adapter, device, queue) = headless_gpu();
    let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    let mut emoji = positioned_glyph(EMOJI, '😀', 24, 82.0, 48.0);
    emoji.key.font_id = 1;
    let ahem = font_test_data::AHEM;
    let coverage = positioned_glyph(ahem, 'A', 24, 82.0, 48.0);
    let fonts = font_resolver(|id| match id {
        0 => Some(regular_font(ahem)),
        1 => Some(regular_font(EMOJI)),
        _ => None,
    });
    let sample = |public_changes, private_changes| {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut limits = fret_wgpu::GpuAdmissionLimits::default();
        limits.max_glyph_evictions_per_frame = 1;
        renderer.set_gpu_admission_limits(limits);
        renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, 64 * 64));
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        let replacement = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
        let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList| {
            renderer
                .prepare_with_resolver(state, &queue, list, TARGET, super::SURFACE, &fonts)
                .unwrap()
        };
        for second in [false, true] {
            list.clear();
            list.append_glyphs_at(
                &[if second && private_changes {
                    coverage
                } else {
                    emoji
                }],
                [0.0; 2],
            );
            list.push_glyph_pass(
                GlyphRunSource::PrivateText { start: 0, count: 1 },
                Color::WHITE,
                [0.0; 2],
                0.0,
            );
            list.push_icon(
                if second && public_changes {
                    &replacement
                } else {
                    &icon
                },
                Rect::new(0.0, 0.0, 62.0, 62.0),
                super::RED,
            );
            let stats = prepare(&mut renderer, &mut state, &list);
            assert_eq!(stats.glyph_instances, 1);
            assert_eq!(stats.glyph_evictions, u32::from(second && public_changes));
            assert_eq!(stats.deferred_glyph_rasters, 0);
        }
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None),
        );
        assert_eq!(at(&pixels, 16, 16), [255, 0, 0, 255]);
        pixels
            .as_chunks::<{ SIDE as usize }>()
            .0
            .iter()
            .flat_map(|row| row[..64].iter().copied())
            .collect::<Vec<_>>()
    };
    let reference = sample(true, false);
    assert_eq!(sample(true, true), reference);
    assert_eq!(sample(false, true), reference);
}

#[test]
fn page_budget_counts_cleared_pages_until_recorded_draws_finish() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(
        1,
        fret_wgpu::GlyphAtlasBudget::default().max_bytes,
    ));
    let mut old = renderer.create_pass_state();
    let mut replacement = renderer.create_pass_state();
    let first = filled_icon(48.0, super::BLUE);
    let next = filled_icon(48.0, super::RED);
    renderer
        .prepare(&mut old, &queue, &first, TARGET, super::SURFACE)
        .unwrap();

    renderer.clear_glyph_atlas();
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_screen(&old, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
            .unwrap();
    });
    drop(old);
    let deferred = renderer
        .prepare(&mut replacement, &queue, &next, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(
        (deferred.glyph_instances, deferred.deferred_glyph_rasters),
        (0, 1)
    );
    assert_eq!(
        replacement.glyph_atlas_pressure(),
        fret_wgpu::GlyphAtlasPressure::AwaitingSubmit
    );

    let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(at(&pixels, 16, 16), [0, 0, 255, 255]);
    let stats = renderer
        .prepare(&mut replacement, &queue, &next, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
}

#[test]
fn stationary_prepared_peer_defers_retries_until_its_page_releases() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, 64 * 64));
    let mut stationary = renderer.create_pass_state();
    let mut waiting = renderer.create_pass_state();
    let first = filled_icon(62.0, super::BLUE);
    let second = filled_icon(48.0, super::RED);
    renderer
        .prepare(&mut stationary, &queue, &first, TARGET, super::SURFACE)
        .unwrap();

    for _ in 0..4 {
        let stats = renderer
            .prepare(&mut waiting, &queue, &second, TARGET, super::SURFACE)
            .unwrap();
        assert_eq!(
            waiting.glyph_atlas_pressure(),
            GlyphAtlasPressure::PinnedByPeer
        );
        assert_eq!(
            (
                stats.glyph_instances,
                stats.deferred_glyph_rasters,
                stats.glyph_evictions
            ),
            (0, 1, 0)
        );
    }
    drop(stationary);
    let stats = renderer
        .prepare(&mut waiting, &queue, &second, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(waiting.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    assert_eq!(
        (stats.glyph_instances, stats.deferred_glyph_rasters),
        (1, 0)
    );
    assert_no_upload(
        renderer
            .prepare(&mut waiting, &queue, &second, TARGET, super::SURFACE)
            .unwrap(),
    );
}

#[test]
fn unsupported_color_format_releases_prepared_glyph_pages() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let list = filled_icon(24.0, super::BLUE);
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert_eq!(renderer.reclaim_unused_glyph_pages(), 0);

    let format = wgpu::TextureFormat::Rgba8Uint;
    let rejected = TARGET.with_color_format(format);
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, rejected, super::SURFACE),
        Err(RenderError::UnsupportedColorFormat(actual)) if actual == format
    ));
    assert_eq!(renderer.reclaim_unused_glyph_pages(), 1);

    let retry = renderer
        .prepare(&mut state, &queue, &list, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(retry.glyph_instances, 1);
    assert!(retry.atlas_upload_bytes > 0);
}

#[test]
fn byte_budget_counts_color_pages_and_recycles_a_full_mask_page() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(8, 64 * 64));
    let mut state = renderer.create_pass_state();
    let mut probe = renderer.create_pass_state();
    let full_page = filled_icon(62.0, super::BLUE);
    let stats = renderer
        .prepare(&mut state, &queue, &full_page, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(stats.atlas_upload_bytes, 64 * 64);

    let mut color = DrawList::new();
    color.push_glyph_run(
        &[super::positioned_glyph(EMOJI, '😀', 64, 8.0, 72.0)],
        Color::WHITE,
    );
    let fonts = font_resolver(|_| Some(regular_font(EMOJI)));
    let deferred = renderer
        .prepare_with_resolver(&mut probe, &queue, &color, TARGET, super::SURFACE, &fonts)
        .unwrap();
    assert_eq!(
        (deferred.glyph_instances, deferred.deferred_glyph_rasters),
        (0, 1)
    );

    let small = filled_icon(12.0, super::RED);
    let stats = renderer
        .prepare(&mut state, &queue, &small, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert_eq!(stats.atlas_upload_bytes, 14 * 14);
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &small, TARGET, super::SURFACE)
            .unwrap(),
    );

    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &color, TARGET, super::SURFACE, &fonts)
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert!((1..=64 * 64).contains(&stats.atlas_upload_bytes));
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_screen(&state, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
            .unwrap();
    });
    let pixels: Vec<[u8; 4]> = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert!(
        pixels
            .into_iter()
            .any(|[r, g, b, a]| a > 128 && r.abs_diff(b).max(g.abs_diff(b)) >= 16)
    );
}

#[test]
fn shared_atlas_hint_modes_match_cold_renders_in_both_orders() {
    let (adapter, device, queue) = headless_gpu();
    let font = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");
    let fonts = font_resolver(|_| Some(regular_font(font)));
    let scope = FontScope::new(next_font_namespace(), 0);
    let cases = [(14, 1.0), (7, 2.0)].map(|(logical_size, scale)| {
        let size = SIDE as f32 / scale;
        let surface = UiSurface::Offscreen {
            width: size,
            height: size,
            scale_factor: scale,
        };
        let mut list = DrawList::new();
        list.set_font_scope(scope);
        // Both cases use the same 14px glyph keys and the same physical pen positions.
        let glyphs = [('T', 12.0), ('O', 36.0), ('m', 60.0)].map(|(ch, x)| {
            positioned_glyph(
                font,
                ch,
                logical_size * scale as u16,
                x / scale,
                40.0 / scale,
            )
        });
        list.push_glyph_run(&glyphs, Color::WHITE);
        (surface, list)
    });
    let prepare = |renderer: &mut WgpuUiRenderer, index: usize| {
        let mut state = renderer.create_pass_state();
        let (surface, list) = &cases[index];
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, list, TARGET, *surface, &fonts)
            .unwrap();
        assert_eq!(stats.glyph_instances, 3);
        assert!(
            stats.atlas_upload_bytes > 0,
            "expected new hint variants for case {index}"
        );
        state
    };
    let capture = |renderer: &WgpuUiRenderer, state: &UiPassState, index: usize| {
        let (width, height) = cases[index].0.logical_size();
        render_pixels(
            &device,
            &queue,
            renderer,
            state,
            [fret_wgpu::ortho_projection(width, height)],
            (TARGET, None),
        )
    };
    let cold = [0, 1].map(|index| {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let state = prepare(&mut renderer, index);
        let pixels = capture(&renderer, &state, index);
        assert!(pixels.iter().any(|pixel| pixel[3] > 128));
        pixels
    });
    assert!(
        cold[0] != cold[1],
        "fixture must distinguish hinted and unhinted outlines"
    );

    for order in [[0, 1], [1, 0]] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let states = order.map(|index| prepare(&mut renderer, index));
        assert_eq!(renderer.glyph_atlas_page_count(), 1);
        for (index, state) in order.into_iter().zip(&states) {
            assert!(
                capture(&renderer, state, index) == cold[index],
                "case {index} differs from its cold render in order {order:?}"
            );
        }
    }
}

#[test]
fn world_glyph_rgss_averages_the_footprint_inside_the_padded_atlas_tile() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = filled_icon(24.0, super::BLUE);
    let stripe = Icon::new([IconPath::new("M0 0H7V24H0Z M9 0H24V24H9Z", IconStyle::Fill)]);
    list.push_icon(&stripe, Rect::new(32.0, 0.0, 24.0, 24.0), super::RED);
    let world = UiSurface::WorldSpace3D {
        width: SIDE as f32,
        height: SIDE as f32,
        pixels_per_unit: SIDE as f32 * 0.5,
        raster_scale: 1.0,
        model_matrix: IDENTITY,
    };
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, world)
        .unwrap();
    assert_eq!(stats.glyph_instances, 2);
    assert_eq!(stats.atlas_upload_bytes, 2 * 26 * 26);
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, world)
            .unwrap(),
    );

    // The stripe's left edge projects to x = 16.46875. At x = 16.5 the center is a
    // quarter texel inside the tile. The four taps must stay clear of its padding.
    let mut oblique = IDENTITY;
    oblique[0][0] = 0.125;
    oblique[1][1] = 0.5;
    oblique[3][0] = 2.0 * (16.46875 - 4.0) / SIDE as f32 - 1.0 + oblique[0][0];
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [oblique],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 12, 38), [0, 0, 255, 255]);
    assert_eq!(at(&pixels, 15, 38), [0; 4]);
    assert_eq!(at(&pixels, 16, 38), [255, 0, 0, 255]);
    // The taps at the second pixel cover the two-texel gap with 75% mean coverage.
    let [r, g, b, a] = at(&pixels, 17, 38);
    assert!(
        r.abs_diff(191) <= 2 && a.abs_diff(191) <= 2,
        "oblique gap {r},{a}"
    );
    assert_eq!([g, b], [0; 2]);
    assert_eq!(at(&pixels, 18, 38), [255, 0, 0, 255]);

    let stripe_bounds = Rect::new(32.0, 0.0, 24.0, 24.0);
    let mut isolated = DrawList::new();
    isolated.push(DrawCmd::PushLayer {
        bounds: stripe_bounds,
        opacity: 1.0,
        blend_mode: fret_render::BlendMode::SrcOver,
        effect: None,
    });
    isolated.push_icon(&stripe, stripe_bounds, super::RED);
    isolated.push(DrawCmd::PopLayer);
    renderer
        .prepare(&mut state, &queue, &isolated, TARGET, world)
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            [SIDE; 2],
            fret_wgpu::BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    let buffer = super::record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                oblique,
            )
            .unwrap();
    });
    let isolated = super::read_pixels(&device, queue.submit([encoder.finish()]), &buffer);
    for x in 16..19 {
        assert_eq!(at(&isolated, x, 38), at(&pixels, x, 38));
    }

    // A unit footprint uses bilinear sampling and still sees the transparent one-texel border.
    renderer
        .prepare(&mut state, &queue, &list, TARGET, world)
        .unwrap();
    let mut unit = IDENTITY;
    unit[3][0] = 0.5 / SIDE as f32;
    let pixels = render_pixels(&device, &queue, &renderer, &state, [unit], (TARGET, None));
    let [r, g, b, a] = at(&pixels, 32, 12);
    assert!(
        r.abs_diff(191) <= 2 && a.abs_diff(191) <= 2,
        "unit footprint {r},{a}"
    );
    assert_eq!([g, b], [0; 2]);

    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, super::SURFACE)
        .unwrap();
    assert_eq!(stats.atlas_upload_bytes, 0);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 38, 12), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 39, 12), [0; 4]);
    assert_eq!(at(&pixels, 40, 12), [0; 4]);
    assert_eq!(at(&pixels, 41, 12), [255, 0, 0, 255]);
}

#[test]
fn shared_atlas_grows_and_reclaims_hidpi_cjk_and_emoji_pages() {
    let cjk_map = FontRef::from_index(CJK, 0).unwrap().charmap();
    let cjk: Vec<_> = (0x4e00..0x4e00 + (SURFACE_COUNT * CJK_PER_SURFACE) as u32)
        .map(|codepoint| cjk_map.map(codepoint).unwrap_or_default().to_u32() as u16)
        .collect();
    assert!(cjk.len() > 1_500);
    assert!(
        cjk.iter().all(|&id| id != 0),
        "CJK fixture is missing glyphs"
    );
    assert_eq!(cjk.iter().copied().collect::<HashSet<_>>().len(), cjk.len());
    let emoji = FontRef::from_index(EMOJI, 0)
        .unwrap()
        .charmap()
        .map('😀')
        .unwrap_or_default()
        .to_u32() as u16;
    assert_ne!(emoji, 0);

    let scope = FontScope::new(next_font_namespace(), 0);
    let lists: Vec<_> = cjk
        .as_chunks::<CJK_PER_SURFACE>()
        .0
        .iter()
        .map(|ids| surface_list(scope, ids, emoji))
        .collect();
    let fonts = font_resolver(|id| match id {
        0 => Some(regular_font(CJK)),
        1 => Some(regular_font(EMOJI)),
        _ => None,
    });
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut idle = renderer.create_pass_state();
    let empty = DrawList::new();
    renderer
        .prepare(&mut idle, &queue, &empty, TARGET, SURFACE)
        .unwrap();
    assert_eq!(renderer.glyph_atlas_page_count(), 0);

    let mut states: Vec<_> = lists
        .iter()
        .enumerate()
        .map(|(i, list)| {
            let mut state = renderer.create_pass_state();
            let stats = renderer
                .prepare_with_resolver(&mut state, &queue, list, TARGET, SURFACE, &fonts)
                .unwrap_or_else(|err| panic!("preparing HiDPI surface {i}: {err}"));
            assert_eq!(stats.glyph_instances, (CJK_PER_SURFACE + 1) as u32);
            assert!(stats.atlas_upload_bytes > 0);
            state
        })
        .collect();
    let peak = renderer.glyph_atlas_page_count();
    assert!(
        peak > 2,
        "the masks should grow beyond one page alongside emoji"
    );
    assert_eq!(renderer.reclaim_unused_glyph_pages(), 0);

    // Prepare all surfaces before drawing so every tile is pinned under atlas pressure.
    let mut survivor = states.pop().unwrap();
    let pixels = render_atlas_surface(&device, &queue, &renderer, &survivor);
    let mut ink_area = check_glyph_cells(&pixels);
    for state in &states {
        ink_area += check_glyph_cells(&render_atlas_surface(&device, &queue, &renderer, state));
    }
    // Even before padding and allocator overhead, the visible CJK ink boxes alone
    // could not fit in the old eight 512×512 mask pages.
    assert!(ink_area > 8 * 512 * 512, "only {ink_area} mask pixels");

    drop(states);
    let reclaimed = renderer.reclaim_unused_glyph_pages();
    assert!(
        (1..peak).contains(&reclaimed),
        "reclaimed {reclaimed} of {peak} pages with one surface still live"
    );
    assert_eq!(renderer.glyph_atlas_page_count(), peak - reclaimed);
    let last_list = lists.last().unwrap();
    assert_no_upload(
        renderer
            .prepare(&mut survivor, &queue, last_list, TARGET, SURFACE)
            .unwrap(),
    );
    assert!(
        render_atlas_surface(&device, &queue, &renderer, &survivor) == pixels,
        "reclamation changed pixels on the prepared surface"
    );

    // A new pass without a font resolver must find the surviving tiles in the atlas.
    let mut fresh = renderer.create_pass_state();
    let hit = renderer
        .prepare(&mut fresh, &queue, last_list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(hit.glyph_instances, (CJK_PER_SURFACE + 1) as u32);
    assert_eq!(hit.atlas_upload_bytes, 0);
    assert!(
        render_atlas_surface(&device, &queue, &renderer, &fresh) == pixels,
        "a fresh pass sampled different pixels from the surviving pages"
    );

    drop(fresh);
    drop(survivor);
    assert_no_upload(
        renderer
            .prepare(&mut idle, &queue, &empty, TARGET, SURFACE)
            .unwrap(),
    );
    assert!(renderer.glyph_atlas_page_count() > 0);
    assert!(renderer.reclaim_unused_glyph_pages() > 0);
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
}

#[test]
fn bounded_mixed_dpi_pressure_preserves_emoji_and_stops_evicting_at_the_tighter_limit() {
    let cjk = FontRef::from_index(CJK, 0).unwrap().charmap();
    let ids: Vec<_> = (0x4e00_u32..0x4e00 + 40)
        .map(|codepoint| cjk.map(codepoint).unwrap_or_default().to_u32() as u16)
        .collect();
    let emoji = FontRef::from_index(EMOJI, 0)
        .unwrap()
        .charmap()
        .map('😀')
        .unwrap()
        .to_u32() as u16;
    let mut list = surface_list(FontScope::new(next_font_namespace(), 0), &ids, emoji);
    list.glyphs_mut().rotate_right(1);
    list.glyphs_mut()[0].x = 40.0;
    list.glyphs_mut()[0].y = 28.0;
    let fonts = font_resolver(|id| match id {
        0 => Some(regular_font(CJK)),
        1 => Some(regular_font(EMOJI)),
        _ => None,
    });
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(2, 5 * 1024 * 1024));
    let mut limits = fret_wgpu::GpuAdmissionLimits::default();
    limits.max_glyph_evictions_per_frame = 1;
    renderer.set_gpu_admission_limits(limits);
    renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::new(16).unwrap());

    let mut state = renderer.create_pass_state();
    let mut saw_deferred = false;
    for scale in [1.0, 2.0, 1.5, 2.5] {
        let surface = UiSurface::Offscreen {
            width: WIDTH as f32 / SCALE,
            height: HEIGHT as f32 / SCALE,
            scale_factor: scale,
        };
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, surface, &fonts)
            .unwrap();
        assert!(stats.glyph_evictions <= 1);
        assert!(stats.glyph_instances > 0);
        saw_deferred |= stats.deferred_glyph_rasters > 0;
        assert_eq!(renderer.glyph_atlas_page_count(), 2);
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [fret_wgpu::ortho_projection(128.0, 128.0)],
            (TARGET, None),
        );
        assert!(
            pixels
                .iter()
                .take(32 * SIDE as usize)
                .any(|&[red, green, blue, alpha]| {
                    alpha > 64 && red.abs_diff(blue).max(green.abs_diff(blue)) >= 16
                }),
            "color emoji missing under pressure at scale {scale}"
        );
    }
    assert!(saw_deferred);
    limits.max_glyph_evictions_per_frame = 0;
    renderer.set_gpu_admission_limits(limits);
    list.set_font_scope(FontScope::new(next_font_namespace(), 0));
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &fonts)
        .unwrap();
    assert_eq!(stats.glyph_evictions, 0);
    assert!(stats.deferred_glyph_rasters > 0);
}

fn surface_list(scope: FontScope, cjk: &[u16], emoji: u16) -> DrawList {
    let glyphs: Vec<_> = cjk
        .iter()
        .map(|&id| (0, id))
        .chain([(1, emoji)])
        .enumerate()
        .map(|(i, (font_id, glyph_id))| PositionedGlyph {
            key: GlyphKey {
                font_id,
                glyph_id,
                size_px_q4: 64 * 16,
            },
            x: (i % COLUMNS * CELL + 8) as f32 / SCALE,
            y: (i / COLUMNS * CELL + 62) as f32 / SCALE,
        })
        .collect();
    let mut list = DrawList::with_capacity(1, glyphs.len());
    list.set_font_scope(scope);
    list.push_glyph_run(&glyphs, Color::WHITE);
    list
}

fn check_glyph_cells(pixels: &[[u8; 4]]) -> usize {
    let mut mask_area = 0;
    for cell in 0..COLUMNS * ROWS {
        let emoji = cell == CJK_PER_SURFACE;
        let x = cell % COLUMNS * CELL;
        let y = cell / COLUMNS * CELL;
        let (mut left, mut top, mut right, mut bottom) = (CELL, CELL, 0, 0);
        for row in 0..CELL {
            let start = (y + row) * WIDTH + x;
            for (col, &[r, g, b, a]) in pixels[start..start + CELL].iter().enumerate() {
                if a >= 32 && (!emoji || r.abs_diff(g).max(g.abs_diff(b)) >= 16) {
                    left = left.min(col);
                    top = top.min(row);
                    right = right.max(col + 1);
                    bottom = bottom.max(row + 1);
                }
            }
        }
        assert!(
            right > left && bottom > top,
            "missing ink in glyph cell {cell}"
        );
        if !emoji {
            mask_area += (right - left) * (bottom - top);
        }
    }
    mask_area
}

fn render_atlas_surface(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
) -> Vec<[u8; 4]> {
    use super::gpu_harness::{OffscreenTarget, record_offscreen};

    let size = [WIDTH as u32, HEIGHT as u32];
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(size, TARGET),
        |pass| renderer.render_screen(state, &mut fret_wgpu::UiRenderPass::new(pass, size)),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}
