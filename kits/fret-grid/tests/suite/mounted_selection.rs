use fret_base::{WriteOutcome, WriteRejection};
use fret_core::{
    ActiveInputDevice, EditMode, EditPhase, InputDeviceId, InputEvent, KeyCode, KeyStroke,
    Modifiers, NavDirection, NodeId, PathId, PointerButton, PointerDispatchOptions, PointerId,
    SeatId, SelectionCore, UiAction, UiTree, UiValue,
    input::{PointerPhase, PointerSequenceKey},
    layout::{LayoutPass, ViewportMetrics},
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsFlags},
};
use fret_data::{
    DataStore, blueprint::parse_blueprint_with_tags, frame::PublishedAction, patch::MountOptions,
    runtime::MountedBundle,
};
use fret_grid::{DATA_GRID_TAG, GridItem, GridMounts, GridSection, GridSlot, RowKey};

struct MountedGrid {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    grids: GridMounts,
    node: NodeId,
    picked: PathId,
}

impl MountedGrid {
    fn new(props: &str, picked: UiValue) -> Self {
        Self::with_content(props, picked, "")
    }

    fn with_content(props: &str, picked: UiValue, content: &str) -> Self {
        let selection_type = if matches!(picked, UiValue::Object(_)) {
            "SelectionExpr"
        } else if matches!(picked, UiValue::List(_)) {
            "List<RowKey>?"
        } else {
            "RowKey?"
        };
        let source = format!(
            r#"@fret(1)
struct SelectionExpr {{ scope: u64; all: Bool; keys: List<RowKey> }}
extern picked: {selection_type}
extern readonly allow_many: Bool
action choice() = "choice"
component GridViewport() wraps headless::DataGrid {{
    scroll_view(
        w: 120px,
        h: 24px,
        tile_width: 40px,
        tile_height: 24px,
        axis: .y,
        focusable: true,
        {props}
    ) {{
        on select => emit choice()
        {content}
    }}
}}
export component Main() {{
    GridViewport()
}}
"#
        );
        let mut store = DataStore::new();
        let path = store.path("picked");
        let multiple = store.path("allow_many");
        assert!(store.set(multiple, true.into()));
        if picked != UiValue::Null {
            assert!(store.set(path, picked));
        }
        let mut tree = UiTree::new();
        let mount = parse_blueprint_with_tags(&source, &[DATA_GRID_TAG])
            .unwrap()
            .compile(&[DATA_GRID_TAG])
            .unwrap()
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let node = tree.children(mount.root())[0];
        let mut fixture = Self {
            tree,
            store,
            mount,
            grids: GridMounts::default(),
            node,
            picked: path,
        };
        fixture.sync();
        let grid = fixture.grids.get_mut(node).unwrap();
        grid.set_viewport([120.0, 24.0]).unwrap();
        grid.set_sections(vec![GridSection {
            items: [RowKey::Uint(1), RowKey::Uint(4), RowKey::Uint(7)]
                .map(|key| GridItem {
                    value: key.to_value(),
                    key,
                })
                .into(),
            ..Default::default()
        }])
        .unwrap();
        grid.sync_nodes(&mut fixture.tree, node, &[], |_, _| {})
            .unwrap();
        fixture
            .tree
            .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
        fixture
    }

    fn with_bound_marquee() -> Self {
        let mut fixture = Self::new(
            "multiple: true,\nselection <=> picked",
            UiValue::List([UiValue::U64(1)].into()),
        );
        let grid = fixture.grids.get_mut(fixture.node).unwrap();
        grid.set_drag_payload_mapper(|_| None);
        grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
            .unwrap();
        fixture
            .tree
            .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
        fixture
    }

    fn sync(&mut self) {
        let delta = self.mount.take_delta(&mut self.store);
        let errors = self.grids.apply_delta_with_store(
            &mut self.tree,
            &mut self.store,
            Some(&self.mount),
            &delta,
            |_, _| {},
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    fn publish(&mut self) -> Vec<PublishedAction> {
        let batch = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap();
        self.sync();
        batch.actions
    }

    fn send(&mut self, event: InputEvent) -> bool {
        self.send_on(InputDeviceId::DEFAULT, event)
    }

    fn send_on(&mut self, device: InputDeviceId, event: InputEvent) -> bool {
        let mut response = self.tree.dispatch_with_pointer_options(
            self.mount.root(),
            event.clone(),
            Default::default(),
            PointerDispatchOptions {
                device: Some(device),
                ..Default::default()
            },
        );
        self.route(&event, &mut response)
    }

    fn send_sequence(
        &mut self,
        event: InputEvent,
        sequence: PointerSequenceKey,
    ) -> (bool, fret_core::InputResponse) {
        let mut response = self.tree.dispatch_with_pointer_sequence(
            self.mount.root(),
            event.clone(),
            Default::default(),
            Default::default(),
            sequence,
        );
        (self.route(&event, &mut response), response)
    }

    fn route(&mut self, event: &InputEvent, response: &mut fret_core::InputResponse) -> bool {
        self.grids.handle_selection_input(
            &mut self.tree,
            &mut self.store,
            self.node,
            event,
            response,
        )
    }

    fn click(&mut self, key: RowKey, modifiers: Modifiers) {
        let slot = self
            .grids
            .get(self.node)
            .unwrap()
            .node(&GridSlot::Item(key))
            .unwrap();
        let bounds = self.tree.visual_bounds(slot).unwrap();
        let point = [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ];
        self.tree.set_input_modifiers(modifiers);
        assert!(!self.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point)));
        assert!(self.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point)));
    }

    fn right(&mut self, modifiers: Modifiers) {
        assert!(self.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), modifiers),
            repeat: false,
        }));
    }

    fn select_all(&mut self) {
        let primary = self.tree.shortcut_platform().primary_modifiers();
        assert!(self.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("a".into()), primary),
            repeat: false,
        }));
    }

    fn space(&mut self) {
        let stroke = KeyStroke::logical(KeyCode::Space, Modifiers::default());
        assert!(self.send(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        }));
        self.send(InputEvent::KeyUp { stroke });
    }

    fn assert_selection(&self, keys: &[RowKey]) {
        let grid = self.grids.get(self.node).unwrap();
        let _: &SelectionCore<RowKey> = grid.selected();
        assert_eq!(grid.selected_view().len(), keys.len());
        assert!(keys.iter().all(|key| grid.selected_view().contains(key)));
        for key in [RowKey::Uint(1), RowKey::Uint(4), RowKey::Uint(7)] {
            let slot = grid.node(&GridSlot::Item(key.clone())).unwrap();
            assert_eq!(
                self.tree
                    .semantic_flags(slot)
                    .contains(SemanticsFlags::SELECTED),
                keys.contains(&key),
            );
        }
    }

    fn update(&mut self, value: UiValue) {
        assert!(self.store.set(self.picked, value));
        assert!(self.publish().is_empty());
    }
}

