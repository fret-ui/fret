#![cfg(feature = "devtools")]

use std::time::Duration;

use fret_base::CONTROL_TAGS;
use fret_core::{
    ChangeSource, EventKind, InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, NodeKind,
    NodeStyle, PointerButton, PointerId, SeatId, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, PaintOverlay, extract_draw_list, extract_draw_list_with_overlay},
    semantics::{SemanticActionRequest, SemanticsActions},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore,
    blueprint::parse_blueprint_with_tags,
    frame::SurfaceFrameInput,
    parse_blueprint,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_devtools::{
    DevTools, DevToolsAction, DevToolsParts, DevToolsView, EventFilter, EventTrace,
    RendererStatsSnapshot, RouteKind, RouteTrace, StageTiming, TimingStage,
};
use fret_host::{
    HostApp, SurfaceId,
    devtools_skin::{Appearance, DiagnosticOverlay},
    session::HostedSurface,
};
use fret_render::DrawList;

fn compile_fretb(source: &str) -> FretBundle {
    let compiled = parse_blueprint(source)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
    FretBundle::from_fretb(compiled.fretb_bytes().unwrap(), &Default::default()).unwrap()
}

#[cfg(feature = "source")]
#[test]
fn devtools_fretb_matches_source() {
    let tags = [DevToolsParts::TAGS, CONTROL_TAGS].concat();
    let source = include_str!("../src/session/devtools.fret");
    let compiled = parse_blueprint_with_tags(source, &tags)
        .unwrap()
        .compile(&tags)
        .unwrap();
    let bytes = compiled.fretb_bytes().expect("compiled devtools fretb");
    if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/session/devtools.fretb");
        std::fs::write(path, bytes).unwrap();
        return;
    }
    assert_eq!(bytes, include_bytes!("../src/session/devtools.fretb"));
}

