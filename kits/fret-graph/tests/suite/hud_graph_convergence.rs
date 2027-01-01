use std::{fs, path::Path, sync::Arc, time::Duration};

use fret_core::{
    ActionId, GestureCollector, GestureDelivery, GestureEvent, GestureId, InputDeviceId,
    InputEvent, InputRoutePolicy as CoreRoutePolicy, NodeId, OwnerStamp, PointerButton,
    PointerDispatchOptions, PointerId, SeatId, SequencePhase, UiAction, UiTree,
    behaviors::{Layer, LayerKind},
    input::{PointerPhase, arena::PointerSequence},
};
use fret_data::{DataStore, PathId, UiBlueprint, UiValue};
use fret_game::{
    mount::{GAME_TAGS, GameHudMount},
    resource_bar::{ResourceBar, TrailDecay},
    stack::{ActivatableStack, InputRoutePolicy},
    touch::VirtualStick,
};
use fret_graph::{
    GRAPH_CANVAS_TAG, GraphBinding, JellyflowFretBridge,
    jellyflow::{
        CanvasEngine, CanvasPoint, CanvasProfile, CanvasSize, ConnectionPreview, Graph, GraphStore,
        MotionProfile, Node, Port, PortDirection,
    },
};
type GraphPoint = [f32; 2];
use fret_test::FretTester;

type PhysicalPointer = (InputDeviceId, PointerId);
const MOVE: PhysicalPointer = (InputDeviceId(11), PointerId::Touch(1));
const AIM: PhysicalPointer = (InputDeviceId(12), PointerId::Touch(2));
const MOUSE: PhysicalPointer = (InputDeviceId(13), PointerId::Mouse);
const PRIMARY: PointerButton = PointerButton::Primary;
const MOVING: [GraphPoint; 2] = [[0.75, 0.0], [0.0, -0.75]];
const CLICK: ActionId = ActionId(1);
const HUD: usize = 0;
const STUDIO: usize = 1;
const OUTPUT_ANCHOR: GraphPoint = [160.0, 96.0];
const INPUT_ANCHOR: GraphPoint = [352.0, 160.0];
const WIRE_MIDPOINT: GraphPoint = [256.0, 120.0];

const APP_MANIFEST: &[u8] = br#"
[package]
name = "play_in_editor"
version = "0.0.0"
role = "app"
entry = "src/play_in_editor.fret"

[dependencies]
"@fret_ui/game" = { path = "../fret-ui-game" }
"@fret_ui/studio" = { path = "../fret-ui-studio" }
"#;

const PLAY_IN_EDITOR: &[u8] = br#"@fret(1)
import { GameTokens } from "@fret_ui/game/tokens"

import { PauseMenuShell } from "@fret_ui/game"

import { StudioTokens } from "@fret_ui/studio/themes"

extern readonly pause_open: Bool = "editor.pause_open"

skin MeterFillSkin {
    size: .fill
    hit: .none
    a11y: .decorative
}

component HealthMeter() wraps headless::GameResourceBar {
    stack(w: 240px, h: 14px, hit: .none, bg: $GameTokens.track) {
        frame(skin: MeterFillSkin, bg: $GameTokens.signal.warning) as part ghost_trail
        frame(skin: MeterFillSkin, bg: $GameTokens.resource.health) as part current
        frame(skin: MeterFillSkin) as part preview
        frame(skin: MeterFillSkin) as part shield
    }
}

component GraphCanvasSkin() wraps headless::GraphCanvas {
    render_slot(size: .fill, bg: $StudioTokens.surface.viewport, hit: .opaque)
}

export component PlayInEditor() {
    row(w: 100vw, h: 100vh) {
        PauseMenuShell &hud(open: pause_open, host_width: 320px, host_height: .fill) {
            fill content {
                col(size: .fill, bg: $GameTokens.band) {
                    row {
                        frame &move(size: 160px, hit: .opaque)
                        frame &aim(size: 160px, hit: .opaque)
                    }
                    HealthMeter &health()
                }
            }
        }
        stack &studio(w: 1fr, h: .fill) {
            GraphCanvasSkin &graph()
            frame &studio_modal(size: .fill, hit: .opaque, bg: $StudioTokens.surface.overlay)
        }
    }
}
"#;

