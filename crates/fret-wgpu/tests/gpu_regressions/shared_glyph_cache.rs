use fret_render::{
    Affine2d, Color, DrawList, FontInstanceKey, FontResolver, FontScope, FontSource, GlyphKey,
    GlyphRunSource, PositionedGlyph, Rect, TextRenderMode, UiSurface, next_font_namespace,
    raster::{BakedPixelEncoding, GLYPH_BAKE_RECIPE_VERSION, GlyphBakeRecipe},
};
use fret_wgpu::{
    FrameGlyphBudget, GlyphAtlasBudget, GlyphAtlasPressure, GlyphPrewarmBudget,
    GlyphPrewarmRequest, GlyphPriority, PassTargetKey, PrepareConfig, RenderError,
    SharedGlyphCache, StaticGlyphEntry, StaticGlyphPageDesc, StaticPageSource, UiRenderPass,
    WgpuUiRenderer,
    test_support::{OffscreenTarget, headless_gpu, noop_gpu, read_pixels, record_offscreen},
};
use skrifa::{FontRef, MetadataProvider};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const SCREEN: UiSurface = UiSurface::Offscreen {
    width: 96.,
    height: 96.,
    scale_factor: 1.,
};
const SIZE: [u32; 2] = [96; 2];
const FONT: &[u8] = font_test_data::AHEM;
fn face(data: &[u8]) -> FontSource<'_> {
    FontSource::new(data, 0, &[], false, None)
}
fn glyph(id: u32, ch: char) -> PositionedGlyph {
    let data = if ch == '😀' {
        font_test_data::CBDT
    } else {
        FONT
    };
    let glyph_id = FontRef::from_index(data, 0)
        .unwrap()
        .charmap()
        .map(ch)
        .unwrap()
        .to_u32() as u16;
    PositionedGlyph {
        key: GlyphKey {
            font_id: id,
            glyph_id,
            size_px_q4: 24 * 16,
        },
        x: 10.,
        y: 40.,
    }
}
struct Fonts(SharedGlyphCache);
impl FontResolver for Fonts {
    fn resolve_font(&self, id: u32) -> Option<FontSource<'_>> {
        // Reentrant queries would deadlock if prepare held the atlas lock here.
        self.0.trim_idle_pages(u64::MAX, u64::MAX);
        Some(face(if id == 999 {
            font_test_data::CBDT
        } else {
            FONT
        }))
    }
    fn resolve_font_key(&self, id: u32) -> Option<FontInstanceKey> {
        Some(FontInstanceKey::from_font_source(&self.resolve_font(id)?))
    }
}
fn list(id: u32, ch: char) -> DrawList {
    let mut list = DrawList::new();
    list.set_font_scope(FontScope::new(next_font_namespace(), 0));
    list.push_glyph_run(&[glyph(id, ch)], Color::WHITE);
    list
}

fn warm_request(draw: &DrawList) -> GlyphPrewarmRequest<'_> {
    GlyphPrewarmRequest::new(
        draw.font_scope(),
        (SCREEN, Affine2d::IDENTITY.matrix()),
        draw.glyphs(),
        GlyphRunSource::Text {
            start: 0,
            count: draw.glyphs().len() as u32,
        },
    )
}

#[test]
fn persistent_glyph_pins_survive_prepare_and_warmup_churn_until_last_release() {
    let (adapter, device, queue) = noop_gpu();
    let cache =
        SharedGlyphCache::new(&device, &adapter, GlyphAtlasBudget::new(2, 2 * 32 * 32)).unwrap();
    let fonts = Fonts(cache.clone());
    let mut owner = cache.create_renderer().unwrap();
    let mut peer = cache.create_renderer().unwrap();
    let ui = list(1, 'A');
    let (progress, first) = owner
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui).with_fonts(&fonts))
        .unwrap();
    assert_eq!(progress.newly_rasterized, 1);
    let (progress, second) = peer
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui))
        .unwrap();
    assert_eq!(progress.already_resident, 1);
    assert_eq!(owner.pinned_glyph_page_count(), 1);
    drop(first);
    assert_eq!(peer.pinned_glyph_page_count(), 1);
    // Each square occupies its own page. Alternate ordinary prepares and bursts
    // on the second renderer without refreshing the pinned glyph's LRU age.
    for (i, ch) in "BCDEFGHI".chars().enumerate() {
        let heading = list(1, ch);
        if i % 2 == 0 {
            let mut state = peer.create_pass_state();
            let stats = peer
                .prepare_with(
                    &mut state,
                    &queue,
                    &heading,
                    TARGET,
                    SCREEN,
                    PrepareConfig::new().with_fonts(&fonts),
                )
                .unwrap();
            assert_eq!(stats.atlas_rasterizations, 1);
        } else {
            let progress = peer
                .prewarm_glyphs(&queue, warm_request(&heading), &fonts)
                .unwrap();
            assert_eq!(progress.newly_rasterized, 1);
        }
    }
    assert_eq!(
        owner
            .prewarm_glyphs(&queue, warm_request(&ui), &fonts)
            .unwrap()
            .already_resident,
        1
    );
    peer.unpin_glyphs(second);
    assert_eq!(owner.pinned_glyph_page_count(), 0);
    for ch in ['J', 'K', 'A'] {
        let progress = owner
            .prewarm_glyphs(&queue, warm_request(&list(1, ch)), &fonts)
            .unwrap();
        assert_eq!(progress.newly_rasterized, 1);
    }
}