#[test]
fn omitted_and_false_multiple_are_single_select_for_mouse_and_keyboard() {
    for props in ["", "multiple: false"] {
        let mut grid = MountedGrid::new(props, UiValue::Null);
        assert!(!grid.tree.semantic_node(grid.node).unwrap().multiselectable);
        grid.click(RowKey::Uint(1), Modifiers::default());
        grid.assert_selection(&[RowKey::Uint(1)]);
        grid.click(
            RowKey::Uint(4),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        grid.assert_selection(&[RowKey::Uint(4)]);
        grid.right(Modifiers {
            shift: true,
            ..Default::default()
        });
        grid.assert_selection(&[RowKey::Uint(4)]);
        grid.space();
        grid.assert_selection(&[RowKey::Uint(7)]);
        assert!(grid.publish().is_empty());
    }
}

#[test]
fn local_select_all_projects_eligible_items_and_toggles_exceptions() {
    let mut fixture = MountedGrid::new("multiple: true", UiValue::Null);
    fixture.click(RowKey::Uint(1), Modifiers::default());
    let disabled = fixture
        .grids
        .get(fixture.node)
        .unwrap()
        .node(&GridSlot::Item(RowKey::Uint(7)))
        .unwrap();
    fixture
        .tree
        .set_pseudo_state(disabled, fret_core::PseudoState::DISABLED, true);
    let primary = fixture.tree.shortcut_platform().primary_modifiers();
    assert!(fixture.send(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("a".into()), primary),
        repeat: false,
    }));
    fixture.assert_selection(&[RowKey::Uint(1), RowKey::Uint(4)]);
    fixture.click(RowKey::Uint(4), primary);
    fixture.assert_selection(&[RowKey::Uint(1)]);
    let selected = fixture.grids.get(fixture.node).unwrap().selected_view();
    assert_eq!(selected.exceptions().unwrap().len(), 1);
    assert_eq!(
        selected.iter().cloned().collect::<Vec<_>>(),
        [RowKey::Uint(1)]
    );
    assert!(!selected.contains(&RowKey::Uint(99)));
    fixture.click(RowKey::Uint(4), primary);
    fixture.assert_selection(&[RowKey::Uint(1), RowKey::Uint(4)]);
    fixture.click(RowKey::Uint(4), Modifiers::default());
    fixture.assert_selection(&[RowKey::Uint(4)]);
    assert!(
        !fixture
            .grids
            .get(fixture.node)
            .unwrap()
            .selected()
            .is_all_except()
    );
}

fn populate_large_grid(fixture: &mut MountedGrid) {
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_sections(vec![GridSection {
        items: (1..=100_000)
            .map(|id| GridItem {
                key: RowKey::Uint(id),
                value: UiValue::U64(id),
            })
            .collect(),
        ..Default::default()
    }])
    .unwrap();
    grid.sync_nodes_borrowed(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    fixture
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
}

#[test]
fn mounted_select_all_and_exception_sync_stay_bounded_at_100k() {
    let mut fixture = MountedGrid::new("multiple: true", UiValue::Null);
    populate_large_grid(&mut fixture);
    fixture.click(RowKey::Uint(1), Modifiers::default());
    let primary = fixture.tree.shortcut_platform().primary_modifiers();
    for pass in 0..4 {
        fixture.select_all();
        for exceptions in [0, 1, 0] {
            let grid = fixture.grids.get_mut(fixture.node).unwrap();
            let stats = allocation_counter::measure(|| {
                grid.sync_nodes_borrowed(&mut fixture.tree, fixture.node, &[], |_, _| {})
                    .unwrap();
            });
            if pass == 0 {
                assert!(stats.bytes_total < 4096, "cold sync grew with N: {stats:?}");
            } else {
                assert_eq!(
                    stats.bytes_total, 0,
                    "steady sync allocated on pass {pass}: {stats:?}"
                );
            }
            assert_eq!(grid.selected().exceptions().unwrap().len(), exceptions);
            assert!(grid.selected_view().contains(&RowKey::Uint(100_000)));
            fixture.click(RowKey::Uint(2), primary);
        }
    }
}

#[test]
fn group_drag_excludes_newly_disabled_members_and_rechecks_before_commit() {
    for disable_before_drag in [true, false] {
        let mut fixture = MountedGrid::new("multiple: true", UiValue::Null);
        fixture.click(RowKey::Uint(1), Modifiers::default());
        fixture.select_all();
        fixture.click(
            RowKey::Uint(7),
            fixture.tree.shortcut_platform().primary_modifiers(),
        );
        fixture.tree.set_input_modifiers(Modifiers::default());
        let grid = fixture.grids.get_mut(fixture.node).unwrap();
        let tree = &mut fixture.tree;
        let root = fixture.mount.root();
        grid.sync_nodes(tree, fixture.node, &[], |_, _| {}).unwrap();
        let second = grid.node(&GridSlot::Item(RowKey::Uint(4))).unwrap();
        if disable_before_drag {
            tree.set_pseudo_state(second, fret_core::PseudoState::DISABLED, true);
            grid.sync_nodes(tree, fixture.node, &[], |_, _| {}).unwrap();
            assert!(!grid.selected_view().contains(&RowKey::Uint(4)));
        }
        tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
        let pointer = PointerId::Mouse;
        let button = PointerButton::Primary;
        let _ = tree.dispatch(
            root,
            PointerPhase::Down(button).at(pointer, [10., 12.]),
            Default::default(),
        );
        let _ = tree.dispatch(
            root,
            PointerPhase::Move([10., 0.]).at(pointer, [20., 12.]),
            Default::default(),
        );
        assert_eq!(
            grid.drag_item(tree.drag_session().unwrap()).unwrap().key,
            RowKey::Uint(1)
        );
        let _ = tree.dispatch(
            root,
            PointerPhase::Up(button).at(pointer, [115., 12.]),
            fret_core::DispatchOptions::default().with_drop_allowed(
                &|_, _, target, payload, zone| grid.allows_drop_from(grid, target, payload, zone),
            ),
        );
        let action = tree
            .drain_actions()
            .find(|action| matches!(action, UiAction::DragEnd { .. }))
            .unwrap();
        if !disable_before_drag {
            tree.set_pseudo_state(second, fret_core::PseudoState::DISABLED, true);
        }
        assert_eq!(
            grid.apply_drop(tree, &action, None).unwrap(),
            disable_before_drag
        );
        let expected = if disable_before_drag {
            [4, 7, 1]
        } else {
            [1, 4, 7]
        };
        assert_eq!(
            grid.sections().unwrap()[0]
                .items
                .iter()
                .map(|item| item.key.clone())
                .collect::<Vec<_>>(),
            expected.map(RowKey::Uint)
        );
    }
}

#[test]
fn bound_select_all_proposes_presentation_order_and_waits_for_readback() {
    let mut fixture = MountedGrid::new(
        "multiple: true, selection: picked",
        UiValue::List([UiValue::U64(4)].into()),
    );
    fixture.tree.set_focus(Some(fixture.node));
    let primary = fixture.tree.shortcut_platform().primary_modifiers();
    assert!(fixture.send(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("a".into()), primary),
        repeat: false,
    }));
    fixture.assert_selection(&[RowKey::Uint(4)]);
    let expected = UiValue::List([1, 4, 7].map(UiValue::U64).into());
    let events = fixture.publish();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].edit.as_ref().unwrap().mode,
        EditMode::Absolute(expected.clone())
    );
    fixture.update(expected);
    fixture.assert_selection(&[RowKey::Uint(1), RowKey::Uint(4), RowKey::Uint(7)]);
}

#[test]
fn controlled_expression_proposes_only_exceptions_and_waits_for_readback() {
    use fret_grid::GridSelectionExpr;
    let mut expr = GridSelectionExpr::explicit(9, []);
    let mut fixture = MountedGrid::new("multiple: true, selection: picked", expr.to_value());
    populate_large_grid(&mut fixture);
    fixture.tree.set_focus(Some(fixture.node));
    let cost = allocation_counter::measure(|| fixture.select_all());
    assert!(cost.bytes_total < 64 * 1024, "expanded 100k keys: {cost:?}");
    assert!(
        fixture
            .grids
            .get(fixture.node)
            .unwrap()
            .selected_view()
            .is_empty()
    );
    expr.select_all();
    for key in [1, 2, 3] {
        let actions = fixture.publish();
        assert_eq!(actions.len(), 1);
        assert_eq!(
            actions[0].edit.as_ref().unwrap().mode,
            EditMode::Absolute(expr.to_value())
        );
        fixture.update(expr.to_value());
        assert!(
            fixture
                .grids
                .get(fixture.node)
                .unwrap()
                .selected_view()
                .contains(&RowKey::Uint(key))
        );
        fixture.click(RowKey::Uint(key), Modifiers::PRIMARY);
        expr.toggle(RowKey::Uint(key));
    }
    assert_eq!(
        fixture.publish()[0].edit.as_ref().unwrap().mode,
        EditMode::Absolute(expr.to_value())
    );
    fixture.update(expr.to_value());
    let grid = fixture.grids.get(fixture.node).unwrap();
    assert_eq!(grid.selection_expr(9), expr);
    assert_eq!(expr.selected_count(100_000), 99_997);
    assert!(grid.selected_view().contains(&RowKey::Uint(100_000)));
    expr.reconcile(10, []);
    fixture.update(expr.to_value());
    assert!(
        !fixture
            .grids
            .get(fixture.node)
            .unwrap()
            .selected()
            .is_all_except()
    );
}

