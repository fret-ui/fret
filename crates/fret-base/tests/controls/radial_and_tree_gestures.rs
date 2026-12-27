use crate::fixture::find_by_key;

use fret_base::{BaseRuntime, ControlId, EditKey, RowKey, TreeRow, WriteOutcome, WriteRejection};
use fret_core::{
    ChangeSource, EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, NavDirection, NodeId,
    PointerId, PseudoState, UiAction, UiTree,
    input::{GestureSpec, InputDeviceId, InputOrigin, PointerButton},
    layout::{LayoutPass, ViewportMetrics},
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
};
use fret_data::{DataStore, UiValue, patch::MountedBlueprint};

const MOUSE: PointerId = PointerId::Mouse;
const PRIMARY: PointerButton = PointerButton::Primary;

const RADIAL: &str = r#"
@fret(1)
extern choice: String?
export component Main() {
    radial_menu(key: "control", w: 200px, h: 200px, deadzone: 20, value <=> choice) {
        row(key: "east", item_key: "east", w: 24px, h: 24px) @wire(headless::RadialMenu::Item) as export part item
        row(key: "south", item_key: "south", w: 24px, h: 24px, disabled: true) @wire(headless::RadialMenu::Item) as export part item
        row(key: "west", item_key: "west", w: 24px, h: 24px) @wire(headless::RadialMenu::Item) as export part item
        row(key: "north", item_key: "north", w: 24px, h: 24px) @wire(headless::RadialMenu::Item) as export part item
    }
}
"#;

const OUTLINE: &str = r#"
@fret(1)
action toggled(key: KeyType, checked: Bool)
component ToggleTree() wraps headless::TreeView {
    event toggle(key: KeyType, checked: Bool)
    tree_view(key: "control", row_template: "Row", row_height: 24, row_overscan: 0, w: 200px, h: 144px) {
        scroll_view(w: 100%, h: 100%, axis: .y) {
            host_slot(key: "content") @wire(headless::TreeView::Content) as export part content
        }
    }
}
export component Main() {
    ToggleTree {
        on toggle(key: row, checked: checked) => emit toggled(key: row, checked: checked)
    }
}
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 200px, h: 24px)  as export part item {
        row(key: "toggle", w: 28px, h: 24px, checked: (label == "Checked")) @wire(headless::TreeView::Toggle) as export part toggle
        row(key: "expand", w: 28px, h: 24px) @wire(headless::TreeView::Trigger) as export part trigger
        row(key: "body", w: 120px, h: 24px)
    }
}
"#;

struct Ui {
    tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBlueprint,
}

impl Ui {
    fn mount(source: &str, store: DataStore) -> Self {
        let (base, tree, store, mount) = crate::common::mount(source, "Main", store);
        let mut ui = Self {
            tree,
            store,
            base,
            mount,
        };
        ui.layout();
        ui
    }

    fn radial(settings: &str) -> Self {
        let mut store = DataStore::new();
        let choice = store.path("choice");
        let _ = store.set(choice, UiValue::Null);
        Self::mount(&RADIAL.replace("deadzone: 20", settings), store)
    }

    fn outline(settings: &str, rows: impl IntoIterator<Item = TreeRow<RowKey>>) -> Self {
        let rows: Vec<_> = rows.into_iter().collect();
        let ty = match rows.first().map(|row| &row.key) {
            Some(RowKey::Int(_)) => "Int",
            _ => "String",
        };
        let source = OUTLINE
            .replace("KeyType", ty)
            .replace("row_overscan: 0", settings);
        let mut ui = Self::mount(&source, DataStore::new());
        ui.set_rows(rows);
        ui
    }

    fn set_rows(&mut self, rows: impl IntoIterator<Item = TreeRow<RowKey>>) {
        let control = self.control();
        self.base
            .set_tree_view_rows_by_key(&mut self.tree, &mut self.store, control, rows)
            .unwrap();
        self.layout();
    }

    fn control(&self) -> ControlId {
        self.base.control(self.control_node()).unwrap()
    }

    fn control_node(&self) -> NodeId {
        find_by_key(
            &self.tree,
            &self.store,
            &self.mount,
            self.mount.root(),
            "control",
        )
        .unwrap()
    }

    fn accepted(&self) -> &UiValue {
        self.base.state(self.control()).unwrap().accepted_value()
    }

    fn row_part(&self, key: &RowKey, part: &str) -> NodeId {
        let view = self.base.tree_view(self.control()).unwrap();
        let row = view.row_node_by_key(key).unwrap();
        let (_, mount) = view
            .row_slots()
            .find(|(_, mount)| mount.is_live_node(row))
            .unwrap();
        find_by_key(&self.tree, &self.store, mount, row, part).unwrap()
    }

