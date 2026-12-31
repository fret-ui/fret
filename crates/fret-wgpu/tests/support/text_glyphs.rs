use super::gpu_harness::read_pixels;
use super::spawn_bounded_child;
use super::{
    GREEN, IDENTITY, RED, SIDE, SURFACE, TARGET, assert_no_upload, at, headless_gpu,
    positioned_glyph, projection, record_pixels, regular_font, render_pixels, static_panel,
};
use fret_core::layout::Length;
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::text::{Blob, GenericFamily, TextLayoutCache, TextStyle};
use fret_core::{NodeKind, NodeStyle, UiTree};
use fret_render::{
    ClipShape, Color, DrawCmd, DrawList, FontSource, GlyphKey, PositionedGlyph, Rect, UiSurface,
    font_resolver, next_font_namespace,
};
use fret_wgpu::{BatchBreakReason, RenderError, UiPassState, WgpuUiRenderer};
use std::sync::Arc;

#[test]
fn fontless_prepare_reuses_resident_glyphs_and_retries_unresolved_offscreen_pens() {
    use fret_wgpu::{PrepareConfig, PrepareFallbackReason, PrepareReuseOutcome};

    let (adapter, device, queue) = super::gpu_harness::noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let glyph = positioned_glyph(font, 'A', 16, 8., 24.);
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph], Color::WHITE);
    let mut prepare = |list: &DrawList, state: &mut UiPassState, config| {
        renderer.prepare_with(state, &queue, list, TARGET, SURFACE, config)
    };
    let fonts = font_resolver(|_| Some(regular_font(font)));
    prepare(&list, &mut state, PrepareConfig::new().with_fonts(&fonts)).unwrap();
    // Force collection with no resolver so this tests an atlas hit, not a pass hit.
    list.glyphs_mut()[0].x += 1.;
    let stats = prepare(&list, &mut state, PrepareConfig::new()).unwrap();
    assert_eq!((stats.glyph_instances, stats.atlas_rasterizations), (1, 0));
    list.glyphs_mut()[0].key.font_id = 71;
    assert!(matches!(
        prepare(&list, &mut state, PrepareConfig::new()),
        Err(RenderError::MissingFont(71))
    ));
    list.glyphs_mut()[0].x = -4096.;
    for _ in 0..2 {
        let stats = prepare(&list, &mut state, PrepareConfig::new()).unwrap();
        assert_eq!(stats.glyph_instances, 0);
    }
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::UnresolvedFont
        ))
    );
}

#[test]
fn world_raster_scale_changes_atlas_sampling_without_resizing_the_panel() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let mut previous = None;
    let mut list = DrawList::new();
    for raster_scale in [1, 2, 4] {
        list.clear();
        list.push_glyph_run(
            &[positioned_glyph(font, 'A', 16 * raster_scale, 12.0, 40.0)],
            Color::WHITE,
        );
        let surface = UiSurface::WorldSpace3D {
            width: SIDE as f32,
            height: SIDE as f32,
            pixels_per_unit: SIDE as f32 / 2.0,
            raster_scale: f32::from(raster_scale),
            model_matrix: IDENTITY,
        };
        let stats = renderer
            .prepare_with_resolver(
                &mut state,
                &queue,
                &list,
                TARGET,
                surface,
                &font_resolver(|_| Some(regular_font(font))),
            )
            .unwrap();
        assert_eq!(stats.glyph_instances, 1);
        match raster_scale {
            1 => previous = Some(stats.atlas_upload_bytes),
            2 => {
                let first = previous.unwrap();
                assert!(stats.atlas_upload_bytes > first && stats.atlas_upload_bytes < first * 2);
            }
            4 => assert_eq!(stats.atlas_upload_bytes, 0),
            _ => unreachable!(),
        }
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [IDENTITY],
            (TARGET, None),
        );
        assert_eq!(at(&pixels, 18, 34), [255; 4]);
        assert_eq!(at(&pixels, 32, 34), [0; 4]);
    }
}

