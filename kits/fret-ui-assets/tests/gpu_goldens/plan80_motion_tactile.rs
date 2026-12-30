use std::{path::PathBuf, time::Duration};

use fret_base::Toast;
use fret_core::{
    NodeId, PointerButton, PointerId, UiTree, WakeDemand,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_unobserved},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::{DrawCmd, DrawList, Rect};
use fret_test::{FretTester, golden::RgbaImage};

use crate::{
    capture_gpu,
    craft_harness::{APP_FONTS, register_fonts, set_fixture_locale},
    fixtures::RegistryFixture,
};

#[path = "motion_craft.rs"]
mod motion_craft;

const FILMSTRIP_TIMES: [Duration; 6] = [
    Duration::from_millis(0),
    Duration::from_millis(16),
    Duration::from_millis(48),
    Duration::from_millis(96),
    Duration::from_millis(180),
    Duration::from_millis(420),
];

const SWITCH_SIZE: [u32; 2] = [420, 200];
const ACCORDION_SIZE: [u32; 2] = [480, 320];
const POPLAYOUT_SIZE: [u32; 2] = [560, 460];
const TOAST_SIZE: [u32; 2] = [460, 360];
const POPOVER_TOOLTIP_SIZE: [u32; 2] = [520, 320];
const STUDIO_DOCK_SIZE: [u32; 2] = [560, 260];
const TAG_SHEET_SIZE: [u32; 2] = [520, 320];

fn capture_dir() -> Option<PathBuf> {
    std::env::var_os("FRET_P80_CAPTURE_DIR")
        .or_else(|| std::env::var_os("FRET_CRAFT_CAPTURE_DIR"))
        .map(PathBuf::from)
}

fn save_motion_capture(image: &RgbaImage, name: &str) {
    let Some(dir) = capture_dir() else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("create Plan 80 capture directory");
    image
        .save_png(&dir.join(name))
        .expect("write Plan 80 filmstrip PNG");
}

fn diff_pixel_count(a: &RgbaImage, b: &RgbaImage, tolerance: u8) -> usize {
    assert_eq!(a.size(), b.size(), "filmstrip frame dimensions must match");
    a.bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.bytes().as_chunks::<4>().0.iter())
        .filter(|(pa, pb)| {
            pa[0].abs_diff(pb[0]) > tolerance
                || pa[1].abs_diff(pb[1]) > tolerance
                || pa[2].abs_diff(pb[2]) > tolerance
                || pa[3].abs_diff(pb[3]) > tolerance
        })
        .count()
}

fn region_diff_pixel_count(a: &RgbaImage, b: &RgbaImage, rect: Rect, tolerance: u8) -> usize {
    assert_eq!(a.size(), b.size(), "frame dimensions must match");
    let [w, h] = a.size();
    let x0 = (rect.x.floor().max(0.0) as u32).min(w);
    let y0 = (rect.y.floor().max(0.0) as u32).min(h);
    let x1 = ((rect.x + rect.width).ceil().max(0.0) as u32).min(w);
    let y1 = ((rect.y + rect.height).ceil().max(0.0) as u32).min(h);
    let a_bytes = a.bytes();
    let b_bytes = b.bytes();
    let mut diffs = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let off = ((y * w + x) as usize) * 4;
            let pa = &a_bytes[off..off + 4];
            let pb = &b_bytes[off..off + 4];
            if pa[0].abs_diff(pb[0]) > tolerance
                || pa[1].abs_diff(pb[1]) > tolerance
                || pa[2].abs_diff(pb[2]) > tolerance
                || pa[3].abs_diff(pb[3]) > tolerance
            {
                diffs += 1;
            }
        }
    }
    diffs
}

fn vertical_ink_span_in_region(
    image: &RgbaImage,
    rect: Rect,
    bg_rgba: [u8; 4],
    threshold: u8,
) -> Option<(u32, u32)> {
    let [w, h] = image.size();
    let x0 = (rect.x.floor().max(0.0) as u32).min(w);
    let y0 = (rect.y.floor().max(0.0) as u32).min(h);
    let x1 = ((rect.x + rect.width).ceil().max(0.0) as u32).min(w);
    let y1 = ((rect.y + rect.height).ceil().max(0.0) as u32).min(h);
    let bytes = image.bytes();
    let mut min_y = u32::MAX;
    let mut max_y = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let off = ((y * w + x) as usize) * 4;
            let p = &bytes[off..off + 4];
            let delta = p[0]
                .abs_diff(bg_rgba[0])
                .max(p[1].abs_diff(bg_rgba[1]))
                .max(p[2].abs_diff(bg_rgba[2]));
            if delta > threshold {
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    (min_y <= max_y).then_some((min_y, max_y))
}

fn stitch_filmstrip_6(frames: &[&RgbaImage; 6]) -> RgbaImage {
    let [w, h] = frames[0].size();
    for frame in &frames[1..] {
        assert_eq!(
            frame.size(),
            [w, h],
            "all 6 filmstrip frames must share size"
        );
    }
    const DIVIDER: u32 = 2;
    const DIVIDER_RGBA: [u8; 4] = [0xFF, 0x3B, 0x30, 0xFF];
    let total_w = w * 6 + DIVIDER * 5;
    let mut out = vec![0u8; (total_w as usize) * (h as usize) * 4];
    for y in 0..h {
        let dst_row = (y as usize) * (total_w as usize) * 4;
        for (idx, frame) in frames.iter().enumerate() {
            let src_row = (y as usize) * (w as usize) * 4;
            let dst_x = (idx as u32) * (w + DIVIDER);
            let dst_off = dst_row + (dst_x as usize) * 4;
            out[dst_off..dst_off + (w as usize) * 4]
                .copy_from_slice(&frame.bytes()[src_row..src_row + (w as usize) * 4]);
            if idx < 5 {
                for dx in 0..DIVIDER {
                    let div_off = dst_off + ((w + dx) as usize) * 4;
                    out[div_off..div_off + 4].copy_from_slice(&DIVIDER_RGBA);
                }
            }
        }
    }
    RgbaImage::from_rgba8([total_w, h], out).expect("valid stitched RGBA8 filmstrip")
}

struct FilmstripFrame {
    wake: WakeDemand,
    image: RgbaImage,
    changed_pixels_from_prev: usize,
}

fn pump_frame(ui: &mut FretTester, dt: Duration) -> WakeDemand {
    let root = ui.root();
    ui.tree.admit_anim_frame_requests(root);
    let _ = ui.pump(dt).unwrap();
    wake_demand(ui)
}

fn advance_steps(ui: &mut FretTester, mut total: Duration) -> WakeDemand {
    if total.is_zero() {
        return pump_frame(ui, Duration::ZERO);
    }
    const MAX_STEP: Duration = Duration::from_millis(16);
    let mut wake = WakeDemand::Parked;
    while !total.is_zero() {
        let step = total.min(MAX_STEP);
        wake = pump_frame(ui, step);
        total -= step;
    }
    wake
}

fn wake_demand(ui: &FretTester) -> WakeDemand {
    let now_ns = ui.tree.frame_monotonic_ns();
    let tree_wake = ui.tree.surface_wake_demand(ui.root(), now_ns).demand;
    let timer_wake = ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), now_ns)
        .demand;
    tree_wake.combine(timer_wake)
}

fn capture_filmstrip_6(
    ui: &mut FretTester,
    size: [u32; 2],
    times: [Duration; 6],
    capture_name: &str,
) -> [FilmstripFrame; 6] {
    capture_filmstrip_with_hooks(ui, size, times, capture_name, |_, _| {})
}

fn capture_filmstrip_with_hooks(
    ui: &mut FretTester,
    size: [u32; 2],
    times: [Duration; 6],
    capture_name: &str,
    mut hook: impl FnMut(usize, &mut FretTester),
) -> [FilmstripFrame; 6] {
    let mut cursor = Duration::ZERO;
    let mut captured: Vec<FilmstripFrame> = Vec::with_capacity(6);
    for (index, target) in times.into_iter().enumerate() {
        assert!(
            target >= cursor,
            "filmstrip timestamps must be non-decreasing"
        );
        let wake = advance_steps(ui, target - cursor);
        hook(index, ui);
        let wake = if index > 0 && target == cursor {
            pump_frame(ui, Duration::ZERO)
        } else {
            wake
        };
        cursor = target;
        let image = capture_gpu(ui, size).expect("GPU filmstrip capture").image;
        let changed_pixels_from_prev = captured
            .last()
            .map_or(0, |prev| diff_pixel_count(&prev.image, &image, 2));
        captured.push(FilmstripFrame {
            wake,
            image,
            changed_pixels_from_prev,
        });
    }
    let frames: [FilmstripFrame; 6] = captured.try_into().ok().expect("6 frames");
    let images: [&RgbaImage; 6] = std::array::from_fn(|i| &frames[i].image);
    let sheet = stitch_filmstrip_6(&images);
    save_motion_capture(&sheet, capture_name);
    frames
}

