use fret_core::input::CaptureRequest;
use fret_core::layout::Length;
use fret_core::text::TextLayoutCache;
use fret_core::{InputEvent, NodeId, NodeKind, NodeStyle, PointerId, UiTree};
use fret_render::Rect;

use super::helpers::SURFACE;
use crate::SurfaceId;
use crate::session::{HostApp, HostedSurface};

#[derive(Default)]
pub(super) struct Consumer {
    tree: Option<accesskit_consumer::Tree>,
    offers: usize,
    updates: usize,
    sampled_at: Option<std::time::Instant>,
}

impl Consumer {
    fn publish(
        &mut self,
        bridge: &mut crate::a11y::Accessibility,
        ui: Option<&mut HostedSurface>,
        coordinates: crate::session::SurfaceCoordinates,
        text: &mut TextLayoutCache,
    ) {
        self.publish_at(bridge, ui, coordinates, text, std::time::Instant::now());
    }

    fn publish_at(
        &mut self,
        bridge: &mut crate::a11y::Accessibility,
        ui: Option<&mut HostedSurface>,
        coordinates: crate::session::SurfaceCoordinates,
        text: &mut TextLayoutCache,
        now: std::time::Instant,
    ) -> Option<std::time::Instant> {
        let mut sampled_at = self.sampled_at;
        let next = crate::session::window::publish_accessibility(
            bridge,
            ui.map(|ui| (SURFACE, ui)),
            coordinates,
            (text, &mut ()),
            &mut sampled_at,
            now,
            |produce| {
                self.offers += 1;
                self.deliver(produce());
            },
        );
        self.sampled_at = sampled_at;
        next
    }

