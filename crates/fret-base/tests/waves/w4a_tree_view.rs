use std::time::Duration;

use fret_base::{BaseRuntime, ControlId, RowKey, TreeRow, TreeView, UiSurfaceRuntime};
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerId,
    SeatId, UiAction, UiTree,
    input::{DragKindId, DropZone, PointerButton},
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    patch::MountedBlueprint,
};
use fret_render::DrawList;

const SCENE: &str = r#"
@fret(1)
action renamed(key: String, label: String)
action moved(sources: List<String>, target: String, zone: String)
component Outline() wraps headless::TreeView {
    event rename(key: String, label: String)
    event drop(sources: List<String>, target: String, zone: String)
    col &outline(key: "outline", row_template: "Row", row_height: 20, row_overscan: 0, selection_mode: .multiple, w: 200px, h: 100vh) {
        scroll_view &viewport(key: "viewport", w: 200px, h: 100vh, axis: .y) {
            host_slot(key: "content", w: .fill, h: .fit) @wire(headless::TreeView::Content) as part content
        }
    }
}
export component Main() {
    Outline {
        on rename(key: row, label: label) => emit renamed(key: row, label: label)
        on drop(sources: rows, target: target, zone: zone) => emit moved(sources: rows, target: target, zone: zone)
    }
}
"#;

const ROW: &str = r#"
@fret(1)
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 200px, h: 20px)  as export part item {
        row(w: 150px, h: 20px) {
            text(label)
            text("", w: 80px, h: 20px) @wire(headless::TreeView::Input) as export part input
        }
    }
}
"#;

struct Scene {
    tree: UiTree,
    store: DataStore,
    runtime: BaseRuntime,
    mount: MountedBlueprint,
    id: ControlId,
    outline: NodeId,
    viewport: NodeId,
    height: f32,
}

impl Scene {
    fn new(
        height: f32,
        capacity: usize,
        drag: Option<DragKindId>,
        rows: impl IntoIterator<Item = TreeRow<RowKey>>,
    ) -> Self {
        Self::with_template(ROW, height, Some(capacity), drag, rows)
    }

    fn with_template(
        template: &str,
        height: f32,
        capacity: Option<usize>,
        drag: Option<DragKindId>,
        rows: impl IntoIterator<Item = TreeRow<RowKey>>,
    ) -> Self {
        Self::with_source(SCENE, template, height, capacity, drag, rows)
    }

    fn with_source(
        source: &str,
        template: &str,
        height: f32,
        capacity: Option<usize>,
        drag: Option<DragKindId>,
        rows: impl IntoIterator<Item = TreeRow<RowKey>>,
    ) -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut runtime = BaseRuntime::default();
        let mut source = source.to_owned();
        if let Some(capacity) = capacity {
            source = source.replace(
                "row_height: 20",
                &format!("row_height: 20, row_capacity: {capacity}"),
            );
        }
        if let Some(drag) = drag {
            source = source.replace(
                "row_height: 20",
                &format!("row_height: 20, drag_kind: {}", drag.0),
            );
        }
        source.push_str(template.trim_start().strip_prefix("@fret(1)").unwrap());
        let mount = runtime
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(&source).unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let outline = tree.find_by_key(mount.root(), "outline").unwrap();
        let viewport = tree.find_by_key(mount.root(), "viewport").unwrap();
        let id = runtime.control(outline).unwrap();
        let mut scene = Self {
            tree,
            store,
            runtime,
            mount,
            id,
            outline,
            viewport,
            height,
        };
        scene.layout();
        scene
            .runtime
            .set_tree_view_rows_by_key(&mut scene.tree, &mut scene.store, id, rows)
            .unwrap();
        scene.layout();
        scene.refresh();
        scene
    }

    fn layout(&mut self) {
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([200.0, self.height])));
    }

    fn refresh(&mut self) {
        self.runtime
            .refresh_tree_view(&mut self.tree, &mut self.store, self.id)
            .unwrap();
    }

    fn frame(&mut self, elapsed: Duration) -> bool {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut TextLayoutCache::new(),
                paint_cache: &mut PaintCache::default(),
                draw_list: &mut DrawList::default(),
            },
            &mut self.runtime,
        )
        .step(
            SurfaceFrameInput::new(
                self.mount.root(),
                ViewportMetrics::new([200.0, self.height]),
                1.0,
                elapsed.as_secs_f32(),
            ),
            [&mut self.mount],
        )
        .unwrap()
        .motion_busy
    }

    fn view(&self) -> &TreeView {
        self.runtime.tree_view(self.id).unwrap()
    }

    fn dispatch(&mut self, event: InputEvent) -> bool {
        self.runtime
            .dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            )
            .consumed
    }

    fn key(&mut self, key: KeyCode, shift: bool) {
        assert!(self.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke {
                key,
                modifiers: Modifiers {
                    shift,
                    ..Default::default()
                },
                physical_key: None,
            },
            repeat: false,
        }));
    }

    fn focus(&mut self) {
        assert!(self.tree.set_focus_in(self.mount.root(), self.outline));
    }

    fn center(&self, node: NodeId) -> [f32; 2] {
        let bounds = self.tree.bounds(node).unwrap();
        [bounds.x + 110.0, bounds.y + bounds.height * 0.5]
    }

    fn click(&mut self, node: NodeId) {
        let point = self.center(node);
        self.dispatch(InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        });
        self.dispatch(InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        });
    }

    fn selection(&self) -> &[UiValue] {
        self.runtime
            .state(self.id)
            .unwrap()
            .accepted_value()
            .as_list()
            .unwrap()
    }
}

#[test]
fn shift_arrows_extend_and_shrink_from_the_active_anchor() {
    let mut disabled = TreeRow::new_typed("disabled", "Disabled");
    disabled.disabled = true;
    let mut scene = Scene::new(
        100.0,
        5,
        None,
        [
            TreeRow::new_typed("first", "First"),
            TreeRow::new_typed("anchor", "Anchor"),
            disabled,
            TreeRow::new_typed("next", "Next"),
            TreeRow::new_typed("last", "Last"),
        ],
    );
    let first = scene.view().row_node("first").unwrap();
    scene.click(first);
    scene.key(KeyCode::Arrow(NavDirection::Down), false);
    scene.key(KeyCode::Arrow(NavDirection::Down), true);
    assert_eq!(
        scene.selection(),
        [UiValue::from("anchor"), UiValue::from("next")]
    );
    scene.key(KeyCode::Arrow(NavDirection::Down), true);
    assert_eq!(
        scene.selection(),
        [
            UiValue::from("anchor"),
            UiValue::from("next"),
            UiValue::from("last")
        ],
    );
    scene.key(KeyCode::Arrow(NavDirection::Up), true);
    scene.key(KeyCode::Arrow(NavDirection::Up), true);
    assert_eq!(scene.selection(), [UiValue::from("anchor")]);
}

