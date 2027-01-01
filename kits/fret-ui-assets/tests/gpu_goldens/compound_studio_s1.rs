use crate::{
    capture_gpu,
    craft_harness::{
        SceneBuilder, contrast_ratio, key_down, keyed, pixel_luminance, required_bounds,
        required_text,
    },
    package_fixtures::{part, parts},
};
use fret_core::{
    KeyCode, PointerButton, PointerId, PseudoState, WakeDemand, input::PointerPhase,
    layout::Direction,
};
use fret_test::{FretTester, golden::RgbaImage};
use std::{path::PathBuf, time::Duration};

fn save(image: &RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P86_S1_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        image.save_png(&dir.join(name)).unwrap();
    }
}

fn capture(ui: &FretTester, size: [u32; 2]) -> RgbaImage {
    let c = capture_gpu(ui, size).unwrap();
    eprintln!(
        "{} {:?} {:?}",
        c.adapter.name, c.adapter.backend, c.adapter.device_type
    );
    c.image
}

#[test]
fn workbench_palettes_and_narrow_inspector() {
    let story =
        include_str!("../../assets/fret-ui-stories/src/studio/compound_scene_workbench.fret")
            .replace("@story(\"studio.compound-scene-workbench\")", "");
    for (theme, filename) in [
        ("studio_dark", "s1-studio-dark.png"),
        ("studio_light", "s1-studio-light.png"),
        ("studio_high_contrast", "s1-high-contrast.png"),
        ("studio_dark", "s1-narrow-260dp-rtl.png"),
    ] {
        let narrow = filename.contains("narrow");
        let hc = theme == "studio_high_contrast";
        let size = if narrow { [260, 960] } else { [1440, 960] };
        let story = if narrow {
            story
                .replace("Position X", "Déplacement X")
                .replace("Period", "Durée totale")
        } else {
            story.clone()
        };
        let source = format!(
            "{story}\nexport component Scene() {{ col(w: 100vw, h: 100vh) @theme(apply: studio::{theme}) {{ Story() }} }}"
        );
        let mut ui = SceneBuilder::new(&source, size)
            .direction(if narrow {
                Direction::Rtl
            } else {
                Direction::Ltr
            })
            .font_scale(if narrow { 2.0 } else { 1.0 })
            .high_contrast(hc)
            .mount();
        ui.pump(Duration::from_millis(300)).unwrap();
        let img = capture(&ui, size);
        save(&img, filename);
        let mut clearance = u32::MAX;
        let markers: Vec<_> = parts(&ui, "studio_property_row_marker")
            .filter(|&id| ui.tree.is_painted(id))
            .collect();
        assert_eq!(markers.len(), 10);
        for marker in markers {
            let b = required_bounds(&ui, marker);
            let left = b.x.round() as u32;
            let bg = img
                .pixel(
                    if narrow { left + 4 } else { left - 3 },
                    (b.y + b.height * 0.5) as u32,
                )
                .unwrap();
            for y in b.y.ceil() as u32..(b.y + b.height).floor() as u32 {
                for x in left..left + 2 {
                    assert!(
                        contrast_ratio(
                            pixel_luminance(img.pixel(x, y).unwrap()),
                            pixel_luminance(bg)
                        ) >= 3.,
                        "{filename} marker {x} {y}"
                    );
                }
            }
            let gap = (0..116)
                .find(|&i| {
                    let x = if narrow { left - 1 - i } else { left + 2 + i };
                    (b.y.ceil() as u32..(b.y + b.height).floor() as u32).any(|y| {
                        let px = img.pixel(x, y).unwrap();
                        (0..3).any(|ch| px[ch].abs_diff(bg[ch]) > 16)
                    })
                })
                .expect("missing property label ink");
            clearance = clearance.min(gap);
        }
        eprintln!("{filename} minimum GPU marker clearance {clearance}px");
        assert!(clearance >= 4);
        let title = required_bounds(&ui, required_text(&ui, "Inspector"));
        let exposure = required_bounds(&ui, required_text(&ui, "Exposure"));
        assert!(
            exposure.y > title.y
                && exposure.x >= 0.0
                && exposure.x + exposure.width <= size[0] as f32 + 0.5,
            "{filename} {title:?} {exposure:?}"
        );
        if narrow {
            let last = required_bounds(&ui, required_text(&ui, "Durée totale"));
            let long = required_bounds(&ui, required_text(&ui, "Déplacement X"));
            assert!(long.x >= 0. && long.x + long.width <= 260. && last.y + last.height < 960.);
            let mut bottom = 0.0_f32;
            for id in parts(&ui, "studio_property_row_control").filter(|&id| ui.tree.is_painted(id))
            {
                let b = required_bounds(&ui, id);
                assert!(
                    b.x >= 0. && b.x + b.width <= 260. && b.y + b.height <= 960. && b.width >= 96.
                );
                bottom = bottom.max(b.y);
                let target = ui
                    .tree
                    .hit_test(ui.root(), [b.x + b.width * 0.5, b.y + b.height * 0.5])
                    .unwrap();
                let mut node = Some(target);
                let mut numeric = false;
                while let Some(n) = node {
                    if ui.tree.resolved_layout_direction(n) == Direction::Ltr {
                        numeric = true;
                        break;
                    }
                    if n == id {
                        break;
                    }
                    node = ui.tree.parent(n);
                }
                assert!(numeric, "numeric field should preserve LTR {b:?}");
            }
            assert!(bottom > last.y);
            let next = required_bounds(&ui, required_text(&ui, "Roughness"));
            assert!(
                parts(&ui, "studio_property_row_control").any(|id| {
                    let b = required_bounds(&ui, id);
                    b.y >= exposure.y + exposure.height
                        && b.y + b.height <= next.y
                        && b.width >= 96.0
                }),
                "expected a separate editor below {exposure:?}"
            );
            assert!(
                title.x + title.width / 2.0 > 130.0,
                "RTL inspector title {title:?}"
            );
        } else {
            let tabs = required_bounds(&ui, part(&ui, "strip"));
            assert!(
                tabs.x > 200.0 && tabs.x < exposure.x && tabs.width > 120.0,
                "{tabs:?}"
            );
            if hc {
                let lum = |x, y| pixel_luminance(img.pixel(x, y).unwrap());
                let background = lum(title.x as u32, (title.y - 3.0) as u32);
                let ink = (title.y as u32..(title.y + title.height) as u32)
                    .flat_map(|y| {
                        (title.x as u32..(title.x + title.width) as u32).map(move |x| lum(x, y))
                    })
                    .fold(0.0, f32::max);
                let text = contrast_ratio(ink, background);
                let divider = contrast_ratio(lum(44, 120), lum(42, 120));
                eprintln!("HC text {text:.2}:1, pane divider {divider:.2}:1");
                assert!(text >= 7.0 && divider >= 3.0);
                key_down(&mut ui, KeyCode::Tab);
                ui.pump(Duration::from_millis(16)).unwrap();
                let focus = ui.tree.focused().unwrap();
                assert!(
                    ui.tree
                        .pseudo_state(focus)
                        .contains(PseudoState::FOCUS_VISIBLE)
                );
                let b = required_bounds(&ui, focus);
                let focused = capture(&ui, size);
                let diff = |first: &RgbaImage, second: &RgbaImage| {
                    ((b.y - 4.) as u32..(b.y + b.height + 4.) as u32)
                        .map(|y| {
                            ((b.x - 4.) as u32..(b.x + b.width + 4.) as u32)
                                .filter(|&x| first.pixel(x, y) != second.pixel(x, y))
                                .count()
                        })
                        .sum::<usize>()
                };
                assert!(diff(&img, &focused) > 10);
                key_down(&mut ui, KeyCode::Enter);
                ui.pump(Duration::from_millis(16)).unwrap();
                let opened = capture(&ui, size);
                assert!(diff(&focused, &opened) > 10);
            }
        }
    }
}