fn assert_parked_zero_alloc(
    ui: &mut FretTester,
    max_settle_frames: usize,
    steady_frames: usize,
    context: &str,
) {
    let mut settled = false;
    for _ in 0..max_settle_frames {
        if pump_frame(ui, Duration::from_millis(16)) == WakeDemand::Parked {
            settled = true;
            break;
        }
    }
    assert!(
        settled,
        "{context}: failed to reach WakeDemand::Parked within {max_settle_frames} frames (wake={:?})",
        wake_demand(ui)
    );
    assert_eq!(pump_frame(ui, Duration::ZERO), WakeDemand::Parked);
    for _ in 0..4 {
        assert_eq!(
            pump_frame(ui, Duration::from_millis(16)),
            WakeDemand::Parked,
            "{context}: woke unexpectedly during parked window"
        );
    }
    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    for _ in 0..2 {
        let _ = ui.tree.tick_animations(0.016);
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
    }
    for tick in 0..steady_frames {
        let (parked, alloc_count) = fret_test::measure_allocations(|| {
            let _ = ui.tree.tick_animations(0.016);
            let now_ns = ui.tree.frame_monotonic_ns();
            let tree_parked =
                ui.tree.surface_wake_demand(root, now_ns).demand == WakeDemand::Parked;
            let timer_parked = ui
                .base
                .surface_timer_wake_demand(&ui.tree, root, now_ns)
                .demand
                == WakeDemand::Parked;
            let (tree, text) = ui.tree_and_text_cache();
            extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
            tree_parked && timer_parked
        });
        assert!(parked, "{context}: woke unexpectedly on parked tick {tick}");
        assert_eq!(
            alloc_count, 0,
            "{context}: parked tick {tick} allocated {alloc_count} times (budget: 0)"
        );
    }
}

fn assert_active_motion_zero_alloc(ui: &mut FretTester, active_ticks: usize, context: &str) {
    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    // Warm PaintCache / DrawList capacity on active motion frames before measuring.
    for _ in 0..2 {
        let _ = ui.tree.tick_animations(0.004);
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
        ui.tree.flush_observer_invalidations();
    }
    for tick in 0..active_ticks {
        let (still_active, tick_allocs) = fret_test::measure_allocations(|| {
            let active = ui.tree.tick_animations(0.004);
            ui.tree.flush_observer_invalidations();
            active
        });
        let (_, paint_allocs) = fret_test::measure_allocations(|| {
            let (tree, text) = ui.tree_and_text_cache();
            extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
        });
        let alloc_count = tick_allocs + paint_allocs;
        assert!(
            still_active,
            "{context}: expected active motion on tick {tick}/{active_ticks} during 0-B probe"
        );
        assert_eq!(
            alloc_count, 0,
            "{context}: active motion tick {tick} allocated {alloc_count} times (tick={tick_allocs}, paint={paint_allocs}; budget: 0)"
        );
    }
}

#[derive(Clone, Copy)]
struct MountEnv {
    direction: Direction,
    reduced_motion: bool,
    high_contrast: bool,
}

fn mount_registry_configured(
    registry: &'static str,
    file_name: &str,
    source: &str,
    size: [u32; 2],
    mount_env: MountEnv,
    store_init: impl FnOnce(&mut DataStore),
) -> FretTester {
    let mut tester =
        mount_registry_at_zero(registry, file_name, source, size, mount_env, store_init);
    pump_frame(&mut tester, Duration::from_millis(16));
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn mount_registry_at_zero(
    registry: &'static str,
    file_name: &str,
    source: &str,
    size: [u32; 2],
    mount_env: MountEnv,
    store_init: impl FnOnce(&mut DataStore),
) -> FretTester {
    let mut pack = RegistryFixture::read(registry);
    pack.replace(file_name, source.to_owned());
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, mount_env.direction);
    store_init(&mut store);
    let mut env = SurfaceEnvironment::new(
        ViewportMetrics::new([size[0] as f32, size[1] as f32]),
        1.0,
        1.0,
    );
    env.reduced_motion = Some(mount_env.reduced_motion);
    env.high_contrast = mount_env.high_contrast;
    let mut tester = FretTester::mount_with_options(
        pack.load(file_name),
        "Main",
        (size[0] as f32, size[1] as f32),
        fret_base::CONTROL_TAGS,
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(env),
            ..MountOptions::default()
        },
    )
    .expect("mount Plan 80 specimen");
    tester.tree.set_reduced_motion(mount_env.reduced_motion);
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    pump_frame(&mut tester, Duration::ZERO);
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn mount_registry(
    registry: &'static str,
    file_name: &str,
    source: &str,
    size: [u32; 2],
    store_init: impl FnOnce(&mut DataStore),
    reduced_motion: bool,
) -> FretTester {
    mount_registry_configured(
        registry,
        file_name,
        source,
        size,
        MountEnv {
            direction: Direction::Ltr,
            reduced_motion,
            high_contrast: false,
        },
        store_init,
    )
}

fn node_by_key(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing node `{key}`"))
}

fn find_text_node(tree: &UiTree, root: NodeId, exact: &str) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if tree
            .text_content(id)
            .is_some_and(|content| content.as_str() == exact)
            && tree
                .bounds(id)
                .is_some_and(|rect| rect.width > 0.0 && rect.height > 0.0)
        {
            return Some(id);
        }
        stack.extend_from_slice(tree.children(id));
    }
    None
}