fn blueprint() -> UiBlueprint {
    let mut files = vec![
        ("app/fret.toml".into(), APP_MANIFEST.to_vec()),
        (
            "app/src/play_in_editor.fret".into(),
            PLAY_IN_EDITOR.to_vec(),
        ),
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registries");
    for package in [
        "fret-ui-game",
        "fret-ui-studio",
        "fret-ui-app",
        "fret-ui-icons",
    ] {
        collect_registry_files(&root, &root.join(package), &mut files);
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    UiBlueprint::from_package_files("app", files).unwrap()
}

fn collect_registry_files(root: &Path, dir: &Path, files: &mut Vec<(String, Vec<u8>)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            collect_registry_files(root, &path, files);
        } else {
            let package_path = path
                .strip_prefix(root)
                .unwrap()
                .iter()
                .map(|component| component.to_str().unwrap())
                .collect::<Vec<_>>()
                .join("/");
            files.push((package_path, fs::read(path).unwrap()));
        }
    }
}

#[derive(Clone, Copy)]
struct GestureCursor {
    id: GestureId,
    previous: Option<(GestureEvent, GraphPoint)>,
}

impl GestureCursor {
    // Core exposes the last winning sample and retains the sequence's terminal phase.
    fn read(&mut self, tree: &UiTree) -> Option<(PointerSequence, GestureEvent)> {
        let arena = tree.gesture_arena();
        let seq = *arena.sequence(self.id).unwrap();
        let sample = arena.last_sample(self.id).unwrap();
        let delivery = match seq.phase {
            SequencePhase::Won => {
                let stamp = (sample, seq.last);
                if self.previous.replace(stamp) == Some(stamp) {
                    return None;
                }
                sample.delivery()
            }
            SequencePhase::Ended => GestureDelivery::End,
            SequencePhase::Cancelled => GestureDelivery::Cancel,
            phase => panic!("expected a claimed or retired gesture, got {phase:?}"),
        };
        Some((seq, sample.with_delivery(delivery)))
    }
}

struct PlayInEditor {
    ui: FretTester,
    owners: [NodeId; 3],
    panes: [NodeId; 2],
    pause_open: PathId,
    studio_modal: NodeId,
    stacks: [ActivatableStack; 2],
    _mount_lifetime: Arc<()>,
    hud_meter: GameHudMount,
    graph_mount: GraphBinding,
    graph: JellyflowFretBridge,
    sticks: [VirtualStick; 2],
    gestures: [Option<GestureCursor>; 3],
}