    pub(super) fn deliver(&mut self, update: accesskit::TreeUpdate) {
        use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
        struct IgnoreChanges;
        impl TreeChangeHandler for IgnoreChanges {
            fn node_added(&mut self, _: &NodeRef<'_>) {}
            fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
            fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
            fn node_removed(&mut self, _: &NodeRef<'_>) {}
        }
        self.updates += 1;
        if let Some(tree) = &mut self.tree {
            tree.update_and_process_changes(update, &mut IgnoreChanges);
        } else {
            self.tree = Some(Tree::new(update, true));
        }
    }

    pub(super) fn tree(&self) -> &accesskit_consumer::Tree {
        self.tree.as_ref().unwrap()
    }
}

fn accessibility_scroll_surface() -> (HostedSurface, NodeId) {
    use fret_core::layout::Overflow;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let scroll_view = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(30.0);
                style.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    tree.spawn_child(
        scroll_view,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(200.0);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    (
        HostedSurface::new(tree, Default::default(), Default::default(), root),
        scroll_view,
    )
}

#[test]
fn native_accesskit_coalesces_scroll_geometry_and_flushes_the_settle() {
    use std::time::{Duration, Instant};

    use crate::a11y::Accessibility;
    use crate::driver_core::NativeScroll;
    use crate::session::SurfaceCoordinates;
    use fret_core::input::{InputDeviceId, PhysicalSequenceId, ScrollPhase, ScrollSourceId};

    let (mut ui, scroll_view) = accessibility_scroll_surface();
    let mut text = TextLayoutCache::new();
    let coordinates = SurfaceCoordinates::new([100, 30], 1.0, 1.0);
    ui.layout(coordinates.surface(), &mut text).unwrap();
    let mut bridge = Accessibility::default();
    let mut consumer = Consumer::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut publish =
        |consumer: &mut Consumer, bridge: &mut Accessibility, ui: &mut HostedSurface, ms| {
            consumer.publish_at(bridge, Some(ui), coordinates, &mut text, at(ms))
        };
    assert_eq!(publish(&mut consumer, &mut bridge, &mut ui, 0), None);
    assert_eq!((consumer.offers, consumer.updates), (0, 0));
    bridge.set_active(true);
    publish(&mut consumer, &mut bridge, &mut ui, 0);
    let initial = (consumer.offers, consumer.updates);
    let viewport = bridge.published_id(scroll_view).unwrap();
    let tree_id = ui.tree_id;
    let scroll_y = |consumer: &Consumer| {
        consumer
            .tree()
            .state()
            .node_by_tree_local_id(viewport, tree_id)
            .unwrap()
            .data()
            .scroll_y()
    };

    let source = ScrollSourceId {
        device: InputDeviceId(1),
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(1),
    };
    let note_scroll = |ui: &mut HostedSurface, phase, ms| {
        let mut scroll = NativeScroll::cancel(source, ms * 1_000_000);
        scroll.sample.phase = phase;
        ui.accessibility_scroll.observe(scroll, at(ms));
    };
    for ms in (10..=90).step_by(10) {
        let phase = if ms == 10 {
            ScrollPhase::Started
        } else {
            ScrollPhase::Moved
        };
        note_scroll(&mut ui, phase, ms);
        assert!(ui.tree.set_scroll_offset(scroll_view, [0.0, ms as f32]));
        assert_eq!(
            publish(&mut consumer, &mut bridge, &mut ui, ms),
            Some(at(100))
        );
        assert_eq!(scroll_y(&consumer), Some(0.0));
        assert_eq!((consumer.offers, consumer.updates), initial);
    }
    assert_eq!(
        publish(&mut consumer, &mut bridge, &mut ui, 99),
        Some(at(100))
    );
    assert_eq!((consumer.offers, consumer.updates), initial);
    assert_eq!(publish(&mut consumer, &mut bridge, &mut ui, 100), None);
    assert_eq!(scroll_y(&consumer), Some(90.0));
    let at_deadline = (consumer.offers, consumer.updates);
    assert_eq!(at_deadline, (initial.0 + 1, initial.1 + 1));

    note_scroll(&mut ui, ScrollPhase::Moved, 110);
    assert!(ui.tree.set_scroll_offset(scroll_view, [0.0, 110.0]));
    assert_eq!(
        publish(&mut consumer, &mut bridge, &mut ui, 110),
        Some(at(200))
    );
    assert_eq!(scroll_y(&consumer), Some(90.0));
    assert_eq!((consumer.offers, consumer.updates), at_deadline);
    note_scroll(&mut ui, ScrollPhase::Ended, 111);
    assert_eq!(publish(&mut consumer, &mut bridge, &mut ui, 111), None);
    assert_eq!(scroll_y(&consumer), Some(110.0));
    let settled = (consumer.offers, consumer.updates);
    assert_eq!(settled, (at_deadline.0 + 1, at_deadline.1 + 1));
    assert_eq!(publish(&mut consumer, &mut bridge, &mut ui, 112), None);
    assert_eq!((consumer.offers, consumer.updates), settled);
}

#[test]
fn native_accesskit_waits_for_a_winning_touch_pan_before_coalescing() {
    use std::time::{Duration, Instant};

    use crate::a11y::Accessibility;
    use crate::session::{
        SurfaceCoordinates,
        driver::input::{InputStamp, dispatch_stamped_input},
    };
    use fret_core::input::{InputDeviceId, PointerCapture, PointerPhase};
    use fret_core::{InputOrigin, PointerButton};

    let (mut ui, viewport) = accessibility_scroll_surface();
    let mut text = TextLayoutCache::new();
    let coordinates = SurfaceCoordinates::new([100, 30], 1.0, 1.0);
    ui.tree.set_reduced_motion(true);
    ui.layout(coordinates.surface(), &mut text).unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut consumer = Consumer::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, at(0));
    let address = bridge.published_id(viewport).unwrap();
    let tree_id = ui.tree_id;
    let offset = |consumer: &Consumer| {
        consumer
            .tree()
            .state()
            .node_by_tree_local_id(address, tree_id)
            .unwrap()
            .data()
            .scroll_y()
    };

    assert!(
        ui.tree
            .capture_pointer(CaptureRequest::pointer(PointerCapture {
                id: PointerId::Mouse,
                button: PointerButton::Primary,
                target: viewport,
                pointer_lock: false,
                cancel_on_escape: false,
            }))
    );
    assert!(ui.tree.set_scroll_offset(viewport, [0.0, 3.0]));
    assert_eq!(
        consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, at(5)),
        None
    );
    assert_eq!(offset(&consumer), Some(3.0));

    let device = InputDeviceId(7);
    let finger = PointerId::Touch(1);
    let dispatch = |ui: &mut HostedSurface, event: InputEvent| {
        dispatch_stamped_input(
            ui,
            &event,
            InputOrigin::Real,
            InputStamp::Pointer(device, None),
            |_| None,
        )
    };
    let _ = dispatch(
        &mut ui,
        PointerPhase::Down(PointerButton::Primary).at(finger, [10.0, 26.0]),
    );
    ui.observe_accessibility_pointer(device, finger);
    assert!(ui.active_touches.contains(&finger));
    assert!(ui.tree.set_scroll_offset(viewport, [0.0, 6.0]));
    assert_eq!(
        consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, at(10)),
        None
    );
    assert_eq!(offset(&consumer), Some(6.0));

    let _ = dispatch(
        &mut ui,
        PointerPhase::Move([0.0, -18.0]).at(finger, [10.0, 8.0]),
    );
    ui.observe_accessibility_pointer(device, finger);
    let scrolled = f64::from(ui.tree.scroll_offset(viewport)[1]);
    assert!(scrolled > 6.0);
    assert_eq!(
        consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, at(20)),
        Some(at(110))
    );
    assert_eq!(offset(&consumer), Some(6.0));

    let _ = dispatch(&mut ui, InputEvent::PointerCancel { id: finger });
    assert_eq!(
        consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, at(21)),
        None
    );
    assert_eq!(offset(&consumer), Some(scrolled));
}