#[test]
fn two_way_expression_requires_a_receipt_in_the_proposed_scope() {
    use fret_grid::GridSelectionExpr;
    let mut expr = GridSelectionExpr::explicit(9, []);
    let mut fixture = MountedGrid::new("multiple: true, selection <=> picked", expr.to_value());
    fixture.tree.set_focus(Some(fixture.node));
    fixture.select_all();
    let events = fixture.publish();
    let [_, commit] = events.as_slice() else {
        panic!("{events:?}")
    };
    let key = fixture.grids.selection_edit_key(&commit.action).unwrap();
    expr.select_all();
    assert!(
        matches!(&commit.action, UiAction::SetPath { mode: EditMode::Absolute(value), .. } if value == &expr.to_value())
    );
    fixture.update(expr.to_value());
    fixture.assert_selection(&[]);
    let revision = fixture.store.revision(fixture.picked).unwrap();
    for (canonical, accepted) in [
        (GridSelectionExpr::explicit(8, []).to_value(), false),
        (UiValue::List([].into()), false),
        (expr.to_value(), true),
    ] {
        assert_eq!(
            fixture.grids.acknowledge_selection_write(
                &mut fixture.tree,
                fixture.node,
                key,
                WriteOutcome::Accepted {
                    canonical,
                    revision
                },
            ),
            accepted
        );
    }
    fixture.assert_selection(&[RowKey::Uint(1), RowKey::Uint(4), RowKey::Uint(7)]);
}

#[test]
fn desktop_click_replaces_and_primary_click_toggles() {
    let mut grid = MountedGrid::new("multiple: true", UiValue::Null);
    for key in [1, 4, 4] {
        grid.click(RowKey::Uint(key), Modifiers::default());
        grid.assert_selection(&[RowKey::Uint(key)]);
    }
    grid.click(RowKey::Uint(7), Modifiers::PRIMARY);
    grid.assert_selection(&[RowKey::Uint(4), RowKey::Uint(7)]);
    grid.click(RowKey::Uint(4), Modifiers::PRIMARY);
    grid.assert_selection(&[RowKey::Uint(7)]);
}

#[test]
fn one_way_multiple_selection_sends_one_typed_request_without_optimistic_membership() {
    let initial = UiValue::List([UiValue::U64(4)].into());
    let mut grid = MountedGrid::new("multiple: true,\nselection: picked", initial);
    grid.grids
        .get_mut(grid.node)
        .unwrap()
        .set_toggle_on_unmodified_click(true);
    assert!(grid.tree.semantic_node(grid.node).unwrap().multiselectable);
    grid.assert_selection(&[RowKey::Uint(4)]);
    grid.click(RowKey::Uint(1), Modifiers::default());
    grid.assert_selection(&[RowKey::Uint(4)]);

    let expected = UiValue::List([UiValue::U64(1), UiValue::U64(4)].into());
    let events = grid.publish();
    let [
        PublishedAction {
            action:
                UiAction::Trigger {
                    action,
                    payload: None,
                    tx,
                    ..
                },
            edit: Some(edit),
            ..
        },
    ] = events.as_slice()
    else {
        panic!("expected one selection request, got {events:?}");
    };
    assert_eq!(
        grid.store.action_interner().resolve(*action),
        Some("choice")
    );
    assert_eq!(
        (edit.tx, edit.phase, &edit.mode),
        (
            *tx,
            EditPhase::Commit,
            &EditMode::Absolute(expected.clone())
        )
    );
    grid.update(expected);
    grid.assert_selection(&[RowKey::Uint(1), RowKey::Uint(4)]);
    grid.update(UiValue::List([UiValue::U64(7)].into()));
    grid.assert_selection(&[RowKey::Uint(7)]);
}

#[test]
fn store_readback_reproposes_the_latest_intent_even_if_it_matched_the_old_value() {
    let mut grid = MountedGrid::new("selection: picked", UiValue::U64(7));
    grid.click(RowKey::Uint(1), Modifiers::default());
    let first = grid.publish();
    assert!(matches!(
        first.as_slice(),
        [PublishedAction {
            action: UiAction::Trigger { .. },
            edit: Some(edit),
            ..
        }] if edit.mode == EditMode::Absolute(UiValue::U64(1))
    ));

    grid.click(RowKey::Uint(4), Modifiers::default());
    grid.click(RowKey::Uint(7), Modifiers::default());
    assert!(grid.publish().is_empty());
    grid.assert_selection(&[RowKey::Uint(7)]);
    grid.update(UiValue::U64(1));
    grid.assert_selection(&[RowKey::Uint(1)]);
    let second = grid.publish();
    assert!(matches!(
        second.as_slice(),
        [PublishedAction {
            action: UiAction::Trigger { .. },
            edit: Some(edit),
            ..
        }] if edit.mode == EditMode::Absolute(UiValue::U64(7))
    ));
    grid.update(UiValue::U64(7));
    grid.assert_selection(&[RowKey::Uint(7)]);
    assert!(grid.publish().is_empty());
}

#[test]
fn rejecting_a_controlled_selection_submits_the_latest_queued_intent() {
    let mut grid = MountedGrid::new("selection <=> picked", UiValue::U64(7));
    grid.click(RowKey::Uint(1), Modifiers::default());
    let events = grid.publish();
    let [_, commit] = events.as_slice() else {
        panic!("{events:?}")
    };
    let edit = grid.grids.selection_edit_key(&commit.action).unwrap();
    grid.click(RowKey::Uint(4), Modifiers::default());
    assert!(grid.publish().is_empty());

    assert!(grid.grids.acknowledge_selection_write_with_store(
        &mut grid.tree,
        &mut grid.store,
        grid.node,
        edit,
        WriteOutcome::Rejected(WriteRejection {
            code: "veto".into(),
            message: "Rejected".into()
        }),
    ));
    grid.assert_selection(&[RowKey::Uint(7)]);
    let events = grid.publish();
    let [_, next] = events.as_slice() else {
        panic!("{events:?}")
    };
    assert!(
        matches!(next.action, UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::Absolute(ref next), .. } if *next == UiValue::U64(4))
    );
    assert_ne!(grid.grids.selection_edit_key(&next.action).unwrap(), edit);
}

#[test]
fn native_activation_and_gamepad_confirmation_toggle_independently_of_mouse_clicks() {
    let mut grid = MountedGrid::new("multiple: true", UiValue::Null);
    let first = RowKey::Uint(1);
    let last = RowKey::Uint(7);
    let surface = grid.mount.root();
    grid.click(first.clone(), Modifiers::default());
    let node = grid
        .grids
        .get(grid.node)
        .unwrap()
        .node(&GridSlot::Item(last.clone()))
        .unwrap();
    let request = SemanticActionRequest::new(&grid.tree, node, SemanticsActions::ACTIVATE, None);
    assert!(grid.grids.handle_selection_action(
        &mut grid.tree,
        &mut grid.store,
        surface,
        grid.node,
        request
    ));
    grid.assert_selection(&[first.clone(), last]);
    assert!(grid.tree.set_focus_in(surface, grid.node));
    assert!(grid.send(InputEvent::Confirm {
        seat: SeatId::PRIMARY,
        device: ActiveInputDevice::Gamepad
    }));
    grid.assert_selection(std::slice::from_ref(&first));
    let stroke = KeyStroke::logical(KeyCode::GamepadSouth, Modifiers::default());
    assert!(grid.send(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false
    }));
    assert!(!grid.send(InputEvent::KeyDown {
        stroke,
        repeat: true
    }));
    grid.assert_selection(&[first.clone(), RowKey::Uint(7)]);
    let event = InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadSouth,
        pressed: true,
        repeat: false,
    };
    let mut response = grid
        .tree
        .dispatch(surface, event.clone(), Default::default());
    assert!(grid.route(&event, &mut response));
    assert!(!grid.route(&event, &mut response));
    grid.assert_selection(&[first]);
}