#[test]
fn shift_enter_extends_from_the_anchor_after_shift_end_reveals_an_offscreen_row() {
    let mut scene = Scene::new(
        60.0,
        3,
        None,
        (0..10).map(|index| TreeRow::new_typed(index.to_string(), "Row")),
    );
    scene.focus();
    scene.key(KeyCode::Home, false);
    scene.key(KeyCode::Enter, false);
    assert_eq!(scene.selection(), [UiValue::from("0")]);
    assert!(scene.view().row_node("9").is_none());

    scene.key(KeyCode::End, true);
    scene.key(KeyCode::Enter, true);

    let expected: Vec<_> = (0..10)
        .map(|index| UiValue::from(index.to_string()))
        .collect();
    assert_eq!(scene.selection(), expected);
}

#[test]
fn viewport_and_offscreen_editor_can_exceed_thirty_two_slots() {
    let mut scene = Scene::with_template(
        ROW,
        640.0,
        None,
        None,
        (0..140).map(|index| TreeRow::new_typed(index.to_string(), "Row")),
    );
    assert_eq!(scene.view().mounted_rows().count(), 32);
    scene.focus();
    scene.key(KeyCode::Function(2), false);
    let editor = scene.tree.focused().unwrap();
    assert_ne!(editor, scene.outline);
    let token = scene.view().slot_token(&"0".into()).unwrap();
    let _ = scene.tree.set_scroll_offset(scene.viewport, [0.0, 800.0]);
    scene.refresh();
    assert_eq!(scene.view().mounted_rows().count(), 33);
    assert!(scene.view().accepts_slot_token(token));
    assert!(scene.view().row_node("71").is_some());
    assert_eq!(scene.tree.focused(), Some(editor));
    scene.height = 800.0;
    scene.layout();
    scene.refresh();
    assert_eq!(scene.view().mounted_rows().count(), 41);
    assert!(scene.view().row_node("79").is_some());
    assert!(scene.view().accepts_slot_token(token));
    scene.key(KeyCode::Escape, false);
    scene.refresh();
    assert_eq!(scene.view().mounted_rows().count(), 40);
    assert!(scene.view().row_node("0").is_none());
    let _ = scene.frame(Duration::ZERO);
    let _ = scene.tree.take_anim_frame_request();
    assert!(!scene.frame(Duration::from_millis(16)));
    assert!(!scene.tree.has_anim_frame_request());
}

#[test]
fn only_a_collapsed_branch_arms_the_drag_hover_clock() {
    let mut expanded = TreeRow::new_typed("expanded", "Expanded");
    expanded.expanded = true;
    let mut expanded_child = TreeRow::new_typed("expanded-child", "Expanded child");
    expanded_child.parent = Some("expanded".into());
    let mut collapsed_child = TreeRow::new_typed("collapsed-child", "Collapsed child");
    collapsed_child.parent = Some("collapsed".into());
    let mut scene = Scene::new(
        180.0,
        9,
        Some(DragKindId(23)),
        [
            TreeRow::new_typed("source", "Source"),
            TreeRow::new_typed("leaf", "Leaf"),
            expanded,
            expanded_child,
            TreeRow::new_typed("collapsed", "Collapsed"),
            collapsed_child,
        ],
    );
    let source = scene.center(scene.view().row_node("source").unwrap());
    scene.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point: source,
    });
    let hover = |scene: &mut Scene, key| {
        let target = scene.view().row_node(key).unwrap();
        scene.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: scene.center(target),
            delta: [0.0, 20.0],
        });
        assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Inside)));
    };
    for key in ["leaf", "expanded"] {
        hover(&mut scene, key);
        let _ = scene.frame(Duration::from_millis(16));
        let _ = scene.tree.take_anim_frame_request();
        assert!(!scene.frame(Duration::from_millis(16)), "{key}");
        assert!(!scene.tree.has_anim_frame_request(), "{key}");
    }
    hover(&mut scene, "collapsed");
    assert!(scene.frame(Duration::from_millis(16)));
    scene.runtime.advance(
        &mut scene.tree,
        &mut scene.store,
        100,
        Duration::from_millis(500),
    );
    assert!(scene.view().row_node("collapsed-child").is_some());
    let _ = scene.frame(Duration::from_millis(16));
    let _ = scene.tree.take_anim_frame_request();
    assert!(!scene.frame(Duration::from_millis(16)));
    assert!(!scene.tree.has_anim_frame_request());
}

#[test]
fn tree_projects_the_navigating_seat_and_discards_retired_cursors() {
    use fret_core::{
        FocusMode, NodeKind, NodeStyle,
        behaviors::{Layer, LayerKind},
    };

    let mut scene = Scene::new(
        80.0,
        4,
        None,
        [
            TreeRow::new_typed("first", "First"),
            TreeRow::new_typed("second", "Second"),
            TreeRow::new_typed("third", "Third"),
        ],
    );
    let second_seat = SeatId(1);
    let surface = scene.mount.root();
    let navigate = |scene: &mut Scene, seat, direction| {
        assert!(scene.dispatch(InputEvent::Navigate {
            direction,
            device: ActiveInputDevice::Gamepad,
            seat,
        }));
        scene.layout();
        scene.refresh();
    };
    let assert_active = |scene: &Scene, expected: &str| {
        let active = scene.view().row_node(expected).unwrap();
        assert_eq!(
            scene
                .tree
                .semantic_node(scene.outline)
                .unwrap()
                .active_descendant,
            Some(active)
        );
        for key in ["first", "second", "third"] {
            let node = scene.view().row_node(key).unwrap();
            assert_eq!(
                scene.tree.state_attr(node, "data-active") == Some("true"),
                key == expected
            );
        }
    };

    scene.focus();
    navigate(&mut scene, SeatId::PRIMARY, NavDirection::Down);
    assert_active(&scene, "second");
    assert!(
        scene
            .tree
            .set_focus_for_seat(surface, second_seat, scene.outline)
    );
    navigate(&mut scene, second_seat, NavDirection::Down);
    navigate(&mut scene, second_seat, NavDirection::Down);
    assert_active(&scene, "third");
    navigate(&mut scene, SeatId::PRIMARY, NavDirection::Up);
    assert_active(&scene, "first");

    scene.tree.retire_input_seat(second_seat);
    scene.tree.set_focus(None);
    assert!(
        scene
            .tree
            .set_focus_for_seat(surface, second_seat, scene.outline)
    );
    scene.runtime.sync_layout(&mut scene.tree);
    assert_active(&scene, "first");

    let modal = scene.tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    scene
        .tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(modal, LayerKind::Modal).with(|layer| layer.initial_focus = Some(modal)),
        ))
        .unwrap();
    assert_eq!(scene.tree.focused_for_seat(second_seat), Some(modal));
    assert!(scene.tree.close_layer(modal));
    scene.refresh();
    scene.layout();
    scene.refresh();
    assert_eq!(
        scene.tree.focused_for_seat(second_seat),
        Some(scene.outline)
    );
    assert_active(&scene, "first");

    navigate(&mut scene, second_seat, NavDirection::Down);
    assert_active(&scene, "second");
}