#[test]
fn dock_accesskit_scroll_deadlines_belong_to_the_moving_pane() {
    use std::time::{Duration, Instant};

    use crate::driver_core::NativeScroll;
    use crate::session::{SurfaceCoordinates, Surfaces, docking::DockAccessibility};
    use fret_core::behaviors::KeepLifecycle;
    use fret_core::input::{InputDeviceId, PhysicalSequenceId, ScrollPhase, ScrollSourceId};

    let [(mut first, first_scroll), (mut second, second_scroll)] =
        std::array::from_fn(|_| accessibility_scroll_surface());
    let mut text = TextLayoutCache::new();
    let coordinates = SurfaceCoordinates::new([100, 30], 1.0, 1.0);
    for ui in [&mut first, &mut second] {
        ui.layout(coordinates.surface(), &mut text).unwrap();
    }
    let other = SurfaceId(SURFACE.0 + 1);
    let mut surfaces = Surfaces::from([
        (SURFACE, (Box::new(first), KeepLifecycle::Keep)),
        (other, (Box::new(second), KeepLifecycle::Keep)),
    ]);
    let panes = [(SURFACE, 0.0), (other, 100.0)].map(|(id, x)| {
        let bounds = Rect::new(x, 0.0, 100.0, 30.0);
        (
            id,
            fret_dockspace::PanePlacement::new(
                dockspace::SurfaceId::const_new::<1>(),
                dockspace::ItemId::try_new(id.0).unwrap(),
                bounds,
                bounds,
            ),
        )
    });
    let mapping = SurfaceCoordinates::new([200, 30], 1.0, 1.0).mapping();
    let mut dock = DockAccessibility::default();
    dock.set_active(true);
    let mut consumer = Consumer::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut publish =
        |dock: &mut DockAccessibility, surfaces: &mut Surfaces, consumer: &mut Consumer, ms| {
            dock.publish(
                &panes,
                Some(SURFACE),
                mapping,
                (surfaces, &mut text, &mut ()),
                at(ms),
                |update| consumer.deliver(update),
            );
            dock.next_scroll_update
        };
    let offset = |dock: &DockAccessibility, surfaces: &Surfaces, consumer: &Consumer, id, node| {
        let address = dock.panes[&id].bridge.published_id(node).unwrap();
        let tree_id = surfaces[&id].0.tree_id;
        consumer
            .tree()
            .state()
            .node_by_tree_local_id(address, tree_id)
            .unwrap()
            .data()
            .scroll_y()
    };
    assert_eq!(publish(&mut dock, &mut surfaces, &mut consumer, 0), None);

    let source = ScrollSourceId {
        device: InputDeviceId(1),
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(1),
    };
    let mut scroll = NativeScroll::cancel(source, 10_000_000);
    scroll.sample.phase = ScrollPhase::Started;
    let (first, _) = surfaces.get_mut(&SURFACE).unwrap();
    first.accessibility_scroll.observe(scroll, at(10));
    assert!(first.tree.set_scroll_offset(first_scroll, [0.0, 15.0]));
    assert!(
        surfaces
            .get_mut(&other)
            .unwrap()
            .0
            .tree
            .set_scroll_offset(second_scroll, [0.0, 20.0])
    );
    assert_eq!(
        publish(&mut dock, &mut surfaces, &mut consumer, 10),
        Some(at(100))
    );
    assert_eq!(
        offset(&dock, &surfaces, &consumer, SURFACE, first_scroll),
        Some(0.0)
    );
    assert_eq!(
        offset(&dock, &surfaces, &consumer, other, second_scroll),
        Some(20.0)
    );

    scroll.sample.phase = ScrollPhase::Cancelled;
    surfaces
        .get_mut(&SURFACE)
        .unwrap()
        .0
        .accessibility_scroll
        .observe(scroll, at(11));
    assert_eq!(publish(&mut dock, &mut surfaces, &mut consumer, 11), None);
    assert_eq!(
        offset(&dock, &surfaces, &consumer, SURFACE, first_scroll),
        Some(15.0)
    );
}