impl PlayInEditor {
    fn new() -> Self {
        let tags = GAME_TAGS
            .iter()
            .copied()
            .chain([GRAPH_CANVAS_TAG])
            .collect::<Vec<_>>();
        let mut store = DataStore::new();
        let path = store.path("editor.graph");
        assert!(store.set(path, UiValue::Object(Default::default())));
        let pause_open = store.path("editor.pause_open");
        assert!(store.set(pause_open, false.into()));
        let mut ui =
            FretTester::mount_with_store(blueprint(), "PlayInEditor", (960.0, 320.0), &tags, store)
                .unwrap();
        let panes = ["hud", "studio"].map(|name| node(&ui, name));
        let owners = ["move", "aim", "graph"].map(|key| node(&ui, key));
        let studio_modal = node(&ui, "studio_modal");
        assert_eq!(ui.tree.parent(panes[0]), ui.tree.parent(panes[1]));
        assert_eq!(ui.tree.parent(owners[2]), Some(panes[1]));
        let mount_lifetime = Arc::new(());
        let stacks = panes.map(|pane| {
            ui.tree
                .set_mount_interaction_limits(pane, Arc::downgrade(&mount_lifetime), 1, 0)
                .unwrap();
            ActivatableStack::new(&mut ui.tree, pane, InputRoutePolicy::GAME_AND_UI).unwrap()
        });
        ui.tree.park_layer(studio_modal).unwrap();
        for owner in owners[..2].iter().copied() {
            ui.tree.set_click_action(owner, Some(CLICK));
        }
        let meter = node(&ui, "health");
        let (hud_meter, graph_mount) = ui
            .with_mount(|tree, store, _, mount| {
                (
                    GameHudMount::attach(tree, store, mount, meter).unwrap(),
                    GraphBinding::bind(tree, store, mount, owners[2], path).unwrap(),
                )
            })
            .unwrap();
        assert!(ui.pump(Duration::ZERO).unwrap().stats().layout_passes > 0);
        let mut document = Graph::new();
        for (x, y, d) in [
            (64., 68., PortDirection::Out),
            (352., 132., PortDirection::In),
        ] {
            let id = document.add_node(
                Node::new("Operator", CanvasPoint::new(x, y), ())
                    .with_fixed_size(CanvasSize::new(96., 56.)),
            );
            document.add_port(Port::new(id, "value", d));
        }
        let mut graph = ui
            .with_mount(|tree, _, _, m| {
                JellyflowFretBridge::mount(
                    tree,
                    m,
                    owners[2],
                    CanvasEngine::new(
                        CanvasProfile::shader_graph().with_motion(MotionProfile::instant()),
                    ),
                    GraphStore::new(document),
                )
                .unwrap()
            })
            .unwrap();
        graph
            .update_frame(ui.tree.bounds(owners[2]).unwrap(), |_, _, _| {})
            .unwrap();
        Self {
            ui,
            owners,
            panes,
            pause_open,
            studio_modal,
            stacks,
            _mount_lifetime: mount_lifetime,
            hud_meter,
            graph_mount,
            graph,

            sticks: [(); 2].map(|_| VirtualStick::new(32.0, 0.0, 0.75).unwrap()),
            gestures: [None; 3],
        }
    }

