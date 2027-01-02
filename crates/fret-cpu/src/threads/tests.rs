use super::*;
use crate::{CpuMaterialHook, CpuMaterialSample, CpuTarget, CpuUiRenderer};
use fret_render::{
    BorderWidths, Color, Corners, DamageRegion, DrawList, MaterialId, QuadPaint, Rect,
    font_resolver,
};

#[test]
fn warmed_worker_job_reuses_canvas_and_packed_rows() {
    let mut renderer = CpuUiRenderer::new();
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 512.0, 512.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    for y in 0..20 {
        for x in 0..10 {
            list.push_quad(
                Rect::new(x as f32 * 51.0, y as f32 * 25.0, 49.0, 23.0),
                Color::from_srgb8(25, 47, 65, 230),
                BorderWidths::all(1.0),
                1.0,
                QuadPaint::default().with(|p| {
                    p.corners = Corners::all(4.0);
                    p.border_color = Color::BLACK;
                }),
            );
        }
    }
    let mut full = vec![0; 512 * 512 * 4];
    renderer
        .render(
            &list,
            CpuTarget::new(&mut full, 512, 512, 2048, Default::default(), 1.0),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    let job = Job {
        frame: Arc::clone(&renderer.frame),
        rect: PixelRect::from_edges([[0, 128], [512, 256]]),
        format: Default::default(),
    };
    // allocation-counter is thread-local, so measure on the rendering thread.
    thread::spawn(move || {
        let mut scratch = Scratch::default();
        let mut output = Vec::new();
        job.run(&mut scratch, &mut output).unwrap();
        let info = allocation_counter::measure(|| {
            job.run(&mut scratch, &mut output).unwrap();
        });
        assert_eq!(info.count_total, 0, "{info:?}");
        assert_eq!(output, full[128 * 2048..256 * 2048]);
    })
    .join()
    .unwrap();
}

#[test]
fn worker_panic_releases_all_frame_pins_and_pool_can_render_again() {
    struct Panicking;
    impl CpuMaterialHook for Panicking {
        fn supports(&self, _: MaterialId) -> bool {
            true
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            if s.point[1] == 210.5 {
                panic!("material failed");
            }
            Color::WHITE
        }
    }
    let mut list = DrawList::new();
    list.push_material(
        Rect::new(0.0, 0.0, 512.0, 512.0),
        MaterialId(9),
        &[],
        1.0,
        4,
    );
    let mut renderer = CpuUiRenderer::new();
    renderer.set_threads(4);
    renderer.pool.parallelism = Some(4);
    renderer.set_material_hook(Some(Box::new(Panicking)));
    let mut pixels = vec![0; 512 * 512 * 4];
    let mut draw = |renderer: &mut CpuUiRenderer| {
        renderer
            .render(
                &list,
                CpuTarget::new(&mut pixels, 512, 512, 2048, Default::default(), 1.0),
                DamageRegion::FULL,
                &font_resolver(|_| None),
            )
            .unwrap()
    };
    assert!(panic::catch_unwind(AssertUnwindSafe(|| draw(&mut renderer))).is_err());
    assert_eq!(Arc::strong_count(&renderer.frame), 1);
    renderer.set_material_hook(None);
    assert_eq!(draw(&mut renderer).unsupported_materials, 1);
    assert!(pixels.iter().all(|&v| v == 0));
}

#[test]
fn sparse_bands_pack_only_hit_columns_and_reclaim_workers() {
    let mut renderer = CpuUiRenderer::new();
    renderer.set_threads(4);
    renderer.pool.parallelism = Some(4);
    renderer.set_clear_color(Color::WHITE);
    let mut pixels = vec![17; 2048 * 1024 * 4];
    let mut damage = DamageRegion::from(Rect::new(0.0, 0.0, 512.0, 256.0));
    damage.add(Rect::new(1536.0, 768.0, 512.0, 256.0));
    let stats = renderer
        .render(
            &DrawList::new(),
            CpuTarget::new(&mut pixels, 2048, 1024, 8192, Default::default(), 1.0),
            damage,
            &font_resolver(|_| None),
        )
        .unwrap();
    assert_eq!(stats.pixels_touched, 2 * 512 * 256);
    assert_eq!(renderer.pool.workers.len(), 1);
    assert_eq!(
        renderer.pool.workers[0]
            .mailbox
            .slot
            .lock()
            .unwrap()
            .pixels
            .len(),
        512 * 256 * 4
    );
    assert_eq!(pixels[0], 255);
    assert_eq!(pixels[8192 * 768], 17);
    assert_eq!(pixels.last(), Some(&255));
    renderer.set_threads(1);
    assert_eq!(renderer.pool.workers.capacity(), 0);
    assert_eq!(renderer.pool.bands.capacity(), 0);
}

#[test]
fn all_bands_release_pins_before_secondary_panics_are_dropped() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Payload(Arc<AtomicUsize>);
    impl Drop for Payload {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
            panic!("secondary destructor");
        }
    }
    struct Panicking(Arc<AtomicUsize>);
    impl CpuMaterialHook for Panicking {
        fn supports(&self, _: MaterialId) -> bool {
            true
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            if s.point[1] < 128.0 {
                panic!("caller");
            }
            panic::panic_any(Payload(self.0.clone()))
        }
    }
    let dropped = Arc::new(AtomicUsize::new(0));
    let mut renderer = CpuUiRenderer::new();
    renderer.set_threads(4);
    renderer.pool.parallelism = Some(4);
    renderer.set_material_hook(Some(Box::new(Panicking(dropped.clone()))));
    let mut list = DrawList::new();
    list.push_material(
        Rect::new(0.0, 0.0, 512.0, 512.0),
        MaterialId(1),
        &[],
        1.0,
        4,
    );
    let mut pixels = vec![0; 512 * 512 * 4];
    let mut draw = |r: &mut CpuUiRenderer| {
        r.render(
            &list,
            CpuTarget::new(&mut pixels, 512, 512, 2048, Default::default(), 1.0),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap()
    };
    let error = panic::catch_unwind(AssertUnwindSafe(|| draw(&mut renderer))).unwrap_err();
    assert_eq!(error.downcast_ref::<&str>(), Some(&"caller"));
    assert_eq!(dropped.load(Ordering::Relaxed), 3);
    assert_eq!(Arc::strong_count(&renderer.frame), 1);
    renderer.set_material_hook(None);
    assert_eq!(draw(&mut renderer).unsupported_materials, 1);
}