    fn layout(&mut self) {
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([240.0, 240.0])));
        self.base.sync_layout(&mut self.tree);
    }

    fn center(&self, node: NodeId) -> [f32; 2] {
        crate::common::center(&self.tree, node)
    }

    fn dispatch(&mut self, event: InputEvent) {
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        );
    }

    fn dispatch_as_host(&mut self, event: InputEvent) {
        let root = self.mount.root();
        let origin = InputOrigin::Real;
        let before = self
            .base
            .capture_input_with_origin(&self.tree, &event, origin);
        if self
            .base
            .pre_dispatch(
                &mut self.tree,
                &mut self.store,
                root,
                &event,
                Default::default(),
                before,
            )
            .is_some()
        {
            return;
        }
        let mut response = self.base.dispatch_core_input(
            &mut self.tree,
            &self.store,
            root,
            event.clone().with_origin(origin),
            Default::default(),
        );
        self.base.route_host_input(
            &mut self.tree,
            &mut self.store,
            root,
            &event,
            before,
            &mut response,
        );
    }

    fn down(&mut self, point: [f32; 2]) {
        self.dispatch(InputEvent::PointerDown {
            id: MOUSE,
            button: PRIMARY,
            point,
        });
    }

    fn move_to(&mut self, point: [f32; 2]) {
        self.dispatch(InputEvent::PointerMove {
            id: MOUSE,
            point,
            delta: [0.0, 0.0],
        });
    }

    fn up(&mut self, point: [f32; 2]) {
        self.dispatch(InputEvent::PointerUp {
            id: MOUSE,
            button: PRIMARY,
            point,
        });
    }

    fn actions(&mut self) -> Vec<UiAction> {
        self.store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>()
    }

    fn assert_radial_commit(&mut self, expected: &str) -> EditKey {
        let path = self.store.path("choice");
        let actions = self.actions();
        assert!(
            matches!(actions.as_slice(), [
            UiAction::SetPath { path: begin_path, tx: begin, phase: EditPhase::Begin, mode: EditMode::Absolute(UiValue::Null), .. },
            UiAction::SetPath { path: commit_path, tx: commit, phase: EditPhase::Commit, mode: EditMode::Absolute(UiValue::Str(value)), source_kind: ChangeSource::Mouse, .. },
        ] if *begin_path == path && *commit_path == path && begin == commit && value.as_ref() == expected),
            "{actions:?}"
        );
        assert_eq!(self.accepted(), &UiValue::Null);
        self.base.state(self.control()).unwrap().edit_key().unwrap()
    }

    fn toggle_intents(&mut self) -> Vec<(RowKey, bool)> {
        self.actions()
            .into_iter()
            .map(|action| {
                let UiAction::Trigger {
                    action: name,
                    payload: Some(UiValue::Object(request)),
                    source_kind: ChangeSource::Mouse,
                    ..
                } = action
                else {
                    panic!("unexpected action: {action:?}");
                };
                assert_eq!(self.store.action_interner().resolve(name), Some("toggled"));
                assert_eq!(request.len(), 2);
                (
                    RowKey::from_value(&request["key"]).unwrap(),
                    request["checked"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    fn captured_by(&self, node: NodeId) {
        assert_eq!(
            self.tree
                .pointer_capture(MOUSE)
                .map(|capture| capture.target),
            Some(node)
        );
        let gesture = self
            .tree
            .pointer_gesture(self.mount.root(), MOUSE, PRIMARY)
            .unwrap();
        let winner = self
            .tree
            .gesture_arena()
            .winner_registration(gesture)
            .unwrap();
        assert_eq!(winner.owner.node, node);
        assert!(matches!(
            winner.spec,
            GestureSpec::FreeDrag { .. } | GestureSpec::AxisDrag { .. }
        ));
    }
}

fn cancellation_keys() -> [InputEvent; 2] {
    [
        InputEvent::KeyDown {
            stroke: KeyStroke {
                key: KeyCode::Escape,
                modifiers: Default::default(),
                physical_key: None,
            },
            repeat: false,
        },
        InputEvent::PointerCancel { id: MOUSE },
    ]
}

#[test]
fn radial_default_commits_on_release() {
    let mut ui = Ui::radial("deadzone: 20");
    let [x, y] = ui.center(ui.control_node());
    let east = [x + 60.0, y];
    ui.down([x, y]);
    ui.move_to(east);
    assert!(ui.actions().is_empty());
    ui.up(east);
    ui.assert_radial_commit("east");
}

#[test]
fn radial_arrows_step_through_diagonals_and_skip_disabled_sectors() {
    let sectors = ["e", "se", "s", "sw", "w", "nw", "n", "ne"];
    let items = sectors
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let disabled = if index == 2 { "disabled: blocked" } else { "" };
            format!("frame(key: \"{key}\", item_key: \"{key}\", w: 24px, h: 24px, {disabled}) @wire(headless::RadialMenu::Item) as export part item")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!(
        r#"@fret(1)
        extern blocked: Bool
        extern choice: String?
        export component Main() {{
            radial_menu(key: "control", value <=> choice, w: 200px, h: 200px) {{
                {items}
            }}
        }}"#
    );
    for blocked in [false, true] {
        let mut store = DataStore::new();
        let blocked_path = store.path("blocked");
        assert!(store.set(blocked_path, blocked.into()));
        let choice = store.path("choice");
        let mut ui = Ui::mount(&source, store);
        let root = ui.mount.root();
        let dial = ui.control_node();
        assert!(ui.tree.set_focus_in(root, dial));
        let active = |ui: &Ui| ui.tree.semantic_node(dial).unwrap().active_descendant;
        let expected = sectors.into_iter().filter(|&key| !blocked || key != "s");
        for (key, direction) in expected.zip(
            [NavDirection::Right, NavDirection::Down]
                .into_iter()
                .cycle(),
        ) {
            ui.dispatch(crate::common::key_down(KeyCode::Arrow(direction)));
            assert_eq!(
                active(&ui),
                find_by_key(&ui.tree, &ui.store, &ui.mount, root, key),
                "sector {key}"
            );
            assert_eq!(ui.tree.focused(), Some(dial));
        }
        for (direction, key) in [
            (NavDirection::Right, "e"),
            (NavDirection::Up, "ne"),
            (NavDirection::Left, "n"),
        ] {
            ui.dispatch(crate::common::key_down(KeyCode::Arrow(direction)));
            assert_eq!(
                active(&ui),
                find_by_key(&ui.tree, &ui.store, &ui.mount, root, key)
            );
        }
        assert!(ui.actions().is_empty());
        ui.dispatch(crate::common::key_down(KeyCode::Escape));
        assert_eq!(active(&ui), None);
        assert!(ui.actions().is_empty());

        ui.dispatch(crate::common::key_down(KeyCode::Arrow(NavDirection::Left)));
        assert_eq!(
            active(&ui),
            find_by_key(&ui.tree, &ui.store, &ui.mount, root, "ne")
        );
        ui.dispatch(crate::common::key_down(KeyCode::Enter));
        assert_eq!(active(&ui), None);
        let actions = ui.actions();
        assert!(
            matches!(actions.as_slice(), [
            UiAction::SetPath { tx: begin, phase: EditPhase::Begin, .. },
            UiAction::SetPath { path, tx, phase: EditPhase::Commit, mode: EditMode::Absolute(UiValue::Str(value)), source_kind: ChangeSource::Keyboard, .. },
        ] if begin == tx && *path == choice && value.as_ref() == "ne"),
            "{actions:?}"
        );
    }
}

#[test]
fn radial_ignores_a_release_and_cancel_from_another_mouse() {
    let mut ui = Ui::radial("deadzone: 20");
    let radial = ui.control_node();
    let center = ui.center(radial);
    let east = [center[0] + 60.0, center[1]];
    let owner = InputDeviceId(1);
    let other = InputDeviceId(2);
    let root = ui.mount.root();
    let dispatch = |ui: &mut Ui, device, event| {
        ui.base.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            root,
            event,
            Default::default(),
            (Some(device), None),
        );
    };
    dispatch(
        &mut ui,
        owner,
        InputEvent::PointerDown {
            id: MOUSE,
            button: PRIMARY,
            point: center,
        },
    );
    assert_eq!(
        ui.tree
            .pointer_capture_for_device(owner, MOUSE)
            .unwrap()
            .target,
        radial
    );
    dispatch(
        &mut ui,
        other,
        InputEvent::PointerUp {
            id: MOUSE,
            button: PRIMARY,
            point: east,
        },
    );
    dispatch(&mut ui, other, InputEvent::PointerCancel { id: MOUSE });
    assert!(ui.actions().is_empty());
    assert!(ui.tree.pointer_capture_for_device(owner, MOUSE).is_some());
    dispatch(
        &mut ui,
        owner,
        InputEvent::PointerUp {
            id: MOUSE,
            button: PRIMARY,
            point: east,
        },
    );
    ui.assert_radial_commit("east");
}

#[test]
fn radial_drag_through_checks_radius_and_sector_then_finishes_once() {
    let mut ui = Ui::radial("deadzone: 20, drag_through: true, confirm_radius: 48");
    let root = ui.control_node();
    let [x, y] = ui.center(root);
    let east = find_by_key(&ui.tree, &ui.store, &ui.mount, root, "east").unwrap();

    ui.down([x, y]);
    ui.captured_by(root);
    ui.move_to([x + 18.0, y]);
    assert!(!ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    ui.move_to([x + 48.0, y]);
    assert!(ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    ui.move_to([x, y + 60.0]);
    assert!(ui.actions().is_empty());
    ui.captured_by(root);

    ui.move_to([x + 60.0, y]);
    let edit = ui.assert_radial_commit("east");
    assert!(ui.tree.pointer_capture(MOUSE).is_none());
    assert_eq!(ui.tree.semantic_node(root).unwrap().active_descendant, None);
    assert!(ui.base.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        edit,
        WriteOutcome::Rejected(WriteRejection {
            code: "denied".into(),
            message: "Selection denied".into(),
        }),
    ));
    ui.move_to([x - 60.0, y]);
    ui.up([x - 60.0, y]);
    assert!(ui.actions().is_empty());
}

#[test]
fn radial_confirm_radius_stays_outside_the_deadzone() {
    for (settings, radius) in [
        ("deadzone: 32, drag_through: true, confirm_radius: 12", 32.0),
        ("deadzone: 20, drag_through: true", 48.0),
    ] {
        let mut ui = Ui::radial(settings);
        let [x, y] = ui.center(ui.control_node());
        ui.down([x, y]);
        ui.move_to([x + radius, y]);
        assert!(ui.actions().is_empty());
        ui.move_to([x + radius + 1.0, y]);
        let edit = ui.assert_radial_commit("east");
        let path = ui.store.path("choice");
        let value = UiValue::from("east");
        assert!(ui.store.set(path, value.clone()));
        let revision = ui.store.revision(path).unwrap();
        assert!(ui.base.acknowledge_write(
            &mut ui.tree,
            &mut ui.store,
            edit,
            WriteOutcome::Accepted {
                canonical: value.clone(),
                revision,
            },
        ));
        assert_eq!(ui.accepted(), &value);
        ui.move_to([x - 60.0, y]);
        ui.up([x - 60.0, y]);
        assert!(ui.actions().is_empty());
    }
}

#[test]
fn radial_escape_and_pointer_cancel_disarm_the_release() {
    for cancel in cancellation_keys() {
        let mut ui = Ui::radial("deadzone: 20, drag_through: true, confirm_radius: 48");
        let root = ui.control_node();
        let [x, y] = ui.center(root);
        ui.down([x, y]);
        ui.move_to([x + 36.0, y]);
        assert!(
            ui.tree
                .semantic_node(root)
                .unwrap()
                .active_descendant
                .is_some()
        );
        ui.dispatch(cancel);
        assert!(ui.tree.pointer_capture(MOUSE).is_none());
        assert_eq!(ui.tree.semantic_node(root).unwrap().active_descendant, None);
        ui.move_to([x + 60.0, y]);
        ui.up([x + 60.0, y]);
        assert!(ui.actions().is_empty());

        ui.down([x, y]);
        ui.up([x + 36.0, y]);
        ui.assert_radial_commit("east");
    }
}

#[test]
fn tree_swipe_applies_the_initial_target_to_each_eligible_sibling_once() {
    for [first, peer, disabled, branch, child] in [
        ["first", "7", "disabled", "branch", "child"].map(RowKey::from),
        [1_i64, 7, 2, 3, 4].map(RowKey::from),
    ] {
        let mut disabled_row = TreeRow::new_typed(disabled.clone(), "Disabled");
        disabled_row.disabled = true;
        let mut branch_row = TreeRow::new_typed(branch.clone(), "Branch");
        branch_row.expanded = true;
        let mut child_row = TreeRow::new_typed(child.clone(), "Child");
        child_row.parent = Some(branch.clone());
        let mut ui = Ui::outline(
            "row_overscan: 0, swipe_toggle: true",
            [
                TreeRow::new_typed(first.clone(), "Checked"),
                disabled_row,
                branch_row,
                child_row,
                TreeRow::new_typed(peer.clone(), "Unchecked"),
            ],
        );
        let start = ui.row_part(&first, "toggle");
        let point = |ui: &Ui, key: &RowKey| ui.center(ui.row_part(key, "toggle"));
        let semantics = ui.tree.semantic_node(start).unwrap();
        assert_eq!(semantics.role, SemanticsRole::CheckBox);
        assert!(semantics.flags.contains(SemanticsFlags::CHECKED));
        assert!(semantics.actions.contains(SemanticsActions::ACTIVATE));
        ui.down(point(&ui, &disabled));
        ui.move_to(point(&ui, &peer));
        ui.up(point(&ui, &peer));
        assert!(ui.actions().is_empty());
        ui.down(ui.center(start));
        ui.captured_by(start);
        assert_eq!(ui.toggle_intents(), [(first.clone(), false)]);
        ui.move_to(point(&ui, &disabled));
        assert!(ui.actions().is_empty());
        ui.move_to(point(&ui, &branch));
        assert_eq!(ui.toggle_intents(), [(branch, false)]);
        ui.move_to(point(&ui, &child));
        assert!(ui.actions().is_empty());
        ui.move_to(ui.center(ui.row_part(&peer, "body")));
        assert_eq!(ui.toggle_intents(), [(peer.clone(), false)]);
        ui.move_to(point(&ui, &first));
        ui.move_to(point(&ui, &peer));
        ui.up(point(&ui, &peer));
        assert!(ui.actions().is_empty());
        assert!(ui.tree.pointer_capture(MOUSE).is_none());
        assert!(ui.tree.pseudo_state(start).contains(PseudoState::CHECKED));
    }
}

#[test]
fn tree_host_coalesced_swipe_visits_siblings_in_travel_order_after_readback() {
    for [first, middle, branch, last, disabled, child] in [
        ["first", "7", "branch", "last", "disabled", "child"].map(RowKey::from),
        [1_i64, 7, 2, 3, 4, 5].map(RowKey::from),
    ] {
        for upward in [false, true] {
            let mut disabled = TreeRow::new_typed(disabled.clone(), "Disabled");
            disabled.disabled = true;
            let mut branch_row = TreeRow::new_typed(branch.clone(), "Branch");
            branch_row.expanded = true;
            let mut child = TreeRow::new_typed(child.clone(), "Child");
            child.parent = Some(branch.clone());
            let mut rows = [
                TreeRow::new_typed(first.clone(), "Unchecked"),
                TreeRow::new_typed(middle.clone(), "Checked"),
                disabled,
                branch_row,
                child,
                TreeRow::new_typed(last.clone(), "Unchecked"),
            ];
            let mut order = [first.clone(), middle.clone(), branch.clone(), last.clone()];
            if upward {
                order.reverse();
            }
            let mut ui = Ui::outline("row_overscan: 0, swipe_toggle: true", rows.clone());
            let source = ui.row_part(&order[0], "toggle");
            let occupant = ui.tree.occupant_id(source).unwrap();
            let start = ui.center(source);
            let end = ui.center(ui.row_part(&order[3], "toggle"));
            ui.dispatch_as_host(InputEvent::PointerDown {
                id: MOUSE,
                button: PRIMARY,
                point: start,
            });
            ui.captured_by(source);
            assert_eq!(ui.toggle_intents(), [(order[0].clone(), true)]);

            // The host applies the first intent while the same keyed row remains mounted.
            rows.iter_mut()
                .find(|row| row.key == order[0])
                .unwrap()
                .label = "Checked".into();
            ui.set_rows(rows);
            assert!(occupant.is_live_in(&ui.tree));
            assert!(ui.tree.pseudo_state(source).contains(PseudoState::CHECKED));
            ui.captured_by(source);

            // A host may deliver an entire cursor burst as one absolute move.
            let delta = [end[0] - start[0], end[1] - start[1]];
            ui.dispatch_as_host(InputEvent::PointerMove {
                id: MOUSE,
                point: end,
                delta,
            });
            assert_eq!(
                ui.toggle_intents(),
                order[1..]
                    .iter()
                    .cloned()
                    .map(|key| (key, true))
                    .collect::<Vec<_>>()
            );
            ui.dispatch_as_host(InputEvent::PointerMove {
                id: MOUSE,
                point: start,
                delta: delta.map(|axis| -axis),
            });
            ui.dispatch_as_host(InputEvent::PointerUp {
                id: MOUSE,
                button: PRIMARY,
                point: start,
            });
            assert!(ui.actions().is_empty());
            assert!(ui.tree.pointer_capture(MOUSE).is_none());
        }
    }
}

#[test]
fn tree_swipe_skips_horizontal_motion_and_segments_outside_the_rows() {
    let first = RowKey::from("first");
    let middle = RowKey::from("middle");
    let last = RowKey::from("last");
    let mut ui = Ui::outline(
        "row_overscan: 0, swipe_toggle: true",
        [
            TreeRow::new_typed(first.clone(), "First"),
            TreeRow::new_typed(middle.clone(), "Middle"),
            TreeRow::new_typed(last.clone(), "Last"),
        ],
    );
    let start = ui.center(ui.row_part(&first, "toggle"));
    let end = ui.center(ui.row_part(&last, "toggle"));
    ui.down(start);
    assert_eq!(ui.toggle_intents(), [(first, true)]);
    ui.move_to([230.0, start[1]]);
    ui.move_to([230.0, end[1]]);
    ui.move_to(end);
    assert!(ui.actions().is_empty());
    ui.move_to(start);
    assert_eq!(ui.toggle_intents(), [(last, true), (middle, true)]);
    ui.up(start);
    assert!(ui.actions().is_empty());
}

#[test]
fn tree_toggle_click_and_normal_row_controls_work_without_swiping() {
    let branch = RowKey::from("branch");
    let peer = RowKey::from("peer");
    let mut child = TreeRow::new_typed("child", "Child");
    child.parent = Some(branch.clone());
    let mut ui = Ui::outline(
        "row_overscan: 0",
        [
            TreeRow::new_typed(branch.clone(), "Branch"),
            child,
            TreeRow::new_typed(peer.clone(), "Checked"),
        ],
    );
    let start = ui.center(ui.row_part(&branch, "toggle"));
    let end = ui.center(ui.row_part(&peer, "toggle"));
    ui.down(start);
    ui.move_to(end);
    ui.up(end);
    assert!(ui.actions().is_empty());
    ui.down(end);
    assert!(ui.actions().is_empty());
    ui.up(end);
    assert_eq!(ui.toggle_intents(), [(peer.clone(), false)]);

    let body = ui.center(ui.row_part(&peer, "body"));
    ui.down(body);
    ui.up(body);
    assert_eq!(ui.accepted(), &peer.to_value());
    let expand = ui.center(ui.row_part(&branch, "expand"));
    ui.down(expand);
    ui.up(expand);
    assert!(
        ui.base
            .tree_view(ui.control())
            .unwrap()
            .row_info("branch")
            .unwrap()
            .expanded
    );
    assert!(ui.actions().is_empty());
}

#[test]
fn tree_swipe_cancellation_never_activates_the_terminal_row() {
    let first = RowKey::from("first");
    let second = RowKey::from("second");
    for cancel in cancellation_keys() {
        let mut ui = Ui::outline(
            "row_overscan: 0, swipe_toggle: true",
            [
                TreeRow::new_typed(first.clone(), "First"),
                TreeRow::new_typed(second.clone(), "Second"),
            ],
        );
        let start = ui.center(ui.row_part(&first, "toggle"));
        let end = ui.center(ui.row_part(&second, "toggle"));
        ui.down(start);
        assert_eq!(ui.toggle_intents(), [(first.clone(), true)]);
        ui.dispatch(cancel);
        assert!(ui.tree.pointer_capture(MOUSE).is_none());
        ui.move_to(end);
        ui.up(end);
        assert!(ui.actions().is_empty());

        ui.down(end);
        ui.up(end);
        assert_eq!(ui.toggle_intents(), [(second.clone(), true)]);
    }
}

#[test]
fn tree_swipe_cannot_survive_a_recycled_source_occupant() {
    let first = RowKey::from("first");
    let second = RowKey::from("second");
    let rows = || {
        [
            TreeRow::new_typed(first.clone(), "First"),
            TreeRow::new_typed(second.clone(), "Second"),
        ]
    };
    let mut ui = Ui::outline(
        "row_overscan: 0, row_capacity: 2, swipe_toggle: true",
        rows(),
    );
    let start = ui.row_part(&first, "toggle");
    let occupant = ui.tree.occupant_id(start).unwrap();
    ui.down(ui.center(start));
    assert_eq!(ui.toggle_intents(), [(first.clone(), true)]);
    let crossed = ui.row_part(&second, "toggle");
    ui.move_to(ui.center(crossed));
    assert!(matches!(ui.tree.queued_authored_input().0, [(_, event)] if event.origin == crossed));
    ui.set_rows([
        TreeRow::new_typed("incoming", "Incoming"),
        TreeRow::new_typed("next", "Next"),
    ]);
    assert!(!occupant.is_live_in(&ui.tree));
    assert!(ui.tree.pointer_capture(MOUSE).is_none());
    assert!(ui.actions().is_empty());
    ui.set_rows(rows());
    let end = ui.center(ui.row_part(&second, "toggle"));
    ui.move_to(end);
    ui.up(end);
    assert!(ui.actions().is_empty());

    ui.down(end);
    ui.up(end);
    assert_eq!(ui.toggle_intents(), [(second, true)]);
}

#[test]
fn tree_view_variable_row_height_measures_in_place_and_anchors_upward_scroll() {
    let source = r#"
@fret(1)
component VariableTree() wraps headless::TreeView {
    tree_view(
        key: "control",
        row_template: "Row",
        row_height: 24,
        variable_row_height: true,
        row_overscan: 0,
        w: 200px,
        h: 144px,
    ) {
        scroll_view(key: "scroller", w: 100%, h: 100%, axis: .y) {
            host_slot(key: "content") @wire(headless::TreeView::Content) as export part content
        }
    }
}
export component Main() {
    VariableTree()
}
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 200px, h: label == "Tall" ? 72px : 24px)  as export part item {
        text(label)
    }
}
"#;
    let mut ui = Ui::mount(source, DataStore::new());
    let rows: Vec<_> = (0..60usize)
        .map(|i| {
            let label = if i < 26 && i % 2 == 0 {
                "Tall"
            } else {
                "Normal"
            };
            TreeRow::new_typed(RowKey::from(format!("r{i}")), label)
        })
        .collect();
    ui.set_rows(rows);

    let scroller =
        find_by_key(&ui.tree, &ui.store, &ui.mount, ui.mount.root(), "scroller").unwrap();

    let step_frame = |ui: &mut Ui| {
        let mut text = fret_core::text::TextLayoutCache::new();
        let mut paint_cache = fret_core::paint::PaintCache::default();
        let mut draw_list = fret_render::DrawList::default();
        let root = ui.mount.root();
        let frame = fret_data::frame::SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        };
        fret_base::UiSurfaceRuntime::new(frame, &mut ui.base)
            .step(
                fret_data::frame::SurfaceFrameInput::new(
                    root,
                    ViewportMetrics::new([240.0, 240.0]),
                    1.0,
                    0.0,
                ),
                [&mut ui.mount],
            )
            .unwrap()
    };

    // Single UiSurfaceRuntime::step settles initial viewport (rows 0..6 contain Tall 72px rows).
    let first = step_frame(&mut ui);
    assert_eq!(first.wake, fret_core::WakeDemand::Parked);
    let row_node = |ui: &Ui, key: &str| {
        ui.base
            .tree_view(ui.control())
            .unwrap()
            .row_node_by_key(&RowKey::from(key))
            .unwrap()
    };
    let row0 = row_node(&ui, "r0");
    let row1 = row_node(&ui, "r1");
    let row2 = row_node(&ui, "r2");
    assert_eq!(ui.tree.local_bounds(row0).unwrap().height, 72.0);
    assert_eq!(ui.tree.local_bounds(row1).unwrap().height, 24.0);
    assert_eq!(ui.tree.local_bounds(row2).unwrap().height, 72.0);
    assert_eq!(
        ui.tree
            .local_bounds(ui.tree.parent(row1).unwrap())
            .unwrap()
            .y,
        72.0
    );
    assert_eq!(
        ui.tree
            .local_bounds(ui.tree.parent(row2).unwrap())
            .unwrap()
            .y,
        96.0
    );

    // Jump to row 26 so unmeasured Tall row r24 (72px) sits immediately above the viewport.
    let target_offset = 26.0 * 24.0 + 3.0 * 48.0;
    assert!(ui.tree.set_scroll_offset(scroller, [0.0, target_offset]));
    let settled = step_frame(&mut ui);
    assert_eq!(settled.wake, fret_core::WakeDemand::Parked);
    let row26_before = row_node(&ui, "r26");
    let row26_visual_before = ui.tree.visual_bounds(row26_before).unwrap().y;
    let scroll_before = ui.tree.scroll_offset_f64(scroller)[1];

    // Scroll upward by 48px directly across unmeasured Tall row r24 (72px).
    assert!(
        ui.tree
            .set_scroll_offset(scroller, [0.0, (scroll_before - 48.0) as f32])
    );
    let after = step_frame(&mut ui);
    assert_eq!(after.wake, fret_core::WakeDemand::Parked);
    let view = ui.base.tree_view(ui.control()).unwrap();
    // P1-3: variable-row-height TreeView must NOT accumulate unconsumed resize observer events.
    assert!(
        ui.tree.drain_resized_nodes().is_empty(),
        "variable-row-height TreeView must not accumulate unconsumed resized_nodes"
    );
    let row24 = view
        .row_node_by_key(&RowKey::from("r24"))
        .expect("upward scroll must cross and materialize unmeasured tall row r24");
    assert_eq!(
        ui.tree.local_bounds(row24).unwrap().height,
        72.0,
        "tall row r24 must measure to 72px on first frame"
    );
    let mut spans: Vec<(f32, f32)> = view
        .row_slots()
        .map(|(_, mount)| mount.root())
        .filter_map(|node| ui.tree.local_bounds(node))
        .filter(|rect| rect.height > 0.0)
        .map(|rect| (rect.y, rect.y + rect.height))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    for pair in spans.windows(2) {
        assert!(
            pair[0].1 <= pair[1].0 + 0.5,
            "overlapping variable-height tree rows: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }
    // P2-19: strictly require the anchor business key to remain realized with 0px jump.
    let row26_after = view
        .row_node_by_key(&RowKey::from("r26"))
        .expect("anchor business key r26 must stay realized after upward scroll");
    let row26_bounds = ui
        .tree
        .visual_bounds(row26_after)
        .expect("anchor r26 visual bounds");
    assert!(
        (row26_bounds.y - (row26_visual_before + 48.0)).abs() <= 0.5,
        "expected r26 anchored at {}, got {}",
        row26_visual_before + 48.0,
        row26_bounds.y
    );
}

#[test]
fn tree_view_short_non_overflowing_measures_five_consecutive_height_updates() {
    let source = r#"
@fret(1)
extern readonly row0_h: Int
component ShortVariableTree() wraps headless::TreeView {
    tree_view(
        key: "control",
        row_template: "Row",
        row_height: 24,
        variable_row_height: true,
        row_overscan: 0,
        w: 200px,
        h: 320px,
    ) {
        scroll_view(key: "scroller", w: 100%, h: 100%, axis: .y) {
            host_slot(key: "content") @wire(headless::TreeView::Content) as export part content
        }
    }
}
export component Main() {
    ShortVariableTree()
}
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 200px, h: row_key == "r0" ? row0_h * 1px : 24px)  as export part item {
        text(label)
    }
}
"#;
    let mut store = DataStore::new();
    let row0_h = store.path("row0_h");
    assert!(store.set(row0_h, 24i64.into()));
    let mut ui = Ui::mount(source, store);
    ui.set_rows(vec![
        TreeRow::new_typed(RowKey::from("r0"), "Zero"),
        TreeRow::new_typed(RowKey::from("r1"), "One"),
        TreeRow::new_typed(RowKey::from("r2"), "Two"),
    ]);

    let step_frame = |ui: &mut Ui| {
        let mut text = fret_core::text::TextLayoutCache::new();
        let mut paint_cache = fret_core::paint::PaintCache::default();
        let mut draw_list = fret_render::DrawList::default();
        let root = ui.mount.root();
        let frame = fret_data::frame::SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        };
        fret_base::UiSurfaceRuntime::new(frame, &mut ui.base)
            .step(
                fret_data::frame::SurfaceFrameInput::new(
                    root,
                    ViewportMetrics::new([240.0, 360.0]),
                    1.0,
                    0.0,
                ),
                [&mut ui.mount],
            )
            .unwrap()
    };

    // 5+ consecutive single-row height updates on a non-overflowing tree (P1-4).
    for expected in [36i64, 52, 68, 40, 84, 28] {
        assert!(ui.store.set(row0_h, expected.into()));
        let res = step_frame(&mut ui);
        assert_eq!(res.wake, fret_core::WakeDemand::Parked);
        let view = ui.base.tree_view(ui.control()).unwrap();
        let r0 = view.row_node_by_key(&RowKey::from("r0")).unwrap();
        let r1 = view.row_node_by_key(&RowKey::from("r1")).unwrap();
        assert_eq!(ui.tree.local_bounds(r0).unwrap().height, expected as f32);
        assert_eq!(
            ui.tree.local_bounds(ui.tree.parent(r1).unwrap()).unwrap().y,
            expected as f32,
            "r1 must follow r0 height={expected}"
        );
    }
    assert!(ui.tree.drain_resized_nodes().is_empty());
}

