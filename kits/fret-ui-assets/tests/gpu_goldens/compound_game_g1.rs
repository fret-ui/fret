use crate::{
    capture_gpu,
    craft_harness::{SceneBuilder, keyed, required_bounds, required_text},
};
use fret_core::{
    Direction, PointerButton, PointerId, PseudoState, WakeDemand, input::PointerPhase,
};
use fret_game::{mount::GameHudMount, resource_bar::ResourceBarProjection};
use fret_render::Rect;
use fret_test::{
    FretTester,
    golden::{RgbaImage, contrast_ratio},
};
use std::{path::PathBuf, time::Duration};

const DESKTOP: [u32; 2] = [1920, 1080];
const HANDHELD: [u32; 2] = [1280, 720];

fn parked(ui: &mut FretTester) {
    ui.pump_until_settled().unwrap();
    for _ in 0..2 {
        assert_eq!(
            ui.pump(Duration::from_millis(16)).unwrap().wake(),
            WakeDemand::Parked
        );
    }
}

fn scene(theme: &str, size: [u32; 2], reduced: bool) -> FretTester {
    let source = format!(
        r#"@fret(1)
import {{ RaidHud }} from "@fret_ui/stories/game/compound_combat_hud.fret"
import "@fret_ui/game" as game
extern readonly removed: Bool
const buffs: List<game::AuraEffect> = [
    {{ id: 1u64, label: "Embers", stacks: 3, remaining_seconds: 8.4 }},
    {{ id: 2u64, label: "Venom", polarity: .Debuff, stacks: 2, remaining_seconds: 1.7, expiring: true }},
    {{ id: 3u64, label: "Haste", remaining_seconds: 5.2 }},
]
export component Scene() {{
    stack(w: 100vw, h: 100vh) @theme(apply: game::{theme}) {{
        RaidHud(active: removed ? [buffs[0], buffs[2]] : buffs)
    }}
}}"#
    );
    let mut store = fret_data::DataStore::new();
    let path = store.path("removed");
    assert!(store.set(path, false.into()));
    let mut ui = SceneBuilder::new(&source, size)
        .store(store)
        .reduced_motion(reduced)
        .high_contrast(theme == "hud_high_contrast")
        .direction(if size == HANDHELD {
            Direction::Rtl
        } else {
            Direction::Ltr
        })
        .mount();
    parked(&mut ui);
    ui
}

fn save(image: &RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P86_G1_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        image.save_png(&dir.join(name)).unwrap();
    }
}

fn capture(ui: &FretTester, size: [u32; 2]) -> RgbaImage {
    let shot = capture_gpu(ui, size).unwrap();
    if std::env::var_os("FRET_P86_G1_CAPTURE_DIR").is_some() {
        eprintln!(
            "G1 adapter {} {:?}",
            shot.adapter.name, shot.adapter.backend
        );
        assert!(shot.adapter.name.contains("RTX 4090"));
    }
    assert!(shot.stats.glyph_instances > 0);
    shot.image
}

fn bounds(ui: &FretTester, name: &str) -> Rect {
    required_bounds(ui, keyed(ui, name))
}

fn sample(image: &RgbaImage, r: Rect, x: f32, y: f32) -> [u8; 4] {
    image
        .pixel((r.x + r.width * x) as u32, (r.y + r.height * y) as u32)
        .unwrap()
}

fn different(a: [u8; 4], b: [u8; 4]) -> bool {
    a.into_iter().zip(b).any(|(x, y)| x.abs_diff(y) > 12)
}

fn check_health_edges(image: &RgbaImage, track: Rect, current: f32, trail: f32) {
    // The high-contrast track has a two-pixel outline. Sample both sides of
    // the three-pixel counter-scaled edge, away from the shield and dashes.
    let y = (track.y + track.height - 4.0) as u32;
    let at = |fraction: f32, offset: i32| {
        let x = track.x + 2.0 + (track.width - 4.0) * fraction;
        image.pixel((x.round() as i32 + offset) as u32, y).unwrap()
    };
    let health = at(current, -6);
    let ghost = at(current, 5);
    let background = at(trail, 5);
    let divider = at(current, -2);
    assert_eq!(divider, at(trail, -2));
    assert_eq!(ghost, at(trail, -6));
    for (a, b) in [
        (health, divider),
        (ghost, divider),
        (health, background),
        (ghost, background),
    ] {
        assert!(
            contrast_ratio(a, b) >= 3.0,
            "{track:?} {current} {a:?} vs {b:?}"
        );
    }
}

