use super::*;
use crate::package_fixtures::part;
use fret_core::{PointerButton, input::PointerPhase};

#[test]
fn border_start_text_clearance() {
    let mut renderer = CpuGoldenRenderer::default();
    let mut minimum = u32::MAX;
    let mut cases = 0;
    for (theme, density) in [
        ("studio_dark", "compact"),
        ("studio_light", "studio_standard"),
        ("slate_dark", "studio_comfortable"),
        ("studio_high_contrast", "touch"),
    ] {
        for overridden in [false, true] {
            let src = format!(
                r#"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {{
 col(w: 100vw, h: 100vh, pad: 8dp, bg: $s::StudioTokens.surface.panel) @theme(apply: [s::{theme},s::{density}]) {{
 s::PropertyGroup(label: "Camera") {{
 s::PropertyRowRoot(label: "Exposure", overridden: {overridden}, read_only: true, reason: "Locked") {{
 fill {{ s::PropertyRowControl() {{fill control {{ text("1.25", selectable: true) }} }} }}
 fill actions {{ s::PropertyRowActions(keyframe_state: .Keyed) }}
 }}
 }}
 }}
}}"#
            );
            let module = craft_harness::compile_scene(&src, "override clearance");
            for direction in [Direction::Ltr, Direction::Rtl] {
                for scale in [1.0, 2.0] {
                    let mut ui = SceneBuilder::from_compiled(module.clone(), [480, 230])
                        .direction(direction)
                        .font_scale(scale)
                        .mount();
                    let marker = required_bounds(&ui, part(&ui, "studio_property_row_marker"));
                    let label = required_bounds(&ui, part(&ui, "studio_property_row_label"));
                    let control = part(&ui, "studio_property_row_control");
                    let before = required_bounds(&ui, control);
                    assert_eq!(marker.width, 2.0);
                    let img = renderer.capture(&ui).unwrap().into_image();
                    let y = marker.y as u32 + marker.height as u32 / 2;
                    let left = marker.x.round() as u32;
                    let rtl = direction == Direction::Rtl;
                    let x = |i: u32| if rtl { left - 1 - i } else { left + 2 + i };
                    let bg = img.pixel(if rtl { left + 4 } else { left - 3 }, y).unwrap();
                    for row in marker.y.ceil() as u32..(marker.y + marker.height).floor() as u32 {
                        for col in left..left + 2 {
                            let px = img.pixel(col, row).unwrap();
                            if overridden {
                                let ratio =
                                    contrast_ratio(pixel_luminance(px), pixel_luminance(bg));
                                assert!(ratio >= 3.0, "{theme} {row} marker {ratio}");
                            } else {
                                assert_eq!(px, bg, "residual marker {theme}");
                            }
                        }
                    }
                    let gap = (0..label.width.floor() as u32 - 2)
                        .find(|&i| {
                            (label.y.ceil() as u32..(label.y + label.height).floor() as u32).any(
                                |row| {
                                    let pixel = img.pixel(x(i), row).unwrap();
                                    (0..3).any(|ch| pixel[ch].abs_diff(bg[ch]) > 16)
                                },
                            )
                        })
                        .expect("no glyph ink on logical label side");
                    assert!(gap >= 4, "{theme} {density} {direction:?} {scale}x {gap}px");
                    minimum = minimum.min(gap);
                    ui.dispatch(
                        PointerPhase::Move([0.0; 2])
                            .at(PointerId::Mouse, [label.x + 8.0, label.y + 8.0]),
                    );
                    ui.pump(Duration::from_millis(100)).unwrap();
                    assert_eq!(
                        required_bounds(&ui, control),
                        before,
                        "editor shifted on hover"
                    );
                    cases += 1;
                }
            }
        }
    }
    eprintln!("{cases} marker cases, minimum glyph clearance {minimum}px");
}