#[test]
fn accesskit_blur_resumes_a_toast_from_the_action_time() {
    use std::time::{Duration, Instant};

    use crate::a11y::Accessibility;
    use crate::session::SurfaceCoordinates;
    use accesskit::{Action, ActionRequest};
    use fret_base::{BaseRuntime, Toast};
    use fret_data::{DataStore, parse_blueprint};

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"@fret(1)
        export component Main() {
            toast_viewport(key: "deck", w: 140dp, default_expanded: true) {
                row(w: 140dp, h: 40dp) @wire(headless::ToastViewport::Item) as part item {
                    button(key: "dismiss", w: 40dp, h: 40dp) @wire(headless::ToastViewport::ToastDismiss) as part toast_dismiss
                }
            }
        }
    "#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let dismiss = tree.find_by_key(root, "dismiss").unwrap();
    let deck = controls
        .control(tree.find_by_key(root, "deck").unwrap())
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    ui.sample_control_clock(start);
    ui.controls
        .push_toast(
            &mut ui.tree,
            deck,
            Toast::new("Saved").with_timeout(Duration::from_secs(1)),
        )
        .unwrap();
    let coordinates = SurfaceCoordinates::new([160, 90], 1.0, 1.0);
    let mut text = TextLayoutCache::new();
    ui.layout(coordinates.surface(), &mut text).unwrap();
    assert_eq!(ui.control_timer_deadline(start), Some(at(1000)));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut consumer = Consumer::default();
    consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, start);
    let target = ui.tree_id;
    let request = |action, target_node| ActionRequest {
        action,
        target_node,
        target_tree: target,
        data: None,
    };
    assert!(ui.accessibility_action_at(
        SURFACE,
        &mut (),
        &bridge,
        request(Action::Focus, bridge.published_id(dismiss).unwrap()),
        at(250)
    ));
    assert_eq!(ui.tree.focused(), Some(dismiss));
    ui.sample_control_clock(at(250));
    assert_eq!(ui.control_timer_deadline(at(250)), None);
    consumer.publish_at(&mut bridge, Some(&mut ui), coordinates, &mut text, at(5000));
    assert!(ui.accessibility_action_at(
        SURFACE,
        &mut (),
        &bridge,
        request(Action::Blur, bridge.published_id(dismiss).unwrap()),
        at(5000)
    ));
    assert_eq!(ui.tree.focused(), None);
    ui.sample_control_clock(at(5010));
    assert_eq!(ui.control_timer_deadline(at(5010)), Some(at(5750)));
}

#[test]
fn native_window_and_dock_publish_virtual_items_and_route_their_reveal() {
    use crate::a11y::{Accessibility, VirtualItem, VirtualReveal, VirtualViewport};
    use crate::session::{SurfaceCoordinates, Surfaces, docking::DockAccessibility};
    use accesskit::{Action, ActionData, ActionRequest, ScrollHint, TreeUpdate};
    use fret_core::{behaviors::KeepLifecycle, layout::RevealAlignment};
    use std::time::Instant;

    struct Collection {
        container: NodeId,
        visible: std::ops::Range<usize>,
        last_reveal: Option<(SurfaceId, Action, [RevealAlignment; 2])>,
    }

    impl HostApp for Collection {
        fn publish_virtual_viewports(
            &mut self,
            _: SurfaceId,
            ui: &HostedSurface,
            bridge: &mut Accessibility,
        ) {
            bridge.set_virtual_viewport(
                &ui.tree,
                VirtualViewport::new(self.container, 100, self.visible.clone()),
                |index| Some(VirtualItem::new(index.to_string(), None)),
            );
        }

        fn reveal_virtual_item(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            reveal: VirtualReveal,
            key: &str,
        ) -> bool {
            assert_eq!(reveal.container, self.container);
            let index = key.parse::<u16>().unwrap();
            self.last_reveal = Some((surface, reveal.action, reveal.alignment));
            ui.tree
                .set_scroll_offset(reveal.container, [0.0, f32::from(index) * 20.0])
        }
    }

    let row_address = |updates: &[TreeUpdate], tree| {
        updates
            .iter()
            .filter(|update| update.tree_id == tree)
            .flat_map(|update| &update.nodes)
            .find_map(|(id, node)| (node.label() == Some("Row 4")).then_some(*id))
            .unwrap()
    };
    let coords = SurfaceCoordinates::new([100, 30], 1.0, 1.0);
    let mut text = TextLayoutCache::new();
    let (mut ui, container) = accessibility_scroll_surface();
    ui.layout(coords.surface(), &mut text).unwrap();
    let mut app = Collection {
        container,
        visible: 0..2,
        last_reveal: None,
    };
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let now = Instant::now();
    let mut updates = Vec::new();
    let mut sampled = None;
    crate::session::window::publish_accessibility(
        &mut bridge,
        Some((SURFACE, &mut ui)),
        coords,
        (&mut text, &mut app),
        &mut sampled,
        now,
        |produce| updates.push(produce()),
    );
    let request = ActionRequest {
        action: Action::ScrollIntoView,
        target_node: row_address(&updates, ui.tree_id),
        target_tree: ui.tree_id,
        data: Some(ActionData::ScrollHint(ScrollHint::BottomEdge)),
    };
    assert!(ui.accessibility_action_at(SURFACE, &mut app, &bridge, request.clone(), now));
    assert_eq!(ui.tree.scroll_offset(container), [0.0, 60.0]);
    assert_eq!(
        app.last_reveal,
        Some((
            SURFACE,
            Action::ScrollIntoView,
            [RevealAlignment::Nearest, RevealAlignment::End]
        ))
    );
    app.visible = 80..82;
    crate::session::window::publish_accessibility(
        &mut bridge,
        Some((SURFACE, &mut ui)),
        coords,
        (&mut text, &mut app),
        &mut sampled,
        now,
        |produce| {
            let _ = produce();
        },
    );
    app.last_reveal = None;
    assert!(!ui.accessibility_action_at(SURFACE, &mut app, &bridge, request, now));
    assert_eq!(app.last_reveal, None);

    assert!(ui.tree.set_scroll_offset(container, [0.0; 2]));
    let pane = SurfaceId(SURFACE.0 + 1);
    let bounds = Rect::new(0.0, 0.0, 100.0, 30.0);
    let placement = fret_dockspace::PanePlacement::new(
        dockspace::SurfaceId::const_new::<1>(),
        dockspace::ItemId::try_new(pane.0).unwrap(),
        bounds,
        bounds,
    );
    app.visible = 0..2;
    let mut surfaces = Surfaces::from([(pane, (Box::new(ui), KeepLifecycle::Keep))]);
    let mut dock = DockAccessibility::default();
    dock.set_active(true);
    updates.clear();
    dock.publish(
        &[(pane, placement)],
        Some(pane),
        coords.mapping(),
        (&mut surfaces, &mut text, &mut app),
        now,
        |update| updates.push(update),
    );
    let ui = &mut surfaces.get_mut(&pane).unwrap().0;
    let request = ActionRequest {
        action: Action::ScrollIntoView,
        target_node: row_address(&updates, ui.tree_id),
        target_tree: ui.tree_id,
        data: Some(ActionData::ScrollHint(ScrollHint::TopLeft)),
    };
    assert!(ui.accessibility_action_at(pane, &mut app, &dock.panes[&pane].bridge, request, now));
    assert_eq!(ui.tree.scroll_offset(container), [0.0, 60.0]);
    assert_eq!(
        app.last_reveal,
        Some((pane, Action::ScrollIntoView, [RevealAlignment::Start; 2]))
    );
}