#[test]
fn tree_drop_locks_apply_to_hover_and_stationary_release() {
    let mut parent = TreeRow::new_typed("parent", "Parent");
    parent.expanded = true;
    let mut child = TreeRow::new_typed("child", "Child");
    child.parent = Some("parent".into());
    let mut scene = Scene::new(
        80.0,
        4,
        Some(DragKindId(23)),
        [TreeRow::new_typed("source", "Source"), parent, child],
    );
    let source = scene.view().row_node("source").unwrap();
    let target = scene.view().row_node("child").unwrap();
    let start = scene.center(source);
    let inside = scene.center(target);
    let bounds = scene.tree.bounds(target).unwrap();
    let before = [inside[0], bounds.y + bounds.height * 0.125];
    let after = [inside[0], bounds.y + bounds.height * 0.875];
    let set_locks = |scene: &mut Scene, keys: &[&str]| {
        scene
            .runtime
            .set_tree_view_locked_rows(
                &mut scene.tree,
                scene.id,
                keys.iter().copied().map(RowKey::from),
            )
            .unwrap();
    };
    let hover = |scene: &mut Scene, point| {
        scene.dispatch(InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: start,
        });
        scene.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point,
            delta: [0.0, 40.0],
        });
        assert!(scene.tree.drag_session().is_some());
    };
    let release = |scene: &mut Scene, point, expected: Option<DropZone>| {
        scene.dispatch(InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        });
        let actions: Vec<_> = scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        assert_eq!(
            actions
                .iter()
                .filter_map(|action| match action {
                    UiAction::DragDrop {
                        target: node, zone, ..
                    } if *node == target => Some(*zone),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(action,
                    UiAction::Trigger { action, .. }
                        if scene.store.action_interner().resolve(*action) == Some("moved")
                ))
                .count(),
            usize::from(expected.is_some())
        );
    };

    hover(&mut scene, before);
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Before)));
    assert_eq!(
        scene.tree.state_attr(target, "data-drop-zone"),
        Some("before")
    );
    set_locks(&mut scene, &["parent"]);
    assert_eq!(scene.tree.drag_over(), None);
    assert_eq!(scene.tree.state_attr(target, "data-drop-zone"), None);
    release(&mut scene, before, None);

    hover(&mut scene, after);
    assert_eq!(scene.tree.drag_over(), None);
    release(&mut scene, after, None);

    hover(&mut scene, inside);
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Inside)));
    release(&mut scene, inside, Some(DropZone::Inside));

    for key in ["child", "source"] {
        set_locks(&mut scene, &[key]);
        hover(&mut scene, inside);
        assert_eq!(scene.tree.drag_over(), None);
        release(&mut scene, inside, None);
    }
    scene.click(source);
    assert_eq!(scene.selection(), &[UiValue::from("source")]);
    set_locks(&mut scene, &[]);
    hover(&mut scene, after);
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::After)));
    release(&mut scene, after, Some(DropZone::After));
}

#[test]
fn rejected_resize_keeps_resident_rows_and_goes_idle_until_viewport_changes() {
    let mut scene = Scene::new(
        160.0,
        8,
        None,
        (0..16).map(|i| TreeRow::new_typed(i.to_string(), "Row")),
    );
    let token = scene.view().slot_token(&"0".into()).unwrap();
    let node = scene.view().row_node("0").unwrap();
    assert_eq!(scene.view().mounted_rows().count(), 8);

    let resize = |scene: &mut Scene, height| {
        scene.height = height;
        scene.layout();
    };
    resize(&mut scene, 180.0);
    let _ = scene.tree.take_anim_frame_request();
    for _ in 0..2 {
        assert!(!scene.frame(Duration::from_millis(16)));
        let root = scene.mount.root();
        let wake = scene.tree.surface_wake_demand(root, 0);
        assert_eq!(wake.demand, fret_core::WakeDemand::Parked);
        assert!(!scene.tree.take_anim_frame_request());
        assert_eq!(scene.view().mounted_rows().count(), 8);
        assert_eq!(scene.view().row_node("0"), Some(node));
        assert!(scene.view().accepts_slot_token(token));
        assert!(scene.view().row_node("8").is_none());
    }
    assert!(matches!(
        scene
            .runtime
            .refresh_tree_view(&mut scene.tree, &mut scene.store, scene.id),
        Err(fret_base::TreeViewError::Pool(
            fret_data::VirtualRowPoolError::Capacity(8)
        ))
    ));

    resize(&mut scene, 140.0);
    assert!(!scene.frame(Duration::from_millis(16)));
    assert!(!scene.tree.take_anim_frame_request());
    assert_eq!(scene.view().mounted_rows().count(), 7);
    assert!(scene.view().row_node("7").is_none());
    assert!(scene.view().accepts_slot_token(token));
}