#[test]
fn two_way_single_selection_uses_only_one_host_transaction_and_requires_its_receipt() {
    let mut grid = MountedGrid::new("multiple: false,\nselection <=> picked", UiValue::U64(7));
    grid.assert_selection(&[RowKey::Uint(7)]);
    grid.click(RowKey::Uint(1), Modifiers::default());
    grid.assert_selection(&[RowKey::Uint(7)]);
    let events = grid.publish();
    let [begin, commit] = events.as_slice() else {
        panic!("expected Begin and one Commit, got {events:?}");
    };
    let key = grid.grids.selection_edit_key(&commit.action).unwrap();
    for (event, phase, value) in [
        (begin, EditPhase::Begin, UiValue::U64(7)),
        (commit, EditPhase::Commit, UiValue::U64(1)),
    ] {
        assert!(matches!(
            event.action,
            UiAction::SetPath { source, path, phase: actual, mode: EditMode::Absolute(ref next), tx, .. }
                if source == grid.node && path == grid.picked && actual == phase && *next == value && tx.0 == key.tx
        ));
    }
    grid.update(UiValue::U64(1));
    grid.assert_selection(&[RowKey::Uint(7)]);
    let outcome = WriteOutcome::Accepted {
        canonical: UiValue::U64(1),
        revision: grid.store.revision(grid.picked).unwrap(),
    };
    assert!(grid.grids.acknowledge_selection_write(
        &mut grid.tree,
        grid.node,
        key,
        outcome.clone()
    ));
    assert!(
        !grid
            .grids
            .acknowledge_selection_write(&mut grid.tree, grid.node, key, outcome)
    );
    grid.assert_selection(&[RowKey::Uint(1)]);
    grid.right(Modifiers::default());
    assert!(grid.publish().is_empty());
    grid.space();
    let events = grid.publish();
    let [_, commit] = events.as_slice() else {
        panic!("expected one keyboard transaction, got {events:?}");
    };
    assert!(matches!(
        commit.action,
        UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::Absolute(ref value), .. }
            if *value == UiValue::U64(4)
    ));
    let key = grid.grids.selection_edit_key(&commit.action).unwrap();
    assert!(grid.grids.acknowledge_selection_write(
        &mut grid.tree,
        grid.node,
        key,
        WriteOutcome::Rejected(WriteRejection {
            code: "veto".into(),
            message: "Not selected".into()
        })
    ));
    grid.assert_selection(&[RowKey::Uint(1)]);
    grid.click(RowKey::Uint(4), Modifiers::default());
    assert_eq!(grid.publish().len(), 2);
}

#[test]
fn native_item_activation_settles_one_write_and_rejects_a_recycled_target() {
    let mut grid = MountedGrid::new("selection <=> picked", UiValue::U64(7));
    let surface = grid.mount.root();
    let target = grid
        .grids
        .get(grid.node)
        .unwrap()
        .node(&GridSlot::Item(RowKey::Uint(1)))
        .unwrap();
    let action = SemanticActionRequest::new(&grid.tree, target, SemanticsActions::ACTIVATE, None);
    assert!(
        grid.tree
            .semantic_action_allowed(surface, target, action.action)
    );
    assert!(grid.grids.handle_selection_action(
        &mut grid.tree,
        &mut grid.store,
        surface,
        grid.node,
        action
    ));
    grid.assert_selection(&[RowKey::Uint(7)]);
    let events = grid.publish();
    let [_, commit] = events.as_slice() else {
        panic!("expected Begin and Commit, got {events:?}");
    };
    assert!(matches!(
        commit.action,
        UiAction::SetPath {
            phase: EditPhase::Commit,
            mode: EditMode::Absolute(UiValue::U64(1)),
            ..
        }
    ));
    let key = grid.grids.selection_edit_key(&commit.action).unwrap();
    grid.update(UiValue::U64(1));
    let revision = grid.store.revision(grid.picked).unwrap();
    assert!(grid.grids.acknowledge_selection_write(
        &mut grid.tree,
        grid.node,
        key,
        WriteOutcome::Accepted {
            canonical: UiValue::U64(1),
            revision,
        }
    ));
    grid.assert_selection(&[RowKey::Uint(1)]);

    let model = grid.grids.get_mut(grid.node).unwrap();
    let replacement = RowKey::Uint(10);
    model
        .set_sections(vec![GridSection {
            items: [replacement.clone(), RowKey::Uint(4), RowKey::Uint(7)]
                .map(|key| GridItem {
                    value: key.to_value(),
                    key,
                })
                .into(),
            ..Default::default()
        }])
        .unwrap();
    model
        .sync_nodes(&mut grid.tree, grid.node, &[], |_, _| {})
        .unwrap();
    grid.tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
    assert_eq!(model.node(&GridSlot::Item(replacement)), Some(target));
    assert_ne!(grid.tree.semantics_id(target), action.semantics_id);
    assert!(!grid.grids.handle_selection_action(
        &mut grid.tree,
        &mut grid.store,
        surface,
        grid.node,
        action
    ));
    assert!(grid.publish().is_empty());
}

#[test]
fn canonical_selection_receipts_settle_typed_membership_and_range_anchor() {
    let first = RowKey::Uint(1);
    let middle = RowKey::Uint(4);
    let last = RowKey::Uint(7);
    for (canonical, expected_anchor) in [
        (vec![last.to_value(), first.to_value()], &last),
        (vec![middle.to_value(), first.to_value()], &middle),
    ] {
        let mut fixture = MountedGrid::new(
            "multiple: true,\nselection <=> picked",
            UiValue::List([first.to_value()].into()),
        );
        fixture.click(
            last.clone(),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        let events = fixture.publish();
        let [_, commit] = events.as_slice() else {
            panic!("expected a committed selection, got {events:?}");
        };
        let edit = fixture.grids.selection_edit_key(&commit.action).unwrap();
        let canonical = UiValue::List(canonical.into());
        fixture.update(canonical.clone());
        assert!(fixture.grids.acknowledge_selection_write(
            &mut fixture.tree,
            fixture.node,
            edit,
            WriteOutcome::Accepted {
                canonical,
                revision: fixture.store.revision(fixture.picked).unwrap()
            },
        ));
        fixture.assert_selection(&[first.clone(), expected_anchor.clone()]);
        let grid = fixture.grids.get(fixture.node).unwrap();
        let cursor = grid.selected().cursor(SeatId::PRIMARY).unwrap();
        assert_eq!(cursor.anchor.as_ref(), Some(expected_anchor));
        assert_eq!(cursor.range_head.as_ref(), Some(expected_anchor));
    }
}

#[test]
fn changing_multiple_retires_the_pending_write_and_limits_host_readback() {
    let initial = UiValue::List([UiValue::U64(1), UiValue::U64(4)].into());
    let mut grid = MountedGrid::new("multiple: allow_many,\nselection <=> picked", initial);
    grid.click(RowKey::Uint(7), Modifiers::default());
    let events = grid.publish();
    let [_, commit] = events.as_slice() else {
        panic!("expected a multiple-selection transaction, got {events:?}");
    };
    assert!(grid.grids.selection_edit_key(&commit.action).is_some());
    grid.click(RowKey::Uint(4), Modifiers::default());
    assert!(grid.publish().is_empty());
    let multiple = grid.store.path("allow_many");
    assert!(grid.store.set(multiple, false.into()));
    assert!(grid.publish().is_empty());
    grid.assert_selection(&[RowKey::Uint(1)]);
    assert!(grid.grids.selection_edit_key(&commit.action).is_none());

    grid.click(RowKey::Uint(7), Modifiers::default());
    let events = grid.publish();
    assert!(matches!(events.as_slice(), [_, commit] if matches!(
        commit.action,
        UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::Absolute(UiValue::List(ref keys)), .. }
            if keys.as_ref() == [UiValue::U64(7)]
    )));
}