fn send(ui: &mut FretTester, phase: PointerPhase, point: [f32; 2]) {
    ui.dispatch(phase.at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
}

#[test]
fn resize_handle_discoverability() {
    let mut renderer = CpuGoldenRenderer::default();
    for theme in ["studio_dark", "studio_light", "studio_high_contrast"] {
        for (axis, orientation, cursor) in [
            (0, "Horizontal", CursorIcon::ColResize),
            (1, "Vertical", CursorIcon::RowResize),
        ] {
            let source = format!(
                r#"@fret(1)
import {{ SplitPanel,StudioTokens,{theme} }} from "@fret_ui/studio"
export component Scene() {{
 state ratio: Number = 0.5
 col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel) @theme(apply: {theme}) {{
 SplitPanel(orientation: .{orientation}, value <=> ratio, reset_ratio: 0.4) {{
 fill first {{ text("Left") }}
 fill second {{ text("Right") }}
 }}
 }}
}}"#
            );
            let mut ui = SceneBuilder::new(&source, [401, 301])
                .high_contrast(theme == "studio_high_contrast")
                .mount();
            let handle = crate::package_fixtures::endpoint(&ui, "handle");
            let bounds = required_bounds(&ui, handle);
            let point = [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height / 2.0,
            ];
            let at = |delta: f32| {
                let mut p = point;
                p[axis] += delta;
                p
            };
            let pixel = |image: &fret_test::golden::RgbaImage, offset: f32| {
                let [x, y] = at(offset);
                image.pixel(x as u32, y as u32).unwrap()
            };
            let rest = renderer.capture(&ui).unwrap().into_image();
            let contrast = contrast_ratio(
                pixel_luminance(pixel(&rest, 0.0)),
                pixel_luminance(pixel(&rest, 8.0)),
            );
            let threshold = if theme == "studio_high_contrast" {
                3.0
            } else {
                1.2
            };
            assert!(contrast >= threshold, "{theme} {orientation} {contrast}");
            let length = [301, 401][axis];
            for row in 1..length - 1 {
                let mut p = point;
                p[1 - axis] = row as f32;
                let px = rest.pixel(p[0] as u32, p[1] as u32).unwrap();
                assert_eq!(px, pixel(&rest, 0.), "interrupted divider at {row}");
                if row % 29 == 1 {
                    for offset in [-4.99, 4.99] {
                        p[axis] = point[axis] + offset;
                        assert_eq!(ui.tree.hit_test(ui.root(), p), Some(handle));
                    }
                }
            }
            key_down(&mut ui, KeyCode::Tab);
            assert_eq!(ui.tree.focused(), Some(handle));
            let focused = renderer.capture(&ui).unwrap().into_image();
            assert!(
                (-5..=5).any(|dx| dx != 0 && pixel(&rest, dx as f32) != pixel(&focused, dx as f32)),
                "missing keyboard outline"
            );
            send(&mut ui, PointerPhase::Move([10.0; 2]), at(-12.0));
            send(&mut ui, PointerPhase::Move([12.0; 2]), point);
            ui.pump(Duration::from_millis(120)).unwrap();
            assert!(ui.tree.pseudo_state(handle).contains(PseudoState::HOVERED));
            assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), cursor);
            let hover = renderer.capture(&ui).unwrap().into_image();
            let down = PointerPhase::Down(PointerButton::Primary);
            let up = PointerPhase::Up(PointerButton::Primary);
            let edge = -4.99;
            send(&mut ui, down, at(edge));
            assert!(ui.tree.pseudo_state(handle).contains(PseudoState::ACTIVE));
            let pressed = renderer.capture(&ui).unwrap().into_image();
            let colors = [&rest, &hover, &pressed].map(|img| pixel(img, 0.0));
            assert!(
                colors
                    .windows(2)
                    .all(
                        |pair| (pixel_luminance(pair[0]) - pixel_luminance(pair[1])).abs() >= 0.025
                    )
                    && colors[0] != colors[2],
                "{colors:?}"
            );
            let position = |ui: &FretTester| {
                let b = required_bounds(ui, handle);
                [b.x, b.y][axis]
            };
            for delta in [15.0, 30.0, 45.0] {
                send(&mut ui, PointerPhase::Move([15.0; 2]), at(edge + delta));
                assert!(
                    (position(&ui) - point[axis] - delta).abs() < 1.1,
                    "drag {delta} => {}",
                    position(&ui)
                );
            }
            send(&mut ui, up, at(edge + 45.0));
            ui.pump(Duration::from_millis(600)).unwrap();
            for _ in 0..2 {
                send(&mut ui, down, at(45.0));
                send(&mut ui, up, at(45.0));
            }
            assert!(
                (position(&ui) - [160.0, 120.0][axis]).abs() < 1.0,
                "reset {}",
                position(&ui)
            );
            eprintln!(
                "{theme} {orientation} {contrast:.2}:1, rest/hover/press {colors:?}, reset {}",
                position(&ui)
            );
        }
    }
}