#[test]
fn signed_unsigned_and_string_rows_select_and_rename_without_aliasing() {
    let keys = [
        RowKey::Int(1),
        RowKey::Uint(1),
        RowKey::from("1"),
        RowKey::from("\0i1"),
        RowKey::from("\0u1"),
    ];
    for (key_type, cases) in [
        ("Int", &[(0, false), (0, true)][..]),
        ("u64", &[(1, false)][..]),
        (
            "String",
            &[(2, false), (3, false), (4, false), (3, true)][..],
        ),
    ] {
        let source = SCENE.replace(
            "key: String, label: String",
            &format!("key: {key_type}, label: String"),
        );
        let mut scene = Scene::with_source(
            &source,
            ROW,
            100.0,
            Some(5),
            None,
            keys.iter()
                .cloned()
                .map(|key| TreeRow::new_typed(key, "Old name")),
        );
        for &(index, by_key) in cases {
            let key = keys[index].clone();
            let node = scene.view().row_node_by_key(&key).unwrap();
            assert_eq!(scene.view().row_typed_key(node), Some(&key));
            let address = scene.view().row_key(node).unwrap().clone();
            assert_eq!(scene.view().row_node(&address), Some(node));
            let path = scene.view().row_path_by_key(&key, "row_key").unwrap();
            assert_eq!(scene.store.get(path), Some(&UiValue::from(key.focus_key())));
            let surface = scene.mount.root();
            assert!(if by_key {
                scene.runtime.focus_tree_item_by_key(
                    &mut scene.tree,
                    surface,
                    scene.id,
                    &key,
                    SeatId::PRIMARY,
                )
            } else {
                scene.runtime.focus_tree_item(
                    &mut scene.tree,
                    surface,
                    scene.id,
                    &address,
                    SeatId::PRIMARY,
                )
            });
            scene.layout();
            scene.refresh();
            scene.key(KeyCode::Enter, false);
            assert_eq!(scene.selection(), [key.to_value()]);
            assert!(if by_key {
                scene.runtime.rename_tree_row_by_key(
                    &mut scene.tree,
                    &mut scene.store,
                    surface,
                    scene.id,
                    &key,
                    SeatId::PRIMARY,
                )
            } else {
                scene.runtime.rename_tree_row(
                    &mut scene.tree,
                    &mut scene.store,
                    surface,
                    scene.id,
                    &address,
                    SeatId::PRIMARY,
                )
            });
            scene.dispatch(InputEvent::TextCommit("New name".into()));
            scene.key(KeyCode::Enter, false);
            let actions = scene
                .store
                .publish_frame(&mut scene.tree, [])
                .unwrap()
                .into_actions()
                .collect::<Vec<_>>();
            assert!(actions.iter().any(|action| {
            matches!(action, UiAction::Trigger { payload: Some(value), .. }
                if value.as_object().is_some_and(|fields|
                    fields["key"] == key.to_value() && fields["label"].as_str() == Some("New name")))
        }));
        }
    }
}

#[test]
fn revealing_an_unrealized_tree_row_preserves_a_horizontal_scrollbar_lease() {
    use fret_core::layout::Overflow;

    let template = ROW.replace("w: 200px", "w: 400px");
    let mut scene = Scene::with_template(
        &template,
        80.0,
        Some(6),
        None,
        (0..50).map(|index| TreeRow::new_typed(RowKey::Int(index), "Row")),
    );
    let content = scene
        .tree
        .find_by_key(scene.mount.root(), "content")
        .unwrap();
    let _ = scene
        .tree
        .node_mut(scene.viewport)
        .unwrap()
        .edit_style(|style| style.overflow_x = Overflow::Scroll);
    let _ = scene.tree.node_mut(content).unwrap().edit_style(|style| {
        style.w = Some(fret_core::layout::AxisSizing::Length(Length::Px(400.0)));
    });
    scene.layout();
    assert!(scene.tree.scroll_limit(scene.viewport)[0] > 0.0);
    let surface = scene.mount.root();
    let row = RowKey::Int(40);
    assert!(scene.view().row_node_by_key(&row).is_none());
    let horizontal = scene
        .tree
        .acquire_scroll_write_lease(surface, scene.viewport, 0)
        .unwrap();
    assert!(scene.tree.write_leased_scroll(horizontal, 20.0));
    assert!(scene.runtime.focus_tree_item_by_key(
        &mut scene.tree,
        surface,
        scene.id,
        &row,
        SeatId::PRIMARY
    ));
    scene.refresh();
    scene.layout();
    scene.refresh();
    let [x, y] = scene.tree.scroll_offset(scene.viewport);
    assert_eq!(x, 20.0);
    assert!(y > 0.0);
    assert!(scene.view().row_node_by_key(&row).is_some());
    assert_eq!(
        scene.tree.scroll_write_lease(scene.viewport, 0),
        Some(horizontal)
    );
    assert!(scene.tree.write_leased_scroll(horizontal, 40.0));
    assert_eq!(scene.tree.scroll_offset(scene.viewport), [40.0, y]);
}

#[test]
fn tree_row_pool_preserves_subpixel_wheel_motion_past_thirty_two_million_pixels() {
    use fret_core::input::PointerPhase;

    let mut scene = Scene::new(
        80.0,
        6,
        None,
        (0..10).map(|index| TreeRow::new_typed(format!("row{index}"), "Row")),
    );
    // One tall band gives the same distant scene as a million ordinary rows.
    let start = 32_125_000.0;
    assert!(
        scene
            .runtime
            .set_tree_row_height(
                &mut scene.tree,
                &mut scene.store,
                scene.id,
                "row0",
                Some(start),
            )
            .unwrap()
    );
    scene.layout();
    assert!(scene.tree.set_scroll_offset(scene.viewport, [0.0, start]));
    scene.refresh();
    scene.layout();
    let row = scene.view().row_node("row1").unwrap();
    let before = scene.tree.visual_bounds(row).unwrap();
    assert_eq!(before.y, 0.0);
    assert!(scene.dispatch(
        PointerPhase::Wheel([0.0, 0.0625], Modifiers::default()).at(PointerId::Mouse, [20.0, 8.0])
    ));
    scene.refresh();
    scene.layout();
    assert_eq!(scene.view().row_node("row1"), Some(row));
    assert_eq!(
        scene.tree.scroll_offset_f64(scene.viewport)[1],
        f64::from(start) + 0.0625
    );
    assert_eq!(scene.tree.visual_bounds(row).unwrap().y, before.y - 0.0625);
}

#[test]
fn string_row_key_projection_keeps_typed_item_identity() {
    let numeric = RowKey::Int(1);
    let text = RowKey::from("1");
    let mut scene = Scene::with_template(
        ROW,
        100.0,
        Some(5),
        None,
        [
            TreeRow::new_typed(numeric.clone(), "Number"),
            TreeRow::new_typed(text.clone(), "Text"),
        ],
    );
    let numeric_node = scene.view().row_node_by_key(&numeric).unwrap();
    let text_node = scene.view().row_node_by_key(&text).unwrap();
    assert_ne!(numeric_node, text_node);
    assert_eq!(scene.view().row_node("1"), Some(text_node));
    let path = scene.view().row_path_by_key(&numeric, "row_key").unwrap();
    assert_eq!(
        scene.store.get(path),
        Some(&UiValue::from(numeric.focus_key()))
    );
    scene.click(numeric_node);
    assert_eq!(scene.selection(), [numeric.to_value()]);
}