#[test]
fn warmed_virtual_viewport_scroll_allocates_only_provider_keys() {
    use crate::a11y::{Accessibility, GraftTarget, VirtualItem, VirtualViewport};
    use std::ops::Range;

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
    );
    let body = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let slots: Vec<_> = (0..64)
        .map(|_| {
            let branch = tree
                .spawn_child(body, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.spawn_child(branch, NodeKind::Box, NodeStyle::default())
                .unwrap()
        })
        .collect();
    assert!(tree.set_focus_in(root, root));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let stage = |bridge: &mut Accessibility, visible: Range<usize>, total_count| {
        // Prepare the provider's owned keys outside the allocation measurement.
        let start = visible.start - 12;
        let mut keys: Vec<_> = (start..visible.end + 12)
            .map(|index| Some(index.to_string().into_boxed_str()))
            .collect();
        let pin = VirtualItem::new("first row", None);
        let expected_lookups = keys.len();
        let allocations = allocation_counter::measure(|| {
            bridge.set_virtual_viewport(
                &tree,
                VirtualViewport::new(root, total_count, visible).with_focused_item(Some((0, pin))),
                |index| {
                    Some(VirtualItem::new(
                        keys[index - start].take().unwrap(),
                        Some(slots[index % slots.len()]),
                    ))
                },
            );
        });
        assert_eq!(expected_lookups, 56);
        assert!(keys.into_iter().all(|key| key.is_none()));
        allocations
    };
    let target = GraftTarget::new(accesskit::TreeId::ROOT, 1.0);
    let mut consumer = Consumer::default();
    let survivor = slots[115 % slots.len()];
    let mut pinned = None;
    for total_count in [1_000, 100_000] {
        for start in 100..110 {
            let previous = bridge.published_id(survivor);
            let allocations = stage(&mut bridge, start..start + 32, total_count);
            for update in bridge.update(&tree, root, &mut text, target) {
                if start > 100 {
                    assert!(update.nodes.iter().all(|(id, _)| Some(*id) != previous));
                }
                consumer.deliver(update);
            }
            if previous.is_some() {
                assert_eq!(bridge.published_id(survivor), previous);
            }
            let state = consumer.tree().state();
            let owner = state
                .node_by_tree_local_id(bridge.published_id(root).unwrap(), target.tree_id)
                .unwrap();
            let focus = owner.data().active_descendant().unwrap();
            assert_eq!(focus, *pinned.get_or_insert(focus));
            if start >= 104 {
                assert_eq!(allocations.count_total, 0, "{allocations:?}");
            }
        }
    }
}