#[test]
fn tree_view_bidirectional_variable_mode_toggle_preserves_manual_and_clears_auto_heights() {
    let source = r#"
@fret(1)
extern readonly variable: Bool
component ToggleVarTree() wraps headless::TreeView {
    tree_view(
        key: "control",
        row_template: "Row",
        row_height: 24,
        variable_row_height: variable,
        row_overscan: 0,
        w: 200px,
        h: 240px,
    ) {
        scroll_view(key: "scroller", w: 100%, h: 100%, axis: .y) {
            host_slot(key: "content") @wire(headless::TreeView::Content) as export part content
        }
    }
}
export component Main() {
    ToggleVarTree()
}
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 200px, h: label == "Tall" ? 64px : 24px)  as export part item {
        text(label)
    }
}
"#;
    let mut store = DataStore::new();
    let variable = store.path("variable");
    assert!(store.set(variable, false.into()));
    let mut ui = Ui::mount(source, store);
    ui.set_rows(vec![
        TreeRow::new_typed(RowKey::from("r0"), "Tall"),
        TreeRow::new_typed(RowKey::from("r1"), "Manual"),
        TreeRow::new_typed(RowKey::from("r2"), "Tail"),
    ]);
    let id = ui.control();
    // Apply a manual override on r1 = 50px while in fixed mode.
    ui.base
        .set_tree_row_height(&mut ui.tree, &mut ui.store, id, "r1", Some(50.0))
        .unwrap();

    let step = |ui: &mut Ui| {
        let mut text = fret_core::text::TextLayoutCache::new();
        let mut paint_cache = fret_core::paint::PaintCache::default();
        let mut draw_list = fret_render::DrawList::default();
        let root = ui.mount.root();
        let frame = fret_data::frame::SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        };
        fret_base::UiSurfaceRuntime::new(frame, &mut ui.base)
            .step(
                fret_data::frame::SurfaceFrameInput::new(
                    root,
                    ViewportMetrics::new([240.0, 280.0]),
                    1.0,
                    0.0,
                ),
                [&mut ui.mount],
            )
            .unwrap()
    };

    // Fixed mode: r0 forced to 24px, manual r1 = 50px, r2 at y = 74px.
    step(&mut ui);
    {
        let view = ui.base.tree_view(id).unwrap();
        let r0 = view.row_node_by_key(&RowKey::from("r0")).unwrap();
        let r1 = view.row_node_by_key(&RowKey::from("r1")).unwrap();
        let r2 = view.row_node_by_key(&RowKey::from("r2")).unwrap();
        assert_eq!(
            ui.tree
                .local_bounds(ui.tree.parent(r0).unwrap())
                .unwrap()
                .height,
            24.0
        );
        assert_eq!(
            ui.tree
                .local_bounds(ui.tree.parent(r1).unwrap())
                .unwrap()
                .height,
            50.0
        );
        assert_eq!(
            ui.tree.local_bounds(ui.tree.parent(r2).unwrap()).unwrap().y,
            74.0
        );
    }

    // Toggle false -> true: r0 releases fixed height and measures intrinsic 64px; manual r1 stays 50px!
    assert!(ui.store.set(variable, true.into()));
    step(&mut ui);
    {
        let view = ui.base.tree_view(id).unwrap();
        let r0 = view.row_node_by_key(&RowKey::from("r0")).unwrap();
        let r1 = view.row_node_by_key(&RowKey::from("r1")).unwrap();
        let r2 = view.row_node_by_key(&RowKey::from("r2")).unwrap();
        assert_eq!(
            ui.tree
                .local_bounds(ui.tree.parent(r0).unwrap())
                .unwrap()
                .height,
            64.0
        );
        assert_eq!(
            ui.tree
                .local_bounds(ui.tree.parent(r1).unwrap())
                .unwrap()
                .height,
            50.0
        );
        assert_eq!(
            ui.tree.local_bounds(ui.tree.parent(r2).unwrap()).unwrap().y,
            114.0
        );
    }

    // Toggle true -> false: auto-measured 64px is cleared (no leaked auto height in fixed mode), manual r1 stays 50px!
    assert!(ui.store.set(variable, false.into()));
    step(&mut ui);
    {
        let view = ui.base.tree_view(id).unwrap();
        let r0 = view.row_node_by_key(&RowKey::from("r0")).unwrap();
        let r1 = view.row_node_by_key(&RowKey::from("r1")).unwrap();
        let r2 = view.row_node_by_key(&RowKey::from("r2")).unwrap();
        assert_eq!(
            ui.tree
                .local_bounds(ui.tree.parent(r0).unwrap())
                .unwrap()
                .height,
            24.0
        );
        assert_eq!(
            ui.tree
                .local_bounds(ui.tree.parent(r1).unwrap())
                .unwrap()
                .height,
            50.0
        );
        assert_eq!(
            ui.tree.local_bounds(ui.tree.parent(r2).unwrap()).unwrap().y,
            74.0
        );
    }
}

