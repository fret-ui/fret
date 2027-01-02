use std::time::Duration;

use fret_core::{PseudoState, WakeDemand, layout::Direction, semantics::SemanticsRole};
use fret_data::DataStore;
use fret_render::{BlendMode, DrawCmd, Rect};
use fret_test::{Finder, FretTester, golden::CpuGoldenRenderer};

use crate::{
    craft_harness::{
        SceneBuilder, color_contrast, keyed, luminance, only, pixel_luminance, required_bounds,
    },
    package_fixtures::part,
};

fn masks(ui: &FretTester) -> usize {
    ui.draw_list()
        .commands()
        .iter()
        .filter(|command| {
            matches!(
                command,
                DrawCmd::PushLayer {
                    blend_mode: BlendMode::DstIn,
                    ..
                }
            )
        })
        .count()
}

#[test]
fn scroll_edge_fades_follow_logical_edges_and_leave_chrome_outside_the_mask() {
    const SOURCE: &str = r#"@fret(1)
import { ScrollArea, light, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(size: 100%, pad: 12px, bg: #172039) @theme(apply: PALETTE) {
        ScrollArea(w: 192px, h: 96px, orientation: .AXIS, visibility: .always) {
            frame(w: CONTENT_W, h: CONTENT_H, bg: #e6c76a)
        }
    }
}
"#;
    for (axis, orientation, direction) in [
        (1, "Vertical", Direction::Ltr),
        (1, "Vertical", Direction::Rtl),
        (0, "Horizontal", Direction::Ltr),
        (0, "Horizontal", Direction::Rtl),
    ] {
        for (overflow, theme, env_contrast) in [
            (true, "light", false),
            (false, "light", false),
            (true, "high_contrast", false),
            (true, "light", true),
        ] {
            let source = SOURCE
                .replace("PALETTE", theme)
                .replace("AXIS", orientation)
                .replace(
                    "CONTENT_W",
                    if overflow && axis == 0 {
                        "480px"
                    } else {
                        "192px"
                    },
                )
                .replace(
                    "CONTENT_H",
                    if overflow && axis == 1 {
                        "260px"
                    } else {
                        "96px"
                    },
                );
            let mut ui = SceneBuilder::new(&source, [224, 128])
                .direction(direction)
                .high_contrast(env_contrast)
                .mount();
            let viewport = part(&ui, "viewport");
            let limit = ui.tree.scroll_limit(viewport);
            assert_eq!(
                limit[axis].abs() > 0.0,
                overflow,
                "{orientation} {direction:?} {limit:?}"
            );
            let masked = overflow && theme == "light" && !env_contrast;
            assert_eq!(masks(&ui), usize::from(masked));
            let view = required_bounds(&ui, viewport);
            let mut renderer = CpuGoldenRenderer::default();
            let mut samples = Vec::new();
            for fraction in [0.0, 0.05, 0.5, 1.0] {
                let _ = ui
                    .tree
                    .set_scroll_offset(viewport, limit.map(|value| value * fraction));
                ui.pump(Duration::ZERO).unwrap();
                let image = renderer.capture(&ui).unwrap().into_image();
                let pixel = |t: f32| {
                    let point = if axis == 1 {
                        [view.x + view.width * 0.5, view.y + t * view.height]
                    } else {
                        let t = if direction == Direction::Rtl {
                            1.0 - t
                        } else {
                            t
                        };
                        [view.x + t * view.width, view.y + view.height * 0.5]
                    };
                    image.pixel(point[0] as u32, point[1] as u32).unwrap()[0]
                };
                samples.push([pixel(0.02), pixel(0.5), pixel(0.98)]);
            }
            let [start, near_start, middle, end] = samples.try_into().unwrap();
            let ink = 230u8;
            if masked {
                assert_eq!([start[0], start[1], middle[1], end[1], end[2]], [ink; 5]);
                assert!(
                    start[2] + 30 < ink && end[0] + 30 < ink,
                    "{start:?} {end:?}"
                );
                assert!(middle[0] + 30 < ink && middle[2] + 30 < ink, "{middle:?}");
                assert!(start[0] > near_start[0] && near_start[0] > middle[0]);
            } else {
                assert_eq!([start, near_start, middle, end], [[ink; 3]; 4]);
            }
            let track = part(
                &ui,
                if axis == 0 {
                    "horizontal_track"
                } else {
                    "vertical_track"
                },
            );
            let chrome = ui.tree.parent(track).unwrap();
            assert_eq!(ui.tree.parent(viewport), Some(chrome));
            if !overflow {
                assert!(!ui.tree.is_painted(track));
                continue;
            }
            let before_focus = renderer.capture(&ui).unwrap().into_image();
            let track_bounds = required_bounds(&ui, track);
            assert!(ui.tree.portal_host(track).is_none());
            let thumb = part(
                &ui,
                if axis == 1 {
                    "vertical_thumb"
                } else {
                    "horizontal_thumb"
                },
            );
            let rect = required_bounds(&ui, thumb);
            let center = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
            let mut tip = center;
            let ends = axis_edges(rect, axis);
            tip[axis] = if axis == 0 && direction == Direction::Rtl {
                ends[0] + 5.0
            } else {
                ends[1] - 5.0
            };
            let sample = |[x, y]: [f32; 2]| before_focus.pixel(x as u32, y as u32).unwrap();
            assert_eq!(sample(tip), sample(center));
            assert!(
                (pixel_luminance(sample(tip))
                    - luminance(ui.tree.style(thumb).unwrap().background))
                .abs()
                    < 0.005
            );
            if axis == 1 && direction == Direction::Rtl {
                close_edges([track_bounds.x, track_bounds.y], [view.x, view.y]);
            } else if axis == 1 {
                close_edges(
                    [track_bounds.x + track_bounds.width, track_bounds.y],
                    [view.x + view.width, view.y],
                );
            } else {
                close_edges(
                    [track_bounds.x, track_bounds.y + track_bounds.height],
                    [view.x, view.y + view.height],
                );
            }
            super::key_down(&mut ui, fret_core::KeyCode::Tab);
            assert_eq!(ui.tree.focused(), Some(viewport), "{orientation} {theme}");
            assert!(
                ui.tree
                    .pseudo_state(viewport)
                    .contains(PseudoState::FOCUS_VISIBLE)
            );
            let ring = keyed(&ui, "scroll_area_viewport");
            assert_eq!(ui.tree.parent(ring), Some(chrome));
            assert_eq!(
                ui.tree.style(ring).unwrap().decoration.unwrap().ring_width,
                2.0
            );
            let focused = renderer.capture(&ui).unwrap().into_image();
            let x = (view.x + view.width * 0.5) as u32;
            let y = view.y as u32;
            assert_ne!(focused.pixel(x, y), before_focus.pixel(x, y));
        }
    }
}

#[test]
fn studio_scroll_area_ring_follows_the_viewport_only() {
    const SOURCE: &str = r#"@fret(1)
import { StudioScrollArea } from "@fret_ui/studio"
export component Scene() {
    StudioScrollArea(w: 200dp, h: 100dp) {
        CONTENT
    }
}"#;
    let content = r#"button(key: "child", h: 32dp, w: 120dp, a11y_label: "Select") {
            when .focus_visible { outline: { width: 2dp, offset: -2dp, color: #3388ff } }
        }
        frame(h: 200dp)"#;
    let custom = format!(
        r#"fill viewport {{
        scroll_view(size: 100%, axis: .y) @wire(headless::ScrollArea::Viewport) {{
            col(w: 100%, h: .fit) {{ {content} }}
        }}
    }}"#
    );
    for body in [content, custom.as_str()] {
        let mut ui = SceneBuilder::new(&SOURCE.replace("CONTENT", body), [220, 120]).mount();
        let viewport = part(&ui, "viewport");
        assert!(ui.tree.scroll_limit(viewport)[1] > 0., "{body}");
        let child = keyed(&ui, "child");
        let has_ring = |ui: &FretTester, node| {
            ui.tree
                .style(node)
                .unwrap()
                .decoration
                .is_some_and(|d| d.ring_width > 0.)
        };
        let mut renderer = CpuGoldenRenderer::default();
        let before = renderer.capture(&ui).unwrap().into_image();
        super::key_down(&mut ui, fret_core::KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(viewport));
        assert!(
            ui.tree
                .pseudo_state(viewport)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        assert!(has_ring(&ui, viewport) && !has_ring(&ui, child), "{body}");
        let direct = renderer.capture(&ui).unwrap().into_image();
        assert_ne!(direct.pixel(150, 0), before.pixel(150, 0));

        let second = fret_core::SeatId(1);
        ui.tree
            .record_active_input_device(second, fret_core::ActiveInputDevice::Keyboard);
        assert!(ui.tree.navigate_focus_for_seat(ui.root(), second, child));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(viewport));
        assert_eq!(ui.tree.focused_for_seat(second), Some(child));
        assert!(has_ring(&ui, viewport) && has_ring(&ui, child));
        let both = renderer.capture(&ui).unwrap().into_image();
        assert_eq!(both.pixel(150, 0), direct.pixel(150, 0));

        ui.tree.clear_focus_for_seat(second);
        super::key_down(&mut ui, fret_core::KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(child));
        assert!(
            ui.tree
                .pseudo_state(child)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        assert!(!has_ring(&ui, viewport) && has_ring(&ui, child));
        let inner = renderer.capture(&ui).unwrap().into_image();
        assert_eq!(inner.pixel(150, 0), before.pixel(150, 0));
    }
}

#[test]
fn studio_scroll_area_preserves_the_custom_viewport_and_its_chrome() {
    const SOURCE: &str = r#"@fret(1)
import { StudioScrollArea, studio_dark, studio_high_contrast } from "@fret_ui/studio"
export component Scene() {
    col(size: 100%, pad: 12px) @theme(apply: PALETTE) {
        StudioScrollArea(w: 192px, h: 96px, visibility: .always) {
            fill viewport {
                scroll_view(key: "custom_viewport", size: 100%, axis: .y) WIRE {
                    frame(w: 100%, h: 240px, bg: #e6c76a)
                }
            }
        }
    }
}
"#;
    for (theme, wire) in ["studio_dark", "studio_high_contrast"]
        .into_iter()
        .flat_map(|theme| ["", "@wire(headless::ScrollArea::Viewport)"].map(|wire| (theme, wire)))
    {
        let source = SOURCE.replace("PALETTE", theme).replace("WIRE", wire);
        let mut ui = SceneBuilder::new(&source, [220, 124]).mount();
        let viewport = keyed(&ui, "custom_viewport");
        assert_eq!(part(&ui, "viewport"), viewport);
        assert_eq!(masks(&ui), usize::from(theme == "studio_dark"));
        let thumb = part(&ui, "vertical_thumb");
        let start = required_bounds(&ui, thumb);
        let limit = ui.tree.scroll_limit(viewport);
        assert_eq!(limit, [0.0, 144.0]);
        assert!(ui.tree.set_scroll_offset(viewport, limit));
        ui.pump(Duration::ZERO).unwrap();
        let end = required_bounds(&ui, thumb);
        assert_eq!(start.x, end.x);
        assert!(end.y > start.y);
        let track = required_bounds(&ui, part(&ui, "vertical_track"));
        close_edges(
            [end.y + end.height, track.x + track.width],
            [track.y + track.height, 204.0],
        );
        super::key_down(&mut ui, fret_core::KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(viewport));
        assert!(
            ui.tree
                .style(viewport)
                .unwrap()
                .decoration
                .unwrap()
                .ring_width
                >= 2.0
        );
    }
}

#[test]
fn two_axis_tracks_reserve_the_logical_end_corner_in_both_registries() {
    for (name, package) in [("ScrollArea", "app"), ("StudioScrollArea", "studio")] {
        let source = format!(
            r#"@fret(1)
import {{ {name} }} from "@fret_ui/{package}"
export component Scene() {{
    col(size: 100%, pad: 12px) {{
        {name}(w: 192px, h: 96px, orientation: .Both, visibility: .always) {{
            frame(w: 480px, h: 260px, bg: #e6c76a)
        }}
    }}
}}
"#
        );
        for direction in [Direction::Ltr, Direction::Rtl] {
            let ui = SceneBuilder::new(&source, [224, 128])
                .direction(direction)
                .mount();
            let view = required_bounds(&ui, part(&ui, "viewport"));
            let v = required_bounds(&ui, part(&ui, "vertical_track"));
            let h = required_bounds(&ui, part(&ui, "horizontal_track"));
            let [left, right] = axis_edges(view, 0);
            let bottom = view.y + view.height;
            let rtl = direction == Direction::Rtl;
            close_edges(axis_edges(v, 1), [view.y, bottom - h.height]);
            close_edges(axis_edges(h, 1), [bottom - h.height, bottom]);
            close_edges(
                axis_edges(v, 0),
                if rtl {
                    [left, left + v.width]
                } else {
                    [right - v.width, right]
                },
            );
            close_edges(
                axis_edges(h, 0),
                if rtl {
                    [left + v.width, right]
                } else {
                    [left, right - v.width]
                },
            );
        }
    }
}

fn axis_edges(rect: Rect, axis: usize) -> [f32; 2] {
    if axis == 0 {
        [rect.x, rect.x + rect.width]
    } else {
        [rect.y, rect.y + rect.height]
    }
}

fn close_edges(actual: [f32; 2], expected: [f32; 2]) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!((actual - expected).abs() < 0.75, "{actual} != {expected}");
    }
}

#[test]
fn scrolling_tabs_keep_the_indicator_in_tab_coordinates_during_paint_flip() {
    const SOURCE: &str = r#"@fret(1)
import { Tabs, AppTokens, light, dark, high_contrast } from "@fret_ui/app"
extern readonly selection: RowKey? = "tab.selection"
export component Scene() {
    col(key: "paper", size: 100%, pad: 12px, bg: $AppTokens.surface.base) @theme(apply: PALETTE) {
        Tabs(variant: .Underline, w: 228px, orientation: .AXIS, selected: selection, items: [
            { id: 1u64, label: "Overview" }, { id: 2u64, label: "Activity" },
            { id: 3u64, label: "Permissions" }, { id: 4u64, label: "Settings" },
            { id: 5u64, label: "Billing" },
        ])
    }
}
"#;
    for (axis, orientation) in [(0, "Horizontal"), (1, "Vertical")] {
        for theme in ["light", "dark", "high_contrast"] {
            let mut store = DataStore::new();
            let path = store.path("tab.selection");
            assert!(store.set(path, 1u64.into()));
            let mut ui = SceneBuilder::new(
                &SOURCE
                    .replace("AXIS", orientation)
                    .replace("PALETTE", theme),
                [252, 180],
            )
            .store(store)
            .reduced_motion(false)
            .mount();
            let viewport = part(&ui, "strip");
            let indicator = part(&ui, "indicator");
            let headers = ["Overview", "Activity"].map(|label| {
                only(
                    &ui,
                    Finder::Role(SemanticsRole::Tab).and(Finder::Label(label)),
                )
            });
            let widths = headers.map(|node| ui.tree.bounds(node).unwrap().width);
            let paint =
                |ui: &FretTester, node| axis_edges(ui.tree.paint_bounds(node).unwrap(), axis);
            assert!(
                ui.tree.scroll_limit(viewport)[axis] > 20.0,
                "{orientation} {theme}"
            );
            assert_eq!(masks(&ui), usize::from(theme != "high_contrast"));
            assert!(
                color_contrast(
                    ui.tree.style(indicator).unwrap().background,
                    ui.tree.style(keyed(&ui, "paper")).unwrap().background
                ) >= 4.5,
                "{orientation} {theme}"
            );
            close_edges(paint(&ui, indicator), paint(&ui, headers[0]));
            let offset = |pixels| {
                if axis == 0 {
                    [pixels, 0.0]
                } else {
                    [0.0, pixels]
                }
            };
            assert!(ui.tree.set_scroll_offset(viewport, offset(10.0)));
            ui.pump(Duration::ZERO).unwrap();
            let from = paint(&ui, headers[0]);
            close_edges(paint(&ui, indicator), from);
            assert!(ui.store.set(path, 2u64.into()));
            let frame = ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.shared_element_key(indicator), None);
            assert_eq!(ui.tree.flip_state(indicator), None);
            assert!(
                ui.tree
                    .pseudo_state(headers[1])
                    .contains(PseudoState::SELECTED)
            );
            let to = paint(&ui, headers[1]);
            close_edges(
                axis_edges(ui.tree.bounds(indicator).unwrap(), axis),
                axis_edges(ui.tree.bounds(headers[1]).unwrap(), axis),
            );
            if theme == "high_contrast" {
                assert!(!frame.motion_busy());
                close_edges(paint(&ui, indicator), to);
                continue;
            }
            assert!(frame.motion_busy());
            close_edges(paint(&ui, indicator), from);

            ui.pump(Duration::from_millis(80)).unwrap();
            let mid = paint(&ui, indicator);
            assert!(
                from[0] < mid[0] && mid[0] < to[0],
                "{orientation} {from:?} {mid:?} {to:?}"
            );
            let before_scroll = ui.tree.scroll_offset(viewport)[axis];
            assert!(
                ui.tree
                    .set_scroll_offset(viewport, offset(before_scroll + 8.0))
            );
            ui.pump(Duration::ZERO).unwrap();
            close_edges(paint(&ui, indicator), mid.map(|edge| edge - 8.0));
            ui.pump(Duration::from_millis(100)).unwrap();
            close_edges(paint(&ui, indicator), paint(&ui, headers[1]));
            assert_eq!(
                headers.map(|node| ui.tree.bounds(node).unwrap().width),
                widths
            );
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);
            super::key_down(&mut ui, fret_core::KeyCode::Tab);
            assert_eq!(ui.tree.focused(), Some(headers[1]));
            assert!(
                ui.tree
                    .pseudo_state(headers[1])
                    .contains(PseudoState::FOCUS_VISIBLE)
            );
            assert_eq!(masks(&ui), 0);
            assert!(
                ui.tree
                    .style(headers[1])
                    .unwrap()
                    .decoration
                    .unwrap()
                    .ring_width
                    >= 2.0
            );
            ui.click(&Finder::Id(headers[1]), true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(masks(&ui), usize::from(theme != "high_contrast"));
        }
    }
}