#[test]
fn idle_semantic_flush_keeps_pending_work_and_withholds_partial_updates() {
    use crate::a11y::Accessibility;
    use crate::session::{HostError, SurfaceCoordinates, UiSurfaceRuntime};
    use fret_core::semantics::{SemanticsNode, SemanticsRole};
    use fret_data::BlueprintError;

    fn set_label(tree: &mut UiTree, status: NodeId, label: &str) {
        tree.node_mut(status)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.role = SemanticsRole::Status;
                node.label = Some(label.into());
            })))
            .unwrap();
    }

    struct App {
        status: NodeId,
        fail_next: bool,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            surface: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            assert_eq!(surface, SURFACE);
            if std::mem::take(&mut self.fail_next) {
                set_label(runtime.frame.tree, self.status, "Partial");
                return Err(BlueprintError::new(
                    Default::default(),
                    "status refresh failed",
                ));
            }
            set_label(runtime.frame.tree, self.status, "Saved");
            Ok(())
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let status = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    set_label(&mut tree, status, "Idle");
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    let coordinates = SurfaceCoordinates::new([100, 30], 1.0, 1.0);
    ui.layout(coordinates.surface(), &mut text).unwrap();
    let tree_id = ui.tree_id;
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut consumer = Consumer::default();
    consumer.publish(&mut bridge, Some(&mut ui), coordinates, &mut text);
    let node_id = bridge.published_id(status).unwrap();
    let updates = consumer.updates;
    let assert_label = |consumer: &Consumer, label| {
        let status = consumer
            .tree()
            .state()
            .node_by_tree_local_id(node_id, tree_id)
            .unwrap();
        assert_eq!(status.label().as_deref(), Some(label));
    };
    let mut publish =
        |ui: &mut HostedSurface, pending: &mut bool, app: &mut App, consumer: &mut Consumer| {
            if *pending {
                super::super::flush_surface_semantics(SURFACE, ui, app, &mut text)?;
                *pending = false;
            }
            consumer.publish(&mut bridge, Some(ui), coordinates, &mut text);
            Ok::<(), HostError>(())
        };
    let mut pending = true;
    let mut app = App {
        status,
        fail_next: true,
    };
    assert!(matches!(
        publish(&mut ui, &mut pending, &mut app, &mut consumer),
        Err(HostError::Blueprint(_))
    ));
    assert!(pending);
    assert_eq!(consumer.updates, updates);
    assert_label(&consumer, "Idle");

    publish(&mut ui, &mut pending, &mut app, &mut consumer).unwrap();
    assert!(!pending);
    assert_eq!(consumer.updates, updates + 1);
    assert_label(&consumer, "Saved");
}

#[test]
#[cfg(feature = "backend-wgpu")]
fn idle_status_is_coalesced_per_window_without_a_gpu_submission() {
    use crate::a11y::Accessibility;
    use crate::driver_core::redraw_after_input;
    use crate::session::{
        HostConfig, HostSession, SharedGpuConfig, SurfaceCoordinates,
        native_backend_tests::{
            GPU,
            gpu_pool::{GpuContext, wait_for_submission},
        },
    };
    use accesskit::{Live, Role};
    use fret_core::semantics::{LiveRegion, SemanticsNode, SemanticsRole};
    use std::time::Duration;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let status = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let set_label = |ui: &mut HostedSurface, label: &str| {
        ui.tree
            .node_mut(status)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.role = SemanticsRole::Status;
                node.live = Some(LiveRegion::Polite);
                node.label = Some(label.into());
            })))
            .unwrap();
    };
    set_label(&mut ui, "Idle");
    let coordinates = SurfaceCoordinates::new([100, 30], 1.0, 1.0);

    let GpuContext {
        instance,
        adapter,
        device,
        queue,
    } = match GPU.shared_gpu() {
        Ok(gpu) => gpu,
        Err(error) => {
            eprintln!("Native GPU submission counter test requires a GPU adapter: {error}");
            return;
        }
    };
    let (features, limits) = (device.features(), device.limits());
    let config = SharedGpuConfig::new(instance, adapter, device, queue, Default::default())
        .with_requirements(features, limits);
    let mut host = HostSession::with_gpu(HostConfig::default(), ui, config).unwrap();
    let ui = &mut host.surfaces.get_mut(&SURFACE).unwrap().0;
    ui.layout(coordinates.surface(), &mut host.text).unwrap();
    ui.tree.clear_dirty();
    host.ensure_gpu(None).unwrap();
    let gpu = host.rendering.gpu.as_mut().unwrap();
    let encoder = gpu.device.create_command_encoder(&Default::default());
    let submission = gpu.submissions.submit(&gpu.queue, encoder.finish());
    wait_for_submission(&gpu.device, Some(submission), Duration::from_secs(5));
    assert_eq!(gpu.window_submissions(), 1);

    let ui = &mut host.surfaces.get_mut(&SURFACE).unwrap().0;
    let text = &mut host.text;
    let [mut front, mut sibling] = [Accessibility::default(), Accessibility::default()];
    front.set_active(true);
    sibling.set_active(true);
    let [mut first, mut second] = [Consumer::default(), Consumer::default()];
    first.publish(&mut front, Some(ui), coordinates, text);
    second.publish(&mut sibling, None, coordinates, text);
    let updates = first.updates;
    set_label(ui, "Saving");
    set_label(ui, "Saved");
    assert!(!redraw_after_input(&ui.tree, false));
    first.publish(&mut front, Some(ui), coordinates, text);
    first.publish(&mut front, Some(ui), coordinates, text);
    second.publish(&mut sibling, None, coordinates, text);

    assert_eq!(first.updates, updates + 1);
    assert_eq!(second.updates, 1);
    let status = first
        .tree()
        .state()
        .node_by_tree_local_id(front.published_id(status).unwrap(), ui.tree_id)
        .unwrap();
    assert_eq!(status.role(), Role::Status);
    assert_eq!(status.label().as_deref(), Some("Saved"));
    assert_eq!(status.live(), Live::Polite);
    assert_eq!(gpu.window_submissions(), 1);
}

