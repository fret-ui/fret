use std::time::Duration;

use fret_base::{BaseRuntime, PartId};
use fret_core::{
    NodeId, PointerButton, PointerId, UiTree,
    input::PointerPhase,
    layout::{Direction, LayoutPass, ViewportMetrics},
    semantics::{A11yChange, SemanticsRole},
    text::TextLayoutCache,
};
use fret_data::{DataStore, SurfaceEnvironment, runtime::FretBundle};

#[cfg(feature = "backend-wgpu")]
use super::{SIZE, capture::render, gpu::Gpu};
use super::{
    SOURCE,
    capture::{STEP, Scene},
};

const ARTICLE: &str = "https://openai.com/index/how-we-built-intelligent-ui/";

#[test]
fn source_compiles_strictly() {
    let package = super::package::snapshot().unwrap();
    let output = fret_compiler::compile_package(package, "planner", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    assert!(output.fretb.is_some());
}

#[test]
fn minimal_summary_cards_wrap_at_double_text_scale_in_both_directions() {
    let mut package = super::package::snapshot().unwrap().clone();
    package.insert_text(
        "planner/src/relocation.fret",
        r#"@fret(1)
import { AppTokens, ComparisonRow, MetricTile, pine_light } from "@fret_ui/app"
export component Cards() {
    col(w: 100vw, gap: $AppTokens.space.md) @theme(apply: pine_light) {
        MetricTile &tile(label: "Estimated monthly payment", value: "USD 2,038")
        ComparisonRow &city(label: "Seattle metropolitan area", primary: "USD 650,000", secondary: "USD 3,118 monthly")
    }
}
"#,
    );
    let output = fret_compiler::compile_package(&package, "planner", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    let bundle = FretBundle::from_fretb(&output.fretb.unwrap(), &Default::default()).unwrap();
    for direction in [Direction::Ltr, Direction::Rtl] {
        for scale in [1.0, 2.0] {
            let (mut tree, mut store, mut base) =
                (UiTree::new(), DataStore::new(), BaseRuntime::default());
            let mut mount = bundle
                .mount("Cards", &mut tree, &mut store, super::options(None))
                .unwrap();
            base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
            let environment =
                SurfaceEnvironment::new(ViewportMetrics::new([320.0, 1600.0]), 1.0, 1.0)
                    .with_font_scale(scale);
            store.set_surface_environment(&tree, mount.root(), environment);
            store.set_system_locale(Some("en"), direction);
            store.publish_frame(&mut tree, [&mut mount]).unwrap();
            base.flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap();
            let mut text = TextLayoutCache::new();
            text.register_font_bytes(include_bytes!(
                "../../../../registries/fret-ui-app/fonts/InterVariable.ttf"
            ));
            tree.layout(
                LayoutPass::new(environment.viewport)
                    .with_text(&mut text, 1.0)
                    .with_direction(direction),
            );
            let mut leaves = 0;
            for name in ["tile", "city"] {
                let root = mount.named_node(name).unwrap();
                let panel = tree.bounds(root).unwrap();
                assert!(panel.width <= 320.0 && panel.height > 0.0);
                assert_eq!(tree.resolved_layout_direction(root), direction);
                for &node in tree.children(root) {
                    let content = tree.text_content(node).unwrap();
                    let bounds = tree.bounds(node).unwrap();
                    assert!(
                        bounds.x >= panel.x
                            && bounds.y >= panel.y
                            && bounds.x + bounds.width <= panel.x + panel.width + 0.5
                            && bounds.y + bounds.height <= panel.y + panel.height + 0.5,
                        "{direction:?} {scale}x: {} {bounds:?} in {panel:?}",
                        content.as_str()
                    );
                    assert!(bounds.height >= 16.0 * scale);
                    leaves += 1;
                }
            }
            assert_eq!(
                leaves, 5,
                "optional metric detail must not reserve a blank line"
            );
        }
    }
}

#[test]
fn chrome_controls_pause_resume_change_rate_and_restart() {
    let mut scene = Scene::new().unwrap();
    let play = scene.planner.chrome.named_node("play").unwrap();
    let restart = scene.planner.chrome.named_node("restart").unwrap();
    let speed = scene.planner.chrome.named_node("speed").unwrap();

    scene.frame(Duration::from_millis(100)).unwrap();
    assert_eq!(scene.planner.cursor, 3);
    click(&mut scene, play);
    scene.frame(Duration::from_secs(1)).unwrap();
    assert_eq!(scene.planner.cursor, 3);
    assert!(!scene.planner.playing);

    click(&mut scene, speed);
    assert_eq!(scene.planner.rate(), 60);
    click(&mut scene, play);
    scene.frame(Duration::from_millis(100)).unwrap();
    assert_eq!(scene.planner.cursor, 9);

    click(&mut scene, restart);
    assert_eq!(scene.planner.cursor, 0);
    assert!(scene.planner.compiler.source().is_empty());
    assert!(scene.planner.playing);
    assert_eq!(scene.planner.rate(), 60);
}

#[test]
fn streamed_controls_keep_draft_capture_focus_and_semantics_until_completion() {
    let mut scene = Scene::new().unwrap();
    scene.early().unwrap();
    assert!(!scene.planner.complete);
    assert!(scene.node("austin_row").is_err());
    assert!(scene.node("summary").is_err());
    assert_eq!(scene.budget().unwrap(), 3200.0);
    assert_eq!(metric(&scene, "payment"), "USD 2038");
    assert_eq!(metric(&scene, "margin"), "USD 1162");
    check_glyphs(&scene);

    let owner = scene.node("budget_slider").unwrap();
    let thumb = scene.slider_part("thumb").unwrap();
    let track = scene.slider_part("track").unwrap();
    let width = scene.ui.tree.bounds(track).unwrap().width;
    let control = scene.ui.controls.control(owner).unwrap();
    let occupant = scene.ui.tree.occupant_id(thumb).unwrap();
    let semantic_id = scene.ui.tree.semantics_id(thumb);
    let mut a11y = scene.ui.tree.subscribe_a11y();
    let start = scene.drag_start().unwrap();
    let mut point = scene.drag_move(start, width / 8.0).unwrap();
    let captured = scene.ui.tree.pointer_capture(PointerId::Mouse).unwrap();
    let focus = scene.ui.tree.focused().unwrap();
    let edit = scene
        .ui
        .controls
        .state(control)
        .unwrap()
        .edit_key()
        .unwrap();
    let mut budget = scene.budget().unwrap();
    assert_eq!(captured.target(), thumb);
    assert!(budget > 3200.0);
    assert_margin(&scene, budget);

    let first = scene.planner.publications;
    let first_token = scene.planner.cursor;
    let mut last_motion = first;
    while scene.planner.publications - first < 20 {
        assert!(!scene.planner.complete, "stream ended during the drag");
        scene.frame(STEP).unwrap();
        assert_eq!(
            scene.ui.tree.pointer_capture(PointerId::Mouse),
            Some(captured)
        );
        assert_eq!(scene.ui.tree.focused(), Some(focus));
        assert_eq!(scene.ui.controls.control(owner), Some(control));
        assert_eq!(
            scene.ui.controls.state(control).unwrap().edit_key(),
            Some(edit)
        );
        assert_eq!(scene.slider_part("thumb").unwrap(), thumb);
        assert!(occupant.is_live_in(&scene.ui.tree));
        assert_eq!(scene.ui.tree.semantics_id(thumb), semantic_id);
        assert_eq!(
            scene.ui.tree.semantic_node(thumb).unwrap().role,
            SemanticsRole::Slider
        );
        assert!(
            !a11y
                .changes(&scene.ui.tree)
                .unwrap()
                .any(|(node, change)| node == thumb && change == A11yChange::Removed)
        );
        assert_eq!(scene.budget().unwrap(), budget, "stream changed the draft");
        assert_margin(&scene, budget);

        if scene.planner.publications >= last_motion + 5 {
            point = scene.drag_move(point, width / 32.0).unwrap();
            let next = scene.budget().unwrap();
            assert!(next > budget, "capture stopped tracking the pointer");
            budget = next;
            assert_margin(&scene, budget);
            last_motion = scene.planner.publications;
        }
    }
    assert!(scene.planner.cursor - first_token >= 20);
    scene.drag_end(point).unwrap();
    assert!(scene.ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(
        scene
            .ui
            .controls
            .state(control)
            .unwrap()
            .accepted_value()
            .as_f64(),
        Some(budget)
    );
    let switch = scene.node("annual").unwrap();
    let switch_control = scene.ui.controls.control(switch).unwrap();
    let trigger = scene
        .ui
        .controls
        .state(switch_control)
        .unwrap()
        .part(PartId("trigger"))
        .unwrap();
    click(&mut scene, trigger);
    assert_eq!(metric(&scene, "payment"), "USD 24462");

    scene.finish().unwrap();
    assert_eq!(scene.planner.compiler.source(), SOURCE);
    assert!(scene.planner.complete);
    let tick = scene.ui.tree.frame_monotonic_ns();
    let wake = scene.ui.wake_demand(tick);
    assert!(
        scene.parked(),
        "wake demand: {wake:#?}; tree: {:#?}",
        scene.ui.tree.surface_wake_snapshot(scene.ui.root, tick)
    );
    assert_eq!(scene.budget().unwrap(), budget);
    assert_eq!(
        scene
            .ui
            .controls
            .state(switch_control)
            .unwrap()
            .accepted_value()
            .as_bool(),
        Some(true)
    );
    for city in ["austin_row", "seattle_row", "lisbon_row"] {
        assert!(scene.ui.tree.is_painted(scene.node(city).unwrap()));
    }
    assert!(
        scene
            .text_at("summary")
            .unwrap()
            .ends_with("comparing your options.")
    );
    assert!(
        scene
            .text_at("attribution")
            .unwrap()
            .contains("OpenAI Engineering")
    );
    assert!(
        scene
            .text_at("attribution")
            .unwrap()
            .contains("How we built Intelligent UI in ChatGPT")
    );
    assert_eq!(scene.text_at("source_link").unwrap(), ARTICLE);
    assert!(scene.ui.tree.is_painted(scene.node("source_link").unwrap()));
    check_glyphs(&scene);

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
                    eprintln!("Skipping streaming_ui readback. No native adapter: {error}");
                    return;
                }
                Err(error) => panic!("streaming_ui GPU adapter: {error}"),
            };
        let mut gpu = Gpu::new(&adapter).unwrap();
        let (pixels, stats) = render(&mut gpu, &scene).unwrap();
        assert_eq!(pixels.len(), (SIZE[0] * SIZE[1] * 4) as usize);
        let first = pixels[..4].to_owned();
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[..3] != first[..3]),
            "streaming_ui render must produce non-uniform pixels"
        );
        assert!(
            stats.draw_calls >= 2 && stats.quad_instances >= 20 && stats.glyph_instances >= 500,
            "unexpected streaming_ui GPU stats: {stats:#?}"
        );
    }
}

fn metric<'a>(scene: &'a Scene, name: &str) -> &'a str {
    let root = scene.node(name).unwrap();
    let mount = scene.planner.content.as_ref().unwrap();
    let node = scene
        .ui
        .tree
        .children(root)
        .iter()
        .copied()
        .find(|&node| mount.part(node) == Some("value"))
        .expect("metric has a value part");
    scene.ui.tree.text_content(node).unwrap().as_str()
}

fn assert_margin(scene: &Scene, budget: f64) {
    assert_eq!(
        metric(scene, "margin"),
        format!("USD {:.0}", budget - 2038.47)
    );
}

fn check_glyphs(scene: &Scene) {
    let list = scene.ui.draw_list();
    assert!(list.is_balanced());
    assert!(!list.glyphs().is_empty() && list.glyphs().iter().all(|glyph| glyph.key.glyph_id != 0));
}

fn click(scene: &mut Scene, node: NodeId) {
    let rect = scene.ui.tree.bounds(node).unwrap();
    let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        scene.event(phase.at(PointerId::Mouse, point)).unwrap();
    }
}