#[test]
fn persistent_glyph_pins_reject_private_runs_and_roll_back_over_budget() {
    let (adapter, device, queue) = noop_gpu();
    let cache =
        SharedGlyphCache::new(&device, &adapter, GlyphAtlasBudget::new(4, 4 * 32 * 32)).unwrap();
    let fonts = Fonts(cache.clone());
    let mut renderer = cache.create_renderer().unwrap();
    let limits = fret_wgpu::AdmissionLimits::default();
    renderer.set_admission_limits(limits.tighten(&limits.with_max_pinned_glyph_pages(2)));
    let ui = list(1, 'A');
    let private = GlyphPrewarmRequest::new(
        ui.font_scope(),
        (SCREEN, Affine2d::IDENTITY.matrix()),
        ui.glyphs(),
        GlyphRunSource::PrivateText { start: 0, count: 1 },
    );
    assert!(matches!(
        renderer.prewarm_and_pin_glyphs(&queue, private),
        Err(RenderError::RestrictedGlyphPrewarm)
    ));
    let (_, handle) = renderer
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui).with_fonts(&fonts))
        .unwrap();
    let mut extra = list(1, 'B');
    extra.push_glyph_run(&[glyph(1, 'C')], Color::WHITE);
    assert!(matches!(
        renderer.prewarm_and_pin_glyphs(&queue, warm_request(&extra).with_fonts(&fonts)),
        Err(RenderError::GlyphPinLimitExceeded {
            requested: 3,
            limit: 2
        })
    ));
    assert_eq!(renderer.pinned_glyph_page_count(), 1);
    assert_eq!(renderer.trim_idle_glyph_pages(0, 0), 2);
    renderer.clear_glyph_atlas();
    assert_eq!(renderer.pinned_glyph_page_count(), 0);
    let (_, replacement) = renderer
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui).with_fonts(&fonts))
        .unwrap();
    drop(handle);
    assert_eq!(renderer.pinned_glyph_page_count(), 1);
    drop(replacement);
    assert_eq!(renderer.pinned_glyph_page_count(), 0);
}

#[test]
fn unpinning_glyphs_wakes_reclaim_listener_and_unblocks_pinned_by_peer_and_budget_exhausted_frames()
{
    use fret_wgpu::{GpuAdmissionLimits, PrepareFallbackReason, PrepareReuseOutcome};

    let (adapter, device, queue) = noop_gpu();
    let cache =
        SharedGlyphCache::new(&device, &adapter, GlyphAtlasBudget::new(2, 2 * 32 * 32)).unwrap();
    let fonts = Fonts(cache.clone());
    let mut owner = cache.create_renderer().unwrap();
    let mut peer = cache.create_renderer().unwrap();

    let wakes = Arc::new(AtomicUsize::new(0));
    cache.set_reclaim_wake(Some(Arc::new({
        let wakes = Arc::clone(&wakes);
        let cache = cache.clone();
        move || {
            // Reentrant cache access confirms the atlas mutex is not held during wake,
            // and clearing `pending` without freeing pages re-arms later wakes.
            assert_eq!(cache.trim_idle_pages(u64::MAX, u64::MAX), 0);
            wakes.fetch_add(1, Ordering::SeqCst);
        }
    })));

    let ui = list(1, 'A');
    let (_, first) = owner
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui).with_fonts(&fonts))
        .unwrap();
    let (_, second) = peer
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui))
        .unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Budget-overflow rollback inside `pin_prewarmed` must neither wake nor deadlock.
    let mut extra = list(1, 'B');
    let mut glyph_c = glyph(1, 'C');
    glyph_c.x += 32.;
    extra.push_glyph_run(&[glyph_c], Color::WHITE);
    assert!(matches!(
        owner.prewarm_and_pin_glyphs(&queue, warm_request(&extra).with_fonts(&fonts)),
        Err(RenderError::GlyphPinLimitExceeded {
            requested: 2,
            limit: 1
        })
    ));
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert_eq!(owner.pinned_glyph_page_count(), 1);

    // A peer frame needing the pinned page observes PinnedByPeer until the last handle releases.
    let mut state = peer.create_pass_state();
    let blocked = peer
        .prepare_with(
            &mut state,
            &queue,
            &extra,
            TARGET,
            SCREEN,
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    assert_eq!(blocked.glyph_instances, 1);
    assert_eq!(
        state.glyph_atlas_pressure(),
        GlyphAtlasPressure::PinnedByPeer
    );
    assert!(state.has_deferred_glyphs());

    drop(first);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert_eq!(owner.pinned_glyph_page_count(), 1);

    peer.unpin_glyphs(second);
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(owner.pinned_glyph_page_count(), 0);

    let recovered = peer
        .prepare_with(
            &mut state,
            &queue,
            &extra,
            TARGET,
            SCREEN,
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    assert_eq!(recovered.glyph_instances, 2);
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    assert!(!state.has_deferred_glyphs());

    // A BudgetExhausted prepared frame (with no deferred retry flag) relies solely on
    // `capacity_revision` to invalidate its cached PrepareReuseOutcome::Hit after unpin_glyphs.
    owner.clear_glyph_atlas();
    let mut no_evict = GpuAdmissionLimits::default();
    no_evict.max_glyph_evictions_per_frame = 0;
    peer.set_gpu_admission_limits(no_evict);

    let (_, pin_a) = owner
        .prewarm_and_pin_glyphs(&queue, warm_request(&ui).with_fonts(&fonts))
        .unwrap();
    let mut budget_state = peer.create_pass_state();
    peer.prepare_with(
        &mut budget_state,
        &queue,
        &extra,
        TARGET,
        SCREEN,
        PrepareConfig::new().with_fonts(&fonts),
    )
    .unwrap();
    assert_eq!(
        budget_state.glyph_atlas_pressure(),
        GlyphAtlasPressure::BudgetExhausted
    );
    assert!(budget_state.has_budget_dropped_glyphs());
    assert!(!budget_state.has_deferred_glyphs());

    peer.prepare_with(
        &mut budget_state,
        &queue,
        &extra,
        TARGET,
        SCREEN,
        PrepareConfig::new().with_fonts(&fonts),
    )
    .unwrap();
    assert_eq!(
        budget_state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );

    owner.unpin_glyphs(pin_a);
    assert_eq!(wakes.load(Ordering::SeqCst), 2);

    peer.prepare_with(
        &mut budget_state,
        &queue,
        &extra,
        TARGET,
        SCREEN,
        PrepareConfig::new().with_fonts(&fonts),
    )
    .unwrap();
    assert_eq!(
        budget_state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::AtlasChanged
        ))
    );

    cache.set_reclaim_wake(None);
}