    fn dispatch(&mut self, device: InputDeviceId, event: InputEvent) -> Option<NodeId> {
        let root = self.ui.root();
        let mut collect = |press: &mut GestureCollector<'_>| {
            let node = press.target();
            let Some(index) = self.owners.iter().position(|&owner| owner == node) else {
                return;
            };
            let owner = OwnerStamp {
                node,
                occupant: press.tree().occupant_epoch(node).unwrap(),
                registration_gen: 0,
            };
            let depth = std::iter::successors(press.tree().parent(node), |&parent| {
                press.tree().parent(parent)
            })
            .count();
            if let Some(stick) = self.sticks.get_mut(index) {
                if stick.register_candidate(press, owner, depth).is_err() {
                    return;
                }
            } else {
                return;
            }
            assert!(
                self.gestures[index]
                    .replace(GestureCursor {
                        id: press.gesture(),
                        previous: None
                    })
                    .is_none()
            );
        };
        let options = PointerDispatchOptions::default().with(|options| {
            options.device = Some(device);
            options.collect_gestures = Some(&mut collect);
        });
        let response = self.ui.tree.dispatch_with_pointer_options(
            root,
            event.clone(),
            Default::default(),
            options,
        );
        self.graph
            .handle_input(&mut self.ui.tree, root, &event, &response, 1, false);
        self.publish_graph();
        self.deliver_gestures();
        assert_eq!(self.ui.tree.pending_actions(), [], "a drag leaked a click");
        response.target
    }

    fn deliver_gestures(&mut self) {
        for index in 0..self.owners.len() {
            let Some((seq, sample)) = self.gestures[index]
                .as_mut()
                .and_then(|cursor| cursor.read(&self.ui.tree))
            else {
                continue;
            };
            assert_eq!(sample.owner().node, self.owners[index]);
            assert_eq!(seq.seat, SeatId::PRIMARY);
            assert_eq!(seq.surface, self.ui.root());
            assert!(seq.click_suppressed);
            if matches!(
                sample.delivery(),
                GestureDelivery::End | GestureDelivery::Cancel
            ) {
                self.gestures[index] = None;
            }
            if let Some(stick) = self.sticks.get_mut(index) {
                let position = self
                    .ui
                    .tree
                    .layout_point(sample.owner().node, seq.last)
                    .unwrap();
                assert!(stick.handle_gesture(seq.key.pointer, sample, position));
            }
        }
    }
    fn publish_graph(&mut self) {
        self.graph
            .update_frame(self.ui.tree.bounds(self.owners[2]).unwrap(), |_, _, _| {})
            .unwrap();
        let published = self
            .ui
            .with_mount(|tree, store, _, mount| {
                self.graph_mount.publish(&self.graph, tree, store, mount)
            })
            .unwrap();
        assert!(published);
    }

    fn pointer(
        &mut self,
        (device, pointer): PhysicalPointer,
        phase: PointerPhase,
        at: GraphPoint,
    ) -> Option<NodeId> {
        self.dispatch(device, phase.at(pointer, at))
    }

    fn cancel(&mut self, (device, id): PhysicalPointer) {
        self.dispatch(device, InputEvent::PointerCancel { id });
    }

    fn motion(&mut self, pointer: PhysicalPointer, at: GraphPoint) {
        let delta = self
            .ui
            .tree
            .pointer_gesture_for_device(self.ui.root(), pointer.0, pointer.1, PRIMARY)
            .and_then(|id| self.ui.tree.gesture_arena().sequence(id))
            .map_or([0.0; 2], |seq| [at[0] - seq.last[0], at[1] - seq.last[1]]);
        self.pointer(pointer, PointerPhase::Move(delta), at);
    }

    fn stick_origins(&self) -> [GraphPoint; 2] {
        [self.owners[0], self.owners[1]].map(|owner| {
            let bounds = self.ui.tree.bounds(owner).unwrap();
            [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height / 2.0,
            ]
        })
    }

    fn screen(&self, point: GraphPoint) -> GraphPoint {
        let pane = self.ui.tree.bounds(self.owners[2]).unwrap();
        [pane.x + point[0], pane.y + point[1]]
    }

    fn preview(&self) -> &ConnectionPreview {
        self.graph
            .frame()
            .unwrap()
            .presentation
            .connection_preview
            .as_ref()
            .expect("active wire preview")
    }

    fn begin_drags(&mut self) {
        let [left, right] = self.stick_origins();
        let output = self.screen(OUTPUT_ANCHOR);

        for (index, (pointer, at)) in [(MOVE, left), (AIM, right), (MOUSE, output)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                self.pointer(pointer, PointerPhase::Down(PRIMARY), at),
                Some(self.owners[index])
            );
        }
        self.assert_sticks([[0.0; 2]; 2]);
        self.motion(MOVE, [left[0] + 24.0, left[1]]);
        self.assert_sticks([[0.75, 0.0], [0.0; 2]]);

        self.motion(MOUSE, self.screen(WIRE_MIDPOINT));
        self.assert_sticks([[0.75, 0.0], [0.0; 2]]);
        let preview = self.preview().clone();
        assert_eq!(preview.cursor_canvas, CanvasPoint::new(256., 120.));
        assert_eq!(preview.target, None);
        self.motion(AIM, [right[0], right[1] - 24.0]);
        self.assert_sticks(MOVING);
        assert_eq!(self.preview(), &preview);
        assert!(self.sticks.iter().all(VirtualStick::sprinting));
        assert!(self.graph.store().graph().edges.is_empty());
    }

    fn assert_sticks(&self, expected: [GraphPoint; 2]) {
        assert_eq!(self.sticks.each_ref().map(VirtualStick::movement), expected);
        let pointers = self.sticks.each_ref().map(VirtualStick::active_pointer);
        assert_eq!(pointers, [Some(MOVE.1), Some(AIM.1)]);
    }

    fn assert_drag_captures(&self) {
        let tree = &self.ui.tree;
        for ((device, pointer), owner) in [MOVE, AIM, MOUSE].into_iter().zip(self.owners) {
            let capture = tree.pointer_capture_for_device(device, pointer).unwrap();
            assert_eq!(capture.target(), owner);
        }
    }

    fn open_modal(&mut self, pane: usize) {
        let root = self.ui.root();
        let modal = if pane == HUD {
            assert!(self.ui.store.set(self.pause_open, true.into()));
            self.ui.pump(Duration::ZERO).unwrap();
            let pause = self
                .ui
                .tree
                .find_by_key(self.panes[HUD], "game-pause")
                .expect("PauseMenuShell modal root");
            assert!(
                self.ui.tree.close_layer(pause),
                "PauseMenuShell must have opened its modal"
            );
            pause
        } else {
            self.studio_modal
        };
        let layer =
            Layer::new(modal, LayerKind::Modal).with(|layer| layer.anchor = Some(self.panes[pane]));
        self.ui
            .tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
            .unwrap();
        self.stacks[pane]
            .push(&mut self.ui.tree, layer.root, InputRoutePolicy::UI_ONLY)
            .unwrap();
        self.deliver_gestures();
        self.graph.advance(&mut self.ui.tree, 2);
        self.publish_graph();
        assert_eq!(self.stacks[pane].active_node(), layer.root);
        assert_eq!(
            self.ui.tree.input_route_policy(root, layer.root),
            CoreRoutePolicy::UiOnly
        );
        assert_eq!(
            self.ui.tree.input_route_policy(root, self.panes[1 - pane]),
            CoreRoutePolicy::UiThenEngine
        );
        assert!(self.ui.tree.pending_actions().is_empty());
    }

    fn close_modal(&mut self, pane: usize) {
        let modal = self.stacks[pane].active_node();
        assert!(self.ui.tree.close_layer(modal));
        if pane == HUD {
            assert!(self.ui.store.set(self.pause_open, false.into()));
            self.ui.pump(Duration::ZERO).unwrap();
        }
        self.stacks[pane].refresh(&mut self.ui.tree).unwrap();
        assert_eq!(
            self.stacks[pane].input_route_policy(),
            InputRoutePolicy::GAME_AND_UI
        );
    }
}