#[test]
fn glide_uses_both_resident_coverage_glyphs_with_one_cold_raster_available() {
    use fret_core::behaviors::{Curve, MotionProperty, TransitionSpec};
    use fret_render::SnapMode;
    use std::num::NonZeroU32;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 128.0, 128.0))
        .unwrap();
    let text_node = spawn_bounded_child(
        &mut tree,
        root,
        NodeKind::Text("AB".into()),
        Rect::new(12.0, 12.0, 48.0, 32.0),
        NodeStyle::default().with(|style| style.text_color = Color::WHITE),
    );
    tree.node_mut(text_node)
        .unwrap()
        .set_text_style(Some(
            TextStyle::default().with(|style| style.font_size = Length::Px(14.0)),
        ))
        .unwrap();
    assert!(tree.set_screen_pixel_grid(root, 1.0, [0.0; 2]));
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    let mut paint = PaintCache::new();
    let mut list = DrawList::new();
    extract_draw_list(&tree, root, &mut text, &mut paint, 1.0, &mut list);
    let baseline = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &text)
        .unwrap();
    assert_eq!(
        (baseline.glyph_instances, baseline.atlas_rasterizations),
        (2, 2)
    );
    renderer.set_max_new_glyphs_per_frame(NonZeroU32::MIN);
    tree.set_transitions(
        root,
        &[(
            MotionProperty::TranslateX,
            TransitionSpec {
                duration: 1.0,
                curve: Curve::Linear,
            },
        )],
    );
    assert!(
        tree.node_mut(root)
            .unwrap()
            .apply_property("translate-x", &3.0_f64.into())
    );
    assert!(tree.tick_animations(0.5));
    extract_draw_list(&tree, root, &mut text, &mut paint, 1.0, &mut list);
    assert!(list.commands().iter().any(|cmd| matches!(*cmd, DrawCmd::PushTransform(id) if list.transform_snap(id) == Some(SnapMode::Preserve))));
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &text)
        .unwrap();
    assert_eq!(
        (
            stats.glyph_instances,
            stats.atlas_rasterizations,
            stats.deferred_glyph_rasters
        ),
        (2, 0, 0)
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert!((14..23).any(|x| (12..42).any(|y| at(&pixels, x, y)[3] > 128)));
    assert!((24..35).any(|x| (12..42).any(|y| at(&pixels, x, y)[3] > 128)));
}