#[test]
fn immediate_f2_keeps_the_pending_shift_end_range_and_renames_the_revealed_row() {
    let mut scene = Scene::new(
        60.0,
        3,
        None,
        (0..10).map(|index| TreeRow::new_typed(index.to_string(), format!("Row {index}"))),
    );
    scene.focus();
    scene.key(KeyCode::Home, false);
    scene.key(KeyCode::Enter, false);
    assert_eq!(scene.selection(), [UiValue::from("0")]);
    assert!(scene.view().row_node("9").is_none());
    scene.key(KeyCode::End, true);
    scene.key(KeyCode::Function(2), false);
    scene.layout();
    scene.refresh();
    let expected: Vec<_> = (0..10)
        .map(|index| UiValue::from(index.to_string()))
        .collect();
    assert_eq!(scene.selection(), expected);
    let editor = scene.tree.focused().unwrap();
    assert_eq!(scene.tree.text_edit(editor).unwrap().draft(), "Row 9");
}

#[test]
fn t04_one_leaf_publication_is_independent_of_model_size() {
    for (size, resident) in [(10_000, 5), (10_000, 64), (100_000, 5), (100_000, 64)] {
        let mut s = Scene::new(
            resident as f32 * 20.,
            resident + 1,
            None,
            (0..size).map(|i| TreeRow::new_typed(i.to_string(), "old")),
        );
        let node = s.view().row_node("2").unwrap();
        s.click(node);
        let before = s.view().slot_token(&"3".into()).unwrap();
        let anchor = s.tree.scroll_offset(s.viewport);
        let stats = s
            .runtime
            .update_row_label(&mut s.tree, &mut s.store, s.id, "2", "renamed")
            .unwrap();
        assert_eq!((stats.touched(), stats.projected()), (1, 1));
        assert_eq!(s.view().resident_slots(), resident);
        assert_eq!(stats.slot_validations(), 1);
        assert_eq!((stats.sibling_visits(), stats.reindexed()), (0, 0));
        assert_eq!(s.view().row("2").unwrap().label, "renamed");
        let label = s.view().row_path(&"2".into(), "label").unwrap();
        assert_eq!(s.store.get(label).unwrap().as_str(), Some("renamed"));
        assert_eq!(
            s.tree.control_semantics(node).unwrap().label.as_deref(),
            Some("renamed")
        );
        assert_eq!(
            s.tree
                .control_semantics(s.outline)
                .unwrap()
                .active_descendant,
            Some(node)
        );
        assert_eq!(s.tree.scroll_offset(s.viewport), anchor);
        assert_eq!(s.selection(), [UiValue::from("2")]);
        assert!(s.view().accepts_slot_token(before));
        let stats = s
            .runtime
            .update_row_label(
                &mut s.tree,
                &mut s.store,
                s.id,
                (size - 1).to_string(),
                "distant",
            )
            .unwrap();
        assert_eq!((stats.touched(), stats.projected()), (1, 0));
        let mut flags = fret_base::TreeRowFlags::default();
        flags.locked = true;
        flags.disabled = true;
        s.runtime
            .update_row_flags(&mut s.tree, &mut s.store, s.id, "3", flags)
            .unwrap();
        assert_eq!(s.view().row_flags(&"3".into()), Some(flags));
    }
}

fn child(key: impl Into<RowKey>, parent: &str, label: &str) -> TreeRow<RowKey> {
    let mut row = TreeRow::new_typed(key, label);
    row.parent = Some(parent.into());
    row
}

#[test]
fn tree_tail_inserts_bound_sibling_work_at_100k() {
    use fret_base::TreeDelta;
    let mut root = TreeRow::new_typed("parent", "Parent");
    root.expanded = true;
    let mut scene = Scene::new(60., 5, None, [root]);
    for start in (0..100_000).step_by(500) {
        let stats = scene
            .runtime
            .commit_tree_deltas(
                &mut scene.tree,
                &mut scene.store,
                scene.id,
                (start..start + 500)
                    .map(|index| TreeDelta::Insert(child(index as u64, "parent", "Leaf"), index)),
            )
            .unwrap();
        assert!(
            stats.sibling_visits() <= 1000 && stats.reindexed() <= 1000,
            "{stats:?}"
        );
    }
    for index in 100_000..100_010 {
        let stats = scene
            .runtime
            .insert_row(
                &mut scene.tree,
                &mut scene.store,
                scene.id,
                child(index as u64, "parent", "Leaf"),
                index,
            )
            .unwrap();
        assert!(
            stats.sibling_visits() <= 2 && stats.reindexed() <= 2,
            "{stats:?}"
        );
    }
    for index in [0, 49_999, 99_999, 100_009] {
        let info = scene
            .view()
            .row_info_by_key(&RowKey::Uint(index as u64))
            .unwrap();
        assert_eq!(
            (info.index, info.position_in_set, info.size_of_set),
            (index + 1, index + 1, 100_010)
        );
    }
}

#[test]
fn tree_tail_ordinals_follow_edits_filter_cycles_and_rollback() {
    use fret_base::TreeDelta;
    let mut scene = Scene::new(100., 6, None, [TreeRow::new_typed("a", "Match A")]);
    let check = |scene: &Scene, keys: &[&str]| {
        assert_eq!(scene.view().visible_keys().len(), keys.len());
        for (index, key) in keys.iter().enumerate() {
            let info = scene.view().row_info(key).unwrap();
            assert_eq!(
                (info.index, info.position_in_set, info.size_of_set),
                (index, index + 1, keys.len())
            );
            let node = scene.view().row_node(key).unwrap();
            let semantics = scene.tree.control_semantics(node).unwrap();
            assert_eq!(semantics.position_in_set, Some(index + 1));
            assert_eq!(semantics.size_of_set, Some(keys.len()));
        }
    };
    check(&scene, &["a"]);
    for (key, label, pos, expected) in [
        ("c", "Match C", 1, &["a", "c"][..]),
        ("b", "Other", 1, &["a", "b", "c"][..]),
    ] {
        scene
            .runtime
            .insert_row(
                &mut scene.tree,
                &mut scene.store,
                scene.id,
                TreeRow::new_typed(key, label),
                pos,
            )
            .unwrap();
        check(&scene, expected);
    }
    for (filter, expected) in [("match", &["a", "c"][..]), ("", &["a", "b", "c"][..])] {
        scene
            .runtime
            .set_tree_view_filter(&mut scene.tree, &mut scene.store, scene.id, filter)
            .unwrap();
        check(&scene, expected);
    }
    scene
        .runtime
        .remove_subtree(&mut scene.tree, &mut scene.store, scene.id, "a")
        .unwrap();
    check(&scene, &["b", "c"]);
    assert!(
        scene
            .runtime
            .commit_tree_deltas(
                &mut scene.tree,
                &mut scene.store,
                scene.id,
                [
                    TreeDelta::Insert(TreeRow::new_typed("d", "D"), 2),
                    TreeDelta::Insert(TreeRow::new_typed("e", "E"), 1),
                    TreeDelta::Remove("missing".into()),
                ]
            )
            .is_err()
    );
    check(&scene, &["b", "c"]);
}