#[cfg(all(feature = "backend-wgpu", feature = "backend-cpu"))]
pub(super) fn idle_flush_semantics_command_never_acquires_or_submits(
    events: &dyn winit::event_loop::ActiveEventLoop,
    proxy: &crate::session::HostEventProxy,
) {
    use crate::session::{HostCommand, HostConfig, HostSession, UiSurfaceRuntime, driver::Driver};
    use fret_core::semantics::{SemanticsNode, SemanticsRole};
    use winit::event::WindowEvent;

    struct App {
        status: NodeId,
        flushes: usize,
        publish_status: bool,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), fret_data::BlueprintError> {
            self.flushes += 1;
            if std::mem::take(&mut self.publish_status) {
                runtime
                    .frame
                    .tree
                    .node_mut(self.status)
                    .unwrap()
                    .set_semantics(Some(SemanticsNode::default().with(|node| {
                        node.role = SemanticsRole::Status;
                        node.label = Some("Saved".into());
                    })))
                    .unwrap();
            }
            Ok(())
        }

        fn on_error(&mut self, _: crate::HostWindowId, error: &str) {
            panic!("{error}");
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let status = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let config = HostConfig {
        backend: crate::HostBackend::Wgpu,
        ..HostConfig::new("Semantic flush regression", 240, 96)
    };
    let session = HostSession::new(config, ui);
    let window_id = crate::HostWindowId::PRIMARY;
    let mut driver = Driver::open_native_test_window(
        session,
        App {
            status,
            flushes: 0,
            publish_status: false,
        },
        events,
        proxy,
    );
    driver.native_test_event(events, window_id, WindowEvent::RedrawRequested);
    let gpu_counts = |driver: &Driver<App>| {
        (
            driver.session.windows[&window_id].gpu_acquires,
            driver
                .session
                .rendering
                .gpu
                .as_ref()
                .unwrap()
                .window_submissions(),
        )
    };
    let before = gpu_counts(&driver);
    assert!(
        before.0 > 0 && before.1 > 0,
        "the window must have rendered its initial frame"
    );
    let window = driver.session.windows.get_mut(&window_id).unwrap();
    window.set_accessibility_active(true);
    window.pacing.reset();
    let flushes = driver.app.flushes;
    driver.app.publish_status = true;
    for _ in 0..2 {
        driver.native_test_command(events, HostCommand::FlushSemantics(SURFACE));
    }
    assert_eq!(driver.app.flushes, flushes);
    driver.wait(events);
    assert_eq!(driver.app.flushes, flushes + 1);
    assert!(!driver.app.publish_status);
    assert!(
        driver.session.windows[&window_id]
            .a11y
            .published_id(status)
            .is_some()
    );
    assert_eq!(
        driver
            .session
            .windows
            .get_mut(&window_id)
            .unwrap()
            .redraw_deadline(std::time::Instant::now()),
        None
    );
    assert_eq!(
        gpu_counts(&driver),
        before,
        "idle semantics changed GPU acquire or submit counts"
    );
}

#[test]
fn native_custom_text_delivers_one_update_per_scroll_for_100k_lines() {
    use crate::{TextSurfaceHostBridge, a11y::Accessibility, session::SurfaceCoordinates};
    use fret_editor::{EditorView, SelectionSet};
    struct App {
        view: EditorView,
        host: TextSurfaceHostBridge,
    }
    impl HostApp for App {
        fn publish_custom_text_a11y(
            &mut self,
            _: SurfaceId,
            ui: &HostedSurface,
            text: &mut TextLayoutCache,
            bridge: &mut Accessibility,
        ) {
            self.view.prepare_frame(Rect::new(0., 0., 640., 420.), text);
            self.host
                .publish(&ui.tree, bridge, &self.view, self.view.scroll_offset())
                .unwrap();
        }
    }
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.focus_mode = fret_core::FocusMode::All),
    );
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    ui.tree_id = accesskit::TreeId::ROOT;
    let coords = SurfaceCoordinates::new([640, 420], 1., 1.);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    ui.layout(coords.surface(), &mut text).unwrap();
    let mut app = App {
        view: EditorView::from_text(&"a line\n".repeat(100_000)),
        host: TextSurfaceHostBridge::new(root),
    };
    app.view.set_selection(SelectionSet::caret(50_000 * 7 + 2));
    let mut consumer = Consumer::default();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut stable = None;
    let mut sample = None;
    for i in 0..120 {
        app.view.set_scroll(0., 49995. * 21. + f64::from(i) * 3.);
        let mut updates = Vec::new();
        crate::session::window::publish_accessibility(
            &mut bridge,
            Some((SURFACE, &mut ui)),
            coords,
            (&mut text, &mut app),
            &mut sample,
            std::time::Instant::now(),
            |make| updates.push(make()),
        );
        assert_eq!(updates.len(), 1);
        consumer.deliver(updates.pop().unwrap());
        let id = bridge.published_id(root).unwrap();
        let editor = consumer
            .tree()
            .state()
            .node_by_tree_local_id(id, ui.tree_id)
            .unwrap();
        let next = editor.raw_text_selection().unwrap().focus.node;
        assert_eq!(*stable.get_or_insert(next), next);
        assert!(!editor.data().supports_action(accesskit::Action::SetValue));
        assert!(!ui.accessibility_action(
            SURFACE,
            &mut app,
            &bridge,
            accesskit::ActionRequest {
                target_tree: ui.tree_id,
                target_node: id,
                action: accesskit::Action::SetValue,
                data: Some(accesskit::ActionData::Value("bad".into()))
            }
        ));
    }
}