#[test]
fn shared_atlas_isolates_font_namespaces_and_revisions() {
    use fret_render::FontResolver;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut a = renderer.create_pass_state();
    let mut b = renderer.create_pass_state();
    let mut text_a = TextLayoutCache::new();
    let mut text_b = TextLayoutCache::new();
    let mut list_a = DrawList::new();
    let mut list_b = DrawList::new();
    let noto = Blob::new(Arc::new(ttf_noto_sans::REGULAR));
    let register = |text: &mut TextLayoutCache, font| {
        let fonts = text.font_collection_mut();
        fonts.clear();
        let families = fonts.register_fonts(font, None);
        assert!(!families.is_empty());
        fonts.set_generic_families(
            GenericFamily::SansSerif,
            families.into_iter().map(|(id, _)| id),
        );
    };
    register(&mut text_a, Blob::new(Arc::new(font_test_data::AHEM)));
    register(&mut text_b, noto.clone());
    let style = TextStyle::default().with(|style| {
        style.font_size = Length::Px(40.0);
    });
    let label = || {
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("!".into()),
            NodeStyle::default().with(|style| {
                style.text_color = Color::WHITE;
            }),
        );
        tree.node_mut(node)
            .and_then(|mut node| node.set_text_style(Some(style.clone())))
            .unwrap();
        (tree, node)
    };
    let (mut tree_a, label_a) = label();
    let (mut tree_b, label_b) = label();
    let extract = |tree: &mut UiTree, node, text: &mut TextLayoutCache, list: &mut DrawList| {
        let bounds = Rect::new(8.0, 16.0, 96.0, 96.0);
        tree.node_mut(node)
            .and_then(|mut node| node.set_bounds(bounds))
            .unwrap();
        extract_draw_list(tree, node, text, &mut PaintCache::new(), 1.0, list);
        // Align the pen so the two fonts also collide in the same subpixel bin.
        let glyph = list.glyphs()[0];
        tree.node_mut(node)
            .and_then(|mut node| {
                node.set_bounds(bounds.translated([8.0 - glyph.x, 64.0 - glyph.y]))
            })
            .unwrap();
        extract_draw_list(tree, node, text, &mut PaintCache::new(), 1.0, list);
    };
    extract(&mut tree_a, label_a, &mut text_a, &mut list_a);
    extract(&mut tree_b, label_b, &mut text_b, &mut list_b);
    assert_eq!(list_a.glyphs(), list_b.glyphs());
    assert_eq!(list_a.glyphs().len(), 1);
    let local_key = list_a.glyphs()[0].key;
    assert_eq!(local_key.font_id, 0);

    let prepare = |renderer: &mut WgpuUiRenderer,
                   state: &mut UiPassState,
                   list: &DrawList,
                   text: &TextLayoutCache| {
        renderer
            .prepare_with_resolver(state, &queue, list, TARGET, SURFACE, text)
            .unwrap()
    };
    let render = |renderer: &WgpuUiRenderer, state: &UiPassState| {
        render_pixels(
            &device,
            &queue,
            renderer,
            state,
            [projection()],
            (TARGET, None),
        )
    };
    let first = prepare(&mut renderer, &mut a, &list_a, &text_a);
    let second = prepare(&mut renderer, &mut b, &list_b, &text_b);
    let ahem_pixels = render(&renderer, &a);
    let noto_pixels = render(&renderer, &b);
    assert_eq!((first.glyph_instances, second.glyph_instances), (1, 1));
    assert_eq!(at(&ahem_pixels, 20, 40), [255; 4]);
    assert_eq!(at(&noto_pixels, 20, 40), [0; 4]);
    assert!(noto_pixels.iter().any(|pixel| pixel[3] > 200));
    // Equal local IDs with different font bytes must occupy distinct tiles.
    let noto_key = text_b.resolve_font_key(local_key.font_id).unwrap();
    assert_ne!(
        text_a.resolve_font_key(local_key.font_id).unwrap(),
        noto_key
    );
    assert_ne!(ahem_pixels, noto_pixels);
    assert!(second.atlas_upload_bytes > 0);

    // The Noto instance is already resident under its content key in the shared atlas.
    let revision = text_a.font_db_rev();
    register(&mut text_a, noto.clone());
    assert!(text_a.font_db_rev() > revision);
    extract(&mut tree_a, label_a, &mut text_a, &mut list_a);
    let replacement = list_a.glyphs()[0];
    assert_eq!(replacement.key.glyph_id, local_key.glyph_id);
    assert_eq!(
        text_a.resolve_font_key(replacement.key.font_id),
        Some(noto_key)
    );
    assert_eq!(
        prepare(&mut renderer, &mut a, &list_a, &text_a).atlas_upload_bytes,
        0
    );
    assert_eq!(render(&renderer, &a), noto_pixels);

    // Re-registering the same blob changes the scope but preserves its ID and tile.
    let revision = text_a.font_db_rev();
    register(&mut text_a, noto);
    assert!(text_a.font_db_rev() > revision);
    extract(&mut tree_a, label_a, &mut text_a, &mut list_a);
    assert_eq!(list_a.glyphs(), [replacement]);
    assert_eq!(
        prepare(&mut renderer, &mut a, &list_a, &text_a).atlas_upload_bytes,
        0
    );
    assert_eq!(render(&renderer, &a), noto_pixels);
    let unchanged = renderer
        .prepare(&mut b, &queue, &list_b, TARGET, SURFACE)
        .unwrap();
    assert_eq!(
        (
            unchanged.instance_upload_bytes,
            unchanged.atlas_upload_bytes
        ),
        (0, 0)
    );
    assert_eq!(render(&renderer, &b), noto_pixels);
}