#[test]
fn retained_health_edges_follow_projection() {
    let source = r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    col(w: 440dp) @theme(apply: g::hud_high_contrast) {
        g::CombatVitalsResource(label: "Ren", current: 0.22, retained: true) {
            g::CombatVitalsReadout()
            g::CombatVitalsTrack(key: "critical")
        }
        g::CombatVitalsResource(label: "Kael", current: 0.6, retained: true) {
            g::CombatVitalsReadout()
            g::CombatVitalsTrack(key: "normal")
        }
    }
}"#;
    let size = [480, 120];
    let mut ui = SceneBuilder::new(source, size).high_contrast(true).mount();
    for (key, current, trail) in [("critical", 0.22, 0.45), ("normal", 0.6, 0.8)] {
        let bar = ui
            .tree
            .find_by_key(keyed(&ui, key), "hud-resource")
            .unwrap();
        ui.with_mount(|tree, store, _, mount| {
            let hud = GameHudMount::attach(tree, store, mount, bar).unwrap();
            let mut sample = ResourceBarProjection::default();
            sample.current = current;
            sample.preview = current;
            sample.ghost_trail = trail;
            sample.shield = 0.15;
            assert!(hud.project_resource(tree, sample));
        })
        .unwrap();
    }
    ui.pump(Duration::ZERO).unwrap();
    let image = capture(&ui, size);
    save(&image, "g1-retained-health.png");
    for (key, current, trail) in [("critical", 0.22, 0.45), ("normal", 0.6, 0.8)] {
        let track = bounds(&ui, key);
        check_health_edges(&image, track, current, trail);
        let shield = sample(&image, track, 0.08, 0.25);
        let separator = sample(&image, track, 0.08, 0.39);
        let hp = sample(&image, track, 0.08, 0.65);
        assert!(
            contrast_ratio(shield, separator) >= 3.0 && contrast_ratio(hp, separator) >= 3.0,
            "{shield:?}, {separator:?}, {hp:?}"
        );
    }
}