fn bounds_center(tree: &UiTree, id: NodeId) -> [f32; 2] {
    let rect = tree
        .visual_bounds(id)
        .or_else(|| tree.bounds(id))
        .unwrap_or_else(|| panic!("missing bounds for {id:?}"));
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn hover_node(ui: &mut FretTester, id: NodeId) {
    let pt = bounds_center(&ui.tree, id);
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
}

#[test]
fn plan80_switch_c1_reversal_rate_invariance_and_6frame_filmstrip() {
    let source = r#"@fret(1)
import { AppTokens, Badge, Card, Switch, high_contrast, light } from "@fret_ui/app"

extern checked: Bool = "checked"
extern use_hc: Bool = "use_hc"

export component Main() {
    col(
        w: 420dp,
        h: 200dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: use_hc ? high_contrast : light) {
        row(w: 100%, distribute: .space_between, align_y: .center) {
            text("Plan 80 Tactile Switch", font_weight: 600, selectable: false)
            Badge(label: "Critically Damped")
        }
        Card(w: 100%, title: "Interruptible Thumb Physics", show_footer: false) {
            Switch(key: "sw", checked: checked, label: "Enable live physics sync")
        }
    }
}
"#;
    let build = |direction: Direction, reduced: bool, hc: bool| {
        mount_registry_configured(
            "app",
            "src/p80_switch.fret",
            source,
            SWITCH_SIZE,
            MountEnv {
                direction,
                reduced_motion: reduced,
                high_contrast: hc,
            },
            |store| {
                let p = store.path("checked");
                assert!(store.set(p, UiValue::Bool(false)));
                let h = store.path("use_hc");
                assert!(store.set(h, UiValue::Bool(hc)));
            },
        )
    };

    // 1) Real PointerDown / PointerUp 0ms scale_x feedback + RTL/LTR pivot mirroring
    // for BOTH unchecked AND checked states!
    for (dir, checked_initial) in [
        (Direction::Ltr, false),
        (Direction::Ltr, true),
        (Direction::Rtl, false),
        (Direction::Rtl, true),
    ] {
        let mut press_ui = build(dir, false, false);
        if checked_initial {
            let p = press_ui.store.path("checked");
            assert!(press_ui.store.set(p, UiValue::Bool(true)));
            assert_parked_zero_alloc(&mut press_ui, 60, 2, "Switch initial checked settle");
        }
        let trigger = node_by_key(&press_ui, "sw");
        let thumb = node_by_key(&press_ui, "switch_thumb");
        let rest_rect = press_ui.tree.paint_bounds(thumb).unwrap();
        let pt = bounds_center(&press_ui.tree, trigger);
        press_ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt));
        press_ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
        // Frame 0 (0ms!): pressed scale_x must snap immediately with ZERO spring lag!
        let _ = pump_frame(&mut press_ui, Duration::ZERO);
        let pressed_rect = press_ui.tree.paint_bounds(thumb).unwrap();
        assert!(
            pressed_rect.width > rest_rect.width * 1.10,
            "dir={dir:?} checked={checked_initial}: PointerDown must stretch thumb immediately at dt=0 (rest_w={:.2}, pressed_w={:.2})",
            rest_rect.width,
            pressed_rect.width
        );
        // Verify elongation direction mirrors cleanly across (LTR/RTL) x (unchecked/checked):
        // thumb sits at left edge in (LTR, unchecked) and (RTL, checked) -> grows rightward (right edge moves further than left edge).
        let grows_right = (dir == Direction::Ltr && !checked_initial)
            || (dir == Direction::Rtl && checked_initial);
        let left_shift = (rest_rect.x - pressed_rect.x).max(0.0);
        let right_shift =
            ((pressed_rect.x + pressed_rect.width) - (rest_rect.x + rest_rect.width)).max(0.0);
        if grows_right {
            assert!(
                right_shift > left_shift * 2.0,
                "dir={dir:?} checked={checked_initial}: expected rightward pivot (0.25), left_shift={left_shift:.2}, right_shift={right_shift:.2}"
            );
        } else {
            assert!(
                left_shift > right_shift * 2.0,
                "dir={dir:?} checked={checked_initial}: expected leftward pivot (0.75), left_shift={left_shift:.2}, right_shift={right_shift:.2}"
            );
        }
        // Release toggles switch & starts spring return on scale_x + x!
        press_ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
        let _ = pump_frame(&mut press_ui, Duration::from_millis(16));
        assert_parked_zero_alloc(&mut press_ui, 60, 4, "Switch pointer release settle");
    }

    // 2) Zero overshoot (damping = 1.0) + First-frame motion + C^1 reversal + per-tick 0 B alloc!
    let mut ui = build(Direction::Ltr, false, false);
    let checked_path = ui.store.path("checked");
    let thumb = node_by_key(&ui, "switch_thumb");
    let sample_x = |ui: &FretTester| ui.tree.paint_bounds(thumb).unwrap().x;
    let x0 = sample_x(&ui);

    // Check monotonic critically damped arrival (zero overshoot past target x0 + 14.0!).
    let mut mono_ui = build(Direction::Ltr, false, false);
    let mono_p = mono_ui.store.path("checked");
    let mono_t = node_by_key(&mono_ui, "switch_thumb");
    assert!(mono_ui.store.set(mono_p, UiValue::Bool(true)));
    let _ = pump_frame(&mut mono_ui, Duration::ZERO);
    let mut max_seen_x = x0;
    for _ in 0..45 {
        let _ = pump_frame(&mut mono_ui, Duration::from_millis(8));
        let x = mono_ui.tree.paint_bounds(mono_t).unwrap().x;
        max_seen_x = max_seen_x.max(x);
    }
    let settled_on_x = mono_ui.tree.paint_bounds(mono_t).unwrap().x;
    assert!(
        max_seen_x <= settled_on_x + 0.05,
        "Switch damping=1.0 must have zero overshoot: max_seen={max_seen_x:.3}, settled={settled_on_x:.3}"
    );

    assert!(ui.store.set(checked_path, UiValue::Bool(true)));
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let _ = pump_frame(&mut ui, Duration::from_millis(16));
    let x_16 = sample_x(&ui);
    assert!(
        x_16 > x0 + 0.5,
        "Switch thumb must move on first 16ms frame: x0={x0}, x_16={x_16}"
    );

    let _ = pump_frame(&mut ui, Duration::from_millis(30));
    let x_prev = sample_x(&ui);
    let _ = pump_frame(&mut ui, Duration::from_millis(2));
    let x_before = sample_x(&ui);
    let vel_before = (x_before - x_prev) / 0.002;
    assert!(
        vel_before > 5.0,
        "thumb must have positive velocity mid-flight: {vel_before}"
    );

    assert!(ui.store.set(checked_path, UiValue::Bool(false)));
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let x_after_0 = sample_x(&ui);
    assert!(
        (x_after_0 - x_before).abs() < 0.05,
        "C^0 jump on Switch reversal: before={x_before}, after_0={x_after_0}"
    );
    let _ = pump_frame(&mut ui, Duration::from_millis(2));
    let x_after_2 = sample_x(&ui);
    let vel_after = (x_after_2 - x_after_0) / 0.002;
    assert!(
        vel_after > 0.0 && (vel_after - vel_before).abs() < 40.0,
        "C^1 velocity discontinuity on Switch reversal: vel_before={vel_before:.2}, vel_after={vel_after:.2}"
    );
    assert_active_motion_zero_alloc(&mut ui, 6, "Switch active reversal");

    // 3) 60Hz vs 120Hz frame-rate invariance!
    let mut ui_60 = build(Direction::Ltr, false, false);
    let mut ui_120 = build(Direction::Ltr, false, false);
    let p60 = ui_60.store.path("checked");
    let p120 = ui_120.store.path("checked");
    let t60 = node_by_key(&ui_60, "switch_thumb");
    let t120 = node_by_key(&ui_120, "switch_thumb");
    assert!(ui_60.store.set(p60, UiValue::Bool(true)));
    assert!(ui_120.store.set(p120, UiValue::Bool(true)));
    let _ = pump_frame(&mut ui_60, Duration::ZERO);
    let _ = pump_frame(&mut ui_120, Duration::ZERO);
    for tick in 1..=10 {
        let _ = pump_frame(&mut ui_60, Duration::from_millis(16));
        let _ = pump_frame(&mut ui_120, Duration::from_millis(8));
        let _ = pump_frame(&mut ui_120, Duration::from_millis(8));
        let x60 = ui_60.tree.paint_bounds(t60).unwrap().x;
        let x120 = ui_120.tree.paint_bounds(t120).unwrap().x;
        assert!(
            (x60 - x120).abs() < 0.05,
            "Switch 60Hz vs 120Hz drift at {}ms: x60={x60:.4}, x120={x120:.4}",
            tick * 16
        );
    }

    // 4) 6-frame RTX 4090 GPU filmstrip capturing TRUE mid-flight reversal:
    // Frame 0 (0ms toggle ON) -> Frame 1 (16ms) -> Frame 2 (48ms mid-flight) ->
    // Frame 3 (64ms: REVERSED OFF!) -> Frame 4 (144ms returning) -> Frame 5 (420ms settled OFF).
    let mut gpu_ui = build(Direction::Ltr, false, false);
    let track_rect = gpu_ui
        .tree
        .bounds(node_by_key(&gpu_ui, "switch_track"))
        .unwrap();
    let gpu_thumb = node_by_key(&gpu_ui, "switch_thumb");
    let p_gpu = gpu_ui.store.path("checked");
    let mut thumb_xs = [0.0_f32; 6];
    assert!(gpu_ui.store.set(p_gpu, UiValue::Bool(true)));
    let reversal_times = [
        Duration::from_millis(0),
        Duration::from_millis(16),
        Duration::from_millis(48),
        Duration::from_millis(64),
        Duration::from_millis(144),
        Duration::from_millis(420),
    ];
    let frames = capture_filmstrip_with_hooks(
        &mut gpu_ui,
        SWITCH_SIZE,
        reversal_times,
        "p80-switch-c1-reversal-filmstrip.png",
        |idx, ui| {
            if idx == 3 {
                assert!(ui.store.set(p_gpu, UiValue::Bool(false)));
                let _ = pump_frame(ui, Duration::ZERO);
            }
            thumb_xs[idx] = ui.tree.paint_bounds(gpu_thumb).unwrap().x;
        },
    );
    assert!(
        thumb_xs[2] > thumb_xs[0] + 4.0 && thumb_xs[4] < thumb_xs[3] - 1.0,
        "Switch 6-frame filmstrip must show outbound travel AND mid-flight reversal back: {thumb_xs:?}"
    );
    assert!((thumb_xs[5] - thumb_xs[0]).abs() < 0.05);
    assert_eq!(frames[5].wake, WakeDemand::Parked);
    assert!(
        region_diff_pixel_count(&frames[0].image, &frames[2].image, track_rect, 2) > 0
            && region_diff_pixel_count(&frames[2].image, &frames[5].image, track_rect, 2) > 0,
        "Switch track region must show GPU motion both outbound and reversing back"
    );
    assert_parked_zero_alloc(&mut gpu_ui, 60, 12, "Switch");

    // 5) Reduced motion + High Contrast instant settle!
    for (label, reduced, hc) in [
        ("reduced_motion", true, false),
        ("high_contrast", false, true),
    ] {
        let mut snap_ui = build(Direction::Ltr, reduced, hc);
        let p = snap_ui.store.path("checked");
        let t = node_by_key(&snap_ui, "switch_thumb");
        let sx0 = snap_ui.tree.paint_bounds(t).unwrap().x;
        assert!(snap_ui.store.set(p, UiValue::Bool(true)));
        assert_eq!(
            pump_frame(&mut snap_ui, Duration::ZERO),
            WakeDemand::Parked,
            "{label}: Switch must park immediately on Frame 0"
        );
        let sx1 = snap_ui.tree.paint_bounds(t).unwrap().x;
        assert!(sx1 > sx0 + 10.0, "{label}: Switch must snap on Frame 0");
    }
}