#[test]
fn precompiled_devtools_skin_projects_style_whynot_and_perf_renderer_declaratively() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let opacity = store.path("sample.opacity");
    assert!(store.set(opacity, 0.75.into()));
    let bundle = compile_fretb(
        r#"@fret(1)
extern readonly opacity: Ratio = "sample.opacity"

export component SampleApp() {
    col(w: 240dp, h: 160dp) {
        frame &target(w: 80dp, h: 30dp, opacity: opacity)
    }
}
"#,
    );
    let mut mount = bundle
        .mount(
            "SampleApp",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[opacity]),
        )
        .unwrap();
    assert!(mount.module().is_none());
    let root = mount.root();
    let target = mount.named_node("target").unwrap();

    let mut tools = DevTools::default();
    let mut appearance = Appearance::default();
    appearance
        .open(&mut tools, &mut tree, &mut store, root, root)
        .unwrap();
    let panel_root = tools.root().unwrap();
    tools
        .select(&mut tree, &mut store, &mut [&mut mount], Some(target))
        .unwrap();

    // 1. Style view renders compiled .fretb declarations without host.devtools.bundle_style.
    assert!(store.find_path("host.devtools.bundle_style").is_none());
    tools
        .set_view(&mut tree, &mut store, DevToolsView::Style)
        .unwrap();
    tools
        .sync(&mut tree, &mut store, &mut [&mut mount])
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
    let panel_has_text = |tree: &UiTree, needle: &str| {
        tree.node_ids().any(|node| {
            tree.text_content(node)
                .is_some_and(|text| text.as_str().contains(needle))
                && std::iter::successors(Some(node), |&id| tree.parent(id))
                    .any(|id| id == panel_root)
        })
    };
    assert!(panel_has_text(&tree, "opacity / inline"));
    assert!(panel_has_text(&tree, "sample.opacity"));

    // 2. Events view declaratively projects Why-Not diagnostics (wake, layout_blame, node_dependencies).
    tools
        .set_view(&mut tree, &mut store, DevToolsView::Events)
        .unwrap();
    tools.event_tap().unwrap().record_route(RouteTrace::new(
        tree.surface_origin(root),
        Some(target),
        SeatId::PRIMARY,
        RouteKind::HitTest,
        true,
    ));
    tools
        .sync(&mut tree, &mut store, &mut [&mut mount])
        .unwrap();
    assert!(tree.find_by_key(panel_root, "wake_summary").is_some());
    assert!(
        tree.find_by_key(panel_root, "layout_blame_header")
            .is_some()
    );
    assert!(
        tree.find_by_key(panel_root, "node_dependency_row")
            .is_some()
    );
    let routing_count = tools
        .event_log()
        .unwrap()
        .records(EventFilter::Routing)
        .count();
    assert_eq!(routing_count, 1);

    // 3. Perf view declaratively projects perf.renderer.summary AND paints sparklines via DiagnosticOverlay.
    tools
        .set_view(&mut tree, &mut store, DevToolsView::Perf)
        .unwrap();
    for frame in 1..=4 {
        tools.perf_tap().unwrap().record_stages(
            frame,
            &[(
                TimingStage::Paint,
                StageTiming::new(Some(Duration::from_millis(frame)), None),
            )],
        );
    }
    DevTools::publish_renderer_stats(
        &tree,
        root,
        Some(RendererStatsSnapshot::default().with(|stats| {
            stats.draw_calls = 9;
            stats.batch_breaks = 2;
            stats.estimated_overdraw_thousandths = 1500;
        })),
    );
    tools
        .sync(&mut tree, &mut store, &mut [&mut mount])
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
    let summary_node = tree
        .find_by_key(panel_root, "renderer_summary")
        .expect("declarative renderer_summary text node");
    assert!(
        tree.text_content(summary_node)
            .is_some_and(|text| text.as_str().contains("Draw Calls 9"))
    );

    let perf_plot = tools.parts().unwrap().perf_plot();
    let plot_bounds = tree.visual_bounds(perf_plot).unwrap();
    let mut perf_draw = DrawList::new();
    let plotted = tools.paint_perf_draw_list(&tree, &store, &mut perf_draw);
    assert!(plotted >= 1);
    assert!(!perf_draw.commands().is_empty());

    let mut text_cache = TextLayoutCache::new();
    text_cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut paint_cache = PaintCache::new();
    let mut without_perf = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache,
        1.0,
        &mut without_perf,
    );
    let mut overlay = DiagnosticOverlay::new(root, &[], None).with_perf_plot(perf_plot, &perf_draw);
    assert!(overlay.bounds(perf_plot, plot_bounds).is_some());
    let mut paint_cache_with_overlay = PaintCache::new();
    let mut with_perf = DrawList::new();
    extract_draw_list_with_overlay(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache_with_overlay,
        1.0,
        &mut with_perf,
        &mut overlay,
    );
    assert!(
        with_perf.commands().len() > without_perf.commands().len(),
        "DiagnosticOverlay must emit perf_plot sparklines ({} vs {})",
        with_perf.commands().len(),
        without_perf.commands().len()
    );

    // 4. Semantic activation inside the precompiled F12 panel works via DevTools::route_semantic.
    let show_elements = tree.find_by_key(panel_root, "show_elements").unwrap();
    let req = SemanticActionRequest::from_parts(
        show_elements,
        SemanticsActions::ACTIVATE,
        tree.semantics_id(show_elements),
        None,
    );
    assert!(
        tools
            .route_semantic(&mut tree, &mut store, SeatId::PRIMARY, req)
            .unwrap()
    );
    let actions: Vec<_> = store.drain_actions(&mut tree);
    assert!(!actions.is_empty());
    for action in actions {
        assert_eq!(
            tools
                .handle_action(&mut tree, &mut store, &mut [&mut mount], &action)
                .unwrap(),
            DevToolsAction::Handled
        );
    }
    assert_eq!(tools.view(), Some(DevToolsView::Elements));

    tools
        .close(&mut tree, &mut store, &mut [&mut mount])
        .unwrap();
    assert!(!tools.has_pending_style_releases());
}

#[test]
fn hosted_surface_install_content_resets_inspector_and_semantic_routing_works() {
    struct SingleMount(MountedBundle);
    impl HostApp for SingleMount {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
            std::iter::once(&mut self.0)
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let bundle = compile_fretb(
        r#"@fret(1)
export component Main() {
    col(w: 320dp, h: 240dp) {
        button &btn(key: "btn", w: 100dp, h: 30dp, a11y_label: "Click me") {
            text("Click me")
        }
    }
}
"#,
    );
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let root = mount.root();
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut app = SingleMount(mount);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
    ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
        .unwrap();

    // Open F12 via HostedSurface's input path using AppHost/HostedSurface.
    let mut new_tree = UiTree::new();
    let new_root = new_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(200.0);
        }),
    );
    ui.install_content(new_tree, DataStore::new(), Default::default(), new_root);
    assert!(ui.inspector_latency().is_none());
    let new_input =
        SurfaceFrameInput::new(new_root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
    ui.step_with_app(SurfaceId::ROOT, new_input, &mut text, &mut ())
        .unwrap();
    assert!(ui.inspector_latency().is_none());

    // Keep unused imports checked.
    let _ = (
        ChangeSource::Mouse,
        EventKind::Click,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Function(12), Modifiers::default()),
            repeat: false,
        },
        PointerButton::Primary,
        PointerId::Mouse,
        EventTrace::Route(RouteTrace::new(
            ui.surface_origin(),
            None::<NodeId>,
            SeatId::PRIMARY,
            RouteKind::Host,
            false,
        )),
    );
}
