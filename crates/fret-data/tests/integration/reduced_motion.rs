use fret_data::runtime::FretBundle;

#[test]
fn reduced_surface_motion_keeps_the_final_direction_and_resolves_viewport_units_again() {
    use fret_core::{UiTree, layout::ViewportMetrics};

    use fret_data::{DataStore, SurfaceEnvironment};

    let source = r#"@fret(1)
keyframes slide {
    from { x: 10vw; y: 10vh; opacity: 0.25 }
    to { x: 20vw; y: 20vh; opacity: 0.75 }
}
export component Main() {
    col {
        row &alternate @animation(track: "slide", frames: slide, duration: 1s, iterations: 2, direction: .alternate, fill: .forwards)
        row &reverse @animation(track: "slide", frames: slide, duration: 1s, iterations: 2, direction: .alternate_reverse, fill: .forwards)
    }
}
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let environment = |size| {
        let mut environment = SurfaceEnvironment::new(ViewportMetrics::new(size), 1.0, 1.0);
        environment.reduced_motion = Some(true);
        environment
    };
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            fret_data::runtime::BundleMountOptions::default()
                .with_environment(environment([200.0, 300.0])),
        )
        .unwrap();
    let [alternate, reverse] = ["alternate", "reverse"].map(|name| mount.named_node(name).unwrap());
    let check = |tree: &UiTree, low, high| {
        for (node, point, opacity) in [(alternate, low, 0.25), (reverse, high, 0.75)] {
            assert_eq!(tree.transform(node).unwrap().translate, point);
            assert_eq!(tree.style(node).unwrap().opacity, opacity);
            assert!(!tree.animation_running(node));
        }
    };
    check(&tree, [20.0, 30.0], [40.0, 60.0]);

    mount.set_surface_environment(environment([400.0, 500.0]));
    mount.flush(&mut tree, &mut store).unwrap();
    check(&tree, [40.0, 50.0], [80.0, 100.0]);
}
