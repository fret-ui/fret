use fret_core::{ChangeSource, EventKind, UiAction, UiTree, layout::ViewportMetrics};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, parse_blueprint,
    patch::MountOptions,
    runtime::{BundleMountOptions, FretBundle},
};

#[test]
fn action_and_controller_lengths_use_the_surface_hud_scale() {
    use fret_core::layout::Length;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
action resize(Length)
export component Main() {
    button &trigger(w: 24dp, gap: 24dp) {
        on click => emit resize(24dp)
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let env = SurfaceEnvironment::new(ViewportMetrics::new([240.0, 120.0]), 2.0, 2.0);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_actions(&["resize"])
                .with_environment(env.with_hud_scale(1.5))
                .with(|options| options.capture_properties = true),
        )
        .unwrap();
    let button = mount.named_node("trigger").unwrap();
    for (hud, px) in [(1.5, 36.0), (1.0, 24.0)] {
        mount.set_surface_environment(env.with_hud_scale(hud));
        mount.flush(&mut tree, &mut store).unwrap();
        let expected = UiValue::Length(Length::Px(px));
        for prop in ["gap", "w"] {
            assert_eq!(
                mount.active_property(&store, button, prop),
                Some(&expected),
                "{prop}"
            );
        }
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
        let actions: Vec<_> = store
            .publish_frame_with_bundles(&mut tree, [], [&mut mount])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger {payload: Some(value), ..}] if *value == expected),
            "{actions:?}"
        );
    }
}

#[test]
fn keyed_row_handler_reads_staged_component_state() {
    let source = r#"@fret(1)
action report(Int) = "report"
export component Main() {
    state count: Int = 0
    out clicks: Int = count
    col {
        for key in [1u64] key key {
            button {
                on click => {
                    set count = count + 1
                    emit report(count)
                }
            }
        }
    }
}
"#;
    let module = parse_blueprint(source).unwrap().compile(&[]).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let button = mount
        .live_nodes()
        .find(|&node| mount.tag(node) == Some("button"))
        .unwrap();
    for expected in 1..=2 {
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            matches!(
                actions.as_slice(),
                [UiAction::Trigger { payload: Some(UiValue::I64(count)), .. }] if *count == expected
            ),
            "{actions:?}"
        );
        assert_eq!(mount.output("clicks"), Some(&UiValue::I64(expected)));
    }
}