#[test]
fn poisoned_idle_mailbox_can_still_stop_and_join() {
    let worker = Worker::spawn().unwrap();
    let mailbox = Arc::clone(&worker.mailbox);
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let _slot = mailbox.slot.lock().unwrap();
        panic!("poison mailbox");
    }));
    assert!(result.is_err());
    drop(worker);
    assert_eq!(Arc::strong_count(&mailbox), 1);
}

#[test]
fn xrgb_words_match_packed_bands_and_preserve_padding_without_allocations() {
    let mut r = CpuUiRenderer::new();
    assert_eq!(r.threads, 1);
    r.set_auto_threads();
    assert_eq!(
        r.threads,
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
    );
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(22.0, 27.0, 450.0, 430.0),
        Color::from_srgb8(40, 99, 160, 132),
        BorderWidths::all(1.0),
        0.8,
        QuadPaint::default().with(|p| {
            p.corners = Corners::all(9.0);
            p.border_color = Color::BLACK;
        }),
    );
    let fonts = font_resolver(|_| None);
    let mut words = vec![u32::MAX; 517 * 512];
    let mut packed = vec![0u8; 512 * 512 * 4];
    for clear in [Color::from_linear(0.5, 0.0, 1.0, 0.5), Color::WHITE] {
        r.set_clear_color(clear);
        r.set_threads(1);
        r.render(
            &list,
            CpuTarget::new(&mut packed, 512, 512, 2048, CpuPixelFormat::Xrgb8888, 1.0),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
        r.set_threads(4);
        r.pool.parallelism = Some(4);
        let mut draw = || {
            let mut target = CpuTarget::from_xrgb32(&mut words, 512, 512, 517, 1.0);
            assert!(target.pixels().is_empty() && target.pixels_mut().is_empty());
            assert_eq!(target.stride(), 517 * 4);
            assert_eq!(target.pixels_u32_mut().len(), 517 * 512);
            r.render(&list, target, DamageRegion::FULL, &fonts).unwrap();
        };
        draw();
        let info = allocation_counter::measure(draw);
        assert_eq!(info.bytes_total, 0);
        assert_eq!(r.pool.workers.len(), 3);
        assert_eq!(
            words[0],
            crate::pixel::xrgb(crate::pixel::premultiply(clear))
        );
        for (row, bytes) in words
            .as_chunks::<517>()
            .0
            .iter()
            .zip(packed.as_chunks::<2048>().0)
        {
            assert!(
                row[..512].iter().copied().eq(bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_ne_bytes))
            );
            assert_eq!(&row[512..], &[u32::MAX; 5]);
        }
    }
}