#[test]
fn size_policy_keeps_small_cjk_hints_distinct_at_high_dpr_after_hinter_churn() {
    const CJK: &[u8] = include_bytes!("../fixtures/atlas_cjk.otf");
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let fonts = fret_render::font_resolver(|_| Some(face(CJK)));
    let map = FontRef::from_index(CJK, 0).unwrap().charmap();
    let surface = UiSurface::Offscreen {
        width: 96.,
        height: 96.,
        scale_factor: 2.,
    };
    let scope = FontScope::new(next_font_namespace(), 0);
    // More distinct sizes than the vertical hinter's instance cache can hold.
    let glyphs = [16, 8, 9, 10, 11, 12, 13, 14, 15, 16].map(|px| PositionedGlyph {
        key: GlyphKey {
            font_id: 0,
            glyph_id: map.map('中').unwrap().to_u32() as u16,
            size_px_q4: px * 16,
        },
        x: 8.,
        y: 24.,
    });
    let request = || {
        GlyphPrewarmRequest::new(
            scope,
            (surface, Affine2d::IDENTITY.matrix()),
            &glyphs,
            GlyphRunSource::Text {
                start: 0,
                count: glyphs.len() as u32,
            },
        )
    };
    let policy = fret_wgpu::TextRenderPolicy::default()
        .with_small_coverage_max_px(16.)
        .with_large_distance_min_px(Some(12.));
    renderer.set_text_render_policy(policy.with_prefer_small_hinting(false));
    let plain = renderer.prewarm_glyphs(&queue, request(), &fonts).unwrap();
    assert_eq!(plain.newly_rasterized, 9);
    renderer.set_text_render_policy(policy);
    let hinted = renderer.prewarm_glyphs(&queue, request(), &fonts).unwrap();
    assert_eq!((hinted.newly_rasterized, hinted.already_resident), (9, 1));
    renderer.set_text_render_policy(Default::default());
    let coverage = renderer
        .prewarm_glyphs(
            &queue,
            request().with_render_mode(TextRenderMode::Coverage),
            &fonts,
        )
        .unwrap();
    assert_eq!(coverage.already_resident, glyphs.len() as u32);
}

#[test]
fn size_policy_invalidates_prepared_geometry_and_matches_warmup() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let fonts = Fonts(renderer.glyph_cache());
    let mut state = renderer.create_pass_state();
    let draw = list(1, 'A');
    let mut prepare = |renderer: &mut WgpuUiRenderer| {
        renderer
            .prepare_with(
                &mut state,
                &queue,
                &draw,
                TARGET,
                SCREEN,
                PrepareConfig::new().with_fonts(&fonts),
            )
            .unwrap()
    };
    assert_eq!(prepare(&mut renderer).atlas_rasterizations, 1);
    renderer.set_text_render_policy(
        fret_wgpu::TextRenderPolicy::default().with_large_distance_min_px(Some(23.)),
    );
    assert_eq!(prepare(&mut renderer).atlas_rasterizations, 1);
    for mode in [
        TextRenderMode::Auto,
        TextRenderMode::Sdf,
        TextRenderMode::Coverage,
    ] {
        let progress = renderer
            .prewarm_glyphs(&queue, warm_request(&draw).with_render_mode(mode), &fonts)
            .unwrap();
        assert_eq!(progress.already_resident, 1);
    }
}

#[test]
fn cache_accepts_moved_and_cloned_devices_but_rejects_a_second_device() {
    let (adapter, device, _) = noop_gpu();
    let cache = SharedGlyphCache::new(&device, &adapter, Default::default()).unwrap();
    let moved = Box::new(device);
    WgpuUiRenderer::with_glyph_cache(&moved, &adapter, cache.clone()).unwrap();
    WgpuUiRenderer::with_glyph_cache(&(*moved).clone(), &adapter, cache.clone()).unwrap();
    cache.create_renderer().unwrap();
    let (other, _) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    assert!(matches!(
        WgpuUiRenderer::with_glyph_cache(&other, &adapter, cache),
        Err(RenderError::ForeignGlyphCache)
    ));
}