#[test]
fn t05_thousand_siblings_round_trip_in_order_with_stable_selection() {
    use fret_base::TreeDelta;
    let mut root = TreeRow::new_typed("root", "Root");
    root.expanded = true;
    let rows = || (0..1000).map(|i| child(i.to_string(), "root", "Leaf"));
    let mut s = Scene::new(
        100.,
        6,
        None,
        std::iter::once(root)
            .chain(rows())
            .chain([TreeRow::new_typed("last", "Last")]),
    );
    let expected = s.view().visible_typed_keys().cloned().collect::<Vec<_>>();
    s.click(s.view().row_node("1").unwrap());
    let stats = s
        .runtime
        .commit_tree_deltas(
            &mut s.tree,
            &mut s.store,
            s.id,
            rows().map(|row| TreeDelta::Remove(row.key)),
        )
        .unwrap();
    assert!(stats.sibling_visits() <= 4000);
    assert_eq!(stats.reindexed(), 2);
    assert_eq!(s.view().visible_keys().len(), 2);
    assert_eq!(s.selection(), [UiValue::from("1")]);
    s.runtime
        .commit_tree_deltas(
            &mut s.tree,
            &mut s.store,
            s.id,
            rows().enumerate().map(|(i, row)| TreeDelta::Insert(row, i)),
        )
        .unwrap();
    assert!(s.view().visible_typed_keys().eq(expected.iter()));
    assert_eq!(s.view().row_info("999").unwrap().position_in_set, 1000);
    assert_eq!(s.selection(), [UiValue::from("1")]);
    assert!(
        s.runtime
            .commit_tree_deltas(
                &mut s.tree,
                &mut s.store,
                s.id,
                [
                    TreeDelta::Remove("2".into()),
                    TreeDelta::Move("root".into(), Some("1".into()), 0)
                ]
            )
            .is_err()
    );
    assert!(s.view().visible_typed_keys().eq(expected.iter()));
}

#[test]
fn t05_filtered_subtree_keeps_draft_selection_and_reading_anchor() {
    let mut s = Scene::new(
        100.,
        7,
        None,
        [
            TreeRow::new_typed("a", "First"),
            child("branch", "a", "Branch"),
            child("leaf", "branch", "Match"),
            TreeRow::new_typed("b", "Second"),
        ]
        .into_iter()
        .chain((0..30).map(|i| TreeRow::new_typed(i.to_string(), "Match"))),
    );
    s.runtime
        .set_tree_view_filter(&mut s.tree, &mut s.store, s.id, "match")
        .unwrap();
    s.layout();
    s.refresh();
    s.click(s.view().row_node("leaf").unwrap());
    s.key(KeyCode::Function(2), false);
    let editor = s.tree.focused().unwrap();
    s.dispatch(InputEvent::TextCommit("draft".into()));
    let draft = s.tree.text_edit(editor).unwrap().draft().to_owned();
    assert!(draft.contains("draft"));
    let _ = s.tree.set_scroll_offset(s.viewport, [0., 203.]);
    s.refresh();
    let anchor = s.view().visible_keys().nth(10).unwrap().clone();
    s.runtime
        .move_subtree(
            &mut s.tree,
            &mut s.store,
            s.id,
            "branch",
            (Some("b".into()), 0),
        )
        .unwrap();
    assert!(s.view().row_info("a").is_none());
    assert_eq!(s.view().row_info("leaf").unwrap().depth, 2);
    assert_eq!(s.view().row("branch").unwrap().parent.as_deref(), Some("b"));
    s.runtime
        .update_row_label(&mut s.tree, &mut s.store, s.id, "a", "Match again")
        .unwrap();
    s.layout();
    s.refresh();
    assert_eq!(s.view().row_info(&anchor).unwrap().index, 11);
    assert_eq!(s.tree.scroll_offset(s.viewport)[1], 223.);
    assert_eq!(s.selection(), [UiValue::from("leaf")]);
    assert_eq!(s.tree.focused(), Some(editor));
    assert_eq!(s.tree.text_edit(editor).unwrap().draft(), draft);
    s.runtime
        .update_row_label(&mut s.tree, &mut s.store, s.id, "leaf", "unrelated")
        .unwrap();
    assert_eq!(s.tree.text_edit(editor).unwrap().draft(), draft);
    s.key(KeyCode::Escape, false);
    s.refresh();
    assert!(s.view().row_info("leaf").is_none());
    assert!(s.view().row_info("b").is_none());
    s.runtime
        .update_row_label(&mut s.tree, &mut s.store, s.id, "leaf", "Match")
        .unwrap();
    let mut flags = s.view().row_flags(&"branch".into()).unwrap();
    flags.hidden = true;
    s.runtime
        .update_row_flags(&mut s.tree, &mut s.store, s.id, "branch", flags)
        .unwrap();
    assert!(s.view().row_info("b").is_none());
    flags.hidden = false;
    s.runtime
        .update_row_flags(&mut s.tree, &mut s.store, s.id, "branch", flags)
        .unwrap();
    assert_eq!(s.view().row_info("leaf").unwrap().depth, 2);
}

fn draft(s: &mut Scene, key: &str) -> NodeId {
    s.click(s.view().row_node(key).unwrap());
    s.key(KeyCode::Function(2), false);
    let editor = s.tree.focused().unwrap();
    s.dispatch(InputEvent::TextCommit("draft".into()));
    assert_eq!(s.tree.text_edit(editor).unwrap().draft(), "draft");
    editor
}