#[test]
fn worker_reuses_fixed_and_float_filter_scratch_after_warmup() {
    use fret_render::{BlendMode, DrawCmd, DropShadow, LayerEffect};
    for spatial in [false, true] {
        let mut list = DrawList::new();
        let bounds = Rect::new(4.0, 17.0, 237.0, 195.0);
        if spatial {
            let effect = list.push_layer_effect(
                LayerEffect::default()
                    .with_blur(3.0)
                    .with_drop_shadow(DropShadow::new([1.5, -3.0], 9.0, Color::BLACK)),
            );
            list.push(DrawCmd::PushLayer {
                bounds,
                opacity: 1.0,
                blend_mode: BlendMode::SrcOver,
                effect: Some(effect),
            });
        }
        list.push_quad(
            bounds,
            Color::from_srgb8(64, 80, 92, 220),
            Default::default(),
            1.0,
            QuadPaint::default().with(|p| p.corners = Corners::all(8.0)),
        );
        if spatial {
            list.push(DrawCmd::PopLayer);
        } else {
            list.push(DrawCmd::BackdropBlur {
                bounds,
                corners: Corners::all(6.0),
                opacity: 0.78,
                radius: 7.0,
                saturation: 1.2,
            });
        }
        let mut r = CpuUiRenderer::new();
        r.set_clear_color(Color::WHITE);
        let mut words = vec![0; 256 * 256];
        r.render(
            &list,
            CpuTarget::from_xrgb32(&mut words, 256, 256, 256, 1.0),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
        assert_eq!(r.frame.scene.sdr(r.frame.extent), !spatial);
        let job = Job {
            frame: r.frame,
            rect: PixelRect::from_edges([[0, 37], [256, 206]]),
            format: CpuPixelFormat::Xrgb8888,
        };
        thread::spawn(move || {
            let mut scratch = Scratch::default();
            let mut out = Vec::new();
            job.run(&mut scratch, &mut out).unwrap();
            let info = allocation_counter::measure(|| {
                for _ in 0..3 {
                    job.run(&mut scratch, &mut out).unwrap();
                }
            });
            assert_eq!(info.count_total, 0, "{info:?}");
            assert!(
                out.as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_ne_bytes)
                    .eq(words[37 * 256..206 * 256].iter().copied())
            );
        })
        .join()
        .unwrap();
    }
}

