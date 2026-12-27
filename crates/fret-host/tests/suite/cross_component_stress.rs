use std::collections::HashSet;

use fret_base::{BaseRuntime, CONTROL_TAGS, RowKey};
use fret_core::{
    ActionId, ActiveInputDevice, ChangeSource, Direction, EditMode, EditPhase, FrameClockSample,
    InputEvent, KeyBinding, KeyChord, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton,
    PointerId, SeatId, UiAction, UiTree, WakeDemand,
    behaviors::{
        CollectionTopology, FocusScope, ItemEligibility, Layer, LayerKind, OpenPresentation,
        PortalClip, PortalModal, SelectionCore, SelectionDelta, SelectionMode,
    },
    input::{DragKindId, DragPayload, DropTarget},
    layout::{Length, Position, ViewportMetrics},
    text::TextContent,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, VirtualRowPool, frame::SurfaceFrameInput,
    parse_blueprint, patch::MountOptions,
};
use fret_host::{RemoteSelectionGate, session::HostedSurface};
use fret_render::{Color, DrawCmd};

const EDITOR: &str = r#"@fret(1)
extern readonly locked: Bool
extern readonly shown: Bool
extern readonly rtl: Bool
extern readonly results_rev: Int
extern caption: String
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col(w: 100vw, h: 100vh, direction: rtl ? .rtl : .ltr) {
        col &panel(w: .fill, h: 320dp) {
            row(w: .fill, h: 48dp) {
                combobox &picker(w: 100dp, h: 44dp, local_filter: false, results_revision: results_rev) {
                    text_input &search(w: 100dp, h: 44dp) @wire(headless::Combobox::Input) as part input
                    col(w: 100dp, h: 1dp) @wire(headless::Combobox::Content) as part content {}
                }
                button &select(w: 2rem, h: 44dp, bg: #384050)
            }
            host_slot(key: "rows", w: .fill, h: 192dp)
            text_input &rename(w: .fill, h: 44dp, value <=> caption using .enter, read_only: locked)
        }
        button &timeline(w: .fill, h: 48dp, bg: #123456)
        if shown {
            button &trigger(w: 64dp, h: 32dp, bg: #ff8800)
                @animation(frames: leave, track: "leave", duration: 100ms, curve: .linear, phase: .exit)
        }
        button &modal(w: 48dp, h: 32dp)
    }
}
export component Row() {
    state label: String = ""
    button &clip(w: 120dp, h: 24dp, bg: #446688) { text &row_label(label) }
}
"#;

const WINDOW: usize = 8;

struct Results {
    order: Vec<RowKey>,
    members: HashSet<RowKey>,
}

impl Results {
    fn new(order: Vec<RowKey>) -> Self {
        let members = order.iter().cloned().collect();
        Self { order, members }
    }
}

impl CollectionTopology<RowKey> for Results {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
        if !self.members.contains(key) {
            return ItemEligibility::empty();
        }
        match key {
            RowKey::Uint(12002) | RowKey::String(_) => {
                ItemEligibility::EXISTS | ItemEligibility::VISIBLE
            }
            _ => ItemEligibility::all(),
        }
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.order.iter()
    }
}

impl Results {
    fn realize(
        &self,
        ui: &mut HostedSurface,
        container: NodeId,
        pool: &mut VirtualRowPool<RowKey>,
    ) {
        let fields: Vec<_> = self
            .order
            .iter()
            .take(WINDOW)
            .map(|key| [format!("{key:?}").into()])
            .collect();
        pool.reconcile_authoritative(
            &mut ui.tree,
            &mut ui.store,
            container,
            self.order
                .iter()
                .cloned()
                .zip(fields.iter().map(|values| values.as_slice())),
        )
        .unwrap();
        assert_eq!(pool.resident_slots(), WINDOW);
        for (index, key) in self.order.iter().take(WINDOW).enumerate() {
            let slot = pool.slot_token(key).unwrap();
            ui.tree
                .node_mut(slot.occupant().node)
                .unwrap()
                .edit_style(|style| {
                    style.position = Position::Absolute;
                    style.height = Length::Px(24.);
                    style.inset.top = Length::Px(0.);
                    style.inset.left = Some(Length::Px(0.));
                })
                .unwrap();
            ui.tree
                .set_virtual_offset(slot.occupant().node, [0., index as f32 * 24.]);
            assert_eq!(ui.tree.children(container)[index], slot.occupant().node);
            assert!(pool.accepts_slot_token_in(&ui.tree, slot));
        }
    }
}

fn point(tree: &UiTree, node: NodeId) -> [f32; 2] {
    tree.world_homography(node)
        .unwrap()
        .point([4., 4.])
        .unwrap()
}

fn drop_on_timeline(ui: &mut HostedSurface, source: NodeId, timeline: NodeId, handle: u64) -> u64 {
    let kind = DragKindId(11);
    let tree = &mut ui.tree;
    tree.set_drag_source(source, Some(DragPayload::new(kind, handle)));
    tree.set_drop_target(timeline, Some(DropTarget::new(kind)));
    let start = tree
        .world_homography(source)
        .unwrap()
        .point([110., 12.])
        .unwrap();
    let end = point(tree, timeline);
    assert_eq!(tree.hit_test(ui.root, start), Some(source));
    assert_eq!(tree.hit_test(ui.root, end), Some(timeline));
    let id = PointerId::Pen(3);
    let button = PointerButton::Primary;
    assert!(
        tree.dispatch(
            ui.root,
            InputEvent::PointerDown {
                id,
                button,
                point: start
            },
            Default::default()
        )
        .consumed
    );
    let _ = tree.dispatch(
        ui.root,
        InputEvent::PointerMove {
            id,
            point: end,
            delta: [end[0] - start[0], end[1] - start[1]],
        },
        Default::default(),
    );
    assert!(tree.drag_session().is_some());
    assert_eq!(tree.drag_over().map(|hit| hit.0), Some(timeline));
    assert!(
        tree.dispatch(
            ui.root,
            InputEvent::PointerUp {
                id,
                button,
                point: end
            },
            Default::default()
        )
        .consumed
    );
    let drops: Vec<_> = tree
        .drain_actions()
        .filter_map(|action| match action {
            UiAction::DragDrop {
                source,
                target,
                payload,
                ..
            } => Some((source, target, payload.kind, payload.first_handle())),
            _ => None,
        })
        .collect();
    assert_eq!(drops, [(Some(source), timeline, kind, Some(handle))]);
    assert!(tree.drag_session().is_none());
    assert!(tree.drag_over().is_none());
    assert!(tree.pointer_capture(id).is_none());
    drops[0].3.unwrap()
}

fn local_modal(
    ui: &mut HostedSurface,
    panel: NodeId,
    select: NodeId,
    timeline: NodeId,
    modal: NodeId,
) {
    let tree = &mut ui.tree;
    let _ = tree.drain_actions().count();
    let other = SeatId(1);
    assert!(tree.set_focus_for_seat(ui.root, other, timeline));
    tree.set_focus_scope(
        modal,
        Some(FocusScope {
            trap: true,
            trap_pointer: true,
            ..Default::default()
        }),
    );
    let host = tree
        .capture_portal_host(ui.root, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    let layer = Layer::new(modal, LayerKind::Modal).with(|layer| layer.initial_focus = Some(modal));
    tree.open_presentation(OpenPresentation::portal_panel(
        host,
        layer,
        tree.capture_presentation_seat(SeatId::PRIMARY),
    ))
    .unwrap();
    assert_eq!(tree.focused(), Some(modal));
    assert!(!tree.set_focus_in(ui.root, select));
    assert_eq!(tree.focused_for_seat(other), Some(timeline));
    for (node, seat, action) in [
        (modal, SeatId::PRIMARY, ActionId(21)),
        (timeline, other, ActionId(22)),
    ] {
        tree.set_click_action(node, Some(action));
        assert!(
            tree.dispatch(
                ui.root,
                InputEvent::Confirm {
                    seat,
                    device: ActiveInputDevice::Gamepad
                },
                Default::default()
            )
            .consumed
        );
        let emitted: Vec<_> = tree.drain_actions().collect();
        assert_eq!(
            emitted.len(),
            1,
            "expected exactly 1 action on seat {seat:?} confirm, got {emitted:?}"
        );
        assert!(
            matches!(
                &emitted[0],
                UiAction::Trigger {
                    source,
                    action: actual,
                    seat: owner,
                    ..
                } if *source == node && *actual == action && *owner == seat
            ),
            "unexpected action for seat {seat:?}: {:?}",
            emitted[0]
        );
    }
    assert!(tree.close_layer(modal));
    assert_eq!(tree.focused(), Some(select));
    assert_eq!(tree.focused_for_seat(other), Some(timeline));
    assert!(!tree.layers().contains(modal));
}

fn color_eq(actual: Color, expected: Color) -> bool {
    (actual.r - expected.r).abs() < 0.002
        && (actual.g - expected.g).abs() < 0.002
        && (actual.b - expected.b).abs() < 0.002
        && (actual.a - expected.a).abs() < 0.002
}

#[test]
fn cross_component_stress() {
    let module = parse_blueprint(EDITOR)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [locked, shown, rtl, results_rev, caption] =
        ["locked", "shown", "rtl", "results_rev", "caption"].map(|name| store.path(name));
    let _ = store.set(locked, false.into());
    let _ = store.set(shown, true.into());
    let _ = store.set(rtl, false.into());
    let _ = store.set(results_rev, UiValue::I64(0));
    let _ = store.set(caption, "Clip".into());
    let mut mount = module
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
    let mut controls = BaseRuntime::default();
    controls.attach(&mut tree, &mut store, &mount).unwrap();
    let [
        panel,
        picker,
        search,
        select,
        rename,
        timeline,
        modal,
        trigger,
    ] = [
        "panel", "picker", "search", "select", "rename", "timeline", "modal", "trigger",
    ]
    .map(|name| mount.named_node(name).unwrap());
    let picker_control = controls.control(picker).unwrap();
    let container = mount.host_slot("rows").unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, mount.root());
    let mut text = super::common::test_text();
    let mut epoch = 0;
    let mut now_ms = 0;
    let mut frame = |ui: &mut HostedSurface, width: f32, scale: f32, elapsed_ms: u64| {
        epoch += 1;
        now_ms += elapsed_ms;
        let env = SurfaceEnvironment::new(ViewportMetrics::new([width, 520.]), 1., 1.)
            .with_font_scale(scale);
        ui.store.set_surface_environment(&ui.tree, ui.root, env);
        let clock = FrameClockSample {
            frame_epoch: epoch,
            dt_seconds: elapsed_ms as f32 / 1000.,
            monotonic_ns: now_ms * 1_000_000,
        };
        ui.step_with_clock(
            SurfaceFrameInput::new(ui.root, env.viewport, 1., clock.dt_seconds),
            clock,
            &mut text,
            [&mut mount],
        )
        .unwrap()
    };
    let mut pool =
        VirtualRowPool::new(module, "Row", WINDOW, ["label"]).with_presenting_surface(ui.root);
    let all = Results::new((0..100_000).map(RowKey::Uint).collect());
    all.realize(&mut ui, container, &mut pool);
    let retired = pool.slot_token(&RowKey::Uint(0)).unwrap();
    frame(&mut ui, 480., 1., 0);

    // 1. Real editable collection + query_revision + IME preedit stability + stale-while-pending.
    let mut gate = RemoteSelectionGate::new();
    let initial_rev = ui
        .controls
        .collection(picker_control)
        .unwrap()
        .query_revision();
    assert!(ui.tree.set_focus_in(ui.root, search));
    let send = |ui: &mut HostedSurface, event| {
        ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            Default::default(),
        )
    };
    let preedit = |text: &str| InputEvent::ImePreedit {
        text: text.into(),
        selection_utf16: None,
    };
    let filter = |prefix: &str| {
        Results::new(
            all.order
                .iter()
                .filter(
                    |key| matches!(key, RowKey::Uint(id) if format!("{id:05}").starts_with(prefix)),
                )
                .cloned()
                .collect(),
        )
    };
    assert!(send(&mut ui, InputEvent::TextCommit("1".into())).consumed);
    frame(&mut ui, 480., 1., 1);
    let rev1 = ui
        .controls
        .collection(picker_control)
        .unwrap()
        .query_revision();
    assert!(
        rev1 > initial_rev,
        "committed search must advance query_revision"
    );
    assert_eq!(
        ui.controls
            .collection(picker_control)
            .unwrap()
            .filter_query(),
        "1"
    );
    let early = gate.begin_request();
    let first = filter(
        ui.controls
            .collection(picker_control)
            .unwrap()
            .filter_query(),
    );
    assert_eq!(first.order.len(), 10_000);
    let preedit_snapshot_keys: Vec<_> = (0..WINDOW)
        .map(|i| ui.tree.children(container)[i])
        .collect();
    for composition in ["tw", "two"] {
        assert!(send(&mut ui, preedit(composition)).consumed);
        assert!(ui.tree.marked_range_utf16(search).is_some());
        frame(&mut ui, 480., 1., 1);
        assert_eq!(
            ui.controls
                .collection(picker_control)
                .unwrap()
                .query_revision(),
            rev1,
            "IME preedit must not advance query_revision"
        );
        assert_eq!(
            ui.controls
                .collection(picker_control)
                .unwrap()
                .filter_query(),
            "1",
            "IME preedit must not change committed filter_query"
        );
        assert_eq!(
            ui.store.get(results_rev),
            Some(&UiValue::I64(0)),
            "published results_rev must stay stable during preedit"
        );
        let live_rows: Vec<_> = (0..WINDOW)
            .map(|i| ui.tree.children(container)[i])
            .collect();
        assert_eq!(
            live_rows, preedit_snapshot_keys,
            "published rows must stay stable during preedit"
        );
        assert!(pool.accepts_slot_token_in(&ui.tree, retired));
    }
    assert!(send(&mut ui, InputEvent::TextCommit("2".into())).consumed);
    frame(&mut ui, 480., 1., 1);
    assert!(ui.tree.marked_range_utf16(search).is_none());
    let rev2 = ui
        .controls
        .collection(picker_control)
        .unwrap()
        .query_revision();
    assert!(
        rev2 > rev1,
        "committed IME text must advance query_revision"
    );
    assert_eq!(
        ui.controls
            .collection(picker_control)
            .unwrap()
            .filter_query(),
        "12"
    );
    assert_eq!(ui.tree.text_edit(search).unwrap().draft(), "12");
    let latest = gate.begin_request();

    // Deliver the stale page WHILE the newer request is still pending.
    assert!(gate.has_pending());
    assert!(gate.commit_if_current(early, first).is_none());
    assert_eq!(gate.stale_dropped_count(), 1);
    assert!(
        gate.has_pending(),
        "rejecting a stale page must keep the newer request pending"
    );
    assert_eq!(ui.store.get(results_rev), Some(&UiValue::I64(0)));
    assert!(pool.accepts_slot_token_in(&ui.tree, retired));

    // Now deliver the current response matching both gate ticket and live query_revision.
    let current_query = ui
        .controls
        .collection(picker_control)
        .unwrap()
        .filter_query()
        .to_owned();
    assert_eq!(
        ui.controls
            .collection(picker_control)
            .unwrap()
            .query_revision(),
        rev2
    );
    let rows = gate
        .commit_if_current(latest, filter(&current_query))
        .unwrap();
    assert!(!gate.has_pending());
    assert!(ui.store.set(results_rev, UiValue::I64(rev2 as i64)));
    assert_eq!(rows.order.len(), 1000);
    let grouped = Results::new(
        rows.order
            .chunks(500)
            .enumerate()
            .flat_map(|(index, chunk)| {
                std::iter::once(RowKey::String(format!("Group {index}").into()))
                    .chain(chunk.iter().cloned())
            })
            .collect(),
    );
    grouped.realize(&mut ui, container, &mut pool);
    assert!(!pool.accepts_slot_token_in(&ui.tree, retired));
    frame(&mut ui, 480., 1., 1);

    // 2. SelectionCore AllExcept + membership-backed topology + stale exclusion purge.
    let selected_key = RowKey::Uint(12001);
    let selected_slot = pool.slot_token(&selected_key).unwrap();
    assert!(ui.tree.set_focus_in(ui.root, select));
    let action = ActionId(17);
    ui.tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::from_hint("Ctrl+A").unwrap(),
        action,
    ));
    let stroke = KeyStroke::logical(
        KeyCode::Character("a".into()),
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    assert!(
        send(
            &mut ui,
            InputEvent::KeyDown {
                stroke,
                repeat: false
            }
        )
        .consumed
    );
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    for event in ui.tree.drain_actions() {
        if matches!(event, UiAction::Trigger { action: id, .. } if id == action) {
            assert!(selection.select_all_except());
        }
    }
    assert!(selection.is_all_except());
    let mut delta = SelectionDelta::default();
    let departing_excluded = RowKey::Uint(12999);
    let persistent_excluded = RowKey::Uint(12003);
    for key in [&persistent_excluded, &departing_excluded] {
        selection.remove(key, &mut delta);
    }
    assert_eq!(selection.selected_count(&grouped), 997);
    assert_eq!(grouped.presentation_index(&selected_key), Some(2));
    // Ungroup AND drop `departing_excluded` (12999) from current membership so
    // `retain_with_topology` must purge its stale exclusion.
    let ungrouped_without_departing = Results::new(
        rows.order
            .iter()
            .filter(|key| **key != departing_excluded)
            .cloned()
            .collect(),
    );
    assert_eq!(
        ungrouped_without_departing.eligibility(&departing_excluded),
        ItemEligibility::empty()
    );
    selection.retain_with_topology(
        &grouped,
        &ungrouped_without_departing,
        &mut delta,
        |_, _| true,
    );
    assert!(!selection.is_selected(&departing_excluded, &ungrouped_without_departing));
    assert!(!selection.is_selected(&persistent_excluded, &ungrouped_without_departing));
    assert_eq!(selection.selected_count(&ungrouped_without_departing), 997);

    // Re-enter `departing_excluded` (12999): because retain_with_topology purged its stale
    // exclusion, it is now selected under AllExcept while 12003 remains excluded.
    rows.realize(&mut ui, container, &mut pool);
    frame(&mut ui, 480., 1., 1);
    assert_eq!(rows.presentation_index(&selected_key), Some(1));
    assert_eq!(pool.slot_token(&selected_key), Some(selected_slot));
    assert!(selection.is_selected(&selected_key, &rows));
    assert!(
        selection.is_selected(&departing_excluded, &rows),
        "departed exclusion must have been purged by retain_with_topology"
    );
    for id in [12002, 12003] {
        assert!(!selection.is_selected(&RowKey::Uint(id), &rows));
    }
    assert_eq!(selection.selected_count(&rows), 998);

    // 3. Verify dragged recycled row's rendered text AND bound business key before drop.
    let (bound_key, row_mount) = pool
        .slots()
        .find_map(|(key, mount)| {
            let key = key?;
            (mount.root() == selected_slot.occupant().node).then_some((key.clone(), mount))
        })
        .expect("selected recycled slot must remain bound in pool");
    assert_eq!(bound_key, selected_key);
    let clip = row_mount.named_node("clip").unwrap();
    let row_label = row_mount.named_node("row_label").unwrap();
    let expected_label = format!("{bound_key:?}");
    assert!(
        matches!(
            ui.tree.text_content(row_label),
            Some(TextContent::Plain(actual)) if actual == expected_label
        ),
        "recycled row rendered text mismatch: {:?}",
        ui.tree.text_content(row_label)
    );
    assert!(
        !ui.draw_list().glyphs().is_empty(),
        "recycled row label should have painted glyphs"
    );
    let RowKey::Uint(bound_handle) = bound_key else {
        panic!("expected Uint business key, got {bound_key:?}");
    };
    let received_handle = drop_on_timeline(&mut ui, clip, timeline, bound_handle);
    assert_eq!(RowKey::Uint(received_handle), selected_key);

    // 4. Capture IME commit token before read-only lock, unlock afterwards, verify retired
    // commit + Enter causes zero writeback, then verify a fresh commit succeeds.
    assert!(ui.tree.set_focus_in(ui.root, rename));
    assert!(send(&mut ui, preedit("draft")).consumed);
    assert!(ui.tree.marked_range_utf16(rename).is_some());
    let retired_commit = ui
        .tree
        .capture_ime_commit(rename)
        .expect("active preedit must yield an ImeCommitStamp");
    assert!(ui.store.set(locked, true.into()));
    frame(&mut ui, 480., 1., 1);
    assert!(ui.tree.marked_range_utf16(rename).is_none());
    assert!(ui.store.set(locked, false.into()));
    frame(&mut ui, 480., 1., 1);
    let _ = ui.store.drain_actions(&mut ui.tree);
    assert!(
        !ui.tree
            .commit_ime_text(ui.root, retired_commit, "blocked", ChangeSource::Keyboard),
        "retired IME commit token must be rejected even after unlocking"
    );
    let enter = KeyStroke::logical(KeyCode::Enter, Modifiers::default());
    let _ = send(
        &mut ui,
        InputEvent::KeyDown {
            stroke: enter.clone(),
            repeat: false,
        },
    );
    let _ = send(
        &mut ui,
        InputEvent::KeyUp {
            stroke: enter.clone(),
        },
    );
    let retired_writebacks: Vec<_> = ui
        .store
        .drain_actions(&mut ui.tree)
        .into_iter()
        .filter(|action| matches!(action, UiAction::SetPath { path, .. } if *path == caption))
        .collect();
    assert!(
        retired_writebacks.is_empty(),
        "retired commit + Enter must emit zero writeback actions: {retired_writebacks:?}"
    );
    frame(&mut ui, 480., 1., 1);
    assert_eq!(ui.tree.text_edit(rename).unwrap().draft(), "Clip");
    assert_eq!(ui.store.get(caption), Some(&"Clip".into()));

    // Fresh IME composition + commit + Enter after unlock succeeds and writes back.
    assert!(send(&mut ui, preedit("2")).consumed);
    let fresh_commit = ui
        .tree
        .capture_ime_commit(rename)
        .expect("fresh preedit after unlock must yield an ImeCommitStamp");
    assert!(
        ui.tree
            .commit_ime_text(ui.root, fresh_commit, "!", ChangeSource::Keyboard)
    );
    let _ = send(
        &mut ui,
        InputEvent::KeyDown {
            stroke: enter.clone(),
            repeat: false,
        },
    );
    let _ = send(&mut ui, InputEvent::KeyUp { stroke: enter });
    let fresh_writebacks: Vec<_> = ui
        .store
        .drain_actions(&mut ui.tree)
        .into_iter()
        .filter_map(|action| match action {
            UiAction::SetPath {
                source,
                path,
                mode: EditMode::Absolute(value),
                phase: EditPhase::Commit,
                ..
            } if source == rename && path == caption => Some((path, value)),
            _ => None,
        })
        .collect();
    assert_eq!(
        fresh_writebacks,
        vec![(caption, UiValue::from("Clip!"))],
        "fresh commit + Enter must emit exactly one committed caption writeback"
    );
    for (path, value) in fresh_writebacks {
        assert!(ui.store.set(path, value));
    }
    frame(&mut ui, 480., 1., 1);
    assert_eq!(ui.tree.text_edit(rename).unwrap().draft(), "Clip!");
    assert_eq!(ui.store.get(caption), Some(&"Clip!".into()));

    // 5. RTL 180dp 200% layout + concrete DrawList command assertions for select button.
    let select_color = Color::from_hex("#384050").unwrap();
    let trigger_color = Color::from_hex("#ff8800").unwrap();
    assert!(ui.tree.set_focus_in(ui.root, select));
    let before = ui.tree.bounds(select).unwrap();
    assert!(before.x > ui.tree.bounds(search).unwrap().x);
    assert!(ui.store.set(rtl, true.into()));
    assert!(frame(&mut ui, 180., 2., 1).repainted);
    let after = ui.tree.bounds(select).unwrap();
    assert_eq!(ui.tree.bounds(ui.root).unwrap().width, 180.);
    assert_eq!(ui.tree.resolved_layout_direction(select), Direction::Rtl);
    assert!(after.x < ui.tree.bounds(search).unwrap().x);
    assert_eq!(after.width, before.width * 2.);
    assert_eq!(ui.tree.focused(), Some(select));
    let finite = |rect: fret_render::Rect| {
        [rect.x, rect.y, rect.width, rect.height]
            .into_iter()
            .all(f32::is_finite)
    };
    for node in [panel, search, select, clip, timeline, trigger, rename] {
        assert!(finite(ui.tree.bounds(node).unwrap()));
    }
    let select_quads: Vec<_> = ui
        .draw_list()
        .commands()
        .iter()
        .filter_map(|command| match *command {
            DrawCmd::SdfQuad { bounds, fill, .. } if color_eq(fill, select_color) => Some(bounds),
            _ => None,
        })
        .collect();
    assert_eq!(
        select_quads.len(),
        1,
        "expected exactly one DrawCmd::SdfQuad for select button: {select_quads:?}"
    );
    assert!(finite(select_quads[0]));
    assert!((select_quads[0].x - after.x).abs() < 0.01);
    assert!((select_quads[0].width - after.width).abs() < 0.01);
    assert!(select_quads[0].x < ui.tree.bounds(search).unwrap().x);

    // 6. Local modal multi-seat confirm (exact count == 1 per confirm).
    local_modal(&mut ui, panel, select, timeline, modal);
    frame(&mut ui, 180., 2., 1);

    // 7. Exit animation: concrete DrawList presence at 50ms mid-frame and absence after teardown.
    let hit = point(&ui.tree, trigger);
    assert_eq!(ui.tree.hit_test(ui.root, hit), Some(trigger));
    let trigger_bounds = ui.tree.bounds(trigger).unwrap();
    assert!(ui.store.set(shown, false.into()));
    frame(&mut ui, 180., 2., 0);
    assert!(ui.tree.is_exiting_snapshot(trigger));
    assert_ne!(ui.tree.hit_test(ui.root, hit), Some(trigger));
    assert!(frame(&mut ui, 180., 2., 50).motion_busy);
    assert!((ui.tree.style(trigger).unwrap().opacity - 0.5).abs() < 0.001);
    let mid_trigger_quads: Vec<_> = ui
        .draw_list()
        .commands()
        .iter()
        .filter_map(|command| match *command {
            DrawCmd::SdfQuad {
                bounds,
                fill,
                opacity,
                ..
            } if color_eq(fill, trigger_color) => Some((bounds, opacity)),
            _ => None,
        })
        .collect();
    assert_eq!(
        mid_trigger_quads.len(),
        1,
        "exit button must still be drawn at 50ms mid-frame: {mid_trigger_quads:?}"
    );
    assert!((mid_trigger_quads[0].0.x - trigger_bounds.x).abs() < 0.01);
    assert!((mid_trigger_quads[0].0.y - trigger_bounds.y).abs() < 0.01);
    assert!(
        (mid_trigger_quads[0].1 - 0.5).abs() < 0.01,
        "expected ~0.5 mid-frame opacity in DrawList, got {}",
        mid_trigger_quads[0].1
    );

    frame(&mut ui, 180., 2., 51);
    let idle = frame(&mut ui, 180., 2., 1);
    assert!(ui.tree.kind(trigger).is_none());
    assert_ne!(ui.tree.hit_test(ui.root, hit), Some(trigger));
    let post_trigger_quads = ui
        .draw_list()
        .commands()
        .iter()
        .filter(|command| {
            matches!(command, DrawCmd::SdfQuad { fill, .. } if color_eq(*fill, trigger_color))
        })
        .count();
    assert_eq!(
        post_trigger_quads, 0,
        "exit button must be absent from DrawList after teardown"
    );
    assert!(!idle.motion_busy);
    assert_eq!(idle.wake, WakeDemand::Parked);
    assert_eq!(
        ui.wake_demand(now_ms * 1_000_000).demand,
        WakeDemand::Parked
    );
    assert_eq!(selection.selected_count(&rows), 998);
    assert_eq!(pool.resident_slots(), WINDOW);
}