#[test]
fn bound_marquee_commits_offscreen_keys_and_settles_host_readback() {
    let mut fixture = MountedGrid::new(
        "multiple: true,\nselection <=> picked,\noverscan: 0",
        UiValue::List([UiValue::U64(7)].into()),
    );
    let items = (0..12)
        .map(|key| GridItem {
            key: RowKey::Uint(key),
            value: UiValue::U64(key),
        })
        .collect();
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_sections(vec![GridSection {
        items,
        ..Default::default()
    }])
    .unwrap();
    grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    assert!(grid.node(&GridSlot::Item(RowKey::Uint(9))).is_none());

    let expected = UiValue::List([1, 4, 7, 10].map(UiValue::U64).into());
    assert!(fixture.grids.select_marquee(
        &mut fixture.tree,
        &mut fixture.store,
        fixture.node,
        [40.0, 0.0],
        [80.0, 96.0],
        false,
    ));
    let selected = fixture.grids.get(fixture.node).unwrap().selected();
    assert!(selected.contains(&RowKey::Uint(7)));
    assert_eq!(selected.len(), 1);
    let actions = fixture.publish();
    let [begin, commit] = actions.as_slice() else {
        panic!("expected one selection transaction: {actions:?}")
    };
    let key = fixture.grids.selection_edit_key(&commit.action).unwrap();
    for (event, expected_phase, value) in [
        (
            begin,
            EditPhase::Begin,
            UiValue::List([UiValue::U64(7)].into()),
        ),
        (commit, EditPhase::Commit, expected.clone()),
    ] {
        assert!(
            matches!(event.action, UiAction::SetPath { source, path, phase, mode: EditMode::Absolute(ref next), tx, .. }
            if source == fixture.node && path == fixture.picked && phase == expected_phase && *next == value && tx.0 == key.tx)
        );
    }
    fixture.update(expected.clone());
    assert!(fixture.grids.acknowledge_selection_write(
        &mut fixture.tree,
        fixture.node,
        key,
        WriteOutcome::Accepted {
            canonical: expected,
            revision: fixture.store.revision(fixture.picked).unwrap()
        },
    ));
    let selected = fixture.grids.get(fixture.node).unwrap().selected();
    assert_eq!(selected.len(), 4);
    assert!(
        [1, 4, 7, 10]
            .iter()
            .all(|key| selected.contains(&RowKey::Uint(*key)))
    );
    assert_eq!(
        selected.cursor(SeatId::PRIMARY).unwrap().range_head,
        Some(RowKey::Uint(10))
    );
}

#[test]
fn pointer_marquee_ignores_another_mouse_and_another_seats_cancel() {
    let initial = UiValue::List([UiValue::U64(1)].into());
    let mut fixture = MountedGrid::new("multiple: true,\nselection <=> picked", initial);
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_drag_payload_mapper(|_| None);
    grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    fixture
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
    let owner = InputDeviceId(11);
    let other = InputDeviceId(12);
    let seat = SeatId(2);
    let other_seat = SeatId(3);
    fixture.tree.set_pointer_device_seat(owner, seat);
    fixture.tree.set_pointer_device_seat(other, other_seat);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let down = PointerPhase::Down(button).at(id, [42.0, 2.0]);
    assert!(!fixture.send_on(owner, down));
    assert!(!fixture.send_on(other, PointerPhase::Move([40.0, 20.0]).at(id, [82.0, 22.0])));
    assert!(fixture.send_on(owner, PointerPhase::Move([40.0, 20.0]).at(id, [82.0, 22.0])));
    let capture = fixture.tree.pointer_capture_for_device(owner, id).unwrap();
    for event in [
        PointerPhase::Move([10.0, 10.0]).at(id, [10.0, 10.0]),
        PointerPhase::Up(button).at(id, [10.0, 10.0]),
        InputEvent::PointerCancel { id },
        InputEvent::Cancel {
            device: ActiveInputDevice::Gamepad,
            seat: other_seat,
        },
    ] {
        assert!(!fixture.send_on(other, event));
        assert_eq!(
            fixture.tree.pointer_capture_for_device(owner, id),
            Some(capture)
        );
        assert!(fixture.publish().is_empty());
    }
    assert!(fixture.send_on(owner, PointerPhase::Move([6.0, 0.0]).at(id, [88.0, 22.0])));
    let release = PointerPhase::Up(button).at(id, [88.0, 22.0]);
    assert!(fixture.send_on(owner, release.clone()));
    assert!(fixture.tree.pointer_capture_for_device(owner, id).is_none());
    assert!(fixture.tree.kind(capture.target).is_none());
    let actions = fixture.publish();
    let [begin, commit] = actions.as_slice() else {
        panic!("expected one selection transaction: {actions:?}");
    };
    let key = fixture.grids.selection_edit_key(&commit.action).unwrap();
    let grid = fixture.grids.get(fixture.node).unwrap();
    assert!(grid.selection_cursor_for_seat(seat).is_some());
    assert!(grid.selection_cursor_for_seat(other_seat).is_none());
    for (entry, phase) in [(begin, EditPhase::Begin), (commit, EditPhase::Commit)] {
        assert!(
            matches!(entry.action, UiAction::SetPath { tx, seat: owner, phase: actual, .. }
            if tx.0 == key.tx && owner == key.seat && actual == phase)
        );
    }
    assert!(!fixture.send_on(owner, release));
    assert!(fixture.publish().is_empty());
}

#[test]
fn retired_seats_late_marquee_release_does_not_commit_selection() {
    let mut fixture = MountedGrid::new(
        "multiple: true,\nselection <=> picked",
        UiValue::List([UiValue::U64(1)].into()),
    );
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_drag_payload_mapper(|_| None);
    grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    fixture
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));

    let device = InputDeviceId(11);
    let seat = SeatId(2);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    fixture.tree.set_pointer_device_seat(device, seat);
    assert!(!fixture.send_on(device, PointerPhase::Down(button).at(id, [42.0, 2.0])));
    assert!(fixture.send_on(
        device,
        PointerPhase::Move([40.0, 20.0]).at(id, [82.0, 22.0])
    ));
    let capture = fixture.tree.pointer_capture_for_device(device, id).unwrap();
    let preview = fixture
        .grids
        .get(fixture.node)
        .unwrap()
        .node(&GridSlot::Item(RowKey::Uint(4)))
        .unwrap();
    assert!(
        fixture
            .tree
            .pseudo_state(preview)
            .contains(fret_core::PseudoState::SELECTED)
    );
    assert!(fixture.publish().is_empty());

    fixture.tree.retire_input_seat(seat);
    fixture.tree.set_pointer_device_seat(device, seat);
    assert!(fixture.send_on(device, PointerPhase::Up(button).at(id, [82.0, 22.0])));
    assert!(fixture.publish().is_empty());
    fixture.assert_selection(&[RowKey::Uint(1)]);
    assert!(
        !fixture
            .tree
            .pseudo_state(preview)
            .contains(fret_core::PseudoState::SELECTED)
    );
    assert!(
        fixture
            .tree
            .pointer_capture_for_device(device, id)
            .is_none()
    );
    assert!(fixture.tree.kind(capture.target).is_none());
}