#[test]
fn rejected_window_retains_model_tokens_scroll_selection_and_draft() {
    use fret_base::TreeDelta;
    let template = ROW.replace(
        "text(label)",
        r#"text(label, key: label == "new identity" ? "changed" : "stable")"#,
    );
    let mut s = Scene::with_template(
        &template,
        100.,
        Some(7),
        None,
        (0..100).map(|i| TreeRow::new_typed(i.to_string(), format!("Row {i}"))),
    );
    let _ = s.tree.set_scroll_offset(s.viewport, [0., 200.]);
    s.refresh();
    s.layout();
    s.refresh();
    assert!(
        s.runtime
            .focus_tree_item(&mut s.tree, s.mount.root(), s.id, "11", SeatId::PRIMARY)
    );
    s.refresh();
    s.key(KeyCode::Enter, false);
    s.key(KeyCode::Function(2), false);
    let editor = s.tree.focused().unwrap();
    s.dispatch(InputEvent::TextCommit("draft".into()));
    let before = s.view().visible_keys().cloned().collect::<Vec<_>>();
    let tokens = s
        .view()
        .mounted_rows()
        .map(|(key, _)| (key.clone(), s.view().slot_token(key).unwrap()))
        .collect::<Vec<_>>();
    let scroll = s.tree.scroll_offset(s.viewport);
    let selection = s.selection().to_vec();
    let error = s
        .runtime
        .commit_tree_deltas(
            &mut s.tree,
            &mut s.store,
            s.id,
            [
                TreeDelta::Remove("1".into()),
                TreeDelta::Label("12".into(), "new identity".into()),
            ],
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            fret_base::TreeViewError::Pool(fret_data::VirtualRowPoolError::IncompatibleTemplate)
        ),
        "{error:?}"
    );
    assert!(s.view().visible_keys().eq(&before));
    assert_eq!(s.view().row("12").unwrap().label, "Row 12");
    assert_eq!(s.tree.scroll_offset(s.viewport), scroll);
    assert_eq!(s.selection(), selection);
    assert_eq!(s.tree.focused(), Some(editor));
    assert_eq!(s.tree.text_edit(editor).unwrap().draft(), "draft");
    for (key, token) in tokens {
        assert_eq!(s.view().slot_token(&key), Some(token));
    }
}

#[test]
fn replacement_is_a_new_identity_and_explicit_locks_outlive_removal() {
    use fret_base::TreeDelta;
    let mut s = Scene::new(100., 6, None, [TreeRow::new_typed("a", "Original")]);
    let mut flags = s.view().row_flags(&"a".into()).unwrap();
    flags.locked = true;
    s.runtime
        .update_row_flags(&mut s.tree, &mut s.store, s.id, "a", flags)
        .unwrap();
    draft(&mut s, "a");
    s.runtime
        .commit_tree_deltas(
            &mut s.tree,
            &mut s.store,
            s.id,
            [
                TreeDelta::Remove("a".into()),
                TreeDelta::Insert(TreeRow::new_typed("a", "Host replacement"), 0),
            ],
        )
        .unwrap();
    s.key(KeyCode::Enter, false);
    assert!(!s.store.publish_frame(&mut s.tree, []).unwrap().into_actions().any(|a| matches!(a, UiAction::Trigger {payload: Some(v), ..} if v.as_object().is_some_and(|m| m.contains_key("label")))));
    assert_eq!(s.view().row("a").unwrap().label, "Host replacement");
    assert_eq!(s.view().row_flags(&"a".into()), Some(flags));
    s.runtime
        .remove_subtree(&mut s.tree, &mut s.store, s.id, "a")
        .unwrap();
    s.runtime
        .insert_row(
            &mut s.tree,
            &mut s.store,
            s.id,
            TreeRow::new_typed("a", "Undo"),
            0,
        )
        .unwrap();
    assert_eq!(s.view().row_flags(&"a".into()), Some(flags));
}

#[test]
fn collapsed_destination_releases_temporary_expansion_after_commit() {
    let mut a = TreeRow::new_typed("a", "A");
    a.expanded = true;
    let mut s = Scene::new(
        100.,
        6,
        None,
        [a, child("x", "a", "X"), TreeRow::new_typed("b", "B")],
    );
    let editor = draft(&mut s, "x");
    s.runtime
        .move_subtree(&mut s.tree, &mut s.store, s.id, "x", (Some("b".into()), 0))
        .unwrap();
    assert!(!s.view().row("b").unwrap().expanded);
    assert_eq!(s.tree.focused(), Some(editor));
    assert_eq!(s.tree.text_edit(editor).unwrap().draft(), "draft");
    s.key(KeyCode::Enter, false);
    s.refresh();
    assert!(s.view().row_info("x").is_none());
    assert!(s.store.publish_frame(&mut s.tree, []).unwrap().into_actions().any(|a| matches!(a, UiAction::Trigger {payload: Some(v), ..} if v.as_object().is_some_and(|m| m.get("label").and_then(UiValue::as_str) == Some("draft")))));
}

#[test]
fn draft_pin_survives_rollback_but_never_creates_a_match() {
    use fret_base::TreeDelta;
    let mut s = Scene::new(
        100.,
        6,
        None,
        [TreeRow::new_typed("a", "A"), child("x", "a", "Match")],
    );
    s.runtime
        .set_tree_view_filter(&mut s.tree, &mut s.store, s.id, "match")
        .unwrap();
    s.layout();
    let editor = draft(&mut s, "x");
    s.runtime
        .update_row_label(&mut s.tree, &mut s.store, s.id, "x", "different")
        .unwrap();
    assert!(
        s.runtime
            .commit_tree_deltas(
                &mut s.tree,
                &mut s.store,
                s.id,
                [
                    TreeDelta::Remove("x".into()),
                    TreeDelta::Remove("absent".into())
                ]
            )
            .is_err()
    );
    assert_eq!(s.view().visible_keys().len(), 2);
    assert_eq!(s.tree.text_edit(editor).unwrap().draft(), "draft");
    let mut flags = s.view().row_flags(&"x".into()).unwrap();
    for hidden in [true, false] {
        flags.hidden = hidden;
        s.runtime
            .update_row_flags(&mut s.tree, &mut s.store, s.id, "x", flags)
            .unwrap();
        assert_eq!(s.view().visible_keys().len(), 0);
        assert_ne!(s.tree.focused(), Some(editor));
    }
}

#[test]
fn hidden_children_remove_disclosure_without_changing_expansion() {
    let mut a = TreeRow::new_typed("a", "A");
    a.expanded = true;
    let mut s = Scene::new(100., 6, None, [a, child("x", "a", "X")]);
    let mut flags = s.view().row_flags(&"x".into()).unwrap();
    flags.hidden = true;
    s.runtime
        .update_row_flags(&mut s.tree, &mut s.store, s.id, "x", flags)
        .unwrap();
    assert!(s.view().row("a").unwrap().expanded);
    let semantics = s
        .tree
        .control_semantics(s.view().row_node("a").unwrap())
        .unwrap();
    use fret_core::semantics::SemanticsActions;
    assert!(
        !semantics
            .actions
            .intersects(SemanticsActions::EXPAND | SemanticsActions::COLLAPSE)
    );
}

