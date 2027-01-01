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