fn node(ui: &FretTester, handle: &str) -> NodeId {
    ui.mounted()
        .unwrap()
        .named_node(handle)
        .unwrap_or_else(|| panic!("missing handle &{handle}"))
}

fn child_part(ui: &FretTester, parent: NodeId, part: &str) -> NodeId {
    let mounted = ui.mounted().unwrap();
    ui.tree
        .children(parent)
        .iter()
        .copied()
        .find(|&node| mounted.part(node) == Some(part))
        .unwrap_or_else(|| panic!("missing child part {part}"))
}

#[test]
fn hud_modal_cancels_both_sticks_and_the_sibling_graph_commits_once() {
    let mut play = PlayInEditor::new();
    let [left, right] = play.stick_origins();
    let root = play.ui.root();
    // A plain tap proves the click probe is armed on the same targets used by the sticks.
    for ((device, pointer), at) in [(MOVE, left), (AIM, right)] {
        for phase in [PointerPhase::Down(PRIMARY), PointerPhase::Up(PRIMARY)] {
            let _ = play.ui.tree.dispatch_with_pointer_options(
                root,
                phase.at(pointer, at),
                Default::default(),
                PointerDispatchOptions::default().with(|options| options.device = Some(device)),
            );
        }
    }
    let clicks = play
        .ui
        .tree
        .drain_actions()
        .map(|action| match action {
            UiAction::Trigger {
                source,
                action: CLICK,
                ..
            } => source,
            other => panic!("expected a probe click, got {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(clicks, play.owners[..2]);

    play.begin_drags();
    let preview = play.preview().clone();
    let input = play.screen(INPUT_ANCHOR);
    // Keep the captured graph drag even when the mouse crosses into the HUD.
    play.motion(MOUSE, left);
    assert!(play.preview().cursor_canvas.x < 0.);
    play.assert_sticks(MOVING);
    play.motion(MOUSE, play.screen(WIRE_MIDPOINT));
    assert_eq!(play.preview(), &preview);
    for (owner, at) in [(MOVE, left), (AIM, right), (MOUSE, input)] {
        for (device, id) in [
            (InputDeviceId(99), owner.1),
            (owner.0, PointerId::Touch(99)),
        ] {
            for event in [
                PointerPhase::Up(PRIMARY).at(id, at),
                InputEvent::PointerCancel { id },
            ] {
                play.dispatch(device, event);
                play.assert_drag_captures();
                play.assert_sticks(MOVING);
                assert_eq!(play.preview(), &preview);
            }
        }
    }

    play.open_modal(HUD);
    for (stick, (device, pointer)) in play.sticks.iter().zip([MOVE, AIM]) {
        assert_eq!(stick.active_pointer(), None);
        assert_eq!(stick.movement(), [0.0; 2]);
        assert!(!stick.sprinting());
        assert!(
            play.ui
                .tree
                .pointer_capture_for_device(device, pointer)
                .is_none()
        );
    }
    assert!(!play.ui.tree.modal_allows(root, play.owners[0]));
    assert!(!play.ui.tree.modal_allows(root, play.owners[1]));
    assert!(play.ui.tree.modal_allows(root, play.owners[2]));
    assert_eq!(play.preview(), &preview);
    play.pointer(MOVE, PointerPhase::Up(PRIMARY), left);
    play.motion(MOUSE, input);
    assert!(play.preview().target.as_ref().unwrap().1.is_allowed());
    assert!(play.graph.store().graph().edges.is_empty());
    play.pointer(MOUSE, PointerPhase::Up(PRIMARY), input);
    assert!(!play.graph.engine().is_connecting());
    assert_eq!(play.graph.store().undo_len(), 1);
    assert_eq!(play.graph.store().graph().edges.len(), 1);
    play.close_modal(HUD);
    play.motion(AIM, right);
    play.pointer(AIM, PointerPhase::Up(PRIMARY), right);
    assert_eq!(
        play.sticks.each_ref().map(VirtualStick::movement),
        [[0.0; 2]; 2]
    );
}

#[test]
fn studio_modal_and_mouse_cancel_leave_both_sticks_live() {
    let mut play = PlayInEditor::new();
    play.begin_drags();
    let input = play.screen(INPUT_ANCHOR);
    play.motion(MOUSE, input);
    let root = play.ui.root();
    play.open_modal(STUDIO);
    assert!(!play.ui.tree.modal_allows(root, play.owners[2]));
    for owner in &play.owners[..2] {
        assert!(play.ui.tree.modal_allows(root, *owner));
    }
    assert!(!play.graph.engine().is_connecting());
    assert!(
        play.ui
            .tree
            .pointer_capture_for_device(MOUSE.0, MOUSE.1)
            .is_none()
    );
    play.assert_sticks(MOVING);
    let [left, right] = play.stick_origins();
    play.motion(MOVE, [left[0] - 16.0, left[1]]);
    play.assert_sticks([[-0.5, 0.0], [0.0, -0.75]]);
    play.motion(AIM, [right[0], right[1] + 16.0]);
    play.assert_sticks([[-0.5, 0.0], [0.0, 0.5]]);
    assert_eq!(play.graph.store().undo_len(), 0);
    play.close_modal(STUDIO);
    play.pointer(MOUSE, PointerPhase::Up(PRIMARY), input);

    let output = play.screen(OUTPUT_ANCHOR);
    play.pointer(MOUSE, PointerPhase::Down(PRIMARY), output);
    play.motion(MOUSE, input);
    play.cancel(MOUSE);
    assert!(!play.graph.engine().is_connecting());
    play.pointer(MOUSE, PointerPhase::Up(PRIMARY), input);
    assert!(play.graph.store().graph().edges.is_empty());
    assert_eq!(play.graph.store().undo_len(), 0);
    play.assert_sticks([[-0.5, 0.0], [0.0, 0.5]]);
    play.motion(MOVE, [left[0], left[1] - 8.0]);
    play.assert_sticks([[0.0, -0.25], [0.0, 0.5]]);
    play.motion(AIM, [right[0] + 8.0, right[1]]);
    play.assert_sticks([[0.0, -0.25], [0.25, 0.0]]);
}

#[test]
fn telemetry_at_120_hz_preserves_layout_and_the_active_graph_view() {
    let mut play = PlayInEditor::new();
    play.begin_drags();
    let mut meter = ResourceBar::new(
        1.0,
        0.0,
        TrailDecay::Linear {
            units_per_second: 0.25,
        },
    );
    assert!(
        play.hud_meter
            .project_resource(&mut play.ui.tree, meter.project())
    );
    play.ui.pump(Duration::ZERO).unwrap();
    let ghost = child_part(&play.ui, node(&play.ui, "health"), "ghost_trail");
    let ghost_bounds = play.ui.tree.bounds(ghost).unwrap();
    let viewport = play.ui.tree.bounds(play.owners[2]).unwrap();
    let view = play.graph.engine().viewport();
    let preview = play.preview().clone();
    let revision = play.graph.frame().unwrap().frame_rev;
    assert_eq!(play.ui.tree.bounds(play.owners[2]), Some(viewport));

    let dt = Duration::from_secs_f64(1.0 / 120.0);
    meter.set_current(0.5);
    for step in 1..=120 {
        meter.tick(dt.as_secs_f32());
        assert!(
            play.hud_meter
                .project_resource(&mut play.ui.tree, meter.project())
        );
        let frame = play.ui.pump(dt).unwrap();
        assert!(frame.repainted(), "telemetry must repaint on frame {step}");
        assert_eq!(frame.stats().layout_passes, 0, "telemetry frame {step}");
        assert_eq!(play.ui.tree.bounds(ghost), Some(ghost_bounds));
        assert_eq!(play.ui.tree.bounds(play.owners[2]), Some(viewport));

        assert_eq!(play.graph.engine().viewport(), view);
        assert_eq!(play.preview(), &preview);
        assert_eq!(play.graph.frame().unwrap().frame_rev, revision);
        play.assert_drag_captures();
        play.assert_sticks(MOVING);
    }
    let width = play.ui.tree.paint_bounds(ghost).unwrap().width;
    assert!((width / ghost_bounds.width - 0.75).abs() < 0.0001);
    let input = play.screen(INPUT_ANCHOR);

    play.motion(MOUSE, input);
    assert!(play.preview().target.as_ref().unwrap().1.is_allowed());
    play.cancel(MOUSE);
    assert!(play.graph.store().graph().edges.is_empty());
}

#[test]
fn second_touch_cannot_claim_a_busy_stick_and_can_tap() {
    let mut play = PlayInEditor::new();
    let [point, _] = play.stick_origins();
    play.pointer(MOVE, PointerPhase::Down(PRIMARY), point);
    play.pointer(AIM, PointerPhase::Down(PRIMARY), point);
    assert_eq!(play.sticks[0].active_pointer(), Some(MOVE.1));
    let secondary = play
        .ui
        .tree
        .pointer_gesture_for_device(play.ui.root(), AIM.0, AIM.1, PRIMARY)
        .unwrap();
    let sequence = play.ui.tree.gesture_arena().sequence(secondary).unwrap();
    assert!(!sequence.click_suppressed);
    let _ = play.ui.tree.dispatch_with_pointer_options(
        play.ui.root(),
        PointerPhase::Up(PRIMARY).at(AIM.1, point),
        Default::default(),
        PointerDispatchOptions::default().with(|options| options.device = Some(AIM.0)),
    );
    assert!(
        matches!(play.ui.tree.pending_actions(), [UiAction::Trigger { action: CLICK, source, .. }] if *source == play.owners[0])
    );
    play.ui.tree.drain_actions().for_each(drop);
    play.cancel(MOVE);
    play.pointer(AIM, PointerPhase::Down(PRIMARY), point);
    assert_eq!(play.sticks[0].active_pointer(), Some(AIM.1));
}