fn meters(ui: &FretTester, image: &RgbaImage, theme: &str) {
    let rtl = theme == "handheld";
    let logical = |x: f32| if rtl { 1.0 - x } else { x };
    let health = bounds(ui, "health-track");
    let at = |x, y| sample(image, health, logical(x), y);
    let [hp, ghost, track, shield] = [at(0.2, 0.68), at(0.7, 0.68), at(0.9, 0.68), at(0.2, 0.23)];
    eprintln!("{theme} {health:?}: {hp:?} {ghost:?} {track:?} {shield:?}");
    for (fraction, y, left, right) in [
        (0.6, 0.68, hp, ghost),
        (0.8, 0.68, ghost, track),
        (0.35, 0.23, shield, hp),
    ] {
        assert!(different(left, right));
        assert!(!different(at(fraction - 0.012, y), left));
        assert!(!different(at(fraction + 0.012, y), right));
    }
    let cast = bounds(ui, "cast-track");
    let spell = |x| sample(image, cast, logical(x), 0.5);
    assert!(different(spell(0.61), spell(0.64)));
    for x in [0.25, 0.5, 0.75] {
        assert!(
            (-2..=2).any(|dx| different(spell(x + dx as f32 / cast.width), spell(x - 0.03))),
            "missing channel tick {x}"
        );
    }
    let face = bounds(ui, "flare-face");
    let cd = bounds(ui, "flare-cooldown");
    let queued = required_bounds(ui, required_text(ui, "Queued"));
    assert!(
        cd.y - (queued.y + queued.height) >= 3.0,
        "{theme}: {queued:?} over {cd:?}"
    );
    let [stripe, symbol] = *ui.tree.children(keyed(ui, "tonic-rarity")) else {
        panic!("expected a rarity stripe and symbol");
    };
    let rarity = required_bounds(ui, stripe);
    let star = required_bounds(ui, symbol);
    assert!(star.y >= rarity.y + rarity.height);
    let stripe_ink = sample(image, rarity, 0.5, 0.5);
    let star_ink = (0..star.height as u32)
        .flat_map(|y| (0..star.width as u32).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            !different(
                image.pixel(star.x as u32 + x, star.y as u32 + y).unwrap(),
                stripe_ink,
            )
        })
        .count();
    assert!(star_ink >= 3, "{theme}: missing legendary star");
    assert!(
        (cd.width / face.width - 0.6).abs() < 0.01,
        "{cd:?} {face:?}"
    );
    assert!(different(
        sample(image, cd, 0.5, 0.5),
        sample(image, face, logical(0.8), 0.97)
    ));
    assert!(different(stripe_ink, sample(image, rarity, 0.5, 2.0)));
    if theme == "hud_high_contrast" {
        check_health_edges(image, health, 0.6, 0.8);
        check_health_edges(image, bounds(ui, "Ren"), 0.22, 0.45);
        for (a, b) in [(track, hp), (track, shield), (hp, shield), (track, ghost)] {
            assert!(contrast_ratio(a, b) >= 3.0, "{a:?} vs {b:?}");
        }
        for label in ["Kael", "720 / 1200", "Solar lance", "Eira"] {
            let rect = required_bounds(ui, required_text(ui, label));
            let bg = image.pixel(rect.x as u32, rect.y as u32).unwrap();
            let peaks = (0..rect.height as u32)
                .flat_map(|y| (0..rect.width as u32).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    contrast_ratio(
                        image.pixel(rect.x as u32 + x, rect.y as u32 + y).unwrap(),
                        bg,
                    ) >= 7.0
                })
                .count();
            assert!(
                peaks >= 8,
                "{label} has only {peaks} high-contrast ink pixels"
            );
        }
    }
    assert_eq!(
        ui.tree
            .resolved_layout_direction(required_text(ui, "720 / 1200")),
        Direction::Ltr
    );
    assert_eq!(health.x > cast.x, rtl);
}

#[test]
fn palettes_and_transfer() {
    for (theme, size, file) in [
        ("desktop", DESKTOP, "g1-obsidian-1080p.png"),
        ("hud_high_contrast", DESKTOP, "g1-high-contrast.png"),
        ("hud_parchment_rpg", DESKTOP, "g1-parchment-rpg.png"),
        ("handheld", HANDHELD, "g1-handheld-720p-rtl.png"),
    ] {
        let mut ui = scene(theme, size, false);
        let image = capture(&ui, size);
        save(&image, file);
        meters(&ui, &image, theme);
        if theme != "desktop" {
            continue;
        }
        let center = |r: Rect| [r.x + r.width * 0.5, r.y + r.height * 0.5];
        let a = center(bounds(&ui, "blade"));
        let target = bounds(&ui, "sealed");
        let b = center(target);
        ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, a));
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, a));
        ui.dispatch(PointerPhase::Move([b[0] - a[0], 0.0]).at(PointerId::Mouse, b));
        ui.pump(Duration::from_millis(16)).unwrap();
        assert!(
            ui.tree
                .pseudo_state(keyed(&ui, "sealed"))
                .contains(PseudoState::INVALID | PseudoState::DRAG_OVER)
        );
        let rejected = capture(&ui, size);
        save(&rejected, "g1-transfer-rejected.png");
        let red = (1..target.width as u32 - 1)
            .filter(|&x| {
                let px = |img: &RgbaImage| img.pixel(target.x as u32 + x, target.y as u32).unwrap();
                let [r, g, _, _] = px(&rejected);
                r.saturating_sub(g) > 40 && different(px(&image), px(&rejected))
            })
            .count();
        assert!(red > 8, "rejection border: {red} red pixels");
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, b));
        parked(&mut ui);
    }
}