#[test]
fn segmented_selection_flip_hands_off_in_each_instance_and_parks_after_settling() {
    const SOURCE: &str = r#"@fret(1)
import { SegmentedControl, ChoiceItem, AppTokens, light, dark, high_contrast } from "@fret_ui/app"
extern selection: RowKey? = "segment.selection"
export component Scene() {
    let items: List<ChoiceItem> = [{ id: 1u64, label: "List" }, { id: 2u64, label: "Grid" }]
    col(size: 100%, pad: 12px, gap: 12px, bg: $AppTokens.surface.base) @theme(apply: PALETTE) {
        SegmentedControl(key: "controlled", items: items, selected <=> selection)
        SegmentedControl(key: "uncontrolled", items: items)
    }
}
"#;
    for theme in ["light", "dark", "high_contrast"] {
        for reduced_motion in [false, true] {
            let mut store = DataStore::new();
            let path = store.path("segment.selection");
            assert!(store.set(path, 1u64.into()));
            let mut ui = SceneBuilder::new(&SOURCE.replace("PALETTE", theme), [280, 154])
                .store(store)
                .reduced_motion(reduced_motion)
                .mount();
            let [controlled, uncontrolled] =
                ["controlled", "uncontrolled"].map(|key| keyed(&ui, key));
            let markers = |ui: &FretTester, parent| {
                ui.tree
                    .node_ids()
                    .filter(|&node| {
                        ui.tree.key(node) == Some("segment_selection")
                            && ui.tree.is_painted(node)
                            && ui.tree.parent(node).and_then(|item| ui.tree.parent(item))
                                == Some(parent)
                    })
                    .collect::<Vec<_>>()
            };
            let selected = |ui: &FretTester, parent| {
                let [marker] = markers(ui, parent)
                    .try_into()
                    .expect("one visible selection mark");
                marker
            };
            let first = selected(&ui, controlled);
            let paint = |ui: &FretTester, node| ui.tree.paint_bounds(node).unwrap();
            let resting = paint(&ui, first);
            assert_eq!(ui.tree.flip_state(first), None);
            let parent_bg = ui
                .tree
                .style(ui.tree.parent(first).unwrap())
                .unwrap()
                .background;
            assert!(
                color_contrast(
                    ui.tree
                        .style(ui.tree.parent(first).unwrap())
                        .unwrap()
                        .text_color,
                    parent_bg
                ) >= 4.5,
                "{theme}"
            );
            let item = |ui: &FretTester, parent, label| {
                ui.find_all(&Finder::Role(SemanticsRole::RadioButton).and(Finder::Label(label)))
                    .into_iter()
                    .find(|&node| ui.tree.parent(node) == Some(parent))
                    .unwrap()
            };
            ui.click(&Finder::Id(item(&ui, uncontrolled, "List")), true)
                .unwrap();
            ui.pump(Duration::ZERO).unwrap();
            let sibling = selected(&ui, uncontrolled);
            let sibling_before = paint(&ui, sibling);
            let key = ui.tree.shared_element_key(first);
            let snap = reduced_motion || theme == "high_contrast";
            if !snap {
                assert!(key.is_some());
                assert_ne!(ui.tree.shared_element_key(sibling), key);
            }
            assert_eq!(ui.tree.flip_state(sibling), None);

            assert!(ui.store.set(path, 2u64.into()));
            ui.pump(Duration::ZERO).unwrap();
            let next = selected(&ui, controlled);
            assert_ne!(next, first);
            assert_eq!(paint(&ui, sibling), sibling_before);
            let target = ui.tree.bounds(next).unwrap();
            if snap {
                assert_eq!(ui.tree.flip_state(next), None);
                close_edges(axis_edges(paint(&ui, next), 0), axis_edges(target, 0));
            } else {
                assert_eq!(ui.tree.shared_element_key(next), key);
                assert!(ui.tree.flip_state(next).is_some());
                close_edges(axis_edges(paint(&ui, next), 0), axis_edges(resting, 0));
                ui.pump(Duration::from_millis(64)).unwrap();
                let x = paint(&ui, next).x;
                assert!(resting.x < x && x < target.x, "{resting:?} {x} {target:?}");
            }
            ui.pump(Duration::from_millis(200)).unwrap();
            close_edges(axis_edges(paint(&ui, next), 0), axis_edges(target, 0));
            assert_eq!(ui.tree.flip_state(next), None);
            // FretTester presents directly, so admit the controller's redraw as a host would.
            ui.tree.admit_anim_frame_requests(ui.root());
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);

            ui.click(&Finder::Id(item(&ui, uncontrolled, "Grid")), true)
                .unwrap();
            ui.pump(Duration::ZERO).unwrap();
            let sibling_next = selected(&ui, uncontrolled);
            let sibling_target = ui.tree.bounds(sibling_next).unwrap();
            assert_ne!(sibling, sibling_next);
            assert_eq!(ui.tree.flip_state(sibling_next).is_some(), !snap);
            if snap {
                close_edges(
                    axis_edges(paint(&ui, sibling_next), 0),
                    axis_edges(sibling_target, 0),
                );
            } else {
                close_edges(
                    axis_edges(paint(&ui, sibling_next), 0),
                    axis_edges(sibling_before, 0),
                );
                ui.pump(Duration::from_millis(64)).unwrap();
                let x = paint(&ui, sibling_next).x;
                assert!(sibling_before.x < x && x < sibling_target.x);
            }
            ui.pump(Duration::from_millis(200)).unwrap();
            close_edges(
                axis_edges(paint(&ui, sibling_next), 0),
                axis_edges(sibling_target, 0),
            );
            assert_eq!(ui.store.get(path), Some(&2u64.into()));
            close_edges(axis_edges(paint(&ui, next), 0), axis_edges(target, 0));
            assert_eq!(ui.tree.flip_state(sibling_next), None);
            ui.tree.admit_anim_frame_requests(ui.root());
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);
        }
    }
}

