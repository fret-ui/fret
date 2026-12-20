use fret_base::RowKey;
use fret_core::{
    ActionId, ActiveInputDevice, Direction, FrameClockSample, InputEvent, KeyBinding, KeyChord,
    KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, SeatId, UiAction, UiTree,
    WakeDemand,
    behaviors::{
        CollectionTopology, FocusScope, ItemEligibility, Layer, LayerKind, OpenPresentation,
        PortalClip, PortalModal, SelectionCore, SelectionDelta, SelectionMode,
    },
    input::{DragKindId, DragPayload, DropTarget},
    layout::{Length, Position, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment, VirtualRowPool, frame::SurfaceFrameInput, parse_blueprint,
};
use fret_host::{RemoteSelectionGate, session::HostedSurface};
use fret_render::DrawCmd;

const EDITOR: &str = r#"@fret(1)
extern readonly locked: Bool
extern readonly shown: Bool
extern readonly rtl: Bool
extern caption: String
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col(w: 100vw, h: 100vh, direction: rtl ? .rtl : .ltr) {
        col &panel(w: .fill, h: 320dp) {
            row(w: .fill, h: 48dp) {
                text_input &search(w: 100dp, h: 44dp)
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
    button &clip(w: 120dp, h: 24dp, bg: #446688) { text(label) }
}
"#;

const WINDOW: usize = 8;
struct Results(Vec<RowKey>);

impl CollectionTopology<RowKey> for Results {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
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
        self.0.iter()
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
            .0
            .iter()
            .take(WINDOW)
            .map(|key| [format!("{key:?}").into()])
            .collect();
        pool.reconcile_authoritative(
            &mut ui.tree,
            &mut ui.store,
            container,
            self.0
                .iter()
                .cloned()
                .zip(fields.iter().map(|values| values.as_slice())),
        )
        .unwrap();
        assert_eq!(pool.resident_slots(), WINDOW);
        for (index, key) in self.0.iter().take(WINDOW).enumerate() {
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

fn drop_on_timeline(ui: &mut HostedSurface, source: NodeId, timeline: NodeId, handle: u64) {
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
}

fn local_modal(
    ui: &mut HostedSurface,
    panel: NodeId,
    select: NodeId,
    timeline: NodeId,
    modal: NodeId,
) {
    let tree = &mut ui.tree;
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
        assert!(
            matches!(tree.pending_actions().last(), Some(UiAction::Trigger { action: actual, seat: owner, .. }) if *actual == action && *owner == seat)
        );
    }
    assert!(tree.close_layer(modal));
    assert_eq!(tree.focused(), Some(select));
    assert_eq!(tree.focused_for_seat(other), Some(timeline));
    assert!(!tree.layers().contains(modal));
}

#[test]
fn cross_component_stress() {
    let module = parse_blueprint(EDITOR).unwrap().compile(&[]).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [locked, shown, rtl, caption] =
        ["locked", "shown", "rtl", "caption"].map(|name| store.path(name));
    let _ = store.set(locked, false.into());
    let _ = store.set(shown, true.into());
    let _ = store.set(rtl, false.into());
    let _ = store.set(caption, "Clip".into());
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let [panel, search, select, rename, timeline, modal, trigger] = [
        "panel", "search", "select", "rename", "timeline", "modal", "trigger",
    ]
    .map(|name| mount.named_node(name).unwrap());
    let container = mount.host_slot("rows").unwrap();
    let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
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
    let all = Results((0..100_000).map(RowKey::Uint).collect());
    all.realize(&mut ui, container, &mut pool);
    let retired = pool.slot_token(&RowKey::Uint(0)).unwrap();
    frame(&mut ui, 480., 1., 0);
    let mut gate = RemoteSelectionGate::new();
    assert!(ui.tree.set_focus_in(ui.root, search));
    let send = |ui: &mut HostedSurface, event| ui.tree.dispatch(ui.root, event, Default::default());
    let preedit = |text: &str| InputEvent::ImePreedit {
        text: text.into(),
        selection_utf16: None,
    };
    assert!(send(&mut ui, InputEvent::TextCommit("1".into())).consumed);
    let early = gate.begin_request();
    let query = |ui: &HostedSurface| ui.tree.text_edit(search).unwrap().draft().to_owned();
    let filter = |prefix: &str| {
        Results(
            all.0
                .iter()
                .filter(
                    |key| matches!(key, RowKey::Uint(id) if format!("{id:05}").starts_with(prefix)),
                )
                .cloned()
                .collect(),
        )
    };
    let first = filter(&query(&ui));
    assert_eq!(first.0.len(), 10_000);
    for composition in ["tw", "two"] {
        assert!(send(&mut ui, preedit(composition)).consumed);
        assert!(ui.tree.marked_range_utf16(search).is_some());
        frame(&mut ui, 480., 1., 1);
    }
    assert!(send(&mut ui, InputEvent::TextCommit("2".into())).consumed);
    assert!(ui.tree.marked_range_utf16(search).is_none());
    assert_eq!(query(&ui), "12");
    let latest = gate.begin_request();
    let rows = gate.commit_if_current(latest, filter(&query(&ui))).unwrap();
    assert_eq!(rows.0.len(), 1000);
    let grouped = Results(
        rows.0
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
    assert!(gate.commit_if_current(early, first).is_none());
    assert_eq!(gate.stale_dropped_count(), 1);
    frame(&mut ui, 480., 1., 1);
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
    for id in [12003, 12999] {
        selection.remove(&RowKey::Uint(id), &mut delta);
    }
    assert_eq!(selection.selected_count(&grouped), 997);
    assert_eq!(grouped.presentation_index(&selected_key), Some(2));
    selection.retain_with_topology(&grouped, &rows, &mut delta, |_, _| true);
    rows.realize(&mut ui, container, &mut pool);
    frame(&mut ui, 480., 1., 1);
    assert_eq!(rows.presentation_index(&selected_key), Some(1));
    assert_eq!(pool.slot_token(&selected_key), Some(selected_slot));
    assert!(selection.is_selected(&selected_key, &rows));
    assert_eq!(selection.selected_count(&rows), 997);
    for id in [12002, 12003, 12999] {
        assert!(!selection.is_selected(&RowKey::Uint(id), &rows));
    }
    let clip = pool
        .row_mount(&selected_key)
        .unwrap()
        .named_node("clip")
        .unwrap();
    drop_on_timeline(&mut ui, clip, timeline, 12001);
    assert!(ui.tree.set_focus_in(ui.root, rename));
    assert!(send(&mut ui, preedit("draft")).consumed);
    assert!(ui.tree.marked_range_utf16(rename).is_some());
    assert!(ui.store.set(locked, true.into()));
    frame(&mut ui, 480., 1., 1);
    assert!(ui.tree.marked_range_utf16(rename).is_none());
    let _ = send(&mut ui, InputEvent::TextCommit("blocked".into()));
    assert_eq!(ui.tree.text_edit(rename).unwrap().draft(), "Clip");
    assert_eq!(ui.store.get(caption), Some(&"Clip".into()));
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
    let mut quads = 0;
    for command in ui.draw_list().commands() {
        if let DrawCmd::SdfQuad { bounds, .. } = command {
            assert!(finite(*bounds));
            quads += 1;
        }
    }
    assert!(quads > 0);
    local_modal(&mut ui, panel, select, timeline, modal);
    frame(&mut ui, 180., 2., 1);
    let hit = point(&ui.tree, trigger);
    assert_eq!(ui.tree.hit_test(ui.root, hit), Some(trigger));
    assert!(ui.store.set(shown, false.into()));
    frame(&mut ui, 180., 2., 0);
    assert!(ui.tree.is_exiting_snapshot(trigger));
    assert_ne!(ui.tree.hit_test(ui.root, hit), Some(trigger));
    assert!(frame(&mut ui, 180., 2., 50).motion_busy);
    assert!((ui.tree.style(trigger).unwrap().opacity - 0.5).abs() < 0.001);
    frame(&mut ui, 180., 2., 51);
    let idle = frame(&mut ui, 180., 2., 1);
    assert!(ui.tree.kind(trigger).is_none());
    assert_ne!(ui.tree.hit_test(ui.root, hit), Some(trigger));
    assert!(!idle.motion_busy);
    assert_eq!(idle.wake, WakeDemand::Parked);
    assert_eq!(
        ui.wake_demand(now_ms * 1_000_000).demand,
        WakeDemand::Parked
    );
    assert_eq!(query(&ui), "12");
    assert_eq!(selection.selected_count(&rows), 997);
    assert_eq!(pool.resident_slots(), WINDOW);
}