#[test]
fn manual_font_scope_revision_rebuilds_the_same_local_font_and_glyph() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let ahem = font_test_data::AHEM;
    let noto = ttf_noto_sans::REGULAR;
    let glyph = positioned_glyph(ahem, '!', 40, 8.0, 64.0);
    assert_eq!(glyph, positioned_glyph(noto, '!', 40, 8.0, 64.0));
    assert_eq!(glyph.key.font_id, 0);
    let namespace = next_font_namespace();
    let mut list = DrawList::new();
    list.set_font_scope(fret_render::FontScope::new(namespace, 1));
    assert_ne!(namespace, TextLayoutCache::new().font_namespace());
    list.push_glyph_run(&[glyph], Color::WHITE);
    let capture =
        |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList, font: &[u8]| {
            let stats = renderer
                .prepare_with_resolver(
                    state,
                    &queue,
                    list,
                    TARGET,
                    SURFACE,
                    &font_resolver(|_| Some(regular_font(font))),
                )
                .unwrap();
            assert_eq!(stats.glyph_instances, 1);
            assert!(stats.atlas_upload_bytes > 0);
            render_pixels(
                &device,
                &queue,
                renderer,
                state,
                [projection()],
                (TARGET, None),
            )
        };
    let before = capture(&mut renderer, &mut state, &list, ahem);
    let fingerprint = list.fingerprint();
    list.set_font_scope(fret_render::FontScope::new(namespace, 2));
    assert_eq!(list.fingerprint(), fingerprint);
    let after = capture(&mut renderer, &mut state, &list, noto);
    assert_eq!(at(&before, 20, 40), [255; 4]);
    assert_eq!(at(&after, 20, 40), [0; 4]);
    assert!(after.iter().any(|pixel| pixel[3] > 200));
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
}

#[test]
fn atlas_grows_past_the_old_page_cap_and_keeps_prepared_and_recorded_tiles() {
    // The page count immediately after readback depends on completion callbacks.
    // Another test polling a shared device could still be running our callback.
    let (adapter, device, queue) = super::gpu_harness::isolated_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut a = renderer.create_pass_state();
    let mut b = renderer.create_pass_state();
    let mut probe = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let glyph = positioned_glyph(font, 'A', 512, 8.0, 240.0);
    let namespace = next_font_namespace();
    let run = |font_id, color| {
        let mut list = DrawList::new();
        list.set_font_scope(fret_render::FontScope::new(namespace, 0));
        let key = GlyphKey {
            font_id,
            ..glyph.key
        };
        list.push_glyph_run(&[PositionedGlyph { key, ..glyph }], color);
        list
    };
    let initial = run(0, Color::WHITE);
    let final_run = run(40, RED);
    let resolve = font_resolver(|_| Some(regular_font(font)));
    let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, list: &DrawList| {
        renderer
            .prepare_with_resolver(state, &queue, list, TARGET, SURFACE, &resolve)
            .unwrap()
    };
    let mut panel = renderer.create_pass_state();
    let panel_list = static_panel(GREEN);
    assert!(
        renderer
            .prepare(&mut panel, &queue, &panel_list, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes
            > 0
    );
    prepare(&mut renderer, &mut a, &initial);
    let pressure: Vec<_> = (1..40)
        .map(|font_id| {
            let mut state = renderer.create_pass_state();
            assert_eq!(
                prepare(&mut renderer, &mut state, &run(font_id, RED)).glyph_instances,
                1
            );
            state
        })
        .collect();
    assert!(renderer.glyph_atlas_page_count() > 8);
    assert_eq!(
        prepare(&mut renderer, &mut b, &final_run).glyph_instances,
        1
    );
    assert_no_upload(
        renderer
            .prepare(&mut a, &queue, &initial, TARGET, SURFACE)
            .unwrap(),
    );

    drop(pressure);
    assert!(renderer.reclaim_unused_glyph_pages() >= 8);
    assert_eq!(renderer.glyph_atlas_page_count(), 2);
    assert_no_upload(
        renderer
            .prepare(&mut b, &queue, &final_run, TARGET, SURFACE)
            .unwrap(),
    );

    let mut encoder = device.create_command_encoder(&Default::default());
    let pixels = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &a,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap();
    });
    drop(a);
    assert_eq!(
        renderer.reclaim_unused_glyph_pages(),
        0,
        "recording still pins the tile"
    );
    let submission = queue.submit([encoder.finish()]);
    let pixels = read_pixels(&device, submission, &pixels);
    assert_eq!(at(&pixels, 32, 32), [255; 4]);
    assert_eq!(at(&pixels, 4, 32), [0; 4]);
    assert_no_upload(
        renderer
            .prepare(&mut panel, &queue, &panel_list, TARGET, SURFACE)
            .unwrap(),
    );
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    assert!(matches!(
        renderer.prepare(&mut probe, &queue, &initial, TARGET, SURFACE),
        Err(RenderError::MissingFont(0))
    ));
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &b,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 32, 32), [255, 0, 0, 255]);
}

