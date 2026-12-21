use super::{
    DOSES_AT_GOAL, SILHOUETTE, SIZE, Tracker,
    capture::{STEP, SURFACE, render},
    gpu::{CAPTURE_FORMAT, Gpu},
    pond::SIDE,
};
use fret_render::{BlendMode, DrawCmd};

#[test]
fn controls_change_the_volume_and_excite_the_wave() {
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    let initial_water = tracker.pond.silhouette.clone();
    assert_eq!(tracker.pond.doses, 5);
    assert_eq!(tracker.pond.wave_energy(), 0.0);
    tracker.click("add").unwrap();
    assert_eq!(tracker.pond.doses, 6);
    assert!(tracker.pond.wave_energy() > 0.0);
    for _ in 0..35 {
        tracker.frame(SURFACE, STEP).unwrap();
    }
    assert_ne!(tracker.pond.silhouette, initial_water);
    tracker.click("undo").unwrap();
    assert_eq!(tracker.pond.doses, 5);
    assert!(tracker.pond.wave_energy() > 0.0);
    for _ in 0..=DOSES_AT_GOAL {
        tracker.click("undo").unwrap();
    }
    assert_eq!(tracker.pond.doses, 0);
    for _ in 0..=DOSES_AT_GOAL {
        tracker.click("add").unwrap();
    }
    assert_eq!(tracker.pond.doses, DOSES_AT_GOAL);
}

#[test]
fn animated_paint_reuses_its_storage_after_warmup() {
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    tracker.click("add").unwrap();
    for _ in 0..12 {
        tracker.frame(SURFACE, STEP).unwrap();
    }
    let initial = tracker.pond.pixels.clone();
    let layout = tracker.tree.settled_layout_revision();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..128 {
            tracker.frame(SURFACE, STEP).unwrap();
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(tracker.tree.settled_layout_revision(), layout);
    assert_ne!(tracker.pond.pixels, initial);
    assert!(tracker.list.is_balanced());
}

#[test]
fn gpu_frame_has_nearest_water_and_balanced_ink_masks() {
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    let list = &tracker.list;
    assert!(list.is_balanced());
    assert!(!list.glyphs().is_empty() && list.glyphs().iter().all(|g| g.key.glyph_id != 0));
    for mode in [BlendMode::DstIn, BlendMode::DstOut] {
        assert!(list.commands().iter().any(|command| matches!(
            command, DrawCmd::PushLayer { blend_mode, .. } if *blend_mode == mode
        )));
    }
    assert_eq!(
        list.commands()
            .iter()
            .filter(|command| matches!(
                command,
                DrawCmd::ExternalTexture {
                    texture: SILHOUETTE,
                    ..
                }
            ))
            .count(),
        2
    );

    let instance = wgpu::Instance::default();
    let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    })) {
        Ok(adapter) => adapter,
        Err(error) if std::env::var_os("FRET_REQUIRE_GPU").is_none() => {
            eprintln!("Skipping water tracker readback. No native adapter: {error}");
            return;
        }
        Err(error) => panic!("water tracker GPU adapter: {error}"),
    };
    let info = adapter.get_info();
    eprintln!(
        "Water tracker GPU frame on {} ({:?})",
        info.name, info.backend
    );
    let mut gpu = Gpu::new(&adapter, CAPTURE_FORMAT).unwrap();
    let (pixels, stats) = render(&mut gpu, &tracker).unwrap();
    assert_eq!(pixels.len(), (SIZE[0] * SIZE[1] * 4) as usize);
    assert!(stats.glyph_instances > 0 && stats.draw_calls > 3);
    assert!(stats.layer_pass_count >= 4 && stats.external_textures >= 3);

    let initial = assert_waterline(&tracker, &pixels);
    tracker.click("add").unwrap();
    for _ in 0..35 {
        tracker.frame(SURFACE, STEP).unwrap();
    }
    let (pixels, _) = render(&mut gpu, &tracker).unwrap();
    assert!(assert_waterline(&tracker, &pixels) < initial);
}

fn assert_waterline(tracker: &Tracker, pixels: &[u8]) -> usize {
    let art = tracker.mount.named_node("water").unwrap();
    let bounds = tracker.tree.bounds(art).unwrap();
    let left = bounds.x.round() as usize;
    let top = bounds.y.round() as usize;
    let edge = |x: usize| {
        let column = (x - left) / 4;
        let row = (0..SIDE)
            .find(|&y| tracker.pond.silhouette[(y * SIDE + column) * 4 + 3] == 255)
            .unwrap();
        top + row * 4
    };
    let pixel = |x, y| -> [u8; 4] {
        let offset = (y * SIZE[0] as usize + x) * 4;
        pixels[offset..offset + 4].try_into().unwrap()
    };
    let x = left + 33;
    let y = edge(x);
    let dry = pixel(x, y - 1);
    let crest = pixel(x, y);
    assert_eq!(crest, pixel(x, y + 3));
    assert!(
        dry[0] > crest[0] + 60,
        "crisp waterline at ({x}, {y}): {dry:?} / {crest:?}"
    );

    // The scale's vertical stroke changes ink on that same texel boundary.
    let x = left + 392;
    let y = edge(x);
    let dark = pixel(x, y - 1);
    let light = pixel(x, y);
    assert!(
        dark[0] < 40 && light[0] > 240,
        "split ink at ({x}, {y}): {dark:?} / {light:?}"
    );
    y
}