#[test]
fn opaque_bgrx_matches_xrgb_over_black_with_destination_masks() {
    use fret_render::{BlendMode, DrawCmd};
    let mut r = CpuUiRenderer::new();
    r.pool.parallelism = Some(4);
    let mut list = DrawList::new();
    let mut words = vec![0; 512 * 512];
    let mut bytes = vec![[0; 4]; words.len()];
    for masked in [false, true] {
        r.set_clear_color(if masked {
            Color::TRANSPARENT
        } else {
            Color::BLACK
        });
        let bounds = Rect::new(8.0, 0.0, 500.0, 512.0);
        list.push_quad(
            bounds,
            Color::from_srgb8(217, 90, 37, 112),
            Default::default(),
            0.8,
            Default::default(),
        );
        if masked {
            for (x, blend_mode) in [(32.0, BlendMode::DstIn), (288.0, BlendMode::DstOut)] {
                let bounds = Rect::new(x, 12.0, 180.0, 470.0);
                list.push(DrawCmd::PushLayer {
                    bounds,
                    blend_mode,
                    opacity: 1.0,
                    effect: None,
                });
                list.push_quad(
                    bounds,
                    Color::WHITE,
                    Default::default(),
                    0.3,
                    Default::default(),
                );
                list.push(DrawCmd::PopLayer);
            }
        }
        let fonts = font_resolver(|_| None);
        r.set_threads(1);
        r.render(
            &list,
            CpuTarget::from_xrgb32(&mut words, 512, 512, 512, 1.0),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
        r.set_threads(4);
        r.render(
            &list,
            CpuTarget::new(
                bytes.as_flattened_mut(),
                512,
                512,
                2048,
                CpuPixelFormat::Bgrx8Srgb,
                1.0,
            ),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
        for (&word, &pixel) in words.iter().zip(&bytes) {
            let [_, r, g, b] = word.to_be_bytes();
            assert_eq!(pixel, [b, g, r, 255]);
        }
    }
}

#[test]
fn one_pixel_inset_spatial_crop_does_not_duplicate_worker_scratch() {
    use fret_render::{BlendMode, DrawCmd, LayerEffect};
    let mut list = DrawList::new();
    // The 3-sigma expansion leaves a single pixel on each side.
    let bounds = Rect::new(4.0, 4.0, 504.0, 504.0);
    let effect = list.push_layer_effect(LayerEffect::default().with_blur(1.0));
    list.push(DrawCmd::PushLayer {
        bounds,
        effect: Some(effect),
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
    });
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    let mut r = CpuUiRenderer::new();
    r.set_threads(4);
    r.pool.parallelism = Some(4);
    let mut words = vec![0; 512 * 512];
    r.render(
        &list,
        CpuTarget::from_xrgb32(&mut words, 512, 512, 512, 1.0),
        DamageRegion::FULL,
        &font_resolver(|_| None),
    )
    .unwrap();
    assert_eq!(
        r.frame.scene.layers[0].bounds,
        PixelRect::from_edges([[1, 1], [511, 511]])
    );
    assert_eq!(r.pool.workers.len(), 0);
    assert_eq!(words[256 * 512 + 256], 0xffffff);
}

#[test]
fn blurred_and_padded_custom_materials_match_single_thread_across_band_boundaries() {
    struct FrostedGlowMaterial;
    impl CpuMaterialHook for FrostedGlowMaterial {
        fn supports(&self, material: MaterialId) -> bool {
            matches!(material, MaterialId(10) | MaterialId(11) | MaterialId(12))
        }
        fn backdrop_blur_radius(&self, material: MaterialId) -> f32 {
            match material {
                MaterialId(10) => 0.0,
                MaterialId(11) => 10.0,
                MaterialId(12) => 6.0,
                _ => 0.0,
            }
        }
        fn padding(&self, material: MaterialId) -> f32 {
            match material {
                MaterialId(10) => 0.0,
                MaterialId(11) => 16.0,
                MaterialId(12) => 12.0,
                _ => 0.0,
            }
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            let phase = (s.time_seconds * 0.5).fract();
            let inside = s.point[0] >= s.bounds.x
                && s.point[0] < s.bounds.x + s.bounds.width
                && s.point[1] >= s.bounds.y
                && s.point[1] < s.bounds.y + s.bounds.height;
            if inside {
                Color::from_linear(
                    (s.backdrop.r * 0.7 + 0.15 + phase * 0.1).clamp(0.0, 1.0),
                    (s.backdrop.g * 0.7 + 0.1).clamp(0.0, 1.0),
                    (s.backdrop.b * 0.7 + 0.2).clamp(0.0, 1.0),
                    0.85,
                )
            } else {
                // Soft outer glow in the padding halo using the blurred/raw backdrop.
                Color::from_linear(
                    (s.backdrop.r * 0.5 + 0.4).clamp(0.0, 1.0),
                    (s.backdrop.g * 0.5 + 0.1).clamp(0.0, 1.0),
                    (s.backdrop.b * 0.5 + 0.1).clamp(0.0, 1.0),
                    0.4,
                )
            }
        }
    }

    let fonts = font_resolver(|_| None);
    let mut list = DrawList::new();
    // High-contrast checkerboard stripes crossing every 128px band boundary.
    list.push_quad(
        Rect::new(0.0, 0.0, 512.0, 512.0),
        Color::from_srgb8(18, 28, 44, 255),
        Default::default(),
        1.0,
        Default::default(),
    );
    for row in 0..16 {
        for col in 0..16 {
            if (row + col) % 2 == 0 {
                list.push_quad(
                    Rect::new(col as f32 * 32.0, row as f32 * 32.0, 32.0, 32.0),
                    Color::from_srgb8(230, 90, 40, 255),
                    Default::default(),
                    1.0,
                    Default::default(),
                );
            }
        }
    }
    // 1) Raw-backdrop material spanning band seams.
    list.push_material(
        Rect::new(24.0, 96.0, 120.0, 320.0),
        MaterialId(10),
        &[],
        0.9,
        4,
    );
    // 2) Blurred + padded material spanning all band seams (y = 128, 256, 384).
    list.push_material(
        Rect::new(160.0, 108.0, 180.0, 296.0),
        MaterialId(11),
        &[],
        1.0,
        4,
    );
    // 3) Second overlapping blurred + padded material (tests chained non-independent blurs).
    list.push_material(
        Rect::new(260.0, 116.0, 200.0, 280.0),
        MaterialId(12),
        &[],
        0.8,
        4,
    );

    let mut single = vec![0u8; 512 * 512 * 4];
    let mut multi = vec![0u8; 512 * 512 * 4];

    let mut r = CpuUiRenderer::new();
    r.set_time_seconds(2.5);
    r.set_material_hook(Some(Box::new(FrostedGlowMaterial)));
    r.set_threads(1);
    r.render(
        &list,
        CpuTarget::new(&mut single, 512, 512, 2048, CpuPixelFormat::Rgba8Srgb, 1.0),
        DamageRegion::FULL,
        &fonts,
    )
    .unwrap();

    r.set_threads(4);
    r.pool.parallelism = Some(4);
    r.render(
        &list,
        CpuTarget::new(&mut multi, 512, 512, 2048, CpuPixelFormat::Rgba8Srgb, 1.0),
        DamageRegion::FULL,
        &fonts,
    )
    .unwrap();
    assert!(
        !r.pool.workers.is_empty(),
        "expected BandPool to use worker threads"
    );
    assert_eq!(multi, single);

    // Steady-state re-render incurs zero allocations on the calling thread and worker threads.
    let info = allocation_counter::measure(|| {
        r.render(
            &list,
            CpuTarget::new(&mut multi, 512, 512, 2048, CpuPixelFormat::Rgba8Srgb, 1.0),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
    });
    assert_eq!(info.count_total, 0, "{info:?}");
    assert_eq!(multi, single);

    // Also verify exact parity for an independent blurred + padded material (independent_blurs == true).
    let mut single_indep = DrawList::new();
    single_indep.push_quad(
        Rect::new(0.0, 0.0, 512.0, 512.0),
        Color::from_srgb8(20, 40, 80, 255),
        Default::default(),
        1.0,
        Default::default(),
    );
    single_indep.push_quad(
        Rect::new(0.0, 128.0, 512.0, 128.0),
        Color::from_srgb8(240, 220, 60, 255),
        Default::default(),
        1.0,
        Default::default(),
    );
    single_indep.push_material(
        Rect::new(80.0, 90.0, 352.0, 332.0),
        MaterialId(11),
        &[],
        1.0,
        4,
    );
    r.set_threads(1);
    r.render(
        &single_indep,
        CpuTarget::new(&mut single, 512, 512, 2048, CpuPixelFormat::Rgba8Srgb, 1.0),
        DamageRegion::FULL,
        &fonts,
    )
    .unwrap();
    assert!(r.frame.scene.independent_blurs);
    r.set_threads(4);
    r.pool.parallelism = Some(4);
    r.render(
        &single_indep,
        CpuTarget::new(&mut multi, 512, 512, 2048, CpuPixelFormat::Rgba8Srgb, 1.0),
        DamageRegion::FULL,
        &fonts,
    )
    .unwrap();
    assert!(!r.pool.workers.is_empty());
    assert_eq!(multi, single);
}