#[test]
fn glyph_atlas_quantizes_only_x_and_reuses_masks_across_physical_baseline_rows() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let base = positioned_glyph(font, 'A', 16, 12.0, 24.0);
    let mut list = DrawList::new();
    for bin in 0..4 {
        let mut first: Option<Vec<[u8; 4]>> = None;
        for dy in [0.0, 0.25, 0.49, 0.75, 1.0] {
            list.clear();
            list.push_glyph_run(
                &[PositionedGlyph {
                    x: base.x + bin as f32 * 0.25,
                    y: base.y + dy,
                    ..base
                }],
                Color::WHITE,
            );
            let stats = renderer
                .prepare_with_resolver(
                    &mut state,
                    &queue,
                    &list,
                    TARGET,
                    SURFACE,
                    &font_resolver(|_| Some(regular_font(font))),
                )
                .unwrap();
            let pixels = render_pixels(
                &device,
                &queue,
                &renderer,
                &state,
                [projection()],
                (TARGET, None),
            );
            if let Some(first) = &first {
                assert_eq!(stats.atlas_upload_bytes, 0);
                if dy < 0.5 {
                    assert_eq!(&pixels, first);
                } else {
                    for y in 1..100 {
                        assert_eq!(at(&pixels, 16, y), at(first, 16, y - 1));
                    }
                }
            } else {
                assert!(stats.atlas_upload_bytes > 0);
                first = Some(pixels);
            }
        }
    }
}

#[test]
fn zoomed_glyphs_use_the_explicit_high_resolution_tile_and_reuse_the_zoom_bin() {
    use std::cell::Cell;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = ttf_noto_sans::REGULAR;
    let glyph = positioned_glyph(font, 'O', 16, 8.0, 40.0);
    let zoom = |scale| {
        let mut transform = IDENTITY;
        transform[0][0] = scale;
        transform[1][1] = scale;
        transform
    };
    let mut list = DrawList::new();
    list.push_transform(zoom(2.0));
    list.push_glyph_run(&[glyph], Color::WHITE);
    list.push(DrawCmd::PopTransform);
    list.push_glyph_run(&[positioned_glyph(font, 'O', 32, 80.0, 80.0)], Color::WHITE);
    let misses = Cell::new(0);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| {
                misses.set(misses.get() + 1);
                Some(regular_font(font))
            }),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 2);
    assert_eq!(stats.draw_calls, 2);
    assert_eq!(
        stats.batch_breaks.count(BatchBreakReason::TransformChange),
        1
    );
    assert_eq!(misses.get(), 1);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    let mut covered = 0;
    for y in 48..84 {
        for x in 0..64 {
            let a = at(&pixels, x, y)[3];
            let b = at(&pixels, x + 64, y)[3];
            assert!(
                a.abs_diff(b) <= 1,
                "glyph sample at ({x}, {y}): {a} versus {b}"
            );
            covered += u32::from(a > 0);
        }
    }
    assert!(covered > 100);

    let DrawCmd::PushTransform(transform) = list.commands()[0] else {
        unreachable!()
    };
    *list.transform_mut(transform).unwrap() = zoom(2.12);
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.glyph_instances, 2);
    assert_eq!(stats.atlas_upload_bytes, 0);

    *list.transform_mut(transform).unwrap() = zoom(2.30);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 2);
    assert!(stats.atlas_upload_bytes > 0);
}

#[test]
fn huge_glyphs_share_a_bounded_raster_without_shrinking_the_draw() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let glyph = positioned_glyph(font, 'A', 16, 0.0, 0.0);
    let mut zoom = IDENTITY;
    zoom[0][0] = 1024.0;
    zoom[1][1] = 1024.0;
    zoom[3][0] = 16.0;
    let mut list = DrawList::new();
    list.push_transform(zoom);
    list.push_glyph_run(&[glyph], Color::WHITE);
    list.push(DrawCmd::PopTransform);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert!((1..=1024 * 1024).contains(&stats.atlas_upload_bytes));
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 4, 64), [0; 4]);
    assert!(at(&pixels, 32, 64)[3] > 150);
    assert_eq!(at(&pixels, 120, 64), [255; 4]);

    list.clear();
    let mut large_font = glyph;
    large_font.key.size_px_q4 = u16::MAX;
    large_font.x = 16.0;
    list.push_glyph_run(&[large_font], Color::WHITE);
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.glyph_instances, stats.atlas_upload_bytes), (1, 0));
}