#[test]
fn plan80_accordion_c1_interrupt_and_6frame_filmstrip() {
    let source = r#"@fret(1)
import { AppTokens, Badge, Card, CollapsibleRoot, CollapsibleTrigger, CollapsibleContent, high_contrast, light } from "@fret_ui/app"

extern open: Bool = "open"
extern use_hc: Bool = "use_hc"

export component Main() {
    col(
        w: 480dp,
        h: 320dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: use_hc ? high_contrast : light) {
        row(w: 100%, distribute: .space_between, align_y: .center) {
            text("Plan 80 Spring Disclosure", font_weight: 600, selectable: false)
            Badge(label: "C1 Interruptible")
        }
        Card(w: 100%, title: "Collapsible Panel", show_footer: false) {
            CollapsibleRoot(key: "col_root", open: open, reveal_duration: 200) {
                CollapsibleTrigger(label: "Spring Reveal Details")
                CollapsibleContent {
                    col(w: 100%, gap: 8dp) {
                        text("Line 1: Critically damped spring height reveal matches chevron rotation.", selectable: false)
                        text("Line 2: Rapid open/close reversals preserve live velocity with zero jump.", selectable: false)
                        text("Line 3: FrozenSize prevents text reflow jitter during collapse.", selectable: false)
                    }
                }
            }
        }
        row(key: "after_sibling", w: 100%, h: 32dp, pad_x: 12dp, align_y: .center, bg: $AppTokens.surface.elevated, radius: $AppTokens.radius.sm) {
            text("Following Sibling Anchor", selectable: false)
        }
    }
}
"#;
    let build = |reduced: bool, hc: bool| {
        mount_registry_configured(
            "app",
            "src/p80_accordion.fret",
            source,
            ACCORDION_SIZE,
            MountEnv {
                direction: Direction::Ltr,
                reduced_motion: reduced,
                high_contrast: hc,
            },
            |store| {
                let p = store.path("open");
                assert!(store.set(p, UiValue::Bool(false)));
                let h = store.path("use_hc");
                assert!(store.set(h, UiValue::Bool(hc)));
            },
        )
    };

    // 1) Open -> mid-flight 64ms -> reverse close -> verify C^0 + tight C^1 velocity continuity + sibling lockstep!
    let mut ui = build(false, false);
    let open_path = ui.store.path("open");
    let body = node_by_key(&ui, "collapsible_body");
    let sibling = node_by_key(&ui, "after_sibling");
    let sample_h = |ui: &FretTester| ui.tree.local_bounds(body).map_or(0.0, |r| r.height);
    let sibling_y0 = ui.tree.bounds(sibling).unwrap().y;

    assert!(ui.store.set(open_path, UiValue::Bool(true)));
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let _ = pump_frame(&mut ui, Duration::from_millis(16));
    let h_16 = sample_h(&ui);
    assert!(
        h_16 > 1.0,
        "Disclosure must open on first 16ms frame, got {h_16}"
    );
    assert!(ui.tree.bounds(sibling).unwrap().y > sibling_y0 + 1.0);

    let _ = pump_frame(&mut ui, Duration::from_millis(44));
    let h_prev = sample_h(&ui);
    let _ = pump_frame(&mut ui, Duration::from_millis(4));
    let h_before = sample_h(&ui);
    let vel_before = (h_before - h_prev) / 0.004;
    assert!(
        vel_before > 10.0,
        "Disclosure must be actively opening: vel={vel_before}"
    );

    assert!(ui.store.set(open_path, UiValue::Bool(false)));
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let h_after_0 = sample_h(&ui);
    assert!(
        (h_after_0 - h_before).abs() < 0.05,
        "C^0 jump on Disclosure reversal: before={h_before}, after_0={h_after_0}"
    );
    let _ = pump_frame(&mut ui, Duration::from_millis(4));
    let h_after_4 = sample_h(&ui);
    let vel_after = (h_after_4 - h_after_0) / 0.004;
    assert!(
        vel_after > 0.0 && (vel_after - vel_before).abs() < 350.0,
        "C^1 velocity discontinuity on Disclosure reversal: vel_before={vel_before:.1}, vel_after={vel_after:.1}"
    );
    assert_active_motion_zero_alloc(&mut ui, 6, "Accordion active reversal");

    // 2) 60Hz vs 120Hz invariance!
    let mut ui_60 = build(false, false);
    let mut ui_120 = build(false, false);
    let p60 = ui_60.store.path("open");
    let p120 = ui_120.store.path("open");
    let b60 = node_by_key(&ui_60, "collapsible_body");
    let b120 = node_by_key(&ui_120, "collapsible_body");
    assert!(ui_60.store.set(p60, UiValue::Bool(true)));
    assert!(ui_120.store.set(p120, UiValue::Bool(true)));
    let _ = pump_frame(&mut ui_60, Duration::ZERO);
    let _ = pump_frame(&mut ui_120, Duration::ZERO);
    for tick in 1..=10 {
        let _ = pump_frame(&mut ui_60, Duration::from_millis(16));
        let _ = pump_frame(&mut ui_120, Duration::from_millis(8));
        let _ = pump_frame(&mut ui_120, Duration::from_millis(8));
        let h60 = ui_60.tree.local_bounds(b60).unwrap().height;
        let h120 = ui_120.tree.local_bounds(b120).unwrap().height;
        assert!(
            (h60 - h120).abs() < 0.2,
            "Accordion 60Hz vs 120Hz drift at {}ms: h60={h60:.3}, h120={h120:.3}",
            tick * 16
        );
    }

    // 3) 6-frame RTX 4090 GPU filmstrip capturing TRUE mid-flight interrupt & close reversal!
    let mut gpu_ui = build(false, false);
    let p_gpu = gpu_ui.store.path("open");
    let gpu_body = node_by_key(&gpu_ui, "collapsible_body");
    let gpu_sib = node_by_key(&gpu_ui, "after_sibling");
    let mut heights = [0.0_f32; 6];
    let mut sib_ys = [0.0_f32; 6];
    assert!(gpu_ui.store.set(p_gpu, UiValue::Bool(true)));
    let interrupt_times = [
        Duration::from_millis(0),
        Duration::from_millis(24),
        Duration::from_millis(72),
        Duration::from_millis(88),
        Duration::from_millis(180),
        Duration::from_millis(480),
    ];
    let frames = capture_filmstrip_with_hooks(
        &mut gpu_ui,
        ACCORDION_SIZE,
        interrupt_times,
        "p80-accordion-c1-interrupt-filmstrip.png",
        |idx, ui| {
            if idx == 3 {
                assert!(ui.store.set(p_gpu, UiValue::Bool(false)));
                let _ = pump_frame(ui, Duration::ZERO);
            }
            heights[idx] = ui.tree.local_bounds(gpu_body).map_or(0.0, |r| r.height);
            sib_ys[idx] = ui.tree.bounds(gpu_sib).unwrap().y;
        },
    );
    assert!(
        heights[2] > heights[0] + 20.0 && heights[4] < heights[3] - 10.0 && heights[5] < 0.5,
        "Accordion 6-frame filmstrip must show mid-flight opening AND close reversal: heights={heights:?}"
    );
    assert!(sib_ys[2] > sib_ys[0] + 20.0 && (sib_ys[5] - sib_ys[0]).abs() < 0.5);
    assert!(
        frames[1].changed_pixels_from_prev > 0
            && frames[2].changed_pixels_from_prev > 0
            && frames[4].changed_pixels_from_prev > 0,
        "Accordion filmstrip must show continuous GPU motion on both open and reversed close"
    );
    assert_parked_zero_alloc(&mut gpu_ui, 60, 12, "Accordion");

    // 4) Reduced motion instant settle!
    let mut rm_ui = build(true, false);
    let p_rm = rm_ui.store.path("open");
    let b_rm = node_by_key(&rm_ui, "collapsible_body");
    assert!(rm_ui.store.set(p_rm, UiValue::Bool(true)));
    assert_eq!(pump_frame(&mut rm_ui, Duration::ZERO), WakeDemand::Parked);
    assert!(rm_ui.tree.local_bounds(b_rm).unwrap().height > 40.0);
}