#[test]
fn aura_exit_reflows_and_parks() {
    let mut ui = scene("desktop", DESKTOP, false);
    let original = keyed(&ui, "Embers");
    let path = ui.store.path("removed");
    let venom = bounds(&ui, "Venom");
    let timer = required_bounds(&ui, required_text(&ui, "1.7"));
    let mut timer_ink = Vec::new();
    let mut exit_pixels = Vec::new();
    let mut sheet = Vec::new();
    let mut positions = Vec::new();
    for (change, ms) in [
        (None, 0),
        (Some(true), 1),
        (None, 40),
        (Some(false), 1),
        (None, 65),
        (None, 200),
    ] {
        if let Some(removed) = change {
            assert!(ui.store.set(path, removed.into()));
        }
        ui.pump(Duration::from_millis(ms)).unwrap();
        assert_eq!(keyed(&ui, "Embers"), original);
        positions.push(ui.tree.paint_bounds(original).unwrap().x);
        let image = capture(&ui, DESKTOP);
        let gold = |[r, g, b, _]: [u8; 4]| r > g && g.saturating_sub(b) > 55;
        let mut ink = [0; 2];
        for y in timer.y as u32..(timer.y + timer.height) as u32 {
            for x in timer.x as u32..(timer.x + timer.width) as u32 {
                if gold(image.pixel(x, y).unwrap()) {
                    ink[usize::from(x as f32 >= timer.x + timer.width * 0.5)] += 1;
                }
            }
        }
        timer_ink.push(ink);
        // The exit shrinks around the badge center. Count the fading gold timer
        // between the advancing neighbor and the original right edge.
        let mut fading = 0;
        for y in timer.y as u32..(timer.y + timer.height) as u32 {
            for x in (timer.x - 8.0) as u32..(timer.x + timer.width) as u32 {
                let [r, g, b, _] = image.pixel(x, y).unwrap();
                if r > g && g.saturating_sub(b) > 12 {
                    fading += 1;
                }
            }
        }
        exit_pixels.push(fading);
        for y in 36..112 {
            let start = (y * 1920 + 1240) * 4;
            sheet.extend_from_slice(&image.bytes()[start..start + 620 * 4]);
        }
    }
    save(
        &RgbaImage::from_rgba8([620, 76 * 6], sheet).unwrap(),
        "g1-aura-filmstrip.png",
    );
    // The fixed crop must actually contain the departing aura and the moving neighbor.
    eprintln!("aura positions {positions:?}, timer pixels {timer_ink:?}");
    // The exit is still painted on the first removed frame. Both glyphs
    // must be readable again before the reverse transition has finished.
    for side in 0..2 {
        let full = timer_ink[0][side];
        assert!(full >= 5 && timer_ink[1][side] * 2 >= full);
        assert!(timer_ink[4][side] * 2 >= full && timer_ink[5][side] == full);
    }
    assert!(exit_pixels[2] > 8, "exit timer {exit_pixels:?}");
    assert!(positions[4] + bounds(&ui, "Embers").width <= venom.x + 1.0);
    assert!(timer.x + timer.width <= bounds(&ui, "Haste").x);
    assert!((positions[2] - positions[0]).abs() > 2.0);
    assert!((positions[2] - positions[1]).abs() > 2.0);
    assert!((positions[5] - positions[0]).abs() < 0.5);
    parked(&mut ui);
    let mut reduced = scene("desktop", DESKTOP, true);
    let path = reduced.store.path("removed");
    assert!(reduced.store.set(path, true.into()));
    let result = reduced.pump(Duration::ZERO).unwrap();
    assert_eq!(result.wake(), WakeDemand::Parked);
    assert!(
        !reduced
            .tree
            .node_ids()
            .any(|id| reduced.tree.is_exiting_snapshot(id))
    );
    let node = keyed(&reduced, "Embers");
    let end = reduced.tree.paint_bounds(node).unwrap().x;
    assert!(end > positions[0] + 10.0 && end > positions[2] + 1.0);
    parked(&mut reduced);
    assert_eq!(end, reduced.tree.paint_bounds(node).unwrap().x);
}