#[test]
fn one_atlas_page_packs_four_maximum_size_square_glyphs() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_glyph_atlas_budget(fret_wgpu::atlas::GlyphAtlasBudget::new(
        1,
        fret_wgpu::GlyphAtlasBudget::default().max_bytes,
    ));
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let glyphs = ['A', 'B', 'C', 'D'].map(|ch| positioned_glyph(font, ch, 512, 8.0, 100.0));
    let mut list = DrawList::new();
    list.push_glyph_run(&glyphs, Color::WHITE);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 4);
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
}

#[test]
fn glyph_culling_skips_uncached_work_and_keeps_ink_crossing_the_clip() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let glyph = positioned_glyph(font, 'A', 16, 8.0, 30.0);
    let mut list = DrawList::new();
    let mut shift = IDENTITY;
    shift[3][0] = 112.0;
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0, 0.0, 32.0, 24.0,
    ))));
    list.push_transform(shift);
    list.push_glyph_run(&[glyph], Color::WHITE);
    list.push(DrawCmd::PopTransform);
    list.push(DrawCmd::PopClip);
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.glyph_instances, stats.atlas_upload_bytes), (0, 0));
    assert_eq!(renderer.glyph_atlas_page_count(), 0);

    list.glyphs_mut()[0] = positioned_glyph(font, ' ', 16, 8.0, 30.0);
    renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    let DrawCmd::PushTransform(transform) = list.commands()[1] else {
        unreachable!()
    };
    *list.transform_mut(transform).unwrap() = IDENTITY;
    // A rasterized space would have populated the empty-variant cache.
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE),
        Err(RenderError::MissingFont(0))
    ));
    list.glyphs_mut()[0] = glyph;
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert!(stats.atlas_upload_bytes > 0);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 16, 20), [255; 4]);
    assert_eq!(at(&pixels, 16, 25), [0; 4]);
}

#[test]
fn a_wide_skewed_glyph_overhangs_the_clip_after_raster_downscaling() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let mut list = DrawList::new();
    let zoom = glam::Mat4::from_scale(glam::vec3(4.0, 4.0, 1.0)).to_cols_array_2d();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0, 0.0, 32.0, 128.0,
    ))));
    list.push_transform(zoom);
    list.push_glyph_run(
        &[positioned_glyph(font, 'A', 16, 130.0, 16.0)],
        Color::WHITE,
    );
    list.push(DrawCmd::PopTransform);
    list.push(DrawCmd::PopClip);
    let unresolved = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(unresolved.glyph_instances, 0);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| {
                Some(FontSource {
                    skew_degrees: Some(-85.0),
                    ..regular_font(font)
                })
            }),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert!((1..=1024 * 64).contains(&stats.atlas_upload_bytes));
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert!(at(&pixels, 16, 16)[3] > 200);
    assert_eq!(at(&pixels, 34, 16), [0; 4]);
    assert_eq!(at(&pixels, 16, 48), [0; 4]);

    renderer.clear_glyph_atlas();
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
    assert_eq!(
        render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None)
        ),
        pixels,
    );
    let rebound = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert_eq!(rebound.glyph_instances, 0);
}