#[test]
fn plan80_poplayout_aura_and_game_toast_queue_6frame_filmstrip() {
    let source = r#"@fret(1)
import {
    AuraStrip,
    GameTokens,
    ToastQueue,
    desktop,
} from "@fret_ui/game"

extern popped: Bool = "popped"

export component Main() {
    col(
        w: 560dp,
        h: 460dp,
        pad: 20dp,
        gap: 16dp,
        bg: $GameTokens.curtain,
        color: $GameTokens.ink,
    ) @theme(apply: desktop) {
        text("Plan 80 Game HUD popLayout Reflow", font_weight: 700, selectable: false)
        AuraStrip(
            key: "auras",
            effects: popped ? [
                { id: 1u64, label: "Haste", polarity: .Buff, stacks: 2, remaining_seconds: 12.0 },
                { id: 3u64, label: "Aegis", polarity: .Buff, stacks: 1, remaining_seconds: 18.0 },
                { id: 4u64, label: "Focus", polarity: .Buff, stacks: 3, remaining_seconds: 9.0 },
            ] : [
                { id: 1u64, label: "Haste", polarity: .Buff, stacks: 2, remaining_seconds: 12.0 },
                { id: 2u64, label: "Ignite", polarity: .Debuff, stacks: 4, remaining_seconds: 5.0, expiring: true },
                { id: 3u64, label: "Aegis", polarity: .Buff, stacks: 1, remaining_seconds: 18.0 },
                { id: 4u64, label: "Focus", polarity: .Buff, stacks: 3, remaining_seconds: 9.0 },
            ],
        )
        col(w: 100%, h: 1fr, align_y: .end, align_x: .end) {
            ToastQueue(
                key: "queue",
                notifications: popped ? [
                    { id: 1u64, kind: .Achievement, title: "Combo x12", detail: "Bottom-anchored popLayout reflow" },
                    { id: 2u64, kind: .Loot, title: "Mythic Blade", detail: "Bottom-anchored popLayout reflow" },
                ] : [
                    { id: 1u64, kind: .Achievement, title: "Combo x12", detail: "Bottom-anchored popLayout reflow" },
                    { id: 2u64, kind: .Loot, title: "Mythic Blade", detail: "Bottom-anchored popLayout reflow" },
                    { id: 3u64, kind: .System, title: "Wave Cleared", detail: "Bottom-anchored popLayout reflow" },
                ],
            )
        }
    }
}
"#;
    let mut ui = mount_registry(
        "game",
        "src/p80_game_poplayout.fret",
        source,
        POPLAYOUT_SIZE,
        |store| {
            let pp = store.path("popped");
            assert!(store.set(pp, UiValue::Bool(false)));
        },
        false,
    );
    assert_parked_zero_alloc(&mut ui, 60, 4, "Game HUD initial settle");

    let pp = ui.store.path("popped");
    let aura_root = node_by_key(&ui, "auras");
    let queue_root = node_by_key(&ui, "queue");
    let aura_region = ui.tree.bounds(aura_root).unwrap();
    let queue_region = Rect::new(220.0, 120.0, 340.0, 340.0);
    let aura_children = ui.tree.children(aura_root).to_vec();
    let queue_children = ui.tree.children(queue_root).to_vec();
    assert_eq!(aura_children.len(), 4);
    assert_eq!(queue_children.len(), 3);

    // Pre-exit baseline: verify ZERO vertical squeeze & ZERO card overlap & inside HUD bounds!
    let check_non_overlapping_cards = |ui: &FretTester, cards: &[NodeId], stage: &str| {
        let mut rects = Vec::with_capacity(cards.len());
        for &wrapper in cards {
            let wr = ui.tree.paint_bounds(wrapper).unwrap();
            let inner = ui.tree.children(wrapper)[0];
            let ir = ui.tree.paint_bounds(inner).unwrap();
            assert!(
                (wr.height - ir.height).abs() < 0.5 && wr.height > 70.0,
                "{stage}: ToastQueue FLIP wrapper squeezed card! wrapper={wr:?}, card={ir:?}"
            );
            assert!(
                ir.y >= 0.0 && ir.y + ir.height <= POPLAYOUT_SIZE[1] as f32 + 0.5,
                "{stage}: ToastQueue card overflows HUD viewport: {ir:?}"
            );
            rects.push(ir);
        }
        for pair in rects.windows(2) {
            assert!(
                pair[0].y + pair[0].height <= pair[1].y - 1.0,
                "{stage}: surviving ToastQueue cards overlap! top={:?}, bottom={:?}",
                pair[0],
                pair[1]
            );
        }
    };
    check_non_overlapping_cards(&ui, &queue_children, "pre-exit baseline");

    let aegis_x_before = ui.tree.bounds(aura_children[2]).unwrap().x;
    let n1_y_before = ui.tree.bounds(queue_children[0]).unwrap().y;
    let n2_y_before = ui.tree.bounds(queue_children[1]).unwrap().y;
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let baseline_img = capture_gpu(&ui, POPLAYOUT_SIZE)
        .expect("baseline capture")
        .image;

    // Pop middle aura (2) AND bottom notice (3) simultaneously!
    assert!(ui.store.set(pp, UiValue::Bool(true)));
    let mut aegis_paint_xs = [0.0_f32; 6];
    let mut n1_paint_ys = [0.0_f32; 6];
    let frames = capture_filmstrip_with_hooks(
        &mut ui,
        POPLAYOUT_SIZE,
        FILMSTRIP_TIMES,
        "p80-tag-input-aura-poplayout-filmstrip.png",
        |idx, ui| {
            check_non_overlapping_cards(ui, &queue_children[..2], &format!("frame-{idx}"));
            if idx == 0 {
                assert!(ui.tree.is_exiting_snapshot(aura_children[1]));
                assert!(ui.tree.is_exiting_snapshot(queue_children[2]));
                assert!(
                    ui.tree.bounds(aura_children[2]).unwrap().x < aegis_x_before - 10.0,
                    "Aegis layout target must shift left on Frame 0"
                );
                assert!(
                    ui.tree.bounds(queue_children[0]).unwrap().y > n1_y_before + 10.0,
                    "ToastQueue n1 layout target must shift downward on Frame 0"
                );
                assert!(
                    (ui.tree.paint_bounds(aura_children[2]).unwrap().x - aegis_x_before).abs()
                        < 1.0,
                    "Aegis FLIP must start near pre-exit x on Frame 0"
                );
                assert!(
                    (ui.tree.paint_bounds(queue_children[0]).unwrap().y - n1_y_before).abs() < 1.0,
                    "ToastQueue n1 FLIP must start near pre-exit y on Frame 0"
                );
            }
            aegis_paint_xs[idx] = ui.tree.paint_bounds(aura_children[2]).unwrap().x;
            n1_paint_ys[idx] = ui.tree.paint_bounds(queue_children[0]).unwrap().y;
        },
    );
    // Verify BOTH AuraStrip AND ToastQueue independently glide across frames (not just full-screen diff!).
    assert!(
        aegis_paint_xs[2] < aegis_paint_xs[0] - 5.0 && aegis_paint_xs[5] < aegis_paint_xs[2],
        "Aegis must glide smoothly left across filmstrip: {aegis_paint_xs:?}"
    );
    assert!(
        n1_paint_ys[2] > n1_paint_ys[0] + 5.0 && n1_paint_ys[5] > n1_paint_ys[2],
        "ToastQueue n1 must glide smoothly downward across filmstrip: {n1_paint_ys:?}"
    );
    assert!(
        (ui.tree.bounds(queue_children[0]).unwrap().y - n2_y_before).abs() < 1.0,
        "ToastQueue n1 must settle into n2's former vertical slot"
    );
    assert!(
        region_diff_pixel_count(&baseline_img, &frames[2].image, aura_region, 2) > 0
            && region_diff_pixel_count(&frames[0].image, &frames[2].image, aura_region, 2) > 0,
        "AuraStrip region must show independent GPU motion"
    );
    assert!(
        region_diff_pixel_count(&baseline_img, &frames[2].image, queue_region, 2) > 0
            && region_diff_pixel_count(&frames[0].image, &frames[2].image, queue_region, 2) > 0,
        "ToastQueue region must show independent GPU motion"
    );
    assert_parked_zero_alloc(&mut ui, 60, 12, "Game HUD popLayout");
}