#[test]
fn middle_tab_pop_layout_reflow_and_idle() {
    const SIZE: [u32; 2] = [440, 72];
    let source = r#"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {
 state tabs: List<String> = ["Scene", "Material", "Camera"]
 col(w: 440px, h: 72px, pad: 8dp, bg: $s::StudioTokens.surface.panel, color: $s::StudioTokens.text.primary, text_style: $s::StudioTokens.font.body) @theme(apply: s::studio_dark) {
 s::DockTabBarRoot(default_active: "Camera", h: 52dp) {
 on close(k) => { if k == "Material" {set tabs = ["Scene", "Camera"]} }
 fill strip {s::DockTabBarStrip() {
 for name in tabs key name {
 s::DockTabBarTab(value: name, label: name, closable: name == "Material", w: 128dp) {
 fill close {s::DockTabBarClose(key: "close", value: name, label: name)}
 }
 }
 }}
 }
 }
}"#;
    let mut ui = SceneBuilder::new(source, SIZE)
        .reduced_motion(false)
        .mount();
    ui.pump_until_settled().unwrap();
    let departing = required_text(&ui, "Material");
    let camera = required_text(&ui, "Camera");
    let initial_x = required_bounds(&ui, camera).x;
    let mut frames = Vec::new();
    let mut xs = Vec::new();
    for (index, dt) in [0, 0, 16, 32, 64, 400].into_iter().enumerate() {
        if index == 1 {
            let close = required_bounds(&ui, keyed(&ui, "close"));
            let pt = [close.x + close.width / 2.0, close.y + close.height / 2.0];
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                ui.dispatch(phase.at(PointerId::Mouse, pt));
            }
        }
        ui.tree.admit_anim_frame_requests(ui.root());
        ui.pump(Duration::from_millis(dt)).unwrap();
        let img = capture(&ui, SIZE);
        if index == 1 {
            assert!(ui.tree.is_exiting_snapshot(departing));
            // FLIP commits the layout target immediately while paint starts at the old position.
            assert_eq!(ui.tree.bounds(camera).unwrap().x, initial_x - 128.0);
            assert_eq!(required_bounds(&ui, camera).x, initial_x);
        }
        // Follow the leading edge of the selected tab's blue underline in the rendered image.
        let x = (0..SIZE[0])
            .find(|&x| {
                (0..SIZE[1]).any(|y| {
                    let [r, _, b, _] = img.pixel(x, y).unwrap();
                    b > 140 && b.saturating_sub(r) > 45
                })
            })
            .unwrap_or(SIZE[0]);
        xs.push(x);
        frames.push(img);
    }
    let mut rgba = Vec::new();
    for img in &frames {
        rgba.extend_from_slice(img.bytes());
    }
    let film = RgbaImage::from_rgba8([SIZE[0], 6 * SIZE[1]], rgba).unwrap();
    save(&film, "s1-dock-tab-reflow-filmstrip.png");
    eprintln!("Camera underline x {xs:?}");
    assert!(xs.iter().all(|&x| x < SIZE[0]), "missing underline {xs:?}");
    assert_eq!(xs[0].checked_sub(xs[5]), Some(128));
    assert!(
        xs[1..5].iter().any(|&x| x > xs[5] && x < xs[0]),
        "missing intermediate reflow {xs:?}"
    );
    ui.pump_until_settled().unwrap();
    ui.tree.admit_anim_frame_requests(ui.root());
    assert_eq!(
        ui.pump(Duration::from_millis(16)).unwrap().wake(),
        WakeDemand::Parked
    );
}
