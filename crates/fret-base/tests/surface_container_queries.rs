#![forbid(unsafe_code)]

use fret_base::{BaseRuntime, UiSurfaceRuntime};
use fret_core::{
    ChangeSource, EventKind, NodeKind, SeatId, UiAction, UiTree,
    layout::{AvailableSpace, AxisSizing, Length, Size, ViewportMetrics},
    paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{Color, DrawCmd, DrawList};

#[derive(Default)]
struct Scene {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    text: TextLayoutCache,
    paint_cache: PaintCache,
    draw_list: DrawList,
}

impl Scene {
    fn mount(&mut self, source: &str, actions: &[&str]) -> MountedBundle {
        FretBundle::compile_single_module(source)
            .unwrap()
            .mount(
                "Main",
                &mut self.tree,
                &mut self.store,
                BundleMountOptions {
                    actions,
                    ..Default::default()
                },
            )
            .unwrap()
    }

    fn surface(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut self.text,
                paint_cache: &mut self.paint_cache,
                draw_list: &mut self.draw_list,
            },
            &mut self.controls,
        )
    }
}

#[test]
fn mixed_mount_queries_settle_paint_geometry_and_branches_in_each_surface_step() {
    let mut scene = Scene::default();
    const APP: &str = r##"@fret(1)
action clicked() = "surface.clicked"
export component Main() {
    col &host(w: 100vw, h: 100px) @container(axis: .inline) {
        render_slot &leaf(w: 72px) {
            when container.w > 100px { w: 1rem + 4px }
        }
        frame &chip(w: 12px, h: 12px, bg: #000) {
            when container.w > 100px { bg: #fff }
            on click => emit clicked()
        }
        col &body {
            if container.w > 100px { frame &wide(w: 8px, h: 8px) }
            else { frame &narrow(w: 8px, h: 8px) }
        }
    }
}
"##;
    let mut bundle = scene.mount(APP, &["surface.clicked"]);
    let mut source = parse_blueprint(APP)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut scene.tree,
            &mut scene.store,
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = scene.tree.spawn(NodeKind::Box, Default::default());
    scene.tree.append_child(root, source.root()).unwrap();
    scene.tree.append_child(root, bundle.root()).unwrap();
    let nodes = ["host", "leaf", "chip"].map(|name| {
        [
            source.named_node(name).unwrap(),
            bundle.named_node(name).unwrap(),
        ]
    });
    let [hosts, leaves, chips] = nodes;
    let action = source.host_action("surface.clicked").unwrap();
    for (index, (width, leaf_width, leaf_height, color, visible, absent)) in [
        (80.0, 72.0, 18.0, Color::BLACK, "narrow", "wide"),
        (160.0, 20.0, 36.0, Color::WHITE, "wide", "narrow"),
        (80.0, 72.0, 18.0, Color::BLACK, "narrow", "wide"),
    ]
    .into_iter()
    .enumerate()
    {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([width, 100.0]), 1.0, 0.0)
            .with_frame_epoch(index as u64 + 1);
        let mut layouts = 0;
        let mut scratch = None;
        for chip in chips {
            assert!(
                scene
                    .tree
                    .trigger(chip, &EventKind::Click, ChangeSource::Programmatic)
            );
        }
        let frame = scene
            .surface()
            .step_with_bundles(input, [&mut source], [&mut bundle], |input, tree, text| {
                layouts += 1;
                if layouts == 1 {
                    scratch = tree.push_scratch_str("surface layout sample");
                    tree.emit_trigger(
                        chips[0],
                        action,
                        None,
                        ChangeSource::Programmatic,
                        SeatId::PRIMARY,
                    );
                }
                input.layout_with_measure(tree, text, |id, kind, _, known, available| {
                    if !leaves.contains(&id) {
                        return Size::ZERO;
                    }
                    assert!(matches!(kind, NodeKind::RenderSlot { .. }));
                    let width = known.width.unwrap_or(match available.width {
                        AvailableSpace::Definite(width) => width,
                        _ => 72.0,
                    });
                    Size {
                        width,
                        height: if width <= 20.0 { 36.0 } else { 18.0 },
                    }
                });
            })
            .unwrap();

        assert!(frame.repainted);
        if index == 0 {
            assert!((1..=2).contains(&layouts));
        } else {
            assert_eq!(layouts, 2, "surface width {width}");
        }
        assert_eq!(
            scene.tree.resolve_str(&[], scratch.unwrap()),
            Some("surface layout sample")
        );
        for ((host, leaf), chip) in hosts.into_iter().zip(leaves).zip(chips) {
            assert_eq!(scene.tree.bounds(host).unwrap().width, width);
            let bounds = scene.tree.bounds(leaf).unwrap();
            assert_eq!([bounds.width, bounds.height], [leaf_width, leaf_height]);
            assert_eq!(scene.tree.style(chip).unwrap().background, color);
        }
        assert!(
            scene
                .draw_list
                .commands()
                .iter()
                .any(|cmd| { matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == color) })
        );
        for node in [source.named_node(visible), bundle.named_node(visible)] {
            assert!(scene.tree.bounds(node.unwrap()).is_some());
        }
        assert_eq!(
            [source.named_node(absent), bundle.named_node(absent)],
            [None; 2]
        );
        assert_eq!(
            [source.named_node("leaf"), bundle.named_node("leaf")],
            leaves.map(Some)
        );
        assert_eq!(scene.tree.pending_actions().len(), 1);
        assert_eq!(scene.tree.queued_authored_input().0.len(), 2);
        let delivered = scene
            .surface()
            .publish_with_bundles([&mut source], [&mut bundle], |_, _, _, _| {})
            .unwrap();
        let triggers = delivered
            .into_actions()
            .map(|event| match event {
                UiAction::Trigger {
                    source,
                    action: delivered,
                    ..
                } => {
                    assert_eq!(delivered, action);
                    source
                }
                other => panic!("unexpected action {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(triggers, [chips[0], chips[1], chips[0]]);
        assert!(!scene.tree.has_input_output());
    }
    let idle = scene
        .surface()
        .publish_with_bundles([&mut source], [&mut bundle], |_, _, _, _| {})
        .unwrap();
    assert!(idle.actions.is_empty());
    assert!(!scene.tree.has_input_output());
}

#[test]
fn split_surface_reprojects_paint_without_relayout_or_consuming_new_input() {
    let mut scene = Scene::default();
    let mut mount = scene.mount(
        r##"@fret(1)
action pressed() = "surface.pressed"
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &chip(w: 20px, h: 20px, bg: #000) {
            when container.w > 100px { w: 40px; bg: #fff }
            on click => emit pressed()
        }
    }
}
"##,
        &["surface.pressed"],
    );
    let root = mount.root();
    let chip = mount.named_node("chip").unwrap();
    let action = mount.action(0).unwrap();
    let path = scene.store.path("next-frame");
    assert!(scene.store.set(path, 0_i64.into()));
    let ingress = scene.store.enable_ingress();
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([160.0, 80.0]), 1.0, 0.0);

    let mut surface = scene.surface();
    surface.set_frame_metrics(input);
    let batch = surface
        .publish_with_bundles([], [&mut mount], |_, _, _, _| {})
        .unwrap();
    assert!(batch.actions.is_empty());
    let mut layouts = 0;
    surface
        .finish_with_bundles(input, [&mut mount], |input, tree, text| {
            layouts += 1;
            if layouts == 1 {
                tree.emit_trigger(
                    chip,
                    action,
                    None,
                    ChangeSource::Programmatic,
                    SeatId::PRIMARY,
                );
                ingress.submit(path, 1_i64.into());
            }
            input.layout(tree, text);
        })
        .unwrap();
    assert_eq!(layouts, 1);
    assert_eq!(scene.tree.bounds(chip).unwrap().width, 40.0);
    assert_eq!(scene.tree.style(chip).unwrap().background, Color::WHITE);
    assert_eq!(scene.tree.pending_actions().len(), 1);
    assert!(scene.store.has_pending_ingress());
    assert_eq!(scene.store.get(path), Some(&UiValue::I64(0)));

    let batch = scene
        .surface()
        .publish_with_bundles([], [&mut mount], |_, _, _, _| {})
        .unwrap();
    assert!(matches!(
        batch.actions.as_slice(),
        [fret_data::frame::PublishedAction {
            action: UiAction::Trigger { action: delivered, .. },
            ..
        }] if *delivered == action
    ));
    assert!(scene.tree.pending_actions().is_empty());
    assert_eq!(scene.store.get(path), Some(&UiValue::I64(1)));
}