#[test]
fn plan80_toast_viewport_immediate_reflow_and_6frame_filmstrip() {
    let source = r#"@fret(1)
import { AppTokens, ToastPlacement, ToastViewport, light } from "@fret_ui/app"

export component Main() {
    stack(
        w: 460dp,
        h: 360dp,
        pad: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        text("Plan 80 Sonner Toast popLayout Reflow", anchor: .top_start, font_weight: 600, selectable: false)
        ToastViewport(key: "deck", expanded: true, placement: .BottomEnd)
    }
}
"#;
    let mut ui = mount_registry(
        "app",
        "src/p80_toast.fret",
        source,
        TOAST_SIZE,
        |_| {},
        false,
    );
    let deck = node_by_key(&ui, "deck");
    let deck_id = ui.base.control(deck).expect("ToastViewport control id");
    let t1 = ui.base.push_toast(
        &mut ui.tree,
        deck_id,
        Toast::new("Build succeeded — artifact cached", None),
    );
    let _t2 = ui.base.push_toast(
        &mut ui.tree,
        deck_id,
        Toast::new("Hot reload applied in 4ms", None),
    );
    let _t3 = ui.base.push_toast(
        &mut ui.tree,
        deck_id,
        Toast::new("RTX 4090 GPU golden verified", None),
    );
    assert!(t1.is_some());
    assert_parked_zero_alloc(&mut ui, 60, 4, "ToastViewport initial settle");

    let text2 = find_text_node(&ui.tree, ui.root(), "Hot reload applied in 4ms").unwrap();
    let text3 = find_text_node(&ui.tree, ui.root(), "RTX 4090 GPU golden verified").unwrap();
    let y2_before = ui.tree.paint_bounds(text2).unwrap().y;
    let y3_before = ui.tree.paint_bounds(text3).unwrap().y;
    let deck_rect = ui.tree.bounds(deck).unwrap();

    // Dismiss front toast programmatically (non-deferred!) -> surviving cards glide on Frame 0!
    assert!(ui.base.dismiss_toast(&mut ui.tree, deck_id, t1.unwrap()));
    let mut y2_traj = [0.0_f32; 6];
    let mut y3_traj = [0.0_f32; 6];
    let frames = capture_filmstrip_with_hooks(
        &mut ui,
        TOAST_SIZE,
        FILMSTRIP_TIMES,
        "p80-toast-viewport-poplayout-filmstrip.png",
        |idx, ui| {
            let b2 = ui.tree.paint_bounds(text2).unwrap();
            let b3 = ui.tree.paint_bounds(text3).unwrap();
            assert!(
                (b2.y - b3.y).abs() > 20.0,
                "frame-{idx}: surviving ToastViewport cards must never overlap: b2={b2:?}, b3={b3:?}"
            );
            y2_traj[idx] = b2.y;
            y3_traj[idx] = b3.y;
        },
    );
    assert!(
        (y2_traj[5] - y2_before).abs() > 20.0 && (y3_traj[5] - y3_before).abs() > 20.0,
        "Surviving ToastViewport cards must reflow into vacated slot: y2_before={y2_before}, y2_traj={y2_traj:?}, y3_traj={y3_traj:?}"
    );
    assert!(
        region_diff_pixel_count(&frames[0].image, &frames[2].image, deck_rect, 2) > 0,
        "ToastViewport deck region must show visible Frame-0 sibling glide"
    );
    assert_parked_zero_alloc(&mut ui, 60, 12, "ToastViewport");
}

#[test]
fn plan80_popover_side_slide_and_warm_tooltip_handoff_6frame_filmstrip() {
    let source = r#"@fret(1)
import {
    AppTokens,
    PopoverContent,
    PopoverDescription,
    PopoverHeader,
    PopoverRoot,
    PopoverTitle,
    PopoverTrigger,
    TooltipContent,
    TooltipProvider,
    TooltipRoot,
    TooltipTrigger,
    high_contrast,
    light,
} from "@fret_ui/app"

extern pop_open: Bool = "pop_open"
extern flipped_open: Bool = "flipped_open"
extern use_hc: Bool = "use_hc"

export component Main() {
    col(
        w: 520dp,
        h: 320dp,
        pad: 20dp,
        distribute: .space_between,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: use_hc ? high_contrast : light) {
        col(w: 100%, gap: 16dp) {
            text("Plan 80 Side-Aware Popover & Warm Tooltip Handoff", font_weight: 600, selectable: false)
            TooltipProvider(delay_ms: 80, skip_delay_ms: 400.0) {
                row(w: 100%, gap: 16dp, align_y: .center) {
                    TooltipRoot(key: "tip_a") {
                        TooltipTrigger(key: "tip_a_btn", label: "Inspect A")
                        TooltipContent(key: "tip_a_panel", message: "First tooltip (cold animated open)")
                    }
                    TooltipRoot(key: "tip_b") {
                        TooltipTrigger(key: "tip_b_btn", label: "Inspect B")
                        TooltipContent(key: "tip_b_panel", message: "Second tooltip (0ms warm handoff)")
                    }
                    PopoverRoot(key: "pop_root", open: pop_open, side: .Bottom) {
                        PopoverTrigger(key: "pop_btn", label: "Side-Slide Popover")
                        PopoverContent(key: "pop_panel", show_arrow: true) {
                            PopoverHeader {
                                PopoverTitle(title: "Resolved Data-Side Slide")
                                PopoverDescription(description: "4dp micro-slide tracks collision-resolved side.")
                            }
                        }
                    }
                }
            }
        }
        row(w: 100%, distribute: .end) {
            PopoverRoot(key: "flip_root", open: flipped_open, side: .Bottom) {
                PopoverTrigger(key: "flip_btn", label: "Bottom-Edge Flip")
                PopoverContent(key: "flip_panel", show_arrow: true) {
                    PopoverHeader {
                        PopoverTitle(title: "Collision Flipped Above")
                        PopoverDescription(description: "Slides upward when flipped to top.")
                    }
                }
            }
        }
    }
}
"#;
    let build = |hc: bool| {
        mount_registry_configured(
            "app",
            "src/p80_popover_tooltip.fret",
            source,
            POPOVER_TOOLTIP_SIZE,
            MountEnv {
                direction: Direction::Ltr,
                reduced_motion: false,
                high_contrast: hc,
            },
            |store| {
                let p1 = store.path("pop_open");
                assert!(store.set(p1, UiValue::Bool(false)));
                let p2 = store.path("flipped_open");
                assert!(store.set(p2, UiValue::Bool(false)));
                let p3 = store.path("use_hc");
                assert!(store.set(p3, UiValue::Bool(hc)));
            },
        )
    };
    let mut ui = build(false);

    // 1) Cold hover Tooltip A -> wait until entrance animation COMPLETES, then TRUE 0ms handoff to B!
    let btn_a = node_by_key(&ui, "tip_a_btn");
    let btn_b = node_by_key(&ui, "tip_b_btn");
    let panel_a = node_by_key(&ui, "tip_a_panel");
    let panel_b = node_by_key(&ui, "tip_b_panel");
    hover_node(&mut ui, btn_a);
    let _ = advance_steps(&mut ui, Duration::from_millis(240));
    assert!(
        ui.tree.layers().contains(panel_a) && !ui.tree.animation_running(panel_a),
        "Tooltip A must open AND complete its entrance animation before warm handoff"
    );

    // Move pointer to B and pump Duration::ZERO (TRUE 0ms — no 16ms grace step!):
    hover_node(&mut ui, btn_b);
    let _ = pump_frame(&mut ui, Duration::ZERO);
    assert!(
        ui.tree.layers().contains(panel_b),
        "Tooltip B must open immediately at dt=0ms during warm skip_delay"
    );
    assert!(
        !ui.tree.layers().contains(panel_a) && !ui.tree.animation_running(panel_a),
        "Outgoing Tooltip A must snap closed at TRUE dt=0ms on warm peer handoff (zero double-tooltip flash)"
    );
    // Clear tooltip cleanly before Popover checks.
    ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, [4.0, 4.0]));
    assert_parked_zero_alloc(&mut ui, 40, 2, "Tooltip clear settle");

    // 2) Collision-flipped Popover (authored side=.Bottom near bottom edge -> resolves Above!):
    // Must start 4dp BELOW resting box and slide UPWARD!
    let flip_path = ui.store.path("flipped_open");
    let flip_panel = node_by_key(&ui, "flip_panel");
    assert!(ui.store.set(flip_path, UiValue::Bool(true)));
    let _ = pump_frame(&mut ui, Duration::ZERO);
    assert_eq!(
        ui.tree.state_attr(flip_panel, "data-side"),
        Some("top"),
        "Bottom-edge popover must collision-flip to data-side=top"
    );
    let flip_early_y = ui.tree.paint_bounds(flip_panel).unwrap().y;
    let flip_rest_y = ui.tree.visual_bounds(flip_panel).unwrap().y;
    assert!(
        ((flip_early_y - flip_rest_y) - 4.0).abs() < 0.25,
        "Collision-flipped top Popover must start +4dp below rest and slide upward: early={flip_early_y:.2}, rest={flip_rest_y:.2}"
    );
    assert!(ui.store.set(flip_path, UiValue::Bool(false)));
    assert_parked_zero_alloc(&mut ui, 40, 2, "Flipped popover close settle");

    // 3) Bottom-placed Popover 4dp directional micro-slide + 6-frame GPU filmstrip!
    let pop_path = ui.store.path("pop_open");
    let pop_panel = node_by_key(&ui, "pop_panel");
    assert!(ui.store.set(pop_path, UiValue::Bool(true)));
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let early_rect = ui.tree.paint_bounds(pop_panel).unwrap();
    let rest_rect = ui.tree.visual_bounds(pop_panel).unwrap();
    assert!(
        ((rest_rect.y - early_rect.y) - 4.0).abs() < 0.25,
        "Bottom-placed Popover must start 4dp toward anchor: early_y={:.2}, rest_y={:.2}",
        early_rect.y,
        rest_rect.y
    );
    let frames = capture_filmstrip_6(
        &mut ui,
        POPOVER_TOOLTIP_SIZE,
        FILMSTRIP_TIMES,
        "p80-popover-side-slide-and-warm-tooltip-filmstrip.png",
    );
    let settled_rect = ui.tree.paint_bounds(pop_panel).unwrap();
    assert!((settled_rect.y - rest_rect.y).abs() < 0.05);
    assert!(
        region_diff_pixel_count(&frames[0].image, &frames[2].image, rest_rect, 2) > 0,
        "Popover region must show smooth GPU entrance fade, scale, and directional micro-slide"
    );
    assert_parked_zero_alloc(&mut ui, 60, 12, "Popover + Tooltip");

    // 4) High Contrast Popover snaps in 0ms with 0px slide!
    let mut hc_ui = build(true);
    let hc_pop = node_by_key(&hc_ui, "pop_panel");
    let hc_pop_path = hc_ui.store.path("pop_open");
    assert!(hc_ui.store.set(hc_pop_path, UiValue::Bool(true)));
    assert_eq!(pump_frame(&mut hc_ui, Duration::ZERO), WakeDemand::Parked);
    assert!(
        (hc_ui.tree.paint_bounds(hc_pop).unwrap().y - hc_ui.tree.visual_bounds(hc_pop).unwrap().y)
            .abs()
            < 0.05
    );
}