#[test]
fn shared_ring_confirmation_survives_peer_reuse_and_allows_tile_recycling() {
    use fret_wgpu::{FrameRingUpload, StagingRing};
    let (adapter, device, queue) = headless_gpu();
    let cache =
        SharedGlyphCache::new(&device, &adapter, GlyphAtlasBudget::new(1, 64 * 64)).unwrap();
    let fonts = Fonts(cache.clone());
    let mut writer = cache.create_renderer().unwrap();
    let mut peer = cache.create_renderer().unwrap();
    let mut state = writer.create_pass_state();
    let mut other = peer.create_pass_state();
    let mut ring = StagingRing::new(&device);
    let hot = list(1, 'A');
    let mut full = DrawList::new();
    full.push_glyph_run(&['A', 'B', 'C', 'D'].map(|ch| glyph(1, ch)), Color::WHITE);
    for first in [true, false] {
        let mut encoder = device.create_command_encoder(&Default::default());
        ring.begin_frame().unwrap();
        let token = if first {
            None
        } else {
            Some(
                writer
                    .prepare_ring(
                        &mut state,
                        &full,
                        TARGET,
                        SCREEN,
                        FrameRingUpload::new(&mut encoder, &mut ring),
                        PrepareConfig::new().with_fonts(&fonts),
                    )
                    .unwrap(),
            )
        };
        let reused = peer
            .prepare_ring(
                &mut other,
                &hot,
                TARGET,
                SCREEN,
                FrameRingUpload::new(&mut encoder, &mut ring),
                PrepareConfig::new().with_fonts(&fonts),
            )
            .unwrap();
        assert_eq!(reused.reused_prepare(), !first);
        assert_eq!(cache.pending_upload_regions(), if first { 1 } else { 3 });
        ring.finish(&mut encoder).unwrap();
        queue.submit([encoder.finish()]);
        if let Some(token) = token {
            token.confirm_submitted();
        }
        reused.confirm_submitted();
        ring.recall().unwrap();
        assert_eq!(cache.pending_upload_regions(), 0);
    }
    other.release_prepared_atlas_pins();
    let stats = writer
        .prepare_with_resolver(&mut state, &queue, &list(1, 'E'), TARGET, SCREEN, &fonts)
        .unwrap();
    assert_eq!(stats.reclaimed_tiles, 3);
}

