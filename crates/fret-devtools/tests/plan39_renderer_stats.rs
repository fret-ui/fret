use fret_core::{NodeKind, UiTree};
use fret_data::{DataStore, UiValue, blueprint::parse_blueprint_with_tags};
use fret_devtools::{DevTools, DevToolsParts, DevToolsSkin, DevToolsView, RendererStatsSnapshot};
use fret_render::DrawList;

#[test]
fn renderer_snapshot_updates_the_perf_model_and_visible_summary() {
    let module = parse_blueprint_with_tags(
        include_str!("fixtures/observatory.fret"),
        DevToolsParts::TAGS,
    )
    .unwrap()
    .compile(DevToolsParts::TAGS)
    .unwrap();
    let skin = DevToolsSkin::new(module, "Observatory", "HierarchyRow", 20.0, 4);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let surface = tree.spawn(NodeKind::Box, Default::default());
    let other = tree.spawn(NodeKind::Box, Default::default());
    let mut tools = DevTools::default();
    tools
        .open(&mut tree, &mut store, surface, surface, &skin)
        .unwrap();
    tools
        .set_view(&mut tree, &mut store, DevToolsView::Perf)
        .unwrap();
    let perf = tools.panel_state_path("perf").unwrap();
    let timing_label = tools.panel_node("timing_status").unwrap();
    let pane = tree.parent(timing_label).unwrap();
    tree.observe_frame(&DrawList::new());
    tools.sync(&mut tree, &mut store, &mut []).unwrap();

    let default_model = store.get(perf).unwrap().as_object().unwrap().clone();
    assert!(tools.renderer_stats().is_none());
    assert!(!default_model.contains_key("renderer"));
    assert_eq!(default_model["available"], UiValue::Bool(false));
    assert!(default_model["counters"].as_object().is_some());
    assert!(tools.panel_node("renderer_summary").is_none());

    let snapshot = RendererStatsSnapshot::default().with(|stats| {
        stats.instances = 48;
        stats.draw_calls = 17;
        stats.batch_breaks = 6;
        stats.viewport_pixels = 200_000;
        stats.estimated_shaded_pixels = 600_800;
        stats.estimated_overdraw_thousandths = 3004;
        stats.pass_pixel_traffic = 2_500_000;
        stats.glyph_atlas_pages = 2;
        stats.glyph_atlas_bytes = 512 * 1024;
        stats.layer_attachment_bytes = 64 * 1024;
        stats.backdrop_attachment_bytes = 128 * 1024;
        stats.peak_offscreen_attachment_bytes = 192 * 1024;
        stats.peak_vram_estimate_bytes = 768 * 1024;
    });
    DevTools::publish_renderer_stats(&tree, other, Some(snapshot));
    assert!(tools.renderer_stats().is_none());
    tools.set_renderer_stats(snapshot);
    assert_eq!(tools.renderer_stats(), Some(snapshot));
    tools.sync(&mut tree, &mut store, &mut []).unwrap();

    let model = store.get(perf).unwrap().as_object().unwrap();
    assert_eq!(model["counters"], default_model["counters"]);
    let renderer = model["renderer"].as_object().unwrap();
    assert_eq!(renderer["instances"].as_i64(), Some(48));
    assert_eq!(
        renderer["estimated_overdraw_thousandths"].as_i64(),
        Some(3004)
    );
    let summary = renderer["summary"].as_str().unwrap();
    for metric in [
        "Draw Calls 17",
        "Batch Breaks 6",
        "Estimated Overdraw 3.00x",
        "Pass Traffic 2.50 MPix",
        "Glyph Atlas 512 KB / 2 pages",
        "Offscreen Layer 64 KB / Backdrop 128 KB",
        "VRAM Estimate 768 KB",
    ] {
        assert!(summary.contains(metric), "{summary}");
    }
    let hud = tools
        .panel_node("renderer_summary")
        .expect("declarative renderer metrics label");
    assert_eq!(tree.parent(hud), Some(pane));
    assert_eq!(
        tree.text_content(hud).map(|text| text.as_str()),
        Some(summary)
    );

    let next = snapshot.with(|stats| stats.estimated_overdraw_thousandths = 1250);
    DevTools::publish_renderer_stats(&tree, surface, Some(next));
    tools.sync(&mut tree, &mut store, &mut []).unwrap();
    assert_eq!(tools.renderer_stats(), Some(next));
    let hud = tools
        .panel_node("renderer_summary")
        .expect("updated declarative renderer metrics label");
    assert!(
        tree.text_content(hud)
            .is_some_and(|text| text.as_str().contains("1.25x"))
    );

    tools
        .set_view(&mut tree, &mut store, DevToolsView::Elements)
        .unwrap();
    DevTools::publish_renderer_stats(&tree, surface, None);
    tools
        .set_view(&mut tree, &mut store, DevToolsView::Perf)
        .unwrap();
    tools.sync(&mut tree, &mut store, &mut []).unwrap();
    assert_eq!(tools.renderer_stats(), None);
    assert_eq!(store.get(perf).unwrap().as_object(), Some(&default_model));
    assert!(tools.panel_node("renderer_summary").is_none());
    tools.close(&mut tree, &mut store, &mut []).unwrap();
}