#[test]
fn plan80_studio_dock_tab_poplayout_and_6frame_filmstrip() {
    let source = r#"@fret(1)
import { DockTabBar, InspectorSection, StudioTokens, studio_dark } from "@fret_ui/studio"

extern closed: Bool = "closed"

export component Main() {
    state active: RowKey? = 1u64
    state open: Bool = true
    col(
        w: 560dp,
        h: 260dp,
        bg: $StudioTokens.surface.viewport,
        color: $StudioTokens.text.primary,
    ) @theme(apply: studio_dark) {
        DockTabBar(
            key: "dock",
            tabs: closed ? [
                { id: 1u64, label: "Scene.fret", closable: true },
                { id: 3u64, label: "Timeline.anim", closable: true },
            ] : [
                { id: 1u64, label: "Scene.fret", closable: true },
                { id: 2u64, label: "Shader.wgsl", dirty: true, closable: true },
                { id: 3u64, label: "Timeline.anim", closable: true },
            ],
            active <=> active,
        )
        col(w: 100%, pad: 12dp) {
            InspectorSection(key: "insp", label: "Transform", expanded <=> open, reveal_duration: 140ms) {
                text("Zero-overshoot Studio snappy spring chrome", selectable: false)
            }
        }
    }
}
"#;
    let mut ui = mount_registry(
        "studio",
        "src/p80_studio_dock.fret",
        source,
        STUDIO_DOCK_SIZE,
        |store| {
            let p = store.path("closed");
            assert!(store.set(p, UiValue::Bool(false)));
        },
        false,
    );
    assert_parked_zero_alloc(&mut ui, 30, 4, "Studio DockTabBar initial settle");

    let scene_text = find_text_node(&ui.tree, ui.root(), "Scene.fret").unwrap();
    let shader_text = find_text_node(&ui.tree, ui.root(), "Shader.wgsl").unwrap();
    let timeline_text = find_text_node(&ui.tree, ui.root(), "Timeline.anim").unwrap();

    // Pre-close baseline: capture DrawList glyph baselines + RTX 4090 vertical ink spans!
    let scene_rect_before = ui.tree.paint_bounds(scene_text).unwrap();
    let shader_rect_before = ui.tree.paint_bounds(shader_text).unwrap();
    let timeline_x_before = ui.tree.bounds(timeline_text).unwrap().x;
    let _ = pump_frame(&mut ui, Duration::ZERO);
    let pre_draw = ui.draw_list();
    let glyph_baseline_in = |draw: &DrawList, rect: Rect| -> f32 {
        draw.glyphs()
            .iter()
            .find(|g| {
                g.x >= rect.x - 1.0
                    && g.x <= rect.x + rect.width + 1.0
                    && g.y >= rect.y - 4.0
                    && g.y <= rect.y + rect.height + 16.0
            })
            .map(|g| g.y)
            .unwrap_or_else(|| panic!("no glyphs found in {rect:?}"))
    };
    let clip_covering = |draw: &DrawList, rect: Rect| -> Option<Rect> {
        draw.commands().iter().find_map(|cmd| match cmd {
            DrawCmd::PushClip(fret_render::ClipShape::Box(clip)) => {
                let resolved = clip.resolve(None).bounds;
                ((resolved.x - rect.x).abs() <= 2.0 && (resolved.width - rect.width).abs() <= 2.0)
                    .then_some(resolved)
            }
            _ => None,
        })
    };
    let scene_baseline_before = glyph_baseline_in(pre_draw, scene_rect_before);
    let shader_baseline_before = glyph_baseline_in(pre_draw, shader_rect_before);
    let shader_clip_before = clip_covering(pre_draw, shader_rect_before);
    assert!(
        (shader_baseline_before - scene_baseline_before).abs() < 0.2,
        "Baseline mismatch before close: Scene={scene_baseline_before}, Shader={shader_baseline_before}"
    );
    let pre_img = capture_gpu(&ui, STUDIO_DOCK_SIZE)
        .expect("pre-close GPU capture")
        .image;
    let sample_bg = |img: &RgbaImage, rect: Rect| -> [u8; 4] {
        let [w, _] = img.size();
        let px = (rect.x.floor() as u32).saturating_sub(2);
        let py = rect.y.floor() as u32;
        let off = ((py * w + px) as usize) * 4;
        [
            img.bytes()[off],
            img.bytes()[off + 1],
            img.bytes()[off + 2],
            img.bytes()[off + 3],
        ]
    };
    let shader_bg = sample_bg(&pre_img, shader_rect_before);
    let scene_bg = sample_bg(&pre_img, scene_rect_before);
    let pre_shader_ink =
        vertical_ink_span_in_region(&pre_img, shader_rect_before, shader_bg, 20).unwrap();

    // Close middle tab (2) -> Shader.wgsl exits in place WITHOUT bottom glyph clipping,
    // while Timeline.anim glides smoothly left on Frame 0!
    let p = ui.store.path("closed");
    assert!(ui.store.set(p, UiValue::Bool(true)));
    let mut timeline_xs = [0.0_f32; 6];
    let dock_rect = ui.tree.bounds(node_by_key(&ui, "dock_strip")).unwrap();
    let frames = capture_filmstrip_with_hooks(
        &mut ui,
        STUDIO_DOCK_SIZE,
        FILMSTRIP_TIMES,
        "p80-studio-dock-tab-poplayout-filmstrip.png",
        |idx, ui| {
            if idx == 0 {
                assert!(ui.tree.is_exiting_snapshot(shader_text));
                assert!(
                    ui.tree.bounds(timeline_text).unwrap().x < timeline_x_before - 20.0,
                    "Timeline.anim layout target must shift left on Frame 0"
                );
                let exit_draw = ui.draw_list();
                let shader_baseline_exit = glyph_baseline_in(exit_draw, shader_rect_before);
                let shader_clip_exit = clip_covering(exit_draw, shader_rect_before);
                assert!(
                    (shader_baseline_exit - shader_baseline_before).abs() < 0.2,
                    "P1-1 regression: exiting Shader.wgsl baseline shifted! before={shader_baseline_before}, exit={shader_baseline_exit}"
                );
                assert_eq!(
                    shader_clip_exit, shader_clip_before,
                    "P1-1 regression: exiting Shader.wgsl vertical clip changed!"
                );
            }
            timeline_xs[idx] = ui.tree.paint_bounds(timeline_text).unwrap().x;
        },
    );
    // Pixel-level RTX 4090 check on Frame 0: Shader.wgsl vertical ink span MUST match pre-close AND Scene.fret!
    let frame0_scene_ink =
        vertical_ink_span_in_region(&frames[0].image, scene_rect_before, scene_bg, 20).unwrap();
    let frame0_shader_ink =
        vertical_ink_span_in_region(&frames[0].image, shader_rect_before, shader_bg, 20).unwrap();
    assert!(
        frame0_shader_ink.0.abs_diff(pre_shader_ink.0) <= 1
            && frame0_shader_ink.1.abs_diff(pre_shader_ink.1) <= 1
            && frame0_shader_ink.0.abs_diff(frame0_scene_ink.0) <= 1,
        "P1-1 pixel check failed: pre_shader={pre_shader_ink:?}, exit_shader={frame0_shader_ink:?}, scene={frame0_scene_ink:?}"
    );
    assert!(
        timeline_xs[2] < timeline_xs[0] - 10.0 && timeline_xs[5] < timeline_xs[2],
        "Timeline.anim must glide smoothly left across filmstrip: {timeline_xs:?}"
    );
    assert!(
        region_diff_pixel_count(&frames[0].image, &frames[2].image, dock_rect, 2) > 0,
        "Studio DockTabBar region must show active GPU tab reflow"
    );
    assert_parked_zero_alloc(&mut ui, 60, 12, "Studio DockTabBar");
}