#[test]
fn grid_typeahead_restarts_when_the_seat_is_reused() {
    let mut fixture = MountedGrid::new("", UiValue::Null);
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_sections(vec![GridSection {
        items: ["Amber", "Abacus", "Blue"]
            .map(|label| GridItem {
                key: RowKey::from(label),
                value: label.into(),
            })
            .into(),
        ..Default::default()
    }])
    .unwrap();
    grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    fixture
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
    let cursor = |fixture: &MountedGrid| {
        fixture
            .grids
            .get(fixture.node)
            .unwrap()
            .selection_cursor()
            .cloned()
    };

    assert!(
        fixture
            .tree
            .set_focus_in(fixture.mount.root(), fixture.node)
    );
    assert!(fixture.send(InputEvent::TextCommit("a".into())));
    assert_eq!(cursor(&fixture), Some(RowKey::from("Amber")));

    fixture.tree.retire_input_seat(SeatId::PRIMARY);
    assert!(
        fixture
            .tree
            .set_focus_in(fixture.mount.root(), fixture.node)
    );
    assert!(fixture.send(InputEvent::TextCommit("b".into())));
    assert_eq!(cursor(&fixture), Some(RowKey::from("Blue")));
}

#[test]
fn bound_pointer_marquee_cancels_without_a_host_write() {
    use fret_core::PseudoState;

    for cancel in [
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: false,
        },
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
    ] {
        let mut fixture = MountedGrid::new(
            "multiple: true,\nselection <=> picked",
            UiValue::List([UiValue::U64(1)].into()),
        );
        let grid = fixture.grids.get_mut(fixture.node).unwrap();
        grid.set_drag_payload_mapper(|_| None);
        grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
            .unwrap();
        fixture
            .tree
            .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
        let target = fixture
            .grids
            .get(fixture.node)
            .unwrap()
            .node(&GridSlot::Item(RowKey::Uint(4)))
            .unwrap();
        assert!(
            !fixture
                .send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, [42.0, 2.0]))
        );
        assert!(fixture.send(PointerPhase::Move([40.0, 20.0]).at(PointerId::Mouse, [82.0, 22.0])));
        assert!(
            fixture
                .tree
                .pseudo_state(target)
                .contains(PseudoState::SELECTED)
        );
        assert!(fixture.publish().is_empty());
        assert!(fixture.send(cancel));
        assert!(fixture.tree.pointer_capture(PointerId::Mouse).is_none());
        assert!(
            !fixture
                .tree
                .pseudo_state(target)
                .contains(PseudoState::SELECTED)
        );
        fixture.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [82.0, 22.0]));
        assert!(fixture.publish().is_empty());
        fixture.assert_selection(&[RowKey::Uint(1)]);
    }
}

