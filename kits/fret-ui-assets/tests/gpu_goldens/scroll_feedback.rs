use std::time::Duration;

use fret_core::layout::Direction;
use fret_data::DataStore;
use fret_render::{BlendMode, DrawCmd};
use fret_test::golden::GoldenTolerance;

use crate::{
    capture_gpu,
    craft_harness::{
        SceneBuilder, contrast_ratio, keyed, luminance, pixel_luminance, required_bounds,
        save_fixture_capture,
    },
    registry_goldens::path,
};

const SIZE: [u32; 2] = [478, 260];
const SOURCE: &str = r##"@fret(1)
import { AppTokens, ScrollArea, SegmentedControl, Tabs, light, dark, high_contrast } from "@fret_ui/app"
extern selected: RowKey? = "feedback.selected"
export component Scene() {
    col(key: "paper", w: 478px, h: 260px, pad: 16px, gap: 16px, bg: $AppTokens.surface.base, color: $AppTokens.text.primary)
        @theme(apply: PALETTE) {
        Tabs(variant: .Underline, w: 158px, selected <=> selected, items: [
            { id: 1u64, label: "Queue" }, { id: 2u64, label: "Review" },
            { id: 3u64, label: "History" }, { id: 4u64, label: "Archive" },
        ])
        SegmentedControl(selected <=> selected, items: [
            { id: 1u64, label: "Compact" }, { id: 2u64, label: "Regular" },
            { id: 3u64, label: "Comfortable" }, { id: 4u64, label: "Spacious" },
        ])
        row(gap: 16px) {
            ScrollArea(w: 240px, h: 112px, visibility: "always", label: "Queue details") {
                for label in ["Stage assets", "Review sources", "Apply changes", "Verify export"] key label {
                    row(w: 100%, h: 56px, pad_x: 14px, align_y: .center, bg: #e6c76a,
                        color: #172039, border_bottom: { width: 1px, color: #172039 }) {
                        text(label, selectable: false)
                    }
                }
            }
            ScrollArea(w: 190px, h: 112px, label: "Status") {
                col(w: 100%, h: 112px, pad: 14px, bg: #e6c76a, color: #172039) {
                    text("Ready to export", selectable: false)
                }
            }
        }
    }
}
"##;