#[test]
fn paint_only_container_feedback_settles_a_single_mount_round_trip() {
    let mut scene = Scene::default();
    let mut bundle = scene.mount(
        r##"@fret(1)
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &chip(w: 20px, h: 20px, bg: #000) {
            when container.w > 100px { bg: #fff }
        }
    }
}
"##,
        &[],
    );
    let root = bundle.root();
    let chip = bundle.named_node("chip").unwrap();
    for (index, (width, color)) in [
        (80.0, Color::BLACK),
        (160.0, Color::WHITE),
        (80.0, Color::BLACK),
    ]
    .into_iter()
    .enumerate()
    {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([width, 80.0]), 1.0, 0.0);
        let mut layouts = 0;
        scene
            .surface()
            .step_with_bundles(input, [], [&mut bundle], |input, tree, text| {
                layouts += 1;
                input.layout(tree, text);
            })
            .unwrap();
        assert_eq!(layouts, 1);
        assert_eq!(bundle.named_node("chip"), Some(chip));
        assert_eq!(scene.tree.style(chip).unwrap().background, color);
        if index == 0 {
            bundle.flush(&mut scene.tree, &mut scene.store).unwrap();
        }
    }
}

#[test]
fn surface_caps_bundle_corrections_if_host_geometry_changes_each_solve() {
    let mut scene = Scene::default();
    let mut mount = scene.mount(
        r#"@fret(1)
export component Main() {
    col &host(w: 80px, h: 80px) @container(axis: .inline) {
        frame(w: 72px, h: 20px) {
            when container.w > 100px { w: 1rem + 4px }
        }
    }
}
"#,
        &[],
    );
    let host = mount.named_node("host").unwrap();
    let input = SurfaceFrameInput::new(mount.root(), ViewportMetrics::new([200.0, 80.0]), 1.0, 0.0);
    let mut layouts = 0;
    scene
        .surface()
        .step_with_bundles(input, [], [&mut mount], |input, tree, text| {
            layouts += 1;
            let width = if layouts % 2 == 1 { 160.0 } else { 80.0 };
            tree.node_mut(host)
                .unwrap()
                .edit_style(|style| style.w = Some(AxisSizing::Fixed(Length::Px(width))))
                .unwrap();
            input.layout(tree, text);
        })
        .unwrap();

    assert_eq!(layouts, 5);
    assert!(scene.tree.has_anim_frame_request());
}