#[test]
fn pointer_marquee_survives_non_cancelling_escape_and_ime_cancel() {
    use fret_core::{FocusMode, NodeKind, NodeStyle, PseudoState, text::TextEditConfig};

    let mut fixture = MountedGrid::with_bound_marquee();
    let target = fixture
        .grids
        .get(fixture.node)
        .unwrap()
        .node(&GridSlot::Item(RowKey::Uint(4)))
        .unwrap();
    let mouse = PointerId::Mouse;
    let primary = PointerButton::Primary;
    fixture.send(PointerPhase::Down(primary).at(mouse, [42.0, 2.0]));
    assert!(fixture.send(PointerPhase::Move([40.0, 20.0]).at(mouse, [82.0, 22.0])));
    let capture = fixture.tree.pointer_capture(mouse).unwrap();
    let escape = |ctrl, repeat| InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Escape,
            Modifiers {
                ctrl,
                ..Modifiers::default()
            },
        ),
        repeat,
    };
    assert!(!fixture.send(escape(true, false)));
    assert!(!fixture.send(escape(false, true)));
    assert_eq!(fixture.tree.pointer_capture(mouse), Some(capture));
    assert!(
        fixture
            .tree
            .pseudo_state(target)
            .contains(PseudoState::SELECTED)
    );

    let surface = fixture.mount.root();
    let editor = fixture
        .tree
        .spawn_child(
            surface,
            NodeKind::Text("".into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    fixture
        .tree
        .set_text_input(editor, Some(TextEditConfig::default()));
    assert!(fixture.tree.set_focus_in(surface, editor));
    for event in [
        escape(false, false),
        InputEvent::Cancel {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        },
    ] {
        assert!(
            fixture
                .tree
                .dispatch(
                    surface,
                    InputEvent::ImePreedit {
                        text: "あ".into(),
                        selection_utf16: None,
                    },
                    Default::default(),
                )
                .consumed
        );
        assert!(fixture.tree.marked_range_utf16(editor).is_some());
        let mut response = fixture
            .tree
            .dispatch(surface, event.clone(), Default::default());
        assert!(response.ime_owned);
        assert!(fixture.tree.marked_range_utf16(editor).is_none());
        assert!(!fixture.route(&event, &mut response));
        assert_eq!(fixture.tree.pointer_capture(mouse), Some(capture));
        assert!(
            fixture
                .tree
                .pseudo_state(target)
                .contains(PseudoState::SELECTED)
        );
    }
    assert!(fixture.publish().is_empty());

    assert!(fixture.send(PointerPhase::Up(primary).at(mouse, [82.0, 22.0])));
    let actions = fixture.publish();
    assert!(matches!(actions.as_slice(), [begin, commit]
        if matches!(&begin.action, UiAction::SetPath { phase: EditPhase::Begin, .. })
            && matches!(&commit.action, UiAction::SetPath { phase: EditPhase::Commit, .. })));
    assert!(fixture.tree.pointer_capture(mouse).is_none());
}

#[test]
fn bound_marquee_does_not_commit_after_a_capture_round_trip() {
    let mut fixture = MountedGrid::with_bound_marquee();
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let start = [42.0, 2.0];
    let end = [82.0, 22.0];
    assert!(!fixture.send(PointerPhase::Down(button).at(id, start)));
    assert!(fixture.send(PointerPhase::Move([40.0, 20.0]).at(id, end)));
    let capture = fixture.tree.pointer_capture(id).unwrap();
    let token = fixture.tree.controller_capture_token(id).unwrap();

    assert!(fixture.tree.transfer_pointer_capture(id, fixture.node));
    assert!(fixture.tree.transfer_pointer_capture(id, capture.target));
    assert_ne!(fixture.tree.controller_capture_token(id), Some(token));
    let event = PointerPhase::Up(button).at(id, end);
    let mut response =
        fixture
            .tree
            .dispatch(fixture.mount.root(), event.clone(), Default::default());
    assert_eq!(response.target, Some(capture.target));
    assert!(fixture.route(&event, &mut response));
    assert!(fixture.tree.pointer_capture(id).is_none());
    assert!(fixture.tree.kind(capture.target).is_none());
    assert!(fixture.publish().is_empty());
    fixture.assert_selection(&[RowKey::Uint(1)]);
}

#[test]
fn bound_marquee_ignores_stale_terminations_and_continues_outside_the_window() {
    use fret_core::input::{InputRoutingVerdict, PhysicalSequenceId};

    let mut fixture = MountedGrid::with_bound_marquee();
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let [old, live] = [1, 2].map(|serial| PointerSequenceKey {
        device: InputDeviceId::DEFAULT,
        pointer: id,
        button,
        sequence: PhysicalSequenceId(serial),
    });
    let down = PointerPhase::Down(button).at(id, [42.0, 2.0]);
    assert!(!fixture.send_sequence(down.clone(), old).0);
    assert!(
        !fixture
            .send_sequence(InputEvent::PointerCancel { id }, old)
            .0
    );
    assert!(!fixture.send_sequence(down, live).0);
    let hit = fixture.tree.pointer_capture(id).unwrap();
    assert_ne!(hit.target, fixture.node);
    assert!(fixture.tree.controller_capture_token(id).is_none());
    for event in [
        PointerPhase::Up(button).at(id, [42.0, 2.0]),
        InputEvent::PointerCancel { id },
    ] {
        let (handled, response) = fixture.send_sequence(event, old);
        assert!(!handled);
        assert!(response.suppressed);
        assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
        assert_eq!(fixture.tree.pointer_capture(id), Some(hit));
        assert!(fixture.publish().is_empty());
    }
    assert!(
        fixture
            .send_sequence(PointerPhase::Move([40.0, 20.0]).at(id, [82.0, 22.0]), live)
            .0,
    );
    let capture = fixture.tree.pointer_capture(id).unwrap();
    let token = fixture.tree.controller_capture_token(id).unwrap();
    for event in [
        PointerPhase::Up(button).at(id, [82.0, 22.0]),
        InputEvent::PointerCancel { id },
    ] {
        let (handled, response) = fixture.send_sequence(event, old);
        assert!(!handled);
        assert!(response.suppressed);
        assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
        assert_eq!(fixture.tree.pointer_capture(id), Some(capture));
        assert_eq!(fixture.tree.controller_capture_token(id), Some(token));
        assert!(fixture.publish().is_empty());
    }

    assert!(
        !fixture
            .send_sequence(InputEvent::PointerLeave { id }, live)
            .0
    );
    assert_eq!(fixture.tree.controller_capture_token(id), Some(token));
    let outside = [150.0, 40.0];
    assert!(
        fixture
            .send_sequence(PointerPhase::Move([68.0, 18.0]).at(id, outside), live)
            .0,
    );
    assert!(
        fixture
            .send_sequence(PointerPhase::Up(button).at(id, outside), live)
            .0
    );
    assert!(fixture.tree.pointer_capture(id).is_none());
    assert!(fixture.tree.kind(capture.target).is_none());
    let actions = fixture.publish();
    assert!(matches!(actions.as_slice(), [begin, commit]
        if matches!(&begin.action, UiAction::SetPath { phase: EditPhase::Begin, .. })
            && matches!(&commit.action, UiAction::SetPath { phase: EditPhase::Commit, .. })));
}

#[test]
fn host_backed_grid_shows_its_empty_part_only_without_resident_data() {
    let mut fixture = MountedGrid::with_content(
        "multiple: true",
        UiValue::Null,
        r#"text("No assets", key: "empty") as part empty"#,
    );
    let empty = fixture
        .tree
        .find_by_key(fixture.mount.root(), "empty")
        .unwrap();
    assert!(!fixture.tree.is_painted(empty));
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_sections(Vec::new()).unwrap();
    grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    fixture
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
    assert!(fixture.tree.is_painted(empty));
}

#[test]
fn controlled_non_additive_marquee_from_all_except_proposes_subset_and_empty() {
    use fret_grid::GridSelectionExpr;

    for props in [
        "multiple: true, selection: picked",
        "multiple: true, selection <=> picked",
    ] {
        let all = GridSelectionExpr::all_except(9, []);
        let mut fixture = MountedGrid::new(props, all.to_value());
        fixture.assert_selection(&[RowKey::Uint(1), RowKey::Uint(4), RowKey::Uint(7)]);

        // Non-additive marquee covering already-selected subset [1, 4].
        assert!(fixture.grids.select_marquee(
            &mut fixture.tree,
            &mut fixture.store,
            fixture.node,
            [1.0, 1.0],
            [60.0, 20.0],
            false,
        ));
        let expected_subset =
            GridSelectionExpr::explicit(9, [RowKey::Uint(1), RowKey::Uint(4)]).to_value();
        let events = fixture.publish();
        let last = events.last().expect("expected subset write proposal");
        let proposed = last.edit.as_ref().map(|e| &e.mode).or(match &last.action {
            UiAction::SetPath { mode, .. } => Some(mode),
            _ => None,
        });
        assert_eq!(proposed, Some(&EditMode::Absolute(expected_subset)));

        // Fresh grid in AllExcept: non-additive marquee covering empty region.
        let mut fixture = MountedGrid::new(props, all.to_value());
        assert!(fixture.grids.select_marquee(
            &mut fixture.tree,
            &mut fixture.store,
            fixture.node,
            [125.0, 1.0],
            [135.0, 10.0],
            false,
        ));
        let expected_empty = GridSelectionExpr::explicit(9, []).to_value();
        let events = fixture.publish();
        let last = events.last().expect("expected empty write proposal");
        let proposed = last.edit.as_ref().map(|e| &e.mode).or(match &last.action {
            UiAction::SetPath { mode, .. } => Some(mode),
            _ => None,
        });
        assert_eq!(proposed, Some(&EditMode::Absolute(expected_empty)));
    }
}

#[test]
fn two_way_newer_scope_conflict_settles_stale_transaction_and_unblocks_next_click() {
    use fret_grid::GridSelectionExpr;

    let mut fixture = MountedGrid::new(
        "multiple: true, selection <=> picked",
        GridSelectionExpr::explicit(9, []).to_value(),
    );
    fixture.click(RowKey::Uint(1), Modifiers::default());
    let events = fixture.publish();
    let [_, commit] = events.as_slice() else {
        panic!("{events:?}");
    };
    let key = fixture.grids.selection_edit_key(&commit.action).unwrap();

    // Queue a second click in stale scope 9 while the first transaction is pending.
    fixture.click(RowKey::Uint(4), Modifiers::default());
    assert!(fixture.publish().is_empty());

    // Older-scope or malformed conflicts must still be rejected.
    let rev = fixture.store.revision(fixture.picked).unwrap();
    assert!(!fixture.grids.acknowledge_selection_write_with_store(
        &mut fixture.tree,
        &mut fixture.store,
        fixture.node,
        key,
        WriteOutcome::Conflict {
            current: GridSelectionExpr::explicit(8, []).to_value(),
            revision: rev + 1,
        },
    ));
    assert!(!fixture.grids.acknowledge_selection_write_with_store(
        &mut fixture.tree,
        &mut fixture.store,
        fixture.node,
        key,
        WriteOutcome::Conflict {
            current: UiValue::List([].into()),
            revision: rev + 1,
        },
    ));

    // A valid newer-scope Conflict settles scope 9, adopts scope 10, and drops stale queued intent.
    let scope10 = GridSelectionExpr::explicit(10, [RowKey::Uint(7)]).to_value();
    assert!(fixture.grids.acknowledge_selection_write_with_store(
        &mut fixture.tree,
        &mut fixture.store,
        fixture.node,
        key,
        WriteOutcome::Conflict {
            current: scope10.clone(),
            revision: rev + 1,
        },
    ));
    fixture.assert_selection(&[RowKey::Uint(7)]);
    assert!(fixture.publish().is_empty());

    // Subsequent click in scope 10 commits immediately without hanging on the stale edit_key.
    fixture.click(RowKey::Uint(1), Modifiers::default());
    let events = fixture.publish();
    let [_, next] = events.as_slice() else {
        panic!("expected immediate scope 10 commit, got {events:?}");
    };
    assert!(matches!(
        &next.action,
        UiAction::SetPath {
            phase: EditPhase::Commit,
            mode: EditMode::Absolute(value),
            ..
        } if *value == GridSelectionExpr::explicit(10, [RowKey::Uint(1)]).to_value()
    ));
}

#[test]
fn late_older_scope_snapshot_cannot_suppress_subsequent_current_scope_commits() {
    use fret_grid::GridSelectionExpr;

    for props in [
        "multiple: true, selection: picked",
        "multiple: true, selection <=> picked",
    ] {
        let mut fixture = MountedGrid::new(
            props,
            GridSelectionExpr::explicit(10, [RowKey::Uint(1)]).to_value(),
        );
        fixture.assert_selection(&[RowKey::Uint(1)]);

        // Late scope-9 snapshot arrives with a newer store revision.
        fixture.update(GridSelectionExpr::explicit(9, [RowKey::Uint(4)]).to_value());
        fixture.assert_selection(&[RowKey::Uint(1)]);

        // Next click in scope 10 must restore authoritative [1] and propose scope 10 [7].
        fixture.click(RowKey::Uint(7), Modifiers::default());
        fixture.assert_selection(&[RowKey::Uint(1)]);
        let events = fixture.publish();
        let last = events
            .last()
            .expect("expected scope 10 commit after late scope 9 snapshot");
        let proposed = last.edit.as_ref().map(|e| &e.mode).or(match &last.action {
            UiAction::SetPath { mode, .. } => Some(mode),
            _ => None,
        });
        assert_eq!(
            proposed,
            Some(&EditMode::Absolute(
                GridSelectionExpr::explicit(10, [RowKey::Uint(7)]).to_value()
            )),
            "{props}"
        );
    }
}

#[test]
fn scope_change_clears_pointer_presses_and_releases_active_marquee_capture() {
    use fret_grid::GridSelectionExpr;

    // Default and secondary device pointer presses started in scope 9 must not commit in scope 10.
    let mut fixture = MountedGrid::new(
        "multiple: true, selection: picked",
        GridSelectionExpr::explicit(9, []).to_value(),
    );
    let slot1 = fixture
        .grids
        .get(fixture.node)
        .unwrap()
        .node(&GridSlot::Item(RowKey::Uint(1)))
        .unwrap();
    let slot4 = fixture
        .grids
        .get(fixture.node)
        .unwrap()
        .node(&GridSlot::Item(RowKey::Uint(4)))
        .unwrap();
    let p1 = {
        let b = fixture.tree.visual_bounds(slot1).unwrap();
        [b.x + b.width / 2.0, b.y + b.height / 2.0]
    };
    let p4 = {
        let b = fixture.tree.visual_bounds(slot4).unwrap();
        [b.x + b.width / 2.0, b.y + b.height / 2.0]
    };
    let other_device = InputDeviceId(2);
    assert!(!fixture.send_on(
        InputDeviceId::DEFAULT,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p1),
    ));
    assert!(!fixture.send_on(
        other_device,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p4),
    ));

    // Scope advances from 9 -> 10 before pointer release.
    fixture.update(GridSelectionExpr::explicit(10, []).to_value());
    assert!(!fixture.send_on(
        InputDeviceId::DEFAULT,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, p1),
    ));
    assert!(!fixture.send_on(
        other_device,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, p4),
    ));
    assert!(fixture.publish().is_empty());
    fixture.assert_selection(&[]);

    // Active marquee pointer capture started in scope 9 is released on scope 10 sync.
    let mut fixture = MountedGrid::new(
        "multiple: true, selection: picked",
        GridSelectionExpr::explicit(9, []).to_value(),
    );
    let grid = fixture.grids.get_mut(fixture.node).unwrap();
    grid.set_drag_payload_mapper(|_| None);
    grid.sync_nodes(&mut fixture.tree, fixture.node, &[], |_, _| {})
        .unwrap();
    fixture
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 24.0])));
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    assert!(!fixture.send(PointerPhase::Down(button).at(id, [4.0, 4.0])));
    assert!(fixture.send(PointerPhase::Move([60.0, 12.0]).at(id, [64.0, 16.0])));
    assert!(fixture.tree.pointer_capture(id).is_some());

    fixture.update(GridSelectionExpr::explicit(10, []).to_value());
    assert!(fixture.tree.pointer_capture(id).is_none());
    assert!(!fixture.send(PointerPhase::Up(button).at(id, [64.0, 16.0])));
    assert!(fixture.publish().is_empty());
    fixture.assert_selection(&[]);
}

