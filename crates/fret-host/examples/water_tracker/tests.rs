use super::{
    DOSES_AT_GOAL, Pond, SILHOUETTE, Tracker,
    capture::{STEP, SURFACE},
    pond::SIDE,
};
#[cfg(feature = "backend-wgpu")]
use super::{
    capture::{OUTPUT, render},
    gpu::{CAPTURE_FORMAT, Gpu},
};
use fret_render::{BlendMode, DrawCmd};
use std::time::{Duration, Instant};

#[test]
fn rightward_acceleration_raises_the_left_wall_tilts_the_ink_and_settles() {
    let mut tracker = Tracker::new().unwrap();
    let start = Instant::now();
    tracker.on_window_moved([-100, 120], 2.0, start);
    tracker.on_window_moved([-20, 120], 2.0, start + STEP);
    let pond = &mut tracker.pond;
    advance(pond, 12);
    assert!(wet_row(pond, 3) < 44 && wet_row(pond, SIDE - 4) > 52);
    assert!((0.12..=0.24).contains(&pond.odometer_motion().1));
    advance(pond, 360);
    let (line, tilt) = pond.odometer_motion();
    assert!((line * SIDE as f32 - 47.5).abs() < 0.05);
    assert!(tilt.abs() < 0.001 && pond.wave_energy() < 0.001);
}

#[test]
fn vertical_acceleration_lifts_or_compresses_without_sideways_tilt() {
    for (dy, direction) in [(52, -1.0), (-52, 1.0)] {
        let mut tracker = Tracker::new().unwrap();
        let start = Instant::now();
        tracker.on_window_moved([0, 0], 1.0, start);
        tracker.on_window_moved([0, dy], 1.0, start + STEP);
        advance(&mut tracker.pond, 8);
        let (line, tilt) = tracker.pond.odometer_motion();
        assert!((line * SIDE as f32 - 47.5) * direction > 1.0);
        assert!(tilt.abs() < 0.001);
    }
}