#[test]
fn earlier_confirmation_preserves_later_unsubmitted_regions() {
    use fret_wgpu::{FrameRingUpload, StagingRing};
    let (adapter, device, queue) = headless_gpu();
    let cache = SharedGlyphCache::new(&device, &adapter, Default::default()).unwrap();
    let fonts = Fonts(cache.clone());
    let mut writer = cache.create_renderer().unwrap();
    let mut peer = cache.create_renderer().unwrap();
    let mut state = writer.create_pass_state();
    let mut other = peer.create_pass_state();
    let mut ring = StagingRing::new(&device);
    let mut encoder = device.create_command_encoder(&Default::default());
    ring.begin_frame().unwrap();
    let first = writer
        .prepare_ring(
            &mut state,
            &list(1, 'A'),
            TARGET,
            SCREEN,
            FrameRingUpload::new(&mut encoder, &mut ring),
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    ring.finish(&mut encoder).unwrap();
    let mut peer_ring = StagingRing::new(&device);
    let mut peer_encoder = device.create_command_encoder(&Default::default());
    peer_ring.begin_frame().unwrap();
    let next = list(1, 'B');
    let later = peer
        .prepare_ring(
            &mut other,
            &next,
            TARGET,
            SCREEN,
            FrameRingUpload::new(&mut peer_encoder, &mut peer_ring),
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    assert_eq!(cache.pending_upload_regions(), 2);
    queue.submit([encoder.finish()]);
    first.confirm_submitted();
    assert_eq!(cache.pending_upload_regions(), 1);
    drop(later);
    let retry = peer
        .prepare_with_resolver(&mut other, &queue, &next, TARGET, SCREEN, &fonts)
        .unwrap();
    assert_eq!(retry.atlas_uploads, 1);
    assert_eq!(cache.pending_upload_regions(), 0);
}

#[test]
fn five_hundred_world_surfaces_share_a_watermarked_frame() {
    let (adapter, device, queue) = headless_gpu();
    let cache =
        SharedGlyphCache::new(&device, &adapter, GlyphAtlasBudget::new(1, 4 << 20)).unwrap();
    let mut renderers =
        [0, 1].map(|_| WgpuUiRenderer::with_glyph_cache(&device, &adapter, cache.clone()).unwrap());
    let fonts = Fonts(cache.clone());
    let world = UiSurface::WorldSpace3D {
        width: 96.,
        height: 96.,
        pixels_per_unit: 96.,
        raster_scale: 1.,
        model_matrix: Affine2d::IDENTITY.matrix(),
    };
    let mut budget = FrameGlyphBudget::default();
    budget.max_new_glyphs = 2;
    cache.begin_frame(budget);
    let config = || {
        PrepareConfig::new()
            .with_fonts(&fonts)
            .with_glyph_priority(GlyphPriority::World3D)
    };
    let mut hits = 0;
    let mut attempts = 0;
    let mut states = Vec::new();
    for id in 0..500 {
        let renderer = &mut renderers[id % 2];
        let mut state = renderer.create_pass_state();
        let draw = list(id as u32, 'A');
        let stats = renderer
            .prepare_with(&mut state, &queue, &draw, TARGET, world, config())
            .unwrap();
        assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
        assert_eq!(stats.glyph_instances, 1);
        hits += stats.dynamic_glyph_hits;
        attempts += stats.atlas_rasterizations;
        if id == 0 {
            let mut encoder = device.create_command_encoder(&Default::default());
            record_offscreen(
                &device,
                &mut encoder,
                OffscreenTarget::new(SIZE, TARGET),
                |raw| {
                    let mut pass = UiRenderPass::new(raw, SIZE);
                    renderer.render_with_projection(
                        &state,
                        &mut pass,
                        Affine2d::IDENTITY.matrix(),
                    )?;
                    state.release_prepared_atlas_pins();
                    assert!(matches!(
                        renderer.render_with_projection(
                            &state,
                            &mut pass,
                            Affine2d::IDENTITY.matrix()
                        ),
                        Err(RenderError::AtlasPinsReleased)
                    ));
                    Ok::<_, RenderError>(())
                },
            )
            .unwrap();
            queue.submit([encoder.finish()]);
            assert_eq!(
                renderer
                    .prepare(&mut state, &queue, &draw, TARGET, world)
                    .unwrap()
                    .dynamic_glyph_hits,
                1
            );
        }
        state.release_prepared_atlas_pins();
        states.push(state);
    }
    assert_eq!((hits, attempts), (499, 1));
    let other = list(501, 'B');
    let renderer = &mut renderers[0];
    let stats = renderer
        .prepare_with(&mut states[0], &queue, &other, TARGET, world, config())
        .unwrap();
    assert_eq!(
        (stats.deferred_glyph_rasters, stats.atlas_rasterizations),
        (1, 0)
    );
    let stats = renderer
        .prepare_with_resolver(&mut states[0], &queue, &other, TARGET, world, &fonts)
        .unwrap();
    assert_eq!(stats.atlas_rasterizations, 1);
    assert_eq!(
        renderer
            .prepare_with_resolver(
                &mut states[0],
                &queue,
                &list(502, 'C'),
                TARGET,
                world,
                &fonts
            )
            .unwrap()
            .deferred_glyph_rasters,
        1
    );
    cache.end_frame();
}

#[test]
fn optional_coverage_cannot_turn_an_mtsdf_quota_into_a_budget_drop() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(1, 4 << 20));
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let mut state = renderer.create_pass_state();
    let mut draw = DrawList::new();
    let mut second = glyph(1, 'B');
    second.x += 32.;
    draw.push_glyph_run(&[glyph(1, 'A'), second], Color::WHITE);
    let mut budget = FrameGlyphBudget::default();
    budget.max_mtsdf = 1;
    for complete in [false, true] {
        cache.begin_frame(budget);
        let config = PrepareConfig::new()
            .with_fonts(&fonts)
            .with_text_render_mode(TextRenderMode::Mtsdf)
            .with_allow_provisional_coverage(true);
        let stats = renderer
            .prepare_with(&mut state, &queue, &draw, TARGET, SCREEN, config)
            .unwrap();
        assert_eq!(stats.glyph_instances, 1 + u32::from(complete));
        assert_eq!(stats.atlas_pages, 1);
        assert_eq!(stats.provisional_glyph_substitutions, 0);
        assert_eq!(stats.budget_dropped_glyphs, 0);
        assert_eq!(stats.deferred_glyph_rasters, u32::from(!complete));
        assert!(!state.has_budget_dropped_glyphs());
        assert_eq!(state.has_deferred_glyphs(), !complete);
        assert_eq!(
            state.glyph_atlas_pressure(),
            if complete {
                GlyphAtlasPressure::None
            } else {
                GlyphAtlasPressure::WorkQuota
            }
        );
    }
    cache.end_frame();
}

#[test]
fn four_families_remain_resident_and_provisional_coverage_retries() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let mut state = renderer.create_pass_state();
    use TextRenderMode::*;
    for round in 0..2 {
        for (id, ch, mode) in [
            (1, 'A', Coverage),
            (1, 'A', Sdf),
            (1, 'A', Mtsdf),
            (999, '😀', Coverage),
        ] {
            let stats = renderer
                .prepare_with(
                    &mut state,
                    &queue,
                    &list(id, ch),
                    TARGET,
                    SCREEN,
                    PrepareConfig::new()
                        .with_fonts(&fonts)
                        .with_text_render_mode(mode),
                )
                .unwrap();
            assert_eq!(
                (
                    stats.glyph_instances,
                    stats.glyph_evictions,
                    stats.dynamic_glyph_hits
                ),
                (1, 0, round)
            );
            assert_eq!(stats.atlas_rasterizations, 1 - round);
        }
        assert_eq!(renderer.glyph_atlas_page_count(), 4);
    }
    let mut budget = FrameGlyphBudget::default();
    budget.max_mtsdf = 0;
    cache.begin_frame(budget);
    let config = || {
        PrepareConfig::new()
            .with_fonts(&fonts)
            .with_text_render_mode(Mtsdf)
            .with_allow_provisional_coverage(true)
    };
    let draw = list(2, 'B');
    let stats = renderer
        .prepare_with(&mut state, &queue, &draw, TARGET, SCREEN, config())
        .unwrap();
    assert_eq!(
        (stats.glyph_instances, stats.provisional_glyph_substitutions),
        (1, 1)
    );
    assert!(state.has_deferred_glyphs());
    cache.end_frame();
    budget.max_new_glyphs = 0;
    cache.begin_frame(budget);
    let stats = renderer
        .prepare_with(&mut state, &queue, &list(3, 'C'), TARGET, SCREEN, config())
        .unwrap();
    assert_eq!(stats.deferred_glyph_rasters, 1);
    assert_eq!(stats.provisional_glyph_substitutions, 0);
    cache.end_frame();
    let stats = renderer
        .prepare_with(&mut state, &queue, &draw, TARGET, SCREEN, config())
        .unwrap();
    assert_eq!(stats.provisional_glyph_substitutions, 0);
    assert_eq!(
        stats.mtsdf_vector_rasterizations as u64 + stats.mtsdf_edt_fallbacks.total(),
        1
    );
}