#[test]
fn empty_glyph_variants_reuse_recent_misses_without_growing_the_atlas() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let mut space = positioned_glyph(font, ' ', 16, 8.0, 24.0);
    let mut list = DrawList::new();
    list.push_glyph_run(&[space], Color::WHITE);
    let resolve = font_resolver(|_| Some(regular_font(font)));
    renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &resolve)
        .unwrap();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let mut batch = DrawList::new();
    // Both lists resolve local font ID zero to the same immutable database.
    batch.set_font_scope(fret_render::FontScope::new(list.font_scope().namespace, 0));
    let spaces: Vec<_> = (512..1535)
        .map(|size_px_q4| {
            space.key.size_px_q4 = size_px_q4;
            space
        })
        .collect();
    batch.push_glyph_run(&spaces, Color::WHITE);
    for (rasters, deferred) in [(384, 639), (384, 255), (255, 0)] {
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &batch, TARGET, SURFACE, &resolve)
            .unwrap();
        assert_eq!((stats.glyph_instances, stats.atlas_upload_bytes), (0, 0));
        assert_eq!(
            (stats.atlas_rasterizations, stats.deferred_glyph_rasters),
            (rasters, deferred)
        );
    }
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    space.key.size_px_q4 = 1535;
    batch.clear();
    batch.push_glyph_run(&[space], Color::WHITE);
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &batch, TARGET, SURFACE, &resolve)
        .unwrap();
    assert_eq!(
        (stats.atlas_rasterizations, stats.deferred_glyph_rasters),
        (1, 0)
    );
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE),
        Err(RenderError::MissingFont(0))
    ));
    for size_px_q4 in [512, 1534, 1535] {
        list.glyphs_mut()[0].key.size_px_q4 = size_px_q4;
        let stats = renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(
            (stats.atlas_rasterizations, stats.atlas_upload_bytes),
            (0, 0)
        );
    }
}

#[test]
fn a_visible_glyph_behind_more_empty_variants_than_the_fifo_holds_converges() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let mut space = positioned_glyph(font, ' ', 16, 8.0, 24.0);
    let mut glyphs: Vec<_> = (512..1664)
        .map(|size_px_q4| {
            space.key.size_px_q4 = size_px_q4;
            space
        })
        .collect();
    glyphs.push(positioned_glyph(font, 'A', 16, 8.0, 24.0));
    let mut list = DrawList::new();
    list.push_glyph_run(&glyphs, Color::WHITE);
    let resolve = font_resolver(|_| Some(regular_font(font)));
    let first = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &resolve)
        .unwrap();
    assert_eq!(
        (first.atlas_rasterizations, first.glyph_instances),
        (384, 0)
    );
    assert!(first.deferred_glyph_rasters > 0);
    for _ in 0..2 {
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &resolve)
            .unwrap();
        assert_eq!(
            (stats.atlas_rasterizations, stats.glyph_instances),
            (384, 0)
        );
        assert!(stats.deferred_glyph_rasters > 0);
    }
    let last = renderer
        .prepare_with_resolver(&mut state, &queue, &list, TARGET, SURFACE, &resolve)
        .unwrap();
    assert_eq!(
        (
            last.atlas_rasterizations,
            last.glyph_instances,
            last.deferred_glyph_rasters
        ),
        (1, 1, 0)
    );
    assert!(!state.has_deferred_glyphs());
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert!(pixels.iter().any(|pixel| pixel[3] > 0));
}

#[test]
fn clearing_the_atlas_revalidates_invisible_glyphs_but_reuses_quad_only_instances() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut with_space = renderer.create_pass_state();
    let mut quad_only = renderer.create_pass_state();
    let font = font_test_data::AHEM;
    let mut text = DrawList::new();
    text.push_glyph_run(&[positioned_glyph(font, ' ', 16, 8.0, 24.0)], Color::WHITE);
    let quads = static_panel(GREEN);
    let stats = renderer
        .prepare_with_resolver(
            &mut with_space,
            &queue,
            &text,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 0);
    assert_eq!(renderer.glyph_atlas_page_count(), 0);
    assert_no_upload(
        renderer
            .prepare(&mut with_space, &queue, &text, TARGET, SURFACE)
            .unwrap(),
    );
    let first = renderer
        .prepare(&mut quad_only, &queue, &quads, TARGET, SURFACE)
        .unwrap();
    assert!(first.instance_upload_bytes > 0);
    queue.submit([]);

    renderer.clear_glyph_atlas();
    assert_no_upload(
        renderer
            .prepare(&mut quad_only, &queue, &quads, TARGET, SURFACE)
            .unwrap(),
    );
    assert!(matches!(
        renderer.prepare(&mut with_space, &queue, &text, TARGET, SURFACE),
        Err(RenderError::MissingFont(0))
    ));
}