#[test]
fn shaking_breaks_white_foam_and_stays_bounded_without_allocations() {
    let mut tracker = Tracker::new().unwrap();
    let start = Instant::now();
    tracker.frame(SURFACE, STEP).unwrap();
    tracker.on_window_moved([0, 0], 1.0, start);
    let mut foam = false;
    let mut peak = 0.0_f32;
    let allocations = allocation_counter::measure(|| {
        for i in 1..=2160 {
            let x = if i % 10 < 5 { 80 } else { -80 };
            tracker.on_window_moved([x, i as i32 % 17], 1.0, start + STEP * i);
            tracker.frame(SURFACE, STEP).unwrap();
            let pond = &tracker.pond;
            let energy = pond.wave_energy();
            assert!((0.0..=100.0).contains(&energy));
            peak = peak.max(energy);
            let (line, tilt) = pond.odometer_motion();
            assert!((38.5..=56.5).contains(&(line * SIDE as f32)) && tilt.abs() <= 0.24);
            for x in 0..SIDE {
                let y = wet_row(pond, x);
                assert!((39..=58).contains(&y));
                let offset = (y * SIDE + x) * 4;
                foam |= pond.pixels[offset..offset + 4] == [255; 4];
            }
        }
    });
    assert!(foam && peak > 1.0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn teleports_scale_changes_and_idle_gaps_rebase_without_impulses() {
    let mut tracker = Tracker::new().unwrap();
    let start = Instant::now();
    for (millis, point, dpi) in [
        (0, [0, 0], 1.0),
        (1, [301, 0], 1.0),
        (2, [301, -301], 1.0),
        (3, [301, -301], 2.0),
        (4, [i32::MIN, i32::MAX], 2.0),
        (5, [0, 0], f32::NAN),
        (6, [0, 0], 1.0),
        (127, [200, 60], 1.0),
        (50000, [0, 0], 1.0),
    ] {
        tracker.on_window_moved(point, dpi, start + Duration::from_millis(millis));
        tracker.pond.advance(Duration::MAX);
        assert_eq!(tracker.pond.wave_energy(), 0.0);
        assert_eq!(tracker.pond.odometer_motion().1, 0.0);
    }
    let now = start + Duration::from_secs(50);
    tracker.on_window_moved([38, 0], 1.0, now);
    assert!(tracker.pond.wave_energy() > 0.0);
    tracker.on_window_moved([38, 0], 1.0, now + Duration::from_secs(1));
    let before = tracker.pond.wave_energy();
    tracker.on_window_moved([38, 0], 1.0, now + Duration::from_secs(1) + STEP);
    assert_eq!(tracker.pond.wave_energy(), before);
}

#[test]
fn controls_change_the_volume_and_excite_the_wave() {
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    let initial_water = tracker.pond.silhouette.clone();
    assert_eq!(tracker.pond.doses, 5);
    assert_eq!(tracker.pond.wave_energy(), 0.0);
    tracker.click("add").unwrap();
    assert_eq!(tracker.pond.doses, 6);
    for _ in 0..16 {
        tracker.frame(SURFACE, STEP).unwrap();
    }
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
fn keyboard_focus_and_activation_follow_header_order() {
    use fret_core::{InputEvent, KeyCode, KeyStroke};
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    fn press(tracker: &mut Tracker, key: KeyCode) {
        let stroke = KeyStroke::logical(key, Default::default());
        tracker
            .dispatch(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            })
            .unwrap();
        tracker.dispatch(InputEvent::KeyUp { stroke }).unwrap();
        tracker.frame(SURFACE, STEP).unwrap();
    }
    press(&mut tracker, KeyCode::Tab);
    assert_eq!(tracker.tree.focused(), tracker.mount.named_node("undo"));
    press(&mut tracker, KeyCode::Space);
    assert_eq!(tracker.pond.doses, 4);
    press(&mut tracker, KeyCode::Tab);
    assert_eq!(tracker.tree.focused(), tracker.mount.named_node("add"));
    press(&mut tracker, KeyCode::Enter);
    assert_eq!(tracker.pond.doses, 5);
}

#[test]
fn animated_paint_reuses_its_storage_after_warmup() {
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    for _ in 0..3 {
        tracker.click("add").unwrap();
    }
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

    #[cfg(feature = "backend-wgpu")]
    {
        let instance = wgpu::Instance::default();
        let adapter =
            match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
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
        assert_eq!(pixels.len(), (OUTPUT[0] * OUTPUT[1] * 4) as usize);
        assert!(stats.glyph_instances > 0 && stats.draw_calls > 3);
        assert!(stats.layer_pass_count >= 4 && stats.external_textures >= 3);

        let initial = assert_waterline(&tracker, &pixels);
        tracker.click("add").unwrap();
        for _ in 0..35 {
            tracker.frame(SURFACE, STEP).unwrap();
        }
        let (pixels, _) = render(&mut gpu, &tracker).unwrap();
        assert!(assert_waterline(&tracker, &pixels) < initial);

        for _ in 0..2 {
            tracker.click("add").unwrap();
        }
        for _ in 0..84 {
            tracker.frame(SURFACE, STEP).unwrap();
        }
        let pill = tracker
            .tree
            .bounds(tracker.mount.named_node("add").unwrap())
            .unwrap();
        let (pixels, _) = render(&mut gpu, &tracker).unwrap();
        let scale = SURFACE.scale_factor();
        let width = OUTPUT[0] as usize;
        let mut orange = 0;
        for y in (pill.y * scale) as usize..((pill.y + pill.height) * scale) as usize {
            for x in (pill.x * scale) as usize..((pill.x + pill.width) * scale) as usize {
                let i = (y * width + x) * 4;
                if pixels[i..i + 4] == [255, 95, 43, 255] {
                    orange += 1;
                }
            }
        }
        assert!(orange > 500, "the koi must paint over the pill");
    }
}

#[cfg(feature = "backend-wgpu")]
fn assert_waterline(tracker: &Tracker, pixels: &[u8]) -> usize {
    let art = tracker.mount.named_node("water").unwrap();
    let bounds = tracker.tree.bounds(art).unwrap();
    let scale = SURFACE.scale_factor();
    let left = (bounds.x * scale) as usize;
    let top = (bounds.y * scale) as usize;
    let cell = bounds.width * scale / SIDE as f32;
    let pixel = |x, y| -> [u8; 4] {
        let offset = (y * OUTPUT[0] as usize + x) * 4;
        pixels[offset..offset + 4].try_into().unwrap()
    };
    let x = left + (3.5 * cell) as usize;
    let first_wet = wet_row(&tracker.pond, 3);
    let y = top + ((first_wet - 1) as f32 * cell).round() as usize;
    assert_eq!(pixel(x, y - 2), [245, 216, 73, 255]);
    assert_eq!(pixel(x, y + 1), [255; 4]);
    assert_eq!(pixel(x, y + 8), [255; 4]);
    assert!(pixel(x, y + 12)[0] < 200);

    // Count digit strokes that switch ink exactly where the binary mask switches.
    let split = (7..43)
        .filter(|&col| {
            let x = left + ((col as f32 + 0.5) * cell) as usize;
            let y = top + (wet_row(&tracker.pond, col) as f32 * cell).round() as usize;
            pixel(x, y - 2) == [8, 27, 75, 255] && pixel(x, y + 1) == [245, 216, 73, 255]
        })
        .count();
    assert!(split >= 4, "only {split} columns of split ink");
    y
}

fn wet_row(pond: &Pond, x: usize) -> usize {
    (0..SIDE)
        .find(|&y| pond.silhouette[(y * SIDE + x) * 4 + 3] == 255)
        .unwrap_or(SIDE)
}

fn advance(pond: &mut Pond, frames: usize) {
    for _ in 0..frames {
        pond.advance(STEP);
    }
}

#[test]
fn pointer_stirs_only_in_water_and_the_readout_settles() {
    use fret_core::{PointerId, input::PointerPhase};
    let mut tracker = Tracker::new().unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    let movement = |at| PointerPhase::Move([43.0, 6.0]).at(PointerId::Mouse, at);
    tracker.dispatch(movement([250.0, 180.0])).unwrap();
    tracker.dispatch(movement([30.0, 400.0])).unwrap();
    assert_eq!(tracker.pond.wave_energy(), 0.0);
    tracker.dispatch(movement([230.0, 400.0])).unwrap();
    let pond = &mut tracker.pond;
    assert!(pond.wave_energy() > 0.0);
    advance(pond, 13);
    let (_, tilt) = pond.odometer_motion();
    assert!((8.0..=14.0).contains(&tilt.to_degrees().abs()), "{tilt}");
    advance(pond, 360);
    let (line, tilt) = pond.odometer_motion();
    assert!(tilt.abs() < 0.001);
    assert!((line * SIDE as f32 - 47.5).abs() < 0.05);
}

#[test]
fn pour_begins_at_the_pill_and_aerates_below_the_crest() {
    let mut pond = Pond::new();
    pond.advance(Duration::ZERO);
    let pre_pour_row = wet_row(&pond, 20);
    pond.pour();
    advance(&mut pond, 14);
    assert_eq!(
        wet_row(&pond, 20),
        pre_pour_row,
        "waterline must not rise before the falling stream hits the surface"
    );
    let pixel = |x, y| pond.pixels[(y * SIDE + x) * 4 + 3];
    assert_eq!(pixel(60, 13), 0);
    assert_eq!(pixel(60, 14), 255);
    assert_eq!(pixel(60, 30), 255);
    advance(&mut pond, 31);
    assert!(
        wet_row(&pond, 20) < pre_pour_row,
        "waterline should rise once the stream lands and pours in"
    );
    let edge = wet_row(&pond, 60);
    let plume = pond.pixels[edge * SIDE * 4..(edge + 16) * SIDE * 4]
        .as_chunks::<4>()
        .0
        .iter()
        .copied();
    assert!(plume.clone().any(|rgba| rgba == [255; 4]));
    assert!(plume.filter(|rgba| *rgba == [184, 240, 255, 255]).count() > 10);
    assert!(pond.foreground.iter().all(|&byte| byte == 0));
}

#[test]
fn undo_carves_a_deep_funnel_then_rebounds_and_clears() {
    let mut pond = Pond::at_doses(7);
    pond.undo();
    advance(&mut pond, 19);
    assert!(wet_row(&pond, 60) > wet_row(&pond, 49) + 25);
    assert_eq!(pond.pixels[(64 * SIDE + 60) * 4 + 3], 0);
    advance(&mut pond, 22);
    assert!(wet_row(&pond, 60) < 46);
    assert!(pond.wave_energy() > 0.5);
    advance(&mut pond, 300);
    assert!(pond.wave_energy() < 0.001);
    assert_eq!(wet_row(&pond, 60), 42);
}

#[test]
fn goal_leap_crosses_the_pill_and_lands_with_an_impulse() {
    let mut pond = Pond::at_doses(7);
    pond.pour();
    advance(&mut pond, 84);
    assert!((pond.odometer_motion().0 * SIDE as f32 - 28.0).abs() < 2.0);
    let fish = pond
        .foreground
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .enumerate()
        .filter(|(i, p)| {
            (47..74).contains(&(i % SIDE))
                && (6..15).contains(&(i / SIDE))
                && *p == [255, 95, 43, 255]
        })
        .count();
    assert!(fish > 10);
    advance(&mut pond, 20);
    let before = pond.wave_energy();
    advance(&mut pond, 2);
    assert!(pond.wave_energy() > before + 0.5);
    assert!(pond.foreground.iter().all(|&byte| byte == 0));
}

#[test]
fn rapid_undo_cancels_the_leap_and_the_last_glass_drains_cleanly() {
    let mut pond = Pond::at_doses(7);
    pond.pour();
    advance(&mut pond, 84);
    assert!(pond.foreground.iter().any(|&byte| byte != 0));
    for _ in 0..DOSES_AT_GOAL {
        assert!(pond.undo());
        advance(&mut pond, 1);
        assert!(pond.foreground.iter().all(|&byte| byte == 0));
    }
    advance(&mut pond, 130);
    assert!(pond.silhouette.iter().all(|&byte| byte == 0));
    assert!(pond.pixels.iter().all(|&byte| byte == 0));
    assert_eq!(pond.odometer_motion().1, 0.0);
    assert!(pond.pour());
    advance(&mut pond, 360);
    assert_eq!(wet_row(&pond, 30), 75);
}

#[test]
fn repeated_simulation_cycles_reuse_all_buffers() {
    let mut pond = Pond::at_doses(7);
    advance(&mut pond, 3);
    let start = std::time::Instant::now();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..12 {
            pond.pour();
            advance(&mut pond, 120);
            pond.undo();
            pond.stir(0.25, 0.85, 0.11, 0.05);
            advance(&mut pond, 60);
            std::hint::black_box(&pond);
        }
    });
    eprintln!(
        "Mean CPU simulation and raster time: {:?}",
        start.elapsed() / (12 * 180)
    );
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn calm_mode_keeps_the_live_readout_without_wave_motion() {
    let mut tracker = Tracker::new().unwrap();
    tracker.tree.set_reduced_motion(true);
    tracker.frame(SURFACE, STEP).unwrap();
    let status = tracker.mount.named_node("volume_status").unwrap();
    let readout = tracker.tree.semantic_node(status).unwrap();
    assert_eq!(readout.role, fret_core::semantics::SemanticsRole::Status);
    assert_eq!(
        readout.label.as_deref(),
        Some("1.25 L of 2 L. 3 glasses to go")
    );
    let before = tracker.pond.odometer_motion().0;
    tracker.click("add").unwrap();
    tracker.pond.apply_window_impulse(300.0, 100.0);
    tracker.frame(SURFACE, STEP).unwrap();
    assert_eq!(
        tracker.tree.semantic_node(status).unwrap().label.as_deref(),
        Some("1.50 L of 2 L. 2 glasses to go")
    );
    assert!(tracker.pond.odometer_motion().0 < before);
    tracker.click("undo").unwrap();
    tracker.frame(SURFACE, STEP).unwrap();
    assert_eq!(tracker.pond.odometer_motion(), (before, 0.0));
    assert_eq!(tracker.pond.wave_energy(), 0.0);
    assert_eq!(
        super::window::redraw_policy(true),
        fret_host::session::RedrawPolicy::OnDemand
    );
    assert_eq!(
        super::window::redraw_policy(false),
        fret_host::session::RedrawPolicy::Continuous
    );
}