#[test]
fn registry_scroll_bounce_passes_through_and_null_restores_core_defaults() {
    let mut store = DataStore::new();
    let override_path = store.path("bounce.override");
    let draft = store.path("chat.draft");
    assert!(store.set(override_path, false.into()));
    assert!(store.set(draft, "".into()));
    let mut ui = SceneBuilder::new(r#"@fret(1)
import "@fret_ui/app" as app
import "@fret_ui/studio" as studio
import "@fret_ui/hud_recipes" as hud
extern readonly override_bounce: Bool = "bounce.override"
extern draft: String = "chat.draft"
export component Scene() {
    let config: app::ScrollBounce? = override_bounce ? {
        enabled: false, resistance: 0.45, max_overscroll: 24px, response: 32.0, damping: 0.8
    } : null
    let chat_config: hud::ScrollBounce? = override_bounce ? {
        enabled: false, resistance: 0.45, max_overscroll: 24px, response: 32.0, damping: 0.8
    } : null
    col(size: 100%, gap: 8px) {
        app::ScrollArea(w: 180px, h: 70px, scroll_bounce: config) { frame(h: 200px) }
        studio::StudioScrollArea(w: 180px, h: 70px, scroll_bounce: config) { frame(h: 200px) }
        studio::StudioScrollArea(w: override_bounce ? 212px : 180px, h: override_bounce ? 88px : 70px, scroll_bounce: config, visibility: .always) {
            fill viewport(bounce: settings) {
                scroll_view(key: "resizing", size: 100%, axis: .y, scroll_bounce: settings) @wire(headless::ScrollArea::Viewport) { frame(w: 100%, h: 200px, bg: #445566) }
            }
        }
        hud::ChatOverlay(messages: [{ id: 1u64, author: "Ada", body: "Ready" }], draft <=> draft, scroll_bounce: chat_config)
        app::Tabs(w: 180px, items: [{ id: 1u64, label: "Overview" }], scroll_bounce: config)
    }
}
"#, [320, 480]).store(store).mount();
    let scroll_viewports: Vec<_> = ui
        .tree
        .node_ids()
        .filter(|&node| ui.tree.key(node) == Some("scroll_area_viewport"))
        .collect();
    assert_eq!(scroll_viewports.len(), 2);
    let viewports = [
        scroll_viewports[0],
        scroll_viewports[1],
        keyed(&ui, "resizing"),
        keyed(&ui, "hud-chat-log"),
        keyed(&ui, "tabs_list"),
    ];
    for override_bounce in [false, true, false] {
        let _ = ui.store.set(override_path, override_bounce.into());
        ui.pump(Duration::ZERO).unwrap();
        let viewport = keyed(&ui, "resizing");
        let bounds = required_bounds(&ui, viewport);
        assert_eq!(
            required_bounds(&ui, ui.tree.parent(viewport).unwrap()),
            bounds
        );
        let chrome = ui.tree.parent(viewport).unwrap();
        let track = ui
            .tree
            .children(chrome)
            .iter()
            .copied()
            .find(|&node| ui.tree.key(node) == Some("scroll_area_track"))
            .unwrap();
        assert!(
            ui.tree.scroll_limit(viewport)[1] > 0.0,
            "{override_bounce} {bounds:?}"
        );
        let rect = required_bounds(&ui, track);
        close_edges(axis_edges(rect, 1), axis_edges(bounds, 1));
        assert_eq!(rect.x + rect.width, bounds.x + bounds.width);
        assert_eq!(
            [bounds.width, bounds.height],
            if override_bounce {
                [212., 88.]
            } else {
                [180., 70.]
            }
        );
        for viewport in viewports {
            let config = ui.tree.scroll_bounce_config(viewport);
            if override_bounce {
                assert!(!config.enabled);
                assert_eq!(config.resistance, 0.45);
                assert_eq!(config.max_overscroll_ratio, 24.0);
                assert_eq!(config.rebound_response, 32.0);
                assert_eq!(config.rebound_damping, 0.8);
            } else {
                assert_eq!(config, Default::default());
            }
        }
    }
}

#[test]
fn clipped_scroll_chrome_neither_paints_nor_intercepts_adjacent_clicks() {
    const SOURCE: &str = r##"@fret(1)
import { ScrollArea, Tabs } from "@fret_ui/app"
import { StudioScrollArea } from "@fret_ui/studio"
import { ChatOverlay } from "@fret_ui/hud_recipes"
export component Scene() {
    state draft: String = ""
    col(size: 100%, bg: #223344) {
        scroll_view(key: "outer", w: 240dp, h: 100dp, focusable: false, axis: .y) {
            frame(w: 240dp, h: 100dp, overflow: .clip) {
                col(w: 240dp, h: 240dp) { CONTENT }
            }
            frame(h: 200dp)
        }
        button(key: "adjacent", w: 240dp, h: 140dp, bg: #223344, a11y_label: "Adjacent")
    }
}
"##;
    for (target, ring, content) in [
        (
            "scroll_area_viewport",
            "scroll_area_viewport",
            r#"ScrollArea(size: 240dp, visibility: .always) { frame(h: 600dp) }"#,
        ),
        (
            "scroll_area_viewport",
            "scroll_area_viewport",
            "StudioScrollArea(size: 240dp, visibility: .always) { frame(h: 600dp) }",
        ),
        (
            "tab",
            "tab",
            r#"frame(h: 84dp); Tabs(w: 240dp, items: [{ id: 1u64, label: "Clipped", closable: true }])"#,
        ),
        (
            "hud-chat-log",
            "hud-chat-focus",
            r#"ChatOverlay(size: 240dp, open: true, draft <=> draft, messages: [{ id: 1u64, author: "Ada", body: "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine" }])"#,
        ),
    ] {
        let mut ui = SceneBuilder::new(&SOURCE.replace("CONTENT", content), [240, 240]).mount();
        let owner = keyed(&ui, target);
        let adjacent = keyed(&ui, "adjacent");
        let outer = keyed(&ui, "outer");
        super::key_down(&mut ui, fret_core::KeyCode::Tab);
        if ui.tree.focused() != Some(owner) {
            assert!(ui.tree.set_focus_in(ui.root(), owner));
        }
        ui.pump(Duration::ZERO).unwrap();
        let ring = keyed(&ui, ring);
        assert!(
            ui.tree.style(ring).unwrap().decoration.unwrap().ring_width > 0.,
            "{target}"
        );
        let mut renderer = CpuGoldenRenderer::default();
        for offset in [0., 120.] {
            let _ = ui.tree.set_scroll_offset(outer, [0., offset]);
            ui.pump(Duration::ZERO).unwrap();
            let bounds = required_bounds(&ui, ring);
            if offset == 0. {
                assert!(
                    bounds.y < 100. && bounds.y + bounds.height > 100.,
                    "{target} {bounds:?}"
                );
            }
            let image = renderer.capture(&ui).unwrap().into_image();
            let expected = [0x22, 0x33, 0x44, 255];
            for y in 100..240 {
                for x in 0..240 {
                    assert_eq!(image.pixel(x, y).unwrap(), expected, "{target} {x},{y}");
                }
            }
            assert_eq!(
                ui.tree.hit_test(ui.root(), [236., 110.]),
                Some(adjacent),
                "{target}"
            );
        }
        let _ = ui.tree.set_scroll_offset(outer, [0., 0.]);
        ui.pump(Duration::ZERO).unwrap();
        for phase in [
            fret_core::input::PointerPhase::Down(fret_core::PointerButton::Primary),
            fret_core::input::PointerPhase::Up(fret_core::PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(fret_core::PointerId::Mouse, [236., 110.]));
        }
        assert_eq!(ui.tree.focused(), Some(adjacent), "{target}");
    }
}

#[test]
fn native_tab_focus_tracks_all_four_edges_at_accessible_sizes() {
    const SOURCE: &str = r#"@fret(1)
import { Tabs, PALETTE } from "@fret_ui/app"
export component Scene() {
    col(size: 100%, pad: 12dp) @theme(apply: PALETTE) {
        Tabs(items: [{id: 1u64, label: "LABEL", closable: true}])
    }
}
"#;
    for (label, scale, coarse, theme) in [
        ("Coarse", 1., true, "light"),
        ("Dark", 1., true, "dark"),
        ("Contrast", 1., true, "high_contrast"),
        ("Scaled", 2., false, "light"),
        ("Two\\nlines", 1., false, "light"),
    ] {
        let builder = SceneBuilder::new(
            &SOURCE.replace("LABEL", label).replace("PALETTE", theme),
            [440, 180],
        )
        .font_scale(scale);
        let mut ui = if coarse {
            builder.pointer_coarse()
        } else {
            builder
        }
        .mount();
        let tab = keyed(&ui, "tab");
        let close = keyed(&ui, "tab_close");
        let close_box = required_bounds(&ui, close);
        assert_eq!(
            [close_box.width, close_box.height],
            [if coarse { 28. } else { 18. }; 2]
        );
        let reach = if coarse { 21. } else { 11. };
        for dy in [-reach, reach] {
            let center = [
                close_box.x + close_box.width / 2.,
                close_box.y + close_box.height / 2.,
            ];
            assert_eq!(
                ui.tree.hit_test(ui.root(), [center[0], center[1] + dy]),
                Some(close)
            );
        }
        assert!(required_bounds(&ui, tab).height > 30., "{label}");
        let mut renderer = CpuGoldenRenderer::default();
        for node in [tab, close] {
            let before = renderer.capture(&ui).unwrap().into_image();
            if node == tab {
                super::key_down(&mut ui, fret_core::KeyCode::Tab);
            } else {
                assert!(ui.tree.set_focus_in(ui.root(), node));
                ui.pump(Duration::ZERO).unwrap();
            }
            assert_eq!(ui.tree.focused(), Some(node));
            let bounds = required_bounds(&ui, node);
            let after = renderer.capture(&ui).unwrap().into_image();
            // Check the submitted outline in world coordinates, including the bottom edge.
            let ring = crate::craft_harness::paint_commands(&ui)
                .find_map(|(cmd, world)| {
                    let DrawCmd::SdfQuad { bounds: r, .. } = cmd else {
                        return None;
                    };
                    let decoration = ui.draw_list().resolve_cmd(cmd)?.decoration?;
                    if decoration.ring_width <= 0.0 || (r.width - bounds.width).abs() > 0.75 {
                        return None;
                    }
                    let [x, y] = world.point([r.x, r.y]);
                    Some(Rect {
                        x,
                        y,
                        width: r.width,
                        height: r.height,
                    })
                })
                .expect("focused node submits an outline");
            for axis in 0..2 {
                close_edges(axis_edges(ring, axis), axis_edges(bounds, axis));
            }
            if node == close {
                crate::craft_harness::capture_fixture(
                    &mut ui,
                    &format!("tab-close-{theme}-{scale}.png"),
                );
                let x = bounds.x as u32 - 1;
                let y = (bounds.y + bounds.height * 0.5) as u32;
                let lum = crate::craft_harness::pixel_luminance;
                assert!(
                    crate::craft_harness::contrast_ratio(
                        lum(before.pixel(x, y).unwrap()),
                        lum(after.pixel(x, y).unwrap())
                    ) >= 3.,
                    "{label}: {:?} to {:?}",
                    before.pixel(x, y),
                    after.pixel(x, y)
                );
            }
            assert_ne!(
                before.pixel(bounds.x as u32 - 1, (bounds.y + bounds.height * 0.5) as u32),
                after.pixel(bounds.x as u32 - 1, (bounds.y + bounds.height * 0.5) as u32)
            );
        }
    }
}

#[test]
fn vertical_tabs_cap_the_strip_only_once() {
    let ui = SceneBuilder::new(r#"@fret(1)
import { Tabs } from "@fret_ui/app"
export component Scene() {
    Tabs(w: 320dp, orientation: .Vertical, items: [{id: 1u64, label: "Document", closable: true}]) {
        fill tabs {
            row(key: "custom", w: 130dp, h: 32dp, item_key: 1u64, closable: true, a11y_label: "Document") @wire(headless::Tabs::Tab) as part tab {
                text("Document", key: "caption", w: 1fr)
                frame(key: "close", size: 24dp, item_key: 1u64, a11y_label: "Close") @wire(headless::Tabs::Close) as part close
            }
        }
    }
}
"#,[320,220]).mount();
    let strip = required_bounds(&ui, part(&ui, "strip"));
    assert!((130.0..=160.0).contains(&strip.width), "{strip:?}");
    for key in ["custom", "caption", "close"] {
        let r = required_bounds(&ui, keyed(&ui, key));
        assert!(
            r.x >= strip.x && r.x + r.width <= strip.x + strip.width,
            "{key}: {r:?} {strip:?}"
        );
    }
    assert_eq!(required_bounds(&ui, keyed(&ui, "custom")).width, 130.);
}

#[test]
fn studio_bridge_disables_app_masks_without_system_contrast() {
    let ui = SceneBuilder::new(r#"@fret(1)
import { Tabs, ScrollArea, AppTokens } from "@fret_ui/app"
import { studio_high_contrast, studio_app_high_contrast } from "@fret_ui/studio"
export component Scene() {
    col(size: 100%) @theme(apply: [studio_high_contrast, studio_app_high_contrast]) {
        ScrollArea(w: 160dp, h: 80dp) { frame(h: 240dp) }
        Tabs(w: 160dp, items: [{id: 1u64, label: "Overview"},{id: 2u64, label: "Additional settings"}])
        frame(key: "accent", size: 1dp, bg: $AppTokens.accent.primary)
    }
}
"#,[220,210]).high_contrast(false).mount();
    assert!(ui.tree.scroll_limit(part(&ui, "strip"))[0] > 0.);
    assert!(ui.tree.scroll_limit(part(&ui, "viewport"))[1] > 0.);
    assert_eq!(masks(&ui), 0);
    let selected = ui
        .find_all(&Finder::Role(SemanticsRole::Tab))
        .into_iter()
        .find(|&n| ui.tree.pseudo_state(n).contains(PseudoState::SELECTED))
        .unwrap();
    assert_eq!(
        ui.tree.style(selected).unwrap().background,
        ui.tree.style(keyed(&ui, "accent")).unwrap().background
    );
}

#[test]
fn keyboard_focus_protects_edge_items_from_the_scroll_mask() {
    for (area, item, bg) in [
        (
            "ScrollArea",
            r#"Button(key: "edge", label: "Save", w: 140dp)"#,
            "#ffffff",
        ),
        (
            "StudioScrollArea",
            r#"OutlinerRow(key: "edge", label: "Layer", focusable: true, w: 140dp)"#,
            "#151515",
        ),
    ] {
        let source = r#"@fret(1)
import { ScrollArea, Button } from "@fret_ui/app"
import { StudioScrollArea, OutlinerRow } from "@fret_ui/studio"
export component Scene() {
    col(size: 100%, pad: 12dp, bg: BACKDROP) {
        AREA(w: 192dp, h: 100dp) {
            frame(h: 96dp)
            ITEM
            frame(h: 160dp)
        }
    }
}
"#
        .replace("AREA", area)
        .replace("ITEM", item)
        .replace("BACKDROP", bg);
        let mut ui = SceneBuilder::new(&source, [224, 140]).mount();
        let viewport = part(&ui, "viewport");
        let edge = if area == "ScrollArea" {
            only(&ui, Finder::Role(SemanticsRole::Button))
        } else {
            keyed(&ui, "edge")
        };
        assert!(ui.tree.set_scroll_offset(viewport, [0., 91.]));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(masks(&ui), 1);
        let mut renderer = CpuGoldenRenderer::default();
        for _ in 0..4 {
            super::key_down(&mut ui, fret_core::KeyCode::Tab);
            if ui.tree.focused() == Some(edge) {
                break;
            }
        }
        assert_eq!(ui.tree.focused(), Some(edge), "{area}");
        let _ = ui.tree.set_scroll_offset(viewport, [0., 91.]);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(masks(&ui), 0);
        let rect = required_bounds(&ui, edge);
        assert!((rect.y - required_bounds(&ui, viewport).y - 5.).abs() < 1.);
        let image = renderer.capture(&ui).unwrap().into_image();
        let x = (rect.x + rect.width / 2.) as u32;
        let y = rect.y as u32;
        let ink = pixel_luminance(
            image
                .pixel(x, if area == "ScrollArea" { y + 2 } else { y })
                .unwrap(),
        );
        let base = pixel_luminance(image.pixel(x, 4).unwrap());
        assert!(
            crate::craft_harness::contrast_ratio(ink, base) >= 3.,
            "{area}: {ink} {base}"
        );
    }
}