#[test]
fn malformed_selection_object_preserves_scope_and_last_valid_expression() {
    use fret_grid::GridSelectionExpr;
    use std::collections::BTreeMap;

    let initial = GridSelectionExpr::all_except(9, [RowKey::Uint(1)]);
    let mut fixture = MountedGrid::new("multiple: true, selection: picked", initial.to_value());
    fixture.assert_selection(&[RowKey::Uint(4), RowKey::Uint(7)]);

    // Write a malformed selection object with duplicate keys into the store.
    let malformed = UiValue::from(BTreeMap::from([
        ("scope".into(), UiValue::U64(9)),
        ("all".into(), UiValue::Bool(true)),
        (
            "keys".into(),
            UiValue::List([UiValue::U64(1), UiValue::U64(1)].into()),
        ),
    ]));
    fixture.update(malformed);

    // Scope and last valid AllExcept expression stay intact without downgrading to empty list.
    fixture.assert_selection(&[RowKey::Uint(4), RowKey::Uint(7)]);
    let grid = fixture.grids.get(fixture.node).unwrap();
    assert!(grid.selected().is_all_except());
    assert_eq!(grid.selection_expr(9), initial);

    // Subsequent toggle still proposes a valid scoped UiValue::Object in scope 9.
    fixture.click(RowKey::Uint(4), Modifiers::PRIMARY);
    let expected = GridSelectionExpr::all_except(9, [RowKey::Uint(1), RowKey::Uint(4)]).to_value();
    let events = fixture.publish();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].edit.as_ref().unwrap().mode,
        EditMode::Absolute(expected)
    );
}

#[test]
fn unchanged_controlled_expression_rereads_without_allocating() {
    let expr = fret_grid::GridSelectionExpr::all_except(23, [4, 99].map(RowKey::Uint));
    let mut fixture = MountedGrid::new("multiple: allow_many, selection: picked", expr.to_value());
    let mut delta = fret_data::patch::MountDelta::default();
    delta.props_changed.push(fixture.node);
    let mut reread = || {
        let errors = fixture.grids.apply_delta(
            &mut fixture.tree,
            &fixture.store,
            Some(&fixture.mount),
            &delta,
            |_, _| unreachable!(),
        );
        assert!(errors.is_empty());
        assert_eq!(
            fixture
                .grids
                .get(fixture.node)
                .unwrap()
                .selected_view()
                .len(),
            2
        );
    };
    reread();
    let stats = allocation_counter::measure(|| {
        for _ in 0..16 {
            reread();
        }
    });
    assert_eq!(stats.count_total, 0, "{stats:?}");
    assert_eq!(stats.bytes_total, 0, "{stats:?}");

    let multiple = fixture.store.path("allow_many");
    for enabled in [false, true] {
        assert!(fixture.store.set(multiple, enabled.into()));
        assert!(fixture.publish().is_empty());
        assert_eq!(
            fixture
                .grids
                .get(fixture.node)
                .unwrap()
                .selected()
                .is_all_except(),
            enabled
        );
    }
    fixture.assert_selection(&[RowKey::Uint(1), RowKey::Uint(7)]);
    fixture.update(fret_grid::GridSelectionExpr::explicit(24, [RowKey::Uint(4)]).to_value());
    fixture.assert_selection(&[RowKey::Uint(4)]);
}

#[test]
fn selection_scope_cannot_regress_across_multiple_toggle() {
    let value =
        |scope, id| fret_grid::GridSelectionExpr::explicit(scope, [RowKey::Uint(id)]).to_value();
    for props in [
        "multiple: allow_many, selection: picked",
        "multiple: allow_many, selection <=> picked",
    ] {
        let mut fixture = MountedGrid::new(props, value(10, 4));
        let multiple = fixture.store.path("allow_many");
        assert!(fixture.store.set(multiple, false.into()));
        assert!(fixture.publish().is_empty());
        fixture.update(value(9, 1));
        assert!(fixture.store.set(multiple, true.into()));
        assert!(fixture.publish().is_empty());
        fixture.assert_selection(&[RowKey::Uint(4)]);
        fixture.update(value(10, 7));
        fixture.assert_selection(&[RowKey::Uint(7)]);
        fixture.update(value(11, 1));
        fixture.assert_selection(&[RowKey::Uint(1)]);
    }
}