#[test]
fn reorder_handles_have_visible_identity_and_fit_the_strip() {
    for theme in ["studio_dark", "studio_light", "studio_high_contrast"] {
        let src = format!(
            r#"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {{ col(w:100vw,h:100vh,bg:$s::StudioTokens.surface.panel) @theme(apply:s::{theme}) {{
 s::DockTabBarRoot(default_active:1u64,h:80dp) {{
 fill strip {{ s::DockTabBarStrip() {{s::DockTabBarTab(value:1u64,label:"Document")}} }}
 fill tools {{ s::DockTabBarTools(reorder_tabs:[{{id:1u64,label:"Map"}},{{id:2u64,label:"Sky"}},{{id:3u64,label:"Materials"}},{{id:4u64,label:"Light"}}]) }}
 }}
}}}}"#
        );
        let module = craft_harness::compile_scene(&src, "dock order");
        for width in [260, 640] {
            for direction in [Direction::Ltr, Direction::Rtl] {
                let mut ui = SceneBuilder::from_compiled(module.clone(), [width, 100])
                    .direction(direction)
                    .high_contrast(theme == "studio_high_contrast")
                    .mount();
                let mut renderer = CpuGoldenRenderer::default();
                let rest = renderer.capture(&ui).unwrap().into_image();
                let handles: Vec<_> =
                    crate::package_fixtures::endpoints(&ui, "sortable_handle").collect();
                assert_eq!(handles.len(), 4);
                let strip = required_bounds(&ui, part(&ui, "strip"));
                for &id in &handles {
                    let rect = required_bounds(&ui, id);
                    assert!(
                        rect.height >= 20.
                            && rect.y >= strip.y - 0.5
                            && rect.y + rect.height <= strip.y + strip.height + 0.5,
                        "{rect:?} {strip:?}"
                    );
                }
                let label = required_bounds(&ui, required_text(&ui, "Map"));
                let handle = handles
                    .iter()
                    .copied()
                    .find(|&h| {
                        let b = required_bounds(&ui, h);
                        b.x <= label.x && label.x < b.x + b.width
                    })
                    .unwrap();
                let b = required_bounds(&ui, handle);
                let p = [b.x + b.width * 0.5, b.y + b.height * 0.5];
                assert!(p[0] >= 0. && p[0] < width as f32, "{direction:?} {p:?}");
                assert_eq!(ui.tree.hit_test(ui.root(), p), Some(handle));
                let bg = rest.pixel(p[0] as u32, (b.y + 2.) as u32).unwrap();
                let ink = (b.x.ceil() as u32..(b.x + b.width).floor() as u32)
                    .filter(|&x| {
                        (b.y.ceil() as u32..(b.y + b.height).floor() as u32).any(|y| {
                            contrast_ratio(
                                pixel_luminance(rest.pixel(x, y).unwrap()),
                                pixel_luminance(bg),
                            ) >= 3.
                        })
                    })
                    .count();
                assert!(ink >= 10, "{theme} {direction:?} {ink}");
                send(&mut ui, PointerPhase::Move([1., 0.]), p);
                let hover = renderer.capture(&ui).unwrap().into_image();
                assert_ne!(hover.pixel(p[0] as u32, (b.y + 2.) as u32).unwrap(), bg);
            }
        }
    }
}