#[test]
fn dock_accessibility_decline_is_scoped_to_one_activation_and_wait_turn() {
    use crate::session::{SurfaceCoordinates, Surfaces, docking::DockAccessibility};
    use fret_core::behaviors::KeepLifecycle;
    use std::time::Instant;

    let (ui, viewport) = accessibility_scroll_surface();
    let tree_id = ui.tree_id;
    let mut surfaces = Surfaces::from([(SURFACE, (Box::new(ui), KeepLifecycle::Keep))]);
    let mut text = TextLayoutCache::new();
    let bounds = Rect::new(0., 0., 100., 30.);
    let placement = fret_dockspace::PanePlacement::new(
        dockspace::SurfaceId::const_new::<1>(),
        dockspace::ItemId::try_new(SURFACE.0).unwrap(),
        bounds,
        bounds,
    );
    let now = Instant::now();
    let mut publish =
        |dock: &mut DockAccessibility, surfaces: &mut Surfaces, consumer: Option<&mut Consumer>| {
            let mut consumer = consumer;
            let mut offers = 0;
            dock.publish_to_adapter(
                (&[(SURFACE, placement)], None, |_| true),
                Some(SURFACE),
                SurfaceCoordinates::new([100, 30], 1., 1.).mapping(),
                (surfaces, &mut text, &mut ()),
                now,
                |produce| {
                    offers += 1;
                    if let Some(consumer) = &mut consumer {
                        consumer.deliver(produce());
                    }
                },
            );
            offers
        };
    let mut dock = DockAccessibility::default();
    dock.set_active(true);
    assert_eq!(publish(&mut dock, &mut surfaces, None), 1);
    // A new request can arrive before the previous decline reaches wait.
    dock.set_active(false);
    dock.set_active(true);
    assert!(dock.publish_on_wait(false));
    let mut consumer = Consumer::default();
    assert!(publish(&mut dock, &mut surfaces, Some(&mut consumer)) >= 2);
    assert_eq!(dock.take_deadline(now), None);
    let bridge = &dock.panes[&SURFACE].bridge;
    let id = bridge.published_id(viewport).unwrap();
    assert_eq!(bridge.published_node(tree_id, id), Some(viewport));
    assert!(
        consumer
            .tree()
            .state()
            .node_by_tree_local_id(id, tree_id)
            .is_some()
    );

    // A redraw decline suppresses a second batch even with dirty semantics.
    dock.panes
        .get_mut(&SURFACE)
        .unwrap()
        .bridge
        .set_frame_node_budget(std::num::NonZeroUsize::new(1));
    let ui = &mut surfaces.get_mut(&SURFACE).unwrap().0;
    for _ in 0..2 {
        ui.tree
            .spawn_child(ui.root, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    let mut offers = publish(&mut dock, &mut surfaces, None);
    assert!(!dock.publish_on_wait(false));
    if dock.publish_on_wait(true) {
        offers += publish(&mut dock, &mut surfaces, None);
    }
    assert_eq!(offers, 1);
    assert_eq!(dock.take_deadline(now), None);
    assert!(dock.publish_on_wait(false));
    assert!(publish(&mut dock, &mut surfaces, Some(&mut Consumer::default())) >= 2);
    assert!(!dock.publish_on_wait(false));
}