#[test]
fn exhausted_mtsdf_quota_skips_whitespace_and_clipped_ink_and_reuses_the_frame() {
    use fret_wgpu::PrepareReuseOutcome;
    for provisional in [false, true] {
        let (adapter, device, queue) = headless_gpu();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let cache = renderer.glyph_cache();
        let fonts = Fonts(cache.clone());
        let mut state = renderer.create_pass_state();
        renderer
            .prepare_with_resolver(&mut state, &queue, &list(1, 'A'), TARGET, SCREEN, &fonts)
            .unwrap();
        let mut budget = FrameGlyphBudget::default();
        budget.max_mtsdf = 0;
        cache.begin_frame(budget);
        let mut draw = DrawList::new();
        let outside = |ch| PositionedGlyph {
            x: 1024.,
            ..glyph(1, ch)
        };
        draw.push_glyph_run(&[glyph(1, ' '), outside('A'), outside('B')], Color::WHITE);
        for _ in 0..2 {
            let stats = renderer
                .prepare_with(
                    &mut state,
                    &queue,
                    &draw,
                    TARGET,
                    SCREEN,
                    PrepareConfig::new()
                        .with_fonts(&fonts)
                        .with_text_render_mode(TextRenderMode::Mtsdf)
                        .with_allow_provisional_coverage(provisional),
                )
                .unwrap();
            assert_eq!(stats.deferred_glyph_rasters, 0);
            assert_eq!(stats.provisional_glyph_substitutions, 0);
            assert_eq!(stats.glyph_instances, 0);
            assert!(!state.has_deferred_glyphs());
        }
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Hit)
        );
        cache.end_frame();
    }
}

#[test]
fn prewarm_rejects_nonpositive_or_nonfinite_surface_inputs() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let fonts = Fonts(renderer.glyph_cache());
    let draw = list(1, 'A');
    for invalid in [0., -1., f32::NAN, f32::INFINITY] {
        for surface in [
            UiSurface::Offscreen {
                width: invalid,
                height: 96.,
                scale_factor: 1.,
            },
            UiSurface::Offscreen {
                width: 96.,
                height: invalid,
                scale_factor: 1.,
            },
            UiSurface::Offscreen {
                width: 96.,
                height: 96.,
                scale_factor: invalid,
            },
            UiSurface::WorldSpace3D {
                width: 96.,
                height: 96.,
                pixels_per_unit: invalid,
                raster_scale: 1.,
                model_matrix: Affine2d::IDENTITY.matrix(),
            },
        ] {
            let request = GlyphPrewarmRequest::new(
                draw.font_scope(),
                (surface, Affine2d::IDENTITY.matrix()),
                draw.glyphs(),
                GlyphRunSource::Text { start: 0, count: 1 },
            );
            assert!(matches!(
                renderer.prewarm_glyphs(&queue, request, &fonts),
                Err(RenderError::InvalidSurface)
            ));
        }
    }
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
}

