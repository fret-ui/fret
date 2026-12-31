use fret_core::{InputEvent, PointerId, input::PointerPhase as Mouse, layout::ViewportMetrics};
use fret_data::frame::SurfaceFrameInput;
use fret_host::{
    HostApp, SurfaceId,
    session::{HostedSurface, SurfaceCoordinates},
};

use super::common::dispatch_surface_input;

#[test]
fn input_layout_tracks_pending_geometry_independent_of_paint_invalidation() {
    use fret_base::UiSurfaceRuntime;
    use fret_core::layout::Length;
    use fret_core::{DirtyFlags, NodeKind, NodeStyle, UiTree};

    #[derive(Default)]
    struct App {
        flushes: usize,
        feedback_checks: usize,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), fret_data::BlueprintError> {
            let feedback = runtime.is_layout_feedback();
            if feedback {
                self.feedback_checks += 1;
            } else {
                self.flushes += 1;
            }
            runtime.flush(std::iter::empty())?;
            assert_eq!(runtime.has_flushed(), !feedback);
            Ok(())
        }
    }

    let mut app = App::default();
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Vw(100.0);
        }),
    );
    let child = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(24.0);
            style.height = Length::Px(24.0);
        }),
    );
    tree.append_child(root, child).unwrap();
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = fret_core::text::TextLayoutCache::new();
    let movement = Mouse::Move([1.0, 0.0]).at(PointerId::Mouse, [10.0, 10.0]);
    let frame = |coordinates: SurfaceCoordinates| {
        let surface = coordinates.surface();
        SurfaceFrameInput::new(
            root,
            ViewportMetrics::new(surface.logical_size().into()),
            surface.scale_factor(),
            0.0,
        )
        .for_surface(surface)
        .with_mapping(coordinates.mapping())
    };
    let normal = frame(SurfaceCoordinates::new([320, 180], 1.0, 1.0));

    assert!(normal.needs_layout(&ui.tree, &mut text));
    ui.prepare_input_layout(SurfaceId::ROOT, &movement, normal, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.bounds(root).unwrap().width, 320.0);
    assert_eq!(ui.tree.bounds(child).unwrap().width, 24.0);
    assert!(!normal.needs_layout(&ui.tree, &mut text));

    ui.tree.mark_dirty(child, DirtyFlags::PAINT);
    assert!(!normal.needs_layout(&ui.tree, &mut text));
    ui.prepare_input_layout(SurfaceId::ROOT, &movement, normal, &mut text, &mut app)
        .unwrap();
    assert_eq!(app.flushes, 1);
    assert_eq!(app.feedback_checks, 1);

    ui.tree
        .node_mut(child)
        .unwrap()
        .edit_style(|style| style.width = Length::Px(48.0))
        .unwrap();
    ui.tree.clear_dirty();
    assert!(normal.needs_layout(&ui.tree, &mut text));
    ui.prepare_input_layout(SurfaceId::ROOT, &movement, normal, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.bounds(child).unwrap().width, 48.0);
    assert_eq!(app.flushes, 2);
    assert_eq!(app.feedback_checks, 2);
    assert!(!normal.needs_layout(&ui.tree, &mut text));

    let resized = frame(SurfaceCoordinates::new([400, 180], 1.0, 1.0));
    assert!(resized.needs_layout(&ui.tree, &mut text));
    ui.prepare_input_layout(SurfaceId::ROOT, &movement, resized, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.bounds(root).unwrap().width, 400.0);

    let retina = frame(SurfaceCoordinates::new([800, 360], 2.0, 1.0));
    assert_eq!(retina.viewport, resized.viewport);
    assert!(retina.needs_layout(&ui.tree, &mut text));
    ui.prepare_input_layout(SurfaceId::ROOT, &movement, retina, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.surface_mapping(root), retina.mapping());
    assert!(!retina.needs_layout(&ui.tree, &mut text));
}

#[test]
fn wheel_input_synchronizes_virtual_rows_before_the_next_hit_test() {
    use fret_base::{BaseRuntime, RowKey, TreeRow};
    use fret_core::{NodeKind, NodeStyle, UiTree};
    use fret_data::{DataStore, parse_blueprint, runtime::MountedBundle};

    struct App(MountedBundle);
    impl HostApp for App {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
            std::iter::once(&mut self.0)
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"
        @fret(1)

        export component Outline() {
            tree_view &outline(
                key: "outline",
                row_height: 20dp,
                row_template: "Row",
                row_capacity: 16,
                w: 120dp,
                h: 100dp,
            ) {
                scroll_view &viewport(key: "viewport", axis: .y, w: 120dp, h: 100dp) {
                    host_slot &rows(key: "rows", w: 120dp, h: .fit) @wire(headless::TreeView::Content) as part content
                }
            }
        }

        export component Row() wraps headless::TreeView::Item {
            state row_key: RowKey = 0u64
            state label: String = ""

            row(w: 120dp, h: 20dp) as part item {
                text(label, selectable: false)
            }
        }
    "#,
            )
            .unwrap(),
            "Outline",
            Default::default(),
        )
        .unwrap();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let outline = tree.find_by_key(mount.root(), "outline").unwrap();
    tree.append_child(root, mount.root()).unwrap();
    let id = controls.control(outline).unwrap();
    controls
        .set_tree_view_rows_by_key(
            &mut tree,
            &mut store,
            id,
            (0..100).map(|index| TreeRow::new_typed(RowKey::Uint(index), format!("row-{index}"))),
        )
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut app = App(mount);
    let mut text = fret_core::text::TextLayoutCache::new();
    let surface = SurfaceCoordinates::new([320, 180], 1.0, 1.0).surface();
    let input = SurfaceFrameInput::new(
        root,
        ViewportMetrics::new(surface.logical_size().into()),
        surface.scale_factor(),
        0.0,
    )
    .for_surface(surface);
    for _ in 0..2 {
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
    }
    assert!(
        ui.controls
            .tree_view(id)
            .unwrap()
            .row_node_by_key(&RowKey::Uint(0))
            .is_some()
    );
    assert_eq!(
        ui.controls
            .tree_view(id)
            .unwrap()
            .row_node_by_key(&RowKey::Uint(99)),
        None
    );

    let wheel = InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [10.0, 10.0],
        delta: [0.0, 2500.0],
        modifiers: Default::default(),
    };
    let viewport = ui.tree.find_by_key(outline, "viewport").unwrap();
    let response = dispatch_surface_input(&mut ui, &mut Vec::new(), &wheel, |_| None);
    assert!(
        response.consumed,
        "{response:?}, viewport {:?}, limit {:?}",
        ui.tree.bounds(viewport),
        ui.tree.scroll_limit(viewport)
    );
    assert_eq!(
        ui.tree.scroll_offset(viewport),
        ui.tree.scroll_limit(viewport)
    );
    let motion = Mouse::Move([0.0, 1.0]).at(PointerId::Mouse, [10.0, 10.0]);
    let frame = ui.controls.frame_counter();
    ui.prepare_input_layout(SurfaceId::ROOT, &motion, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.controls.frame_counter(), frame);
    let view = ui.controls.tree_view(id).unwrap();
    assert_eq!(view.row_node_by_key(&RowKey::Uint(0)), None);
    let last = view.row_node_by_key(&RowKey::Uint(99)).unwrap();
    assert!(ui.tree.bounds(last).unwrap().height > 0.0);
}