#[test]
fn tree_view_variable_measurement_respects_drag_lease_header_and_offscreen_eligibility() {
    let source = r#"
@fret(1)
component VarTreeWithHeader() wraps headless::TreeView {
    tree_view(
        key: "control",
        row_template: "Row",
        row_height: 24,
        variable_row_height: true,
        selection_mode: .multiple,
        row_overscan: 0,
        w: 200px,
        h: 120px,
    ) {
        scroll_view(key: "scroller", w: 100%, h: 100%, axis: .y) {
            col(w: 100%, h: .fit) {
                frame(key: "header", w: 100%, h: 20px)
                host_slot(key: "content") @wire(headless::TreeView::Content) as export part content
            }
        }
    }
}
export component Main() {
    VarTreeWithHeader()
}
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 200px, h: label == "Tall" ? 64px : 24px, disabled: label == "Disabled")  as export part item {
        text(label)
    }
}
"#;
    let mut ui = Ui::mount(source, DataStore::new());
    let rows: Vec<_> = (0..20usize)
        .map(|i| {
            let label = match i {
                0 => "Disabled",
                2 | 12 => "Tall",
                _ => "Normal",
            };
            TreeRow::new_typed(RowKey::from(format!("r{i}")), label)
        })
        .collect();
    ui.set_rows(rows);

    let scroller =
        find_by_key(&ui.tree, &ui.store, &ui.mount, ui.mount.root(), "scroller").unwrap();

    let step = |ui: &mut Ui| {
        let mut text = fret_core::text::TextLayoutCache::new();
        let mut paint_cache = fret_core::paint::PaintCache::default();
        let mut draw_list = fret_render::DrawList::default();
        let root = ui.mount.root();
        let frame = fret_data::frame::SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        };
        fret_base::UiSurfaceRuntime::new(frame, &mut ui.base)
            .step(
                fret_data::frame::SurfaceFrameInput::new(
                    root,
                    ViewportMetrics::new([240.0, 240.0]),
                    1.0,
                    0.0,
                ),
                [&mut ui.mount],
            )
            .unwrap()
    };

    // P2-7: 20px header above tree canvas must NOT be scrolled offscreen on first measurement!
    let first = step(&mut ui);
    assert_eq!(first.wake, fret_core::WakeDemand::Parked);
    assert_eq!(
        ui.tree.scroll_offset_f64(scroller)[1],
        0.0,
        "20px header above tree canvas must remain visible at scroll_offset == 0.0"
    );

    // Scroll down so Disabled r0 goes offscreen (cached as ineligible) while Tall r12 is measured.
    // P1-6: Hold a non-wheel drag lease during measurement -> drag lease must NOT be cancelled!
    let root = ui.mount.root();
    let lease = ui
        .tree
        .acquire_scroll_write_lease(root, scroller, 1)
        .expect("acquire drag lease");
    assert!(ui.tree.write_leased_scroll(lease, 260.0));
    let during_drag = step(&mut ui);
    assert_eq!(during_drag.wake, fret_core::WakeDemand::Parked);
    assert_eq!(
        ui.tree.scroll_write_lease(scroller, 1),
        Some(lease),
        "variable-height measurement must NOT cancel an active non-wheel drag lease"
    );
    ui.tree.release_scroll_write_lease(lease);

    // P1-7: Measuring Tall r12 must NOT wipe offscreen Disabled eligibility for r0; Ctrl+A excludes r0!
    let control_node = ui.control_node();
    assert!(ui.tree.set_focus_in(root, control_node));
    ui.base.dispatch(
        &mut ui.tree,
        &mut ui.store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Character("a".into()),
                fret_core::Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        },
        Default::default(),
    );
    let selected = ui
        .accepted()
        .as_list()
        .expect("multiple-selection tree accepted list");
    assert!(
        !selected.iter().any(|v| *v == RowKey::from("r0").to_value()),
        "Ctrl+A must NOT select offscreen template-disabled row r0 after variable measurement: {selected:?}"
    );
    assert!(
        selected.len() >= 18,
        "expected enabled rows selected by Ctrl+A, got {}",
        selected.len()
    );
}