#[test]
fn dock_dirty_accessible_name_and_close_affordance_follow_local_direction() {
    let src = r#"@fret(1)
import "@fret_ui/studio" as s
extern dirty: Bool
export component Scene() {col(w:100vw,h:100vh,bg:$s::StudioTokens.surface.frame) @theme(apply:s::studio_dark){
 s::DockTabBarRoot(default_active:1u64,h:80dp){fill strip {s::DockTabBarStrip(){
 s::DockTabBarTab(key:"doc",value:1u64,label:"Sketch",dirty:dirty,closable:true,w:160dp)
 }}}
}}"#;
    let module = craft_harness::compile_scene(src, "dirty tab");
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut store = fret_data::DataStore::new();
        let dirty = store.path("dirty");
        assert!(store.set(dirty, true.into()));
        let mut ui = SceneBuilder::from_compiled(module.clone(), [360, 100])
            .store(store)
            .direction(direction)
            .mount();
        let tab = keyed(&ui, "doc");
        let label = |ui: &FretTester| {
            ui.tree
                .semantic_node(tab)
                .unwrap()
                .label
                .unwrap()
                .to_string()
        };
        assert!(label(&ui).contains("Sketch") && label(&ui) != "Sketch");
        let dot = crate::package_fixtures::endpoint(&ui, "dirty_indicator");
        let b = required_bounds(&ui, dot);
        let close = part(&ui, "close");
        assert_ne!(
            ui.tree.hit_test(ui.root(), [b.x + 3., b.y + 3.]),
            Some(close)
        );
        let orig = required_bounds(&ui, tab);
        let title = required_bounds(&ui, required_text(&ui, "Sketch"));
        assert_eq!(b.x > title.x, direction == Direction::Ltr);
        send(
            &mut ui,
            PointerPhase::Move([5., 0.]),
            [title.x + 2., title.y + 2.],
        );
        let rect = required_bounds(&ui, close);
        assert!(!ui.tree.is_painted(dot));
        assert_eq!(required_bounds(&ui, tab), orig);
        let mut renderer = CpuGoldenRenderer::default();
        let mut sample = |ui: &FretTester| {
            renderer
                .capture(ui)
                .unwrap()
                .image()
                .pixel((rect.x + 4.) as u32, (rect.y + 4.) as u32)
                .unwrap()
        };
        let rest = sample(&ui);
        let pt = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        send(&mut ui, PointerPhase::Move([5., 0.]), pt);
        let hover = sample(&ui);
        send(&mut ui, PointerPhase::Down(PointerButton::Primary), pt);
        let pressed = sample(&ui);
        assert!(
            rest != hover && hover != pressed && rest != pressed,
            "{rest:?} {hover:?} {pressed:?}"
        );
        send(&mut ui, PointerPhase::Up(PointerButton::Primary), pt);
        assert!(ui.store.set(dirty, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(label(&ui), "Sketch");
    }
}

#[test]
fn pool_label_inherits_local_direction_and_suffix_stays_ltr() {
    for (global, local, name) in [
        (Direction::Ltr, Direction::Rtl, "rtl"),
        (Direction::Rtl, Direction::Ltr, "ltr"),
    ] {
        let src = format!(
            r#"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {{col(w:100vw,h:100vh,direction:.{name}){{
 tree_view {{
    col {{
    host_slot(key: "content") @wire(headless::TreeView::Content)
    s::TreeOutlinerViewport(label:"Layer")
    s::TreeOutlinerViewport(label:"Mesh.obj",label_stem:"Mesh",label_suffix:".obj")
    }}
 }}
}}}}"#
        );
        let ui = SceneBuilder::new(&src, [400, 160])
            .direction(global)
            .mount();
        assert_eq!(
            ui.tree
                .resolved_layout_direction(required_text(&ui, "Layer")),
            local
        );
        assert_eq!(
            ui.tree
                .resolved_layout_direction(required_text(&ui, ".obj")),
            Direction::Ltr
        );
    }
}