#[test]
fn cooked_distance_pages_validate_format_bounds_and_canonical_keys() {
    use BakedPixelEncoding::*;
    use fret_render::raster::BakedGlyphRepresentation::{Mtsdf, Sdf};
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let draw = list(1, 'A');
    let pixels = [255; 256];
    let mount = |encoding, entries: &[StaticGlyphEntry]| {
        let len = if matches!(encoding, CoverageR8 | SdfR8) {
            64
        } else {
            256
        };
        cache.mount_static_page(StaticGlyphPageDesc::new(
            GLYPH_BAKE_RECIPE_VERSION,
            encoding,
            [8; 2],
            StaticPageSource::Bytes(&queue, &pixels[..len]),
            entries,
        ))
    };
    for (representation, encoding, mode) in [
        (Sdf, SdfR8, TextRenderMode::Sdf),
        (Mtsdf, MtsdfRgba8, TextRenderMode::Mtsdf),
    ] {
        let recipe = GlyphBakeRecipe::new(representation, 48 * 16);
        let entry = StaticGlyphEntry::new(
            fonts.resolve_font_key(1).unwrap(),
            draw.glyphs()[0].key.glyph_id,
            recipe.with_max_extent(510),
            [1; 2],
            [6; 2],
            Rect::new(0., -6., 6., 6.),
        );
        for wrong in [CoverageR8, ColorRgba8] {
            assert!(matches!(
                mount(wrong, &[entry]),
                Err(RenderError::InvalidStaticGlyphPage)
            ));
        }
        let mut outside = entry;
        outside.origin = [3, 1];
        assert!(matches!(
            mount(encoding, &[outside]),
            Err(RenderError::InvalidStaticGlyphPage)
        ));
        let mut duplicate = entry;
        duplicate.recipe = recipe;
        assert!(matches!(
            mount(encoding, &[entry, duplicate]),
            Err(RenderError::InvalidStaticGlyphPage)
        ));
        let handle = mount(encoding, &[entry]).unwrap();
        assert!(matches!(
            mount(encoding, &[duplicate]),
            Err(RenderError::InvalidStaticGlyphPage)
        ));
        let mut state = renderer.create_pass_state();
        let stats = renderer
            .prepare_with(
                &mut state,
                &queue,
                &draw,
                TARGET,
                SCREEN,
                PrepareConfig::new()
                    .with_fonts(&fonts)
                    .with_text_render_mode(mode),
            )
            .unwrap();
        assert_eq!(
            (stats.static_glyph_hits, stats.atlas_rasterizations),
            (1, 0)
        );
        cache.unmount_static_page(handle);
    }
}

#[test]
fn restricted_runs_never_populate_public_or_loading_caches() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let mut draw = list(1, 'A');
    let private = GlyphRunSource::PrivateText { start: 0, count: 1 };
    let mut sandbox = renderer.create_sandbox_pass_state(Default::default());
    let mut state = renderer.create_pass_state();
    cache.begin_frame(FrameGlyphBudget::default());
    for (pass, source) in [
        (&mut sandbox, GlyphRunSource::Text { start: 0, count: 1 }),
        (&mut state, private),
    ] {
        draw.commands_mut()[0] = fret_render::DrawCmd::GlyphRun {
            source,
            color: Color::WHITE,
            offset: [0.; 2],
            stroke_width: 0.,
            gradient: None,
            flags: Default::default(),
        };
        let stats = renderer
            .prepare_with_resolver(pass, &queue, &draw, TARGET, SCREEN, &fonts)
            .unwrap();
        assert_eq!(renderer.glyph_atlas_page_count(), 0);
        let is_private = matches!(source, GlyphRunSource::PrivateText { .. });
        assert_eq!(stats.glyph_instances, u32::from(!is_private));
        if is_private {
            assert_eq!(stats.private_atlas_pages, 1);
            assert_eq!(
                (
                    stats.atlas_rasterizations,
                    stats.dynamic_glyph_hits,
                    stats.static_glyph_hits,
                    stats.atlas_bytes
                ),
                (0, 0, 0, 0)
            );
        }
    }
    let request = |source| {
        GlyphPrewarmRequest::new(
            draw.font_scope(),
            (SCREEN, Affine2d::IDENTITY.matrix()),
            draw.glyphs(),
            source,
        )
    };
    assert!(matches!(
        renderer.prewarm_glyphs(&queue, request(private), &fonts),
        Err(RenderError::RestrictedGlyphPrewarm)
    ));
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
    cache.end_frame();
    let public = [glyph(1, 'A'), glyph(1, 'B'), glyph(1, ' ')];
    let mut budget = GlyphPrewarmBudget::default();
    budget.max_new_glyphs = 1;
    let warm = || {
        GlyphPrewarmRequest::new(
            draw.font_scope(),
            (SCREEN, Affine2d::IDENTITY.matrix()),
            &public,
            GlyphRunSource::Text { start: 0, count: 3 },
        )
        .with_stroke_width(1.0)
        .with_render_mode(TextRenderMode::Mtsdf)
        .with_budget(budget)
    };
    let progress = renderer.prewarm_glyphs(&queue, warm(), &fonts).unwrap();
    assert_eq!(
        (
            progress.requested,
            progress.newly_rasterized,
            progress.empty,
            progress.deferred
        ),
        (3, 1, 1, 1)
    );
    assert_eq!(
        renderer
            .prewarm_glyphs(&queue, warm(), &fonts)
            .unwrap()
            .already_resident,
        1
    );
    assert_eq!(
        renderer
            .prewarm_glyphs(&queue, warm(), &fonts)
            .unwrap()
            .empty,
        1
    );
    let (foreign, other, _) = noop_gpu();
    assert!(matches!(
        WgpuUiRenderer::with_glyph_cache(&other, &foreign, cache),
        Err(RenderError::ForeignGlyphCache)
    ));
}

#[test]
fn maintenance_rearms_a_peer_release_and_wakes_once_for_a_multi_page_pass() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let mut draw = list(1, 'A');
    draw.push_glyph_run(&[glyph(999, '😀')], Color::WHITE);
    let mut first = renderer.create_pass_state();
    let mut peer = renderer.create_pass_state();
    for state in [&mut first, &mut peer] {
        renderer
            .prepare_with_resolver(state, &queue, &draw, TARGET, SCREEN, &fonts)
            .unwrap();
    }
    assert_eq!(renderer.glyph_atlas_page_count(), 2);
    let wakes = Arc::new(AtomicUsize::new(0));
    cache.set_reclaim_wake(Some(Arc::new({
        let wakes = wakes.clone();
        move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        }
    })));
    first.release_prepared_atlas_pins();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    renderer
        .prepare(&mut first, &queue, &DrawList::new(), TARGET, SCREEN)
        .unwrap();
    assert_eq!(renderer.glyph_atlas_page_count(), 2);
    peer.release_prepared_atlas_pins();
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(cache.trim_idle_pages(0, 0), 2);
    cache.set_reclaim_wake(None);
}