#[test]
fn deleted_or_filtered_anchor_keeps_old_successor_and_shift_endpoint() {
    for filter in [false, true] {
        let mut s = Scene::new(
            100.,
            6,
            None,
            (0..100).map(|i| {
                TreeRow::new_typed(
                    i.to_string(),
                    if (10..=40).contains(&i) {
                        "lost"
                    } else {
                        "stay"
                    },
                )
            }),
        );
        let _ = s.tree.set_scroll_offset(s.viewport, [0., 800.]);
        s.refresh();
        s.layout();
        s.refresh();
        assert!(s.runtime.focus_tree_item(
            &mut s.tree,
            s.mount.root(),
            s.id,
            "40",
            SeatId::PRIMARY
        ));
        s.refresh();
        s.key(KeyCode::Enter, false);
        assert_eq!(s.selection(), [UiValue::from("40")]);
        if filter {
            s.runtime
                .set_tree_view_filter(&mut s.tree, &mut s.store, s.id, "stay")
                .unwrap();
        } else {
            s.runtime
                .commit_tree_deltas(
                    &mut s.tree,
                    &mut s.store,
                    s.id,
                    (10..=40).map(|i| fret_base::TreeDelta::Remove(i.to_string().into())),
                )
                .unwrap();
        }
        s.layout();
        s.refresh();
        assert_eq!(s.tree.scroll_offset(s.viewport)[1], 200.);
        assert_eq!(
            s.tree
                .control_semantics(s.outline)
                .unwrap()
                .active_descendant,
            s.view().row_node("41"),
            "filter={filter}"
        );
        s.key(KeyCode::Arrow(NavDirection::Down), true);
        assert_eq!(s.selection(), [UiValue::from("41"), UiValue::from("42")]);
    }
}

#[test]
fn warmed_label_publication_allocates_only_the_new_shared_string() {
    let mut s = Scene::new(100., 6, None, [TreeRow::new_typed("a", "initial")]);
    for label in ["first", "second", "third"] {
        s.runtime
            .update_row_label(&mut s.tree, &mut s.store, s.id, "a", label)
            .unwrap();
    }
    let storage = allocation_counter::measure(|| {
        std::hint::black_box(UiValue::from("fourth"));
    });
    let actual = allocation_counter::measure(|| {
        s.runtime
            .update_row_label(&mut s.tree, &mut s.store, s.id, "a", "fourth")
            .unwrap();
    });
    assert_eq!(actual.count_total, storage.count_total, "{actual:?}");
    assert_eq!(actual.bytes_total, storage.bytes_total);
}

#[test]
fn alternating_sibling_ranks_visit_only_bounded_blocks_and_keep_tail() {
    use fret_base::TreeDelta;
    let mut s = Scene::new(
        100.,
        6,
        None,
        (0..1000).map(|i| TreeRow::new_typed(i.to_string(), "Leaf")),
    );
    let _ = s.tree.set_scroll_offset(s.viewport, [0., 19900.]);
    s.refresh();
    s.layout();
    s.refresh();
    let mut expected = (0..1000).collect::<Vec<_>>();
    let mut edits = Vec::new();
    for i in 0..1000 {
        let pos = (i * 37) % expected.len();
        let key = expected.remove(pos);
        let dest = match i % 3 {
            0 => 0,
            1 => expected.len(),
            _ => expected.len() / 2,
        };
        expected.insert(dest, key);
        edits.push(TreeDelta::Move(key.to_string().into(), None, dest));
        if i % 5 == 0 {
            expected.insert(dest, 1000 + i);
            edits.push(TreeDelta::Insert(
                TreeRow::new_typed((1000 + i).to_string(), "New"),
                dest,
            ));
        }
    }
    let stats = s
        .runtime
        .commit_tree_deltas(&mut s.tree, &mut s.store, s.id, edits)
        .unwrap();
    assert!(stats.sibling_visits() < 50_000, "{stats:?}");
    assert_eq!(stats.reindexed(), 2400);
    assert!(
        s.view()
            .visible_keys()
            .map(|k| k.as_str())
            .eq(expected.iter().map(usize::to_string))
    );
    s.layout();
    s.refresh();
    assert_eq!(s.tree.scroll_offset(s.viewport)[1], 23900.);
}

#[test]
fn update_row_label_projects_split_label_parts_in_the_same_flush() {
    use fret_core::text::TextContent;

    const SPLIT_ROW: &str = r#"
@fret(1)
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    state label_stem: String = ""
    state label_suffix: String = ""
    row(w: 200px, h: 20px)  as export part item {
        text(label_suffix == "" ? label : label_stem, key: "stem")
        text(label_suffix, key: "suffix")
        text("", w: 80px, h: 20px) @wire(headless::TreeView::Input) as export part input
    }
}
"#;
    let mut s = Scene::with_template(
        SPLIT_ROW,
        100.0,
        Some(4),
        None,
        [TreeRow::new_typed("a", "alpha.png")],
    );
    let node = s.view().row_node("a").unwrap();
    let stem = s.tree.find_by_key(node, "stem").unwrap();
    let suffix = s.tree.find_by_key(node, "suffix").unwrap();
    fn plain(tree: &UiTree, id: NodeId) -> Option<&str> {
        match tree.text_content(id) {
            Some(TextContent::Plain(text)) => Some(text),
            _ => None,
        }
    }
    assert_eq!(plain(&s.tree, stem), Some("alpha"));
    assert_eq!(plain(&s.tree, suffix), Some(".png"));

    let stats = s
        .runtime
        .update_row_label(&mut s.tree, &mut s.store, s.id, "a", "beta.jpg")
        .unwrap();
    assert_eq!((stats.touched(), stats.projected()), (1, 1));
    assert_eq!(stats.slot_validations(), 1);
    assert_eq!(plain(&s.tree, stem), Some("beta"));
    assert_eq!(plain(&s.tree, suffix), Some(".jpg"));
    assert_eq!(
        s.tree.control_semantics(node).unwrap().label.as_deref(),
        Some("beta.jpg")
    );

    let stats = s
        .runtime
        .update_row_label(&mut s.tree, &mut s.store, s.id, "a", "plain")
        .unwrap();
    assert_eq!((stats.touched(), stats.projected()), (1, 1));
    assert_eq!(plain(&s.tree, stem), Some("plain"));
    assert_eq!(plain(&s.tree, suffix), Some(""));
}