#[test]
fn plan80_tag_input_poplayout_and_sheet_motion_tokens_contract() {
    // 1) Real @fret_ui/app TagInput chip popLayout reflow + WakeDemand::Parked + 0 B alloc!
    let tag_source = r#"@fret(1)
import { AppTokens, TagInput, light } from "@fret_ui/app"

extern tags: List<RowKey> = "tags"

export component Main() {
    col(
        w: 520dp,
        h: 320dp,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: light) {
        TagInput(
            key: "tag_input",
            label: "Active Tags",
            items: [
                { id: 1u64, label: "Rust" },
                { id: 2u64, label: "GPU" },
                { id: 3u64, label: "Motion" },
                { id: 4u64, label: "Spring" },
            ],
            value: tags,
        )
    }
}
"#;
    let mut tag_ui = mount_registry(
        "app",
        "src/p80_tag_input.fret",
        tag_source,
        TAG_SHEET_SIZE,
        |store| {
            let p = store.path("tags");
            assert!(
                store.set(
                    p,
                    UiValue::List(
                        vec![
                            UiValue::U64(1),
                            UiValue::U64(2),
                            UiValue::U64(3),
                            UiValue::U64(4),
                        ]
                        .into()
                    )
                )
            );
        },
        false,
    );
    assert_parked_zero_alloc(&mut tag_ui, 40, 4, "TagInput initial settle");
    let gpu_chip = find_text_node(&tag_ui.tree, tag_ui.root(), "GPU").unwrap();
    let motion_chip = find_text_node(&tag_ui.tree, tag_ui.root(), "Motion").unwrap();
    let motion_x_before = tag_ui.tree.paint_bounds(motion_chip).unwrap().x;

    // Remove middle chip 2 ("GPU") -> detaches into popLayout exit while "Motion" glides left on Frame 0!
    let tags_path = tag_ui.store.path("tags");
    assert!(tag_ui.store.set(
        tags_path,
        UiValue::List(vec![UiValue::U64(1), UiValue::U64(3), UiValue::U64(4)].into())
    ));
    let _ = pump_frame(&mut tag_ui, Duration::ZERO);
    assert!(
        tag_ui.tree.is_exiting_snapshot(gpu_chip),
        "Removed TagInput chip must detach into popLayout exit snapshot on Frame 0 (kind={:?}, motion_layout={:?}, motion_paint={:?}, motion_before={motion_x_before})",
        tag_ui.tree.kind(gpu_chip),
        tag_ui.tree.bounds(motion_chip),
        tag_ui.tree.paint_bounds(motion_chip),
    );
    let motion_layout_after = tag_ui.tree.bounds(motion_chip).unwrap().x;
    assert!(
        motion_layout_after < motion_x_before - 10.0,
        "Surviving TagInput chip layout target must shift left immediately on Frame 0"
    );
    let motion_paint_0 = tag_ui.tree.paint_bounds(motion_chip).unwrap().x;
    assert!(
        (motion_paint_0 - motion_x_before).abs() < 2.0,
        "Surviving TagInput chip FLIP must start near pre-remove x on Frame 0 (before={motion_x_before}, paint0={motion_paint_0})"
    );
    assert_active_motion_zero_alloc(&mut tag_ui, 6, "TagInput chip FLIP");
    assert_parked_zero_alloc(&mut tag_ui, 60, 8, "TagInput settle");

    // 2) P2-12: Verify AppTokens.motion.sheet_enter and sheet_exit are actively wired into Sheet (EdgeMotion)!
    let sheet_source = r#"@fret(1)
import { AppTokens, OverlayEdge, Sheet, light } from "@fret_ui/app"

theme slow_sheet for AppTokens extends light {
    motion {
        sheet_enter = 600ms
        sheet_exit = 500ms
    }
}

extern sheet_open: Bool = "sheet_open"

export component Main() {
    state snap: Number? = null
    col(
        w: 520dp,
        h: 320dp,
        pad: 20dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: slow_sheet) {
        Sheet(
            key: "sheet_demo",
            open <=> sheet_open,
            title: "Token-Driven Sheet",
            side: .End,
            active_snap_point <=> snap,
        ) {
            text("Sheet motion must honor sheet_enter and sheet_exit overrides.", selectable: false)
        }
    }
}
"#;
    let mut sheet_ui = mount_registry(
        "app",
        "src/p80_sheet_tokens.fret",
        sheet_source,
        TAG_SHEET_SIZE,
        |store| {
            let p = store.path("sheet_open");
            assert!(store.set(p, UiValue::Bool(false)));
        },
        false,
    );
    let sheet_open = sheet_ui.store.path("sheet_open");
    assert!(sheet_ui.store.set(sheet_open, UiValue::Bool(true)));
    let _ = pump_frame(&mut sheet_ui, Duration::ZERO);
    assert!(
        find_text_node(&sheet_ui.tree, sheet_ui.root(), "Token-Driven Sheet").is_some(),
        "Sheet must open and lay out its overlay content when sheet_open=true"
    );
    // At 350ms (> default edge_enter 240ms, < overridden sheet_enter 600ms), entrance MUST still be active!
    let wake_enter_350 = advance_steps(&mut sheet_ui, Duration::from_millis(350));
    assert_ne!(
        wake_enter_350,
        WakeDemand::Parked,
        "Sheet entrance finished before 350ms despite sheet_enter=600ms override"
    );
    assert_parked_zero_alloc(&mut sheet_ui, 40, 2, "Sheet enter settle");

    assert!(sheet_ui.store.set(sheet_open, UiValue::Bool(false)));
    let _ = pump_frame(&mut sheet_ui, Duration::ZERO);
    // At 300ms (> default edge_exit 180ms, < overridden sheet_exit 500ms), exit MUST still be active!
    let wake_exit_300 = advance_steps(&mut sheet_ui, Duration::from_millis(300));
    assert_ne!(
        wake_exit_300,
        WakeDemand::Parked,
        "Sheet exit finished before 300ms despite sheet_exit=500ms override"
    );
    assert_parked_zero_alloc(&mut sheet_ui, 40, 4, "Sheet exit settle");
}
