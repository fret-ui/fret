use fret_base::{BaseRuntime, UiSurfaceRuntime};
use fret_core::{
    ModFrameUsage, UiTree,
    layout::ViewportMetrics,
    paint::PaintCache,
    runtime::{ModRuntimeState, ModRuntimeUsage},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    runtime::FretBundle,
};
use fret_render::DrawList;

#[test]
fn refresh_and_mixed_publication_keep_quota_diagnostics_for_one_tree_epoch() {
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let app = "@fret(1)\nexport component Main() { frame }";
    let mut blueprint = parse_blueprint(app)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let mut bundle = FretBundle::compile_single_module(app)
        .unwrap()
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let mod_id = tree.register_mod_runtime(ModFrameUsage::default());
    assert_eq!(
        tree.record_mod_runtime_usage(
            mod_id,
            ModFrameUsage {
                resources: ModRuntimeUsage {
                    offscreen_layers: 1,
                    ..Default::default()
                },
                ..Default::default()
            }
        ),
        Some(ModRuntimeState::Quarantined)
    );

    let (mut text, mut paint_cache, mut draw_list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    for epoch in [12, 13] {
        let input = SurfaceFrameInput::new(
            blueprint.root(),
            ViewportMetrics::new([80.0, 60.0]),
            1.0,
            0.0,
        )
        .with_frame_epoch(epoch);
        let mut surface = UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut tree,
                store: &mut store,
                text: &mut text,
                paint_cache: &mut paint_cache,
                draw_list: &mut draw_list,
            },
            &mut controls,
        );
        let check = |tree: &UiTree| {
            let diagnostics = tree.last_mod_frame_diagnostics();
            if epoch == 12 {
                assert_eq!(diagnostics.len(), 1);
                assert_eq!(diagnostics[0].mod_id, mod_id);
                assert_eq!(diagnostics[0].diagnostic.code, "W603");
            } else {
                assert!(diagnostics.is_empty());
            }
        };
        surface.refresh_for_input(input, [&mut blueprint]).unwrap();
        check(surface.frame.tree);
        surface
            .publish_with_bundles([&mut blueprint], [&mut bundle], |_, _, _, _| {})
            .unwrap();
        check(surface.frame.tree);
        surface
            .finish_with_context(
                input,
                (),
                |(), input, tree, text| input.layout(tree, text),
                |()| None,
            )
            .unwrap();
        check(&tree);
    }
}

#[test]
fn steady_mixed_publication_of_sixteen_mounts_does_not_allocate() {
    const APP: &str = r##"@fret(1)
extern readonly alpha: Number
tokens Palette { ink: Color = #121212 }
theme light for Palette { ink = #eeeeee }
skin Card { bg: $Palette.ink }
export component Main() {
    frame &card(skin: Card, opacity: alpha) @theme(apply: light)
    stack &host(w: 80px, h: 60px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &popup(w: 20px, h: 20px) @portal(to: &host)
    }
}
"##;
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let alpha = store.path("alpha");
    assert!(store.set(alpha, 1.0.into()));
    let app = parse_blueprint(APP).unwrap().compile(&[]).unwrap();
    let bundle = FretBundle::compile_single_module(APP).unwrap();
    let mut blueprints: [_; 8] = std::array::from_fn(|_| {
        app.mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap()
    });
    let mut bundles: [_; 8] = std::array::from_fn(|_| {
        bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                fret_data::runtime::BundleMountOptions {
                    extern_paths: &[alpha],
                    ..Default::default()
                },
            )
            .unwrap()
    });
    let cards: Vec<_> = blueprints
        .iter()
        .map(|mount| mount.named_node("card").unwrap())
        .chain(
            bundles
                .iter()
                .map(|mount| mount.named_node("card").unwrap()),
        )
        .collect();
    let popups: Vec<_> = blueprints
        .iter()
        .map(|mount| mount.named_node("popup").unwrap())
        .chain(
            bundles
                .iter()
                .map(|mount| mount.named_node("popup").unwrap()),
        )
        .map(|popup| (popup, tree.opening_id(popup).unwrap()))
        .collect();
    let (mut text, mut paint_cache, mut draw_list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let mut publish = |value: f64| {
        assert!(store.set(alpha, value.into()));
        let mut surface = UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut tree,
                store: &mut store,
                text: &mut text,
                paint_cache: &mut paint_cache,
                draw_list: &mut draw_list,
            },
            &mut controls,
        );
        let batch = surface
            .publish_with_bundles(&mut blueprints, &mut bundles, |_, _, _, _| {})
            .unwrap();
        assert!(batch.actions.is_empty());
        for &(popup, opening) in &popups {
            assert_eq!(surface.frame.tree.opening_id(popup), Some(opening));
        }
        for &node in &cards {
            assert_eq!(
                surface.frame.tree.style(node).unwrap().opacity,
                value as f32
            );
        }
    };
    for step in 0..16 {
        publish(f64::from(step) / 32.0);
    }
    let allocations = allocation_counter::measure(|| {
        for step in 16..48 {
            publish(f64::from(step) / 64.0);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}