#[test]
fn scrolling_controls_gpu_goldens() {
    let mut errors = Vec::new();
    for (name, theme, fraction, selection) in [
        ("start", "light", 0.0, 1u64),
        ("mid-flight", "light", 0.5, 3),
        ("hc-mid-flight", "high_contrast", 0.5, 3),
        ("end", "light", 1.0, 4),
        ("dark-rtl", "dark", 0.0, 1),
        ("high-contrast", "high_contrast", 0.5, 2),
    ] {
        let mut store = DataStore::new();
        let selected = store.path("feedback.selected");
        assert!(store.set(selected, 1u64.into()));
        let rtl = name == "dark-rtl";
        let mut source = SOURCE.replace("PALETTE", theme);
        let solid = if theme == "light" {
            [230, 199, 106, 255]
        } else {
            source = source
                .replace("#e6c76a", "#304773")
                .replace("#172039", "#ffffff");
            [48, 71, 115, 255]
        };
        let mut ui = SceneBuilder::new(&source, SIZE)
            .direction(if rtl { Direction::Rtl } else { Direction::Ltr })
            .store(store)
            .reduced_motion(false)
            .mount();
        let strip = keyed(&ui, "tabs_list");
        let mut viewports = ui
            .tree
            .node_ids()
            .filter(|&node| ui.tree.key(node) == Some("scroll_area_viewport"))
            .collect::<Vec<_>>();
        viewports
            .sort_by(|&a, &b| ui.tree.scroll_limit(b)[1].total_cmp(&ui.tree.scroll_limit(a)[1]));
        let [viewport, short] = viewports
            .try_into()
            .expect("one long and one short viewport");
        assert!(ui.tree.scroll_limit(strip)[0].abs() > 30.0);
        assert!(ui.tree.scroll_limit(viewport)[1] > 30.0);
        assert_eq!(ui.tree.scroll_limit(short), [0.0; 2]);

        if selection != 1 {
            assert!(ui.store.set(selected, selection.into()));
            ui.pump(Duration::ZERO).unwrap();
        }
        for node in [strip, viewport] {
            let offset = ui.tree.scroll_limit(node).map(|extent| fraction * extent);
            let _ = ui.tree.set_scroll_offset(node, offset);
        }
        if name == "hc-mid-flight" {
            ui.pump(Duration::from_millis(72)).unwrap();
        } else if name == "mid-flight" {
            assert!(ui.pump(Duration::from_millis(72)).unwrap().motion_busy);
            assert!(ui.tree.node_ids().any(|node| {
                ui.tree.key(node) == Some("segment_selection") && ui.tree.flip_state(node).is_some()
            }));
        } else {
            ui.pump_until_settled().unwrap();
        }
        assert_eq!(ui.tree.scroll_progress(viewport)[1], fraction);
        assert_eq!(ui.tree.scroll_progress(strip)[0], fraction);
        let high_contrast = theme == "high_contrast";
        assert_eq!(
            ui.draw_list()
                .commands()
                .iter()
                .filter(|cmd| matches!(
                    cmd,
                    DrawCmd::PushLayer {
                        blend_mode: BlendMode::DstIn,
                        ..
                    }
                ))
                .count(),
            if high_contrast { 0 } else { 2 },
        );

        let capture = capture_gpu(&ui, SIZE).unwrap();
        let file = format!("scroll-feedback-{name}.png");
        save_fixture_capture(&capture.image, &file);
        let marker = ui
            .tree
            .node_ids()
            .find(|&node| {
                ui.tree.key(node) == Some("segment_selection") && ui.tree.is_painted(node)
            })
            .unwrap();
        let segment = ui.tree.style(ui.tree.parent(marker).unwrap()).unwrap();
        assert!(
            contrast_ratio(luminance(segment.text_color), luminance(segment.background)) >= 4.5
        );
        if high_contrast {
            assert!(ui.tree.flip_state(marker).is_none());
        }
        let mark = ui.tree.paint_bounds(keyed(&ui, "tabs_indicator")).unwrap();
        let x = (mark.x + mark.width * 0.5) as u32;
        let y = mark.y.round() as u32;
        let bg = luminance(ui.tree.style(keyed(&ui, "paper")).unwrap().background);
        for row in [y, y + 1] {
            let pixel = capture.image.pixel(x, row).unwrap();
            assert!(
                contrast_ratio(pixel_luminance(pixel), bg) >= 4.5,
                "{name}: {mark:?} {pixel:?}"
            );
        }
        let viewport_bounds = required_bounds(&ui, viewport);
        let thumb = ui
            .tree
            .node_ids()
            .find(|&node| {
                ui.tree.key(node) == Some("scroll_area_thumb") && ui.tree.is_painted(node)
            })
            .unwrap();
        let track = ui.tree.parent(thumb).unwrap();
        let track_bounds = required_bounds(&ui, track);
        let expected_x = viewport_bounds.x
            + if rtl {
                0.0
            } else {
                viewport_bounds.width - track_bounds.width
            };
        assert_eq!(track_bounds.x, expected_x, "{name}");
        assert_eq!(track_bounds.y, viewport_bounds.y, "{name}");
        assert_eq!(track_bounds.height, viewport_bounds.height, "{name}");
        let rect = required_bounds(&ui, thumb);
        let x = (track_bounds.x + track_bounds.width * 0.5) as u32;
        let ink = luminance(ui.tree.style(thumb).unwrap().background);
        for y in [
            rect.y + 3.0,
            rect.y + rect.height * 0.5,
            rect.y + rect.height - 4.0,
        ] {
            let pixel = capture.image.pixel(x, y as u32).unwrap();
            assert!(
                (pixel_luminance(pixel) - ink).abs() < 0.005,
                "{name}: {pixel:?}"
            );
        }
        let edges = |node| {
            let rect = required_bounds(&ui, node);
            [rect.y + 2.0, rect.y + rect.height - 3.0].map(|y| {
                capture
                    .image
                    .pixel((rect.x + 12.0) as u32, y as u32)
                    .unwrap()
            })
        };
        assert_eq!(edges(short), [solid; 2], "{name}: short viewport");
        for (pixel, at_edge) in edges(viewport)
            .into_iter()
            .zip([fraction == 0.0, fraction == 1.0])
        {
            if high_contrast || at_edge {
                assert_eq!(pixel, solid, "{name}");
            } else {
                let delta = pixel_luminance(pixel) - pixel_luminance(solid);
                assert!(
                    if rtl { delta < -0.04 } else { delta > 0.2 },
                    "{name}: {pixel:?}"
                );
            }
        }
        if let Err(error) = capture.assert_golden(
            &path(&format!("../fret-test/tests/goldens/{file}")),
            GoldenTolerance {
                max_channel_delta: 3,
                max_differing_pixels: 96,
            },
        ) {
            errors.push(format!("{name}: {error}"));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
