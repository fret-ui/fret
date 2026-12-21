use std::time::Duration;

use fret_render::{BlendMode, DrawCmd};
use fret_test::{Finder, golden::GoldenTolerance};

use crate::{
    capture_gpu,
    craft_harness::{SceneBuilder, only, required_bounds, save_fixture_capture},
    registry_goldens::path,
};

const SIZE: [u32; 2] = [784, 632];
const ENTRY: &str = r#"@fret(1)
import { AppRenderingPrimitives } from "@fret_ui/stories"
export component Scene() { AppRenderingPrimitives() }
"#;

#[test]
fn rendering_primitives_gpu_goldens() {
    let mut ui = SceneBuilder::new(ENTRY, SIZE).mount();
    let scroll = only(&ui, Finder::TestId("fade-scroll"));
    let scroll_bounds = required_bounds(&ui, scroll);
    let water = required_bounds(&ui, only(&ui, Finder::TestId("waterline-study")));
    let [difference, exclusion] = ["difference-study", "exclusion-study"]
        .map(|name| required_bounds(&ui, only(&ui, Finder::TestId(name))));
    let bottom = ui.tree.scroll_limit(scroll);
    assert!(bottom[1] > 40.0);
    let revision = ui.tree.settled_layout_revision();

    for (name, progress) in [("top", 0.0), ("bottom", 1.0)] {
        if progress == 1.0 {
            assert!(ui.tree.set_scroll_offset(scroll, bottom));
            ui.pump(Duration::ZERO).unwrap();
        }
        assert_eq!(ui.tree.scroll_progress(scroll)[1], progress);
        assert_eq!(ui.tree.settled_layout_revision(), revision);

        let list = ui.draw_list();
        assert!(list.is_balanced());
        let glyphs = list.glyphs();
        assert!(!glyphs.is_empty() && glyphs.iter().all(|glyph| glyph.key.glyph_id != 0));
        for mode in [
            BlendMode::DstIn,
            BlendMode::DstOut,
            BlendMode::Difference,
            BlendMode::Exclusion,
        ] {
            assert!(list.commands().iter().any(
                |cmd| matches!(cmd, DrawCmd::PushLayer { blend_mode, .. } if *blend_mode == mode)
            ));
        }
        assert!(list.commands().iter().any(|cmd| matches!(
            cmd,
            DrawCmd::GlyphRun {
                gradient: Some(_),
                ..
            }
        )));

        let effects = || {
            list.commands().iter().filter_map(|cmd| match cmd {
                DrawCmd::PushLayer {
                    effect: Some(id), ..
                } => list.layer_effect(*id),
                _ => None,
            })
        };
        assert!(effects().any(|effect| effect.blur > 0.0));
        assert!(effects().any(|effect| effect.drop_shadow.is_some()));
        let capture = capture_gpu(&ui, SIZE).unwrap();
        let file = format!("rendering-primitives-{name}.png");
        save_fixture_capture(&capture.image, &file);
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        let pixel = |x: f32, y: f32| capture.image.pixel(x as u32, y as u32).unwrap();
        let dry = pixel(water.x + 10.0, water.y + 51.0);
        let wet = pixel(water.x + 10.0, water.y + 52.0);
        assert!(
            dry[0] > 180 && wet[0] < 60,
            "waterline pixels {dry:?}, {wet:?}"
        );
        let blended = [difference, exclusion]
            .map(|bounds| pixel(bounds.x + bounds.width * 0.5, bounds.y + 23.0));
        assert_ne!(blended[0], blended[1]);

        let edge = |y| pixel(scroll_bounds.x + 4.0, scroll_bounds.y + y);
        let [top, middle, end] = [edge(1.0), edge(44.0), edge(86.0)];
        let (visible, faded) = if progress == 0.0 {
            (top, end)
        } else {
            (end, top)
        };
        assert!(
            middle[1].abs_diff(visible[1]) <= 3,
            "{name}: {visible:?}, {middle:?}"
        );
        assert!(visible[1] > faded[1] + 35, "{name}: {visible:?}, {faded:?}");

        capture
            .assert_golden(
                &path(&format!("../fret-test/tests/goldens/{file}")),
                GoldenTolerance {
                    max_channel_delta: 3,
                    max_differing_pixels: 96,
                },
            )
            .unwrap();
    }
}