#[test]
fn retirement_rearms_while_a_peer_is_still_prepared() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let draw = list(1, 'A');
    let mut states = [0, 1].map(|_| renderer.create_pass_state());
    for state in &mut states {
        renderer
            .prepare_with_resolver(state, &queue, &draw, TARGET, SCREEN, &fonts)
            .unwrap();
    }
    let wakes = Arc::new(AtomicUsize::new(0));
    cache.set_reclaim_wake(Some(Arc::new({
        let wakes = wakes.clone();
        let cache = cache.clone();
        move || {
            cache.trim_idle_pages(100, 0);
            wakes.fetch_add(1, Ordering::SeqCst);
        }
    })));
    states[0].release_prepared_atlas_pins();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(cache.trim_idle_pages(0, 0), 0);
    states[1].release_prepared_atlas_pins();
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    cache.set_reclaim_wake(None);
    assert_eq!(cache.trim_idle_pages(0, 0), 1);
}

#[test]
fn static_sources_outlive_unmount_and_reclaim_wakes_are_coalesced() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let cache = renderer.glyph_cache();
    let fonts = Fonts(cache.clone());
    let draw = list(1, 'A');
    let entries = [StaticGlyphEntry::new(
        fonts.resolve_font_key(1).unwrap(),
        draw.glyphs()[0].key.glyph_id,
        GlyphBakeRecipe::default().with_size_px_q4(24 * 16),
        [1; 2],
        [6; 2],
        Rect::new(0., -6., 6., 6.),
    )];
    let pixels = [255; 64];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 8,
            height: 8,
            depth_or_array_layers: 1,
        },
        dimension: wgpu::TextureDimension::D2,
        sample_count: 1,
        mip_level_count: 1,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        texture.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: None,
        },
        texture.size(),
    );
    let desc = |source| {
        StaticGlyphPageDesc::new(
            GLYPH_BAKE_RECIPE_VERSION,
            BakedPixelEncoding::CoverageR8,
            [8; 2],
            source,
            &entries,
        )
    };
    let mut bad = desc(StaticPageSource::Texture(&texture));
    bad.algorithm_version += 1;
    assert!(matches!(
        cache.mount_static_page(bad),
        Err(RenderError::InvalidStaticGlyphPage)
    ));
    let mismatched_dim = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 8,
            height: 8,
            depth_or_array_layers: 1,
        },
        dimension: wgpu::TextureDimension::D2,
        sample_count: 1,
        mip_level_count: 1,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
    });
    if mismatched_dim.texture_binding_view_dimension() == Some(wgpu::TextureViewDimension::D2Array)
    {
        assert!(matches!(
            cache.mount_static_page(desc(StaticPageSource::Texture(&mismatched_dim))),
            Err(RenderError::InvalidStaticGlyphPage)
        ));
    }
    let wakes = Arc::new(AtomicUsize::new(0));
    cache.set_reclaim_wake(Some(Arc::new({
        let wakes = wakes.clone();
        move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        }
    })));
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget::new(0, 0));
    for source in [
        StaticPageSource::Bytes(&queue, &pixels),
        StaticPageSource::Texture(&texture),
    ] {
        let handle = renderer.mount_static_page(desc(source)).unwrap();
        assert_eq!(cache.trim_idle_pages(0, 0), 0);
        let mut state = renderer.create_pass_state();
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &draw, TARGET, SCREEN, &fonts)
            .unwrap();
        assert_eq!(
            (
                stats.static_glyph_hits,
                stats.atlas_pages,
                stats.atlas_rasterizations
            ),
            (1, 0, 0)
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        let read = record_offscreen(
            &device,
            &mut encoder,
            OffscreenTarget::new(SIZE, TARGET),
            |raw| renderer.render_screen(&state, &mut UiRenderPass::new(raw, SIZE)),
        )
        .unwrap();
        state.release_prepared_atlas_pins();
        renderer.unmount_static_page(handle);
        let output: Vec<[u8; 4]> = read_pixels(&device, queue.submit([encoder.finish()]), &read);
        assert!(output.iter().any(|p| p[3] == 255));
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    renderer.set_glyph_atlas_budget(Default::default());
    let mut states = [0, 1].map(|_| renderer.create_pass_state());
    for state in &mut states {
        renderer
            .prepare_with_resolver(state, &queue, &draw, TARGET, SCREEN, &fonts)
            .unwrap();
    }
    for state in &mut states {
        state.release_prepared_atlas_pins();
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(cache.trim_idle_pages(0, 0), 1);
    for cycle in 2..=3 {
        renderer
            .prepare_with_resolver(&mut states[0], &queue, &draw, TARGET, SCREEN, &fonts)
            .unwrap();
        states[0].release_prepared_atlas_pins();
        assert_eq!(wakes.load(Ordering::SeqCst), cycle);
        assert_eq!(renderer.reclaim_unused_glyph_pages(), 1);
    }
    cache.set_reclaim_wake(None);
}
