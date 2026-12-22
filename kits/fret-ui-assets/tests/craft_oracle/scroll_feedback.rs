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
        ScrollArea(w: 192px, h: 96px, orientation: .AXIS, visibility: "always") {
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
                let image = renderer.capture(&ui).unwrap().image;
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
            let before_focus = renderer.capture(&ui).unwrap().image;
            let track_bounds = required_bounds(&ui, track);
            assert_eq!(ui.tree.portal_host(track).unwrap().panel(), chrome);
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
                ends[0] + 3.0
            } else {
                ends[1] - 4.0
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
            let ring = keyed(&ui, "scroll_area_focus");
            assert_eq!(ui.tree.parent(ring), Some(chrome));
            assert_eq!(
                ui.tree.style(ring).unwrap().decoration.unwrap().ring_width,
                2.0
            );
            let focused = renderer.capture(&ui).unwrap().image;
            let x = (view.x + view.width * 0.5) as u32;
            let y = view.y as u32;
            assert_ne!(focused.pixel(x, y), before_focus.pixel(x, y));
        }
    }
}

#[test]
fn studio_scroll_area_preserves_the_custom_viewport_and_its_chrome() {
    const SOURCE: &str = r#"@fret(1)
import { StudioScrollArea, studio_dark, studio_high_contrast } from "@fret_ui/studio"
export component Scene() {
    col(size: 100%, pad: 12px) @theme(apply: PALETTE) {
        StudioScrollArea(w: 192px, h: 96px, visibility: .Always) {
            fill viewport {
                scroll_view(key: "custom_viewport", size: 100%, axis: .y) {
                    frame(w: 100%, h: 240px, bg: #e6c76a)
                }
            }
        }
    }
}
"#;
    for theme in ["studio_dark", "studio_high_contrast"] {
        let mut ui = SceneBuilder::new(&SOURCE.replace("PALETTE", theme), [220, 124]).mount();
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
        let focus = keyed(&ui, "studio_scroll_area_focus");
        assert!(ui.tree.style(focus).unwrap().decoration.unwrap().ring_width >= 2.0);
    }
}

#[test]
fn two_axis_tracks_reserve_the_logical_end_corner_in_both_registries() {
    for (name, package, visibility) in [
        ("ScrollArea", "app", "\"always\""),
        ("StudioScrollArea", "studio", ".Always"),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ {name} }} from "@fret_ui/{package}"
export component Scene() {{
    col(size: 100%, pad: 12px) {{
        {name}(w: 192px, h: 96px, orientation: .Both, visibility: {visibility}) {{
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
    col(size: 100%, pad: 12px, bg: $AppTokens.surface.base) @theme(apply: PALETTE) {
        Tabs(w: 228px, orientation: .AXIS, selected: selection, items: [
            { id: 1u64, label: "Overview" }, { id: 2u64, label: "Activity" },
            { id: 3u64, label: "Permissions" }, { id: 4u64, label: "Settings" },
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
                [252, 200],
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
                    ui.tree.style(viewport).unwrap().background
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
            assert!(frame.motion_busy);
            assert_eq!(ui.tree.shared_element_key(indicator), None);
            assert_eq!(ui.tree.flip_state(indicator), None);
            assert!(
                ui.tree
                    .pseudo_state(headers[1])
                    .contains(PseudoState::SELECTED)
            );
            let to = paint(&ui, headers[1]);
            close_edges(paint(&ui, indicator), from);
            close_edges(
                axis_edges(ui.tree.bounds(indicator).unwrap(), axis),
                axis_edges(ui.tree.bounds(headers[1]).unwrap(), axis),
            );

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
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake, WakeDemand::Parked);
            super::key_down(&mut ui, fret_core::KeyCode::Tab);
            assert_eq!(ui.tree.focused(), Some(headers[1]));
            assert!(
                ui.tree
                    .pseudo_state(headers[1])
                    .contains(PseudoState::FOCUS_VISIBLE)
            );
            let ring = ui
                .tree
                .children(headers[1])
                .iter()
                .copied()
                .find(|&node| ui.tree.key(node) == Some("tab_focus"))
                .unwrap();
            assert!(ui.tree.portal_host(ring).is_some());
            assert_eq!(
                ui.tree.style(ring).unwrap().decoration.unwrap().ring_width,
                2.0
            );
            for axis in 0..2 {
                close_edges(
                    axis_edges(required_bounds(&ui, ring), axis),
                    axis_edges(required_bounds(&ui, headers[1]), axis),
                );
            }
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
                color_contrast(ui.tree.style(first).unwrap().background, parent_bg) >= 4.5,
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
            if !reduced_motion {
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
            if reduced_motion {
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
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake, WakeDemand::Parked);

            ui.click(&Finder::Id(item(&ui, uncontrolled, "Grid")), true)
                .unwrap();
            ui.pump(Duration::ZERO).unwrap();
            let sibling_next = selected(&ui, uncontrolled);
            let sibling_target = ui.tree.bounds(sibling_next).unwrap();
            assert_ne!(sibling, sibling_next);
            assert_eq!(ui.tree.flip_state(sibling_next).is_some(), !reduced_motion);
            if reduced_motion {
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
            assert_eq!(ui.pump(Duration::ZERO).unwrap().wake, WakeDemand::Parked);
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
        hud::ChatOverlay(messages: [{ id: 1u64, author: "Ada", body: "Ready" }], draft <=> draft, scroll_bounce: chat_config)
        app::Tabs(w: 180px, items: [{ id: 1u64, label: "Overview" }], scroll_bounce: config)
    }
}
"#, [320, 300]).store(store).mount();
    let viewports = [
        "scroll_area_viewport",
        "studio_scroll_area_viewport",
        "hud-chat-log",
        "tabs_list",
    ]
    .map(|key| keyed(&ui, key));
    for override_bounce in [false, true, false] {
        let _ = ui.store.set(override_path, override_bounce.into());
        ui.pump(Duration::ZERO).unwrap();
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
