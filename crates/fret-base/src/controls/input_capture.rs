//! Headless keybind & gamepad rebind capture controller.
//!
//! Arms on activation, intercepts the next key chord, mouse button, or gamepad input before
//! normal UI/menu routing can consume or leak it, and cancels cleanly on Escape/Cancel/blur.

use crate::controls::ControlAdmission;
use std::time::Duration;

use crate::controls::props::{TypedProps, value_props};
use fret_core::{
    ChangeReason, ChangeSource, FocusMode, InputDeviceId, InputEvent, InputResponse,
    InputRoutePolicy, InputRoutingVerdict, KeyStroke, NodeId, OccupantId, PointerId,
    PseudoState as P, SeatId, SeatStamp, UiTree, WakeReason,
    behaviors::Interaction,
    input::{
        ControlKeys, GamepadAxis, InputContext, KeyCode, NavDirection, PhysicalKey,
        PhysicalSequenceId, PointerButton, PointerSequenceKey,
    },
    semantics::SemanticsRole as R,
};
use fret_data::{
    DataStore, UiValue,
    schema::{PropSpec, PropType},
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlEvent, ControlId, ControlInput, ControlKind, ControlPartSpec,
    ControlPortSpec, ControlProjector, ControlSpec, ControlState, EditOrigin, PartCardinality,
    PartId, PortKind,
    controls::Behavior,
    projector::Projection,
    registry::{TRIGGER, action_port, project, schema_parts, value_ports},
    runtime::{RoutedInput, within},
};

const LABEL: PartId = PartId("label");
const VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::String);
const PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(TRIGGER.0, PartCardinality::ZeroOrOne),
    ControlPartSpec::new(LABEL.0, PartCardinality::ZeroOrOne),
];
const OUTPUTS: &[&str] = &["data-state", "data-capturing", "data-active"];
const VALUE_PORTS: [ControlPortSpec; 2] = value_ports(VALUE);

pub(crate) const SPEC: ControlSpec = ControlSpec {
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &[
        VALUE_PORTS[0],
        VALUE_PORTS[1],
        action_port("arm"),
        action_port("cancel"),
    ],
    focus_owner: Some(TRIGGER),
    properties: &[
        value_props(VALUE)[0],
        value_props(VALUE)[1],
        PropSpec::new("allow-modifiers", PropType::Bool),
        PropSpec::new("max-strokes", PropType::Scalar),
        PropSpec::new("chord-timeout-ms", PropType::Scalar),
    ],
    projections: &[
        project(None, R::Group, P::empty(), OUTPUTS),
        project(Some(TRIGGER), R::Button, P::empty(), OUTPUTS),
        project(Some(LABEL), R::Text, P::empty(), &["data-state"]),
    ],
    visual_outputs: OUTPUTS,
    metadata: crate::spec::TagMetadata::RESETTABLE,
    ..ControlSpec::leaf("input_capture", ControlKind::InputCapture)
};

#[derive(Debug)]
pub(crate) struct CapturedPress {
    surface: NodeId,
    seat: SeatStamp,
    button: CapturedButton,
}

#[derive(Debug, PartialEq, Eq)]
enum CapturedButton {
    Key(InputDeviceId, KeyCode, Option<PhysicalKey>),
    Pointer(
        InputDeviceId,
        PointerId,
        PointerButton,
        Option<PhysicalSequenceId>,
    ),
    Gamepad(InputDeviceId, KeyCode),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonEdge {
    Press,
    Repeat,
    Release,
}

impl CapturedButton {
    fn from_event(
        event: &InputEvent,
        device: InputDeviceId,
        sequence: Option<PointerSequenceKey>,
    ) -> Option<(Self, ButtonEdge)> {
        use ButtonEdge::{Press, Release, Repeat};

        Some(match event {
            InputEvent::KeyDown { stroke, .. } | InputEvent::KeyUp { stroke } => (
                Self::Key(device, stroke.key.clone(), stroke.physical_key),
                match event {
                    InputEvent::KeyUp { .. } => Release,
                    InputEvent::KeyDown { repeat: true, .. } => Repeat,
                    _ => Press,
                },
            ),
            InputEvent::PointerDown { id, button, .. }
            | InputEvent::PointerUp { id, button, .. } => {
                let sequence = sequence.filter(|key| key.pointer == *id && key.button == *button);
                (
                    Self::Pointer(device, *id, *button, sequence.map(|key| key.sequence)),
                    if matches!(event, InputEvent::PointerDown { .. }) {
                        Press
                    } else {
                        Release
                    },
                )
            }
            InputEvent::GamepadButton {
                button,
                pressed,
                repeat,
                ..
            } => (
                Self::Gamepad(device, button.clone()),
                if !pressed {
                    Release
                } else if *repeat {
                    Repeat
                } else {
                    Press
                },
            ),
            _ => return None,
        })
    }

    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Key(device, _, Some(key)), Self::Key(other_device, _, Some(other_key))) => {
                device == other_device && key == other_key
            }
            (Self::Key(device, key, _), Self::Key(other_device, other_key, _)) => {
                device == other_device && key == other_key
            }
            _ => self == other,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ArmedCapture {
    surface: NodeId,
    seat_stamp: SeatStamp,
    trigger: OccupantId,
}

impl CapturedPress {
    // Repeat and release belong to the physical press even after its controller closes.
    pub(super) fn is_live(&self, tree: &UiTree) -> bool {
        tree.kind(self.surface).is_some() && tree.is_seat_stamp_live(self.seat)
    }
}

impl BaseRuntime {
    /// Forgets the press when a physical pointer release must bypass control dispatch.
    pub fn cancel_captured_pointer_for_cleanup(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        key: PointerSequenceKey,
    ) -> bool {
        let seat = tree.seat_stamp(tree.pointer_device_seat(key.device));
        let button =
            CapturedButton::Pointer(key.device, key.pointer, key.button, Some(key.sequence));
        let before = self.active.captured_presses.len();
        self.active.captured_presses.retain(|press| {
            press.surface != surface || press.seat != seat || !press.button.matches(&button)
        });
        self.active.captured_presses.len() != before
    }

    pub(super) fn cancel_captured_key_release_for_cleanup(
        &mut self,
        surface: NodeId,
        seat: SeatStamp,
        device: InputDeviceId,
        stroke: &KeyStroke,
    ) {
        let button = CapturedButton::Key(device, stroke.key.clone(), stroke.physical_key);
        self.active.captured_presses.retain(|press| {
            press.surface != surface || press.seat != seat || !press.button.matches(&button)
        });
    }

    pub(super) fn retire_keyboard_captures(&mut self, surface: NodeId) {
        self.active.captured_presses.retain(|press| {
            press.surface != surface || !matches!(press.button, CapturedButton::Key(..))
        });
    }

    /// Retires captures after surface focus is lost. Publish cancellation only on normal dispatch.
    pub fn retire_surface_input_captures(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        publish_cancel: bool,
    ) {
        self.active
            .captured_presses
            .retain(|press| press.surface != surface);
        let blurred: SmallVec<[_; 4]> = self
            .active
            .armed_captures
            .iter()
            .filter_map(|(&key, &id)| (key.0 == surface).then_some((key, id)))
            .collect();
        for (key, id) in blurred {
            self.active.armed_captures.remove(&key);
            if let Some((target, armed)) = InputCapture::armed_state(self, id)
                && armed.key() == key
            {
                if publish_cancel {
                    InputCapture::disarm_and_cancel(
                        self,
                        tree,
                        id,
                        target,
                        ChangeSource::Programmatic,
                    );
                } else {
                    InputCapture::disarm(self, id);
                    self.project(tree, id);
                }
            }
        }
    }
}

impl ArmedCapture {
    fn seat(self) -> SeatId {
        self.seat_stamp.seat
    }

    fn key(self) -> (NodeId, SeatId) {
        (self.surface, self.seat_stamp.seat)
    }

    fn is_live(self, tree: &UiTree, target: NodeId, root: NodeId) -> bool {
        self.trigger.node == target
            && self.trigger.is_live_in(tree)
            && tree.is_seat_stamp_live(self.seat_stamp)
            && tree.focus_surface(self.seat()) == Some(self.surface)
            && capture_route_allowed(tree, self.surface, self.seat(), target)
            && ControlAdmission::Routed(self.surface, self.seat()).allows(
                tree,
                target,
                Interaction::Edit,
            )
            && tree.focused_for_seat(self.seat()).is_some_and(|focused| {
                within(tree, focused, root)
                    && capture_route_allowed(tree, self.surface, self.seat(), focused)
                    && ControlAdmission::Routed(self.surface, self.seat()).allows(
                        tree,
                        focused,
                        Interaction::Focus,
                    )
            })
    }
}

const DEFAULT_CHORD_TIMEOUT_MS: u64 = 1500;
const MIN_CHORD_TIMEOUT_MS: u64 = 100;
const MAX_CHORD_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug)]
struct PendingChordStroke {
    prefix: SmolStr,
    deadline: Duration,
}

#[derive(Debug)]
pub(crate) struct InputCapture {
    allow_modifiers: bool,
    max_strokes: u8,
    chord_timeout_ms: u64,
    armed: Option<ArmedCapture>,
    pending_chord: Option<PendingChordStroke>,
}

impl Default for InputCapture {
    fn default() -> Self {
        Self {
            allow_modifiers: true,
            max_strokes: 1,
            chord_timeout_ms: DEFAULT_CHORD_TIMEOUT_MS,
            armed: None,
            pending_chord: None,
        }
    }
}

impl InputCapture {
    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.allow_modifiers = prop.bool("allow-modifiers", true);
        let max_strokes = prop.f64("max-strokes", 1.0);
        self.max_strokes = if max_strokes.is_finite() {
            (max_strokes.round() as i64).clamp(1, 2) as u8
        } else {
            1
        };
        let timeout_ms = prop.f64("chord-timeout-ms", DEFAULT_CHORD_TIMEOUT_MS as f64);
        self.chord_timeout_ms = if timeout_ms.is_finite() {
            (timeout_ms.round() as i64)
                .clamp(MIN_CHORD_TIMEOUT_MS as i64, MAX_CHORD_TIMEOUT_MS as i64) as u64
        } else {
            DEFAULT_CHORD_TIMEOUT_MS
        };
    }

    pub(crate) fn default_value(&self) -> UiValue {
        UiValue::Str("".into())
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Str(_) | UiValue::Null)
    }

    pub(crate) fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    pub(crate) fn pending_prefix(&self) -> Option<&str> {
        self.pending_chord
            .as_ref()
            .map(|pending| pending.prefix.as_str())
    }

    pub(crate) fn rebase_deadlines(&mut self, old: Duration, now: Duration) -> Option<Duration> {
        let pending = self.pending_chord.as_mut()?;
        let remaining = pending.deadline.saturating_sub(old);
        pending.deadline = now.saturating_add(remaining);
        Some(pending.deadline)
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let capturing = self.armed.is_some();
        let state = if capturing && self.pending_chord.is_some() {
            "capturing-chord"
        } else if capturing {
            "capturing"
        } else {
            "idle"
        };
        let mut proj = Projection {
            active: capturing,
            state: Some(state),
            ..Projection::default()
        };
        if capturing {
            proj.attr("data-capturing", "true");
        }
        projector.project(tree, &SPEC, control.root, None, proj);
        if let Some(trigger) = control.part(TRIGGER) {
            let mut trig_proj = Projection {
                active: capturing,
                state: Some(state),
                ..Projection::default()
            };
            if capturing {
                trig_proj.attr("data-capturing", "true");
            }
            let surface = tree.interaction_root(trigger);
            let writable = control.writable()
                && !control.waiting_for_receipt()
                && ControlAdmission::Semantic(surface).allows(tree, trigger, Interaction::Edit);
            trig_proj.semantics.actions = crate::projector::activatable(writable);
            projector.project(tree, &SPEC, trigger, Some(TRIGGER), trig_proj);
            tree.set_control_focus_mode(trigger, Some(FocusMode::All));
            tree.set_control_keys(trigger, ControlKeys::SPACE.union(ControlKeys::ENTER));
        }
        if let Some(label) = control.part(LABEL) {
            projector.project(
                tree,
                &SPEC,
                label,
                Some(LABEL),
                Projection {
                    state: Some(state),
                    ..Projection::default()
                },
            );
        }
    }

    /// Pre-dispatch intercept: resolves an armed `InputCapture` on `(surface, seat)` in O(1)
    /// BEFORE `UiTree::dispatch` runs, so Core shortcuts, focus changes, and pointer capture
    /// cannot observe or leak the captured binding.
    pub(in crate::runtime) fn intercept_pre_dispatch(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
        sequence: Option<PointerSequenceKey>,
    ) -> Option<InputResponse> {
        let InputContext {
            surface,
            seat,
            device: pointer_device,
            ..
        } = context;
        if runtime.active.armed_captures.is_empty() && runtime.active.captured_presses.is_empty() {
            return None;
        }
        if matches!(event, InputEvent::WindowFocus(false)) {
            runtime.retire_surface_input_captures(tree, surface, true);
            return None;
        }

        let seat_stamp = tree.seat_stamp(seat);
        if let InputEvent::PointerCancel { id } = event {
            if let Some(key) = sequence {
                runtime.cancel_captured_pointer_for_cleanup(tree, surface, key);
            } else {
                runtime.active.captured_presses.retain(|press| {
                    press.surface != surface || !matches!(press.button,
                        CapturedButton::Pointer(device, pointer, _, _) if device == pointer_device && pointer == *id)
                });
            }
        }
        let edge = CapturedButton::from_event(event, pointer_device, sequence);
        let captured = edge.as_ref().and_then(|(button, _)| {
            runtime.active.captured_presses.iter().position(|press| {
                press.surface == surface && press.seat == seat_stamp && press.button.matches(button)
            })
        });
        if let (Some(index), Some((_, edge))) = (captured, &edge)
            && *edge != ButtonEdge::Press
        {
            if *edge == ButtonEdge::Release {
                runtime.active.captured_presses.swap_remove(index);
            }
            return Some(InputResponse::default().with(|response| {
                response.consumed = true;
                response.seat = seat;
                response.pointer_device = pointer_device;
                response.verdict = InputRoutingVerdict::ControlDefault;
            }));
        }
        let key = (surface, seat);
        let id = *runtime.active.armed_captures.get(&key)?;
        let Some((
            allow_modifiers,
            max_strokes,
            chord_timeout_ms,
            pending_deadline,
            target,
            root,
            writable,
            armed,
        )) = runtime.controls.get(id).and_then(|control| {
            let Behavior::InputCapture(capture) = &control.behavior else {
                return None;
            };
            let armed = capture.armed?;
            if armed.key() != key {
                return None;
            }
            let target = control.part(TRIGGER).unwrap_or(control.root);
            Some((
                capture.allow_modifiers,
                capture.max_strokes,
                capture.chord_timeout_ms,
                capture
                    .pending_chord
                    .as_ref()
                    .map(|pending| pending.deadline),
                target,
                control.root,
                control.writable(),
                armed,
            ))
        })
        else {
            runtime.active.armed_captures.remove(&key);
            return None;
        };
        let has_pending_chord = pending_deadline.is_some();

        if !writable || !armed.is_live(tree, target, root) {
            Self::disarm_and_cancel(runtime, tree, id, target, ChangeSource::Programmatic);
            return None;
        }

        if pending_deadline.is_some_and(|deadline| runtime.timed.now(tree) >= deadline) {
            Self::disarm_and_cancel(runtime, tree, id, target, ChangeSource::Programmatic);
            return None;
        }

        if tree.with_input_origin(surface, seat, |tree| tree.ime_owns_input(surface, event)) {
            Self::disarm_and_cancel(runtime, tree, id, target, ChangeSource::Programmatic);
            return None;
        }

        if let InputEvent::PointerDown { point, .. } = event {
            let hit = context.hit_at(tree, *point).unwrap_or(surface);
            if tree.input_route_policy_for_seat(surface, seat, hit) == InputRoutePolicy::EngineOnly
            {
                return None;
            }
        }

        let consumed = match event {
            InputEvent::Cancel { device, .. } => {
                Self::disarm_and_cancel(runtime, tree, id, target, device.source());
                true
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if stroke.key == KeyCode::Escape => {
                Self::disarm_and_cancel(runtime, tree, id, target, ChangeSource::Keyboard);
                true
            }
            InputEvent::KeyDown { stroke, .. }
                if stroke.key.is_modifier()
                    || stroke.key == KeyCode::Unidentified && stroke.physical_key.is_none() =>
            {
                true
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } => {
                let chord = format_key_chord(stroke, allow_modifiers);
                if max_strokes >= 2 && !has_pending_chord {
                    let deadline = runtime
                        .timed
                        .now(tree)
                        .saturating_add(Duration::from_millis(chord_timeout_ms));
                    if runtime.timed.schedule_deadline(
                        tree,
                        id,
                        target,
                        WakeReason::ShortcutChord,
                        deadline,
                    ) {
                        if let Some(Behavior::InputCapture(capture)) =
                            runtime.controls.get_mut(id).map(|c| &mut c.behavior)
                        {
                            capture.pending_chord = Some(PendingChordStroke {
                                prefix: chord,
                                deadline,
                            });
                        }
                        runtime.project(tree, id);
                    } else {
                        Self::disarm_and_cancel(
                            runtime,
                            tree,
                            id,
                            target,
                            ChangeSource::Programmatic,
                        );
                    }
                } else if has_pending_chord {
                    let first = runtime
                        .controls
                        .get_mut(id)
                        .and_then(|control| match &mut control.behavior {
                            Behavior::InputCapture(capture) => {
                                capture.pending_chord.take().map(|pending| pending.prefix)
                            }
                            _ => None,
                        });
                    let combined = match first {
                        Some(prefix) => smol_str::format_smolstr!("{prefix} {chord}"),
                        None => chord,
                    };
                    Self::commit_binding(
                        runtime,
                        tree,
                        store,
                        id,
                        target,
                        combined,
                        ChangeSource::Keyboard,
                    );
                } else {
                    Self::commit_binding(
                        runtime,
                        tree,
                        store,
                        id,
                        target,
                        chord,
                        ChangeSource::Keyboard,
                    );
                }
                true
            }
            InputEvent::KeyDown { repeat: true, .. } | InputEvent::KeyUp { .. } => {
                // Swallow auto-repeats and key-up from the activation key while armed so they never leak.
                true
            }
            InputEvent::PointerDown {
                id: pointer,
                button,
                ..
            } => {
                let label = format_pointer_button(*button);
                Self::commit_binding(runtime, tree, store, id, target, label, pointer.source());
                true
            }
            InputEvent::GamepadButton {
                button,
                pressed: true,
                repeat: false,
                ..
            } if button.is_gamepad() => {
                let label = format_gamepad_button(button);
                Self::commit_binding(
                    runtime,
                    tree,
                    store,
                    id,
                    target,
                    label,
                    ChangeSource::Gamepad,
                );
                true
            }
            InputEvent::GamepadButton { button, .. } if button.is_gamepad() => true,
            InputEvent::GamepadAxis {
                axis: axis @ (GamepadAxis::L2 | GamepadAxis::R2),
                value,
                ..
            } if *value >= 0.5 => {
                let label = SmolStr::new_inline(match axis {
                    GamepadAxis::L2 => "Gamepad(L2)",
                    GamepadAxis::R2 => "Gamepad(R2)",
                    _ => unreachable!(),
                });
                Self::commit_binding(
                    runtime,
                    tree,
                    store,
                    id,
                    target,
                    label,
                    ChangeSource::Gamepad,
                );
                true
            }
            InputEvent::Navigate {
                direction, device, ..
            } => {
                let label = format_nav_binding(*direction);
                Self::commit_binding(runtime, tree, store, id, target, label, device.source());
                true
            }
            _ => false,
        };
        if !consumed {
            return None;
        }
        if captured.is_none()
            && let Some((button, ButtonEdge::Press)) = edge
        {
            runtime.active.captured_presses.push(CapturedPress {
                surface,
                seat: seat_stamp,
                button,
            });
        }
        runtime.settle_logical_focus(tree);
        Some(InputResponse::default().with(|response| {
            response.consumed = true;
            response.cancel_claimed = matches!(event, InputEvent::Cancel { .. })
                || matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape);
            response.target = Some(target);
            response.seat = seat;
            response.pointer_device = pointer_device;
            response.verdict = InputRoutingVerdict::ControlDefault;
        }))
    }

    fn armed_state(runtime: &BaseRuntime, id: ControlId) -> Option<(NodeId, ArmedCapture)> {
        let control = runtime.controls.get(id)?;
        let Behavior::InputCapture(capture) = &control.behavior else {
            return None;
        };
        let armed = capture.armed?;
        let target = control.part(TRIGGER).unwrap_or(control.root);
        Some((target, armed))
    }

    fn disarm(runtime: &mut BaseRuntime, id: ControlId) -> Option<ArmedCapture> {
        let Behavior::InputCapture(capture) = &mut runtime.controls.get_mut(id)?.behavior else {
            return None;
        };
        capture.pending_chord = None;
        runtime.timed.remove(&id);
        let armed = capture.armed.take()?;
        if runtime.active.armed_captures.get(&armed.key()) == Some(&id) {
            runtime.active.armed_captures.remove(&armed.key());
        }
        Some(armed)
    }

    fn disarm_and_cancel(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        target: NodeId,
        source: ChangeSource,
    ) {
        let Some(armed) = Self::disarm(runtime, id) else {
            return;
        };
        let _ = runtime.emit_control_action(
            tree,
            id,
            EditOrigin {
                target,
                surface: armed.surface,
                seat: armed.seat(),
                source,
            },
            "cancel",
            None,
        );
        runtime.project(tree, id);
    }

    fn commit_binding(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        target: NodeId,
        binding: SmolStr,
        source: ChangeSource,
    ) {
        let Some(armed) = Self::disarm(runtime, id) else {
            return;
        };
        let _ = runtime.handle_with_reason(
            tree,
            store,
            armed.surface,
            ControlInput {
                target,
                source,
                seat: armed.seat(),
                event: ControlEvent::Commit(UiValue::Str(binding.as_str().into())),
            },
            ChangeReason::TriggerToggle,
        );
        runtime.project(tree, id);
    }

    fn arm(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> bool {
        let Some((trigger, writable)) = runtime.controls.get(id).map(|control| {
            (
                control.part(TRIGGER).unwrap_or(control.root),
                control.writable(),
            )
        }) else {
            return false;
        };
        if !writable
            || !capture_route_allowed(tree, surface, seat, trigger)
            || !ControlAdmission::Routed(surface, seat).allows(tree, trigger, Interaction::Edit)
        {
            return false;
        }
        let Some(trigger_occupant) = tree.occupant_id(trigger) else {
            return false;
        };
        let key = (surface, seat);
        if let Some(previous) = runtime.active.armed_captures.remove(&key)
            && previous != id
            && let Some((prev_target, prev_armed)) = Self::armed_state(runtime, previous)
            && prev_armed.key() == key
        {
            Self::disarm_and_cancel(
                runtime,
                tree,
                previous,
                prev_target,
                ChangeSource::Programmatic,
            );
        }
        if let Some((prev_target, prev_armed)) = Self::armed_state(runtime, id)
            && prev_armed.key() != key
        {
            Self::disarm_and_cancel(runtime, tree, id, prev_target, ChangeSource::Programmatic);
        }
        let _ = tree.set_focus_for_seat(surface, seat, trigger);
        let Some(control) = runtime.controls.get_mut(id) else {
            return false;
        };
        let Behavior::InputCapture(capture) = &mut control.behavior else {
            return false;
        };
        capture.pending_chord = None;
        runtime.timed.remove(&id);
        capture.armed = Some(ArmedCapture {
            surface,
            seat_stamp: tree.seat_stamp(seat),
            trigger: trigger_occupant,
        });
        runtime.active.armed_captures.insert(key, id);
        let _ = runtime.emit_control_action(
            tree,
            id,
            EditOrigin {
                target: trigger,
                surface,
                seat,
                source,
            },
            "arm",
            None,
        );
        runtime.project(tree, id);
        true
    }

    pub(in crate::runtime) fn arm_semantic(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
    ) -> bool {
        Self::arm(runtime, tree, id, surface, seat, ChangeSource::Programmatic)
    }

    pub(in crate::runtime) fn route(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        if input.cleanup_only {
            return false;
        }
        let arm_trigger = match input.event {
            InputEvent::Confirm { .. } => true,
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            } => input
                .tree
                .input_activation()
                .is_some_and(|target| within(input.tree, target, runtime.controls[id].root)),
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if matches!(
                stroke.key,
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space
            ) && !stroke.modifiers.shortcut()
                && !input.composing =>
            {
                true
            }
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } => {
                let control = &runtime.controls[id];
                let trigger = control.part(TRIGGER);
                input.tree.input_activation().is_some_and(|target| {
                    trigger.is_some_and(|node| within(input.tree, target, node))
                        || target == control.root
                })
            }
            _ => false,
        };
        if !arm_trigger {
            return false;
        }
        let seat = input.seat;
        let surface = input.surface;
        let source = input.source();
        Self::arm(runtime, input.tree, id, surface, seat, source)
    }

    pub(crate) fn advance(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        runtime
            .active
            .captured_presses
            .retain(|press| press.is_live(tree) && tree.window_has_focus(press.surface));
        let now = runtime.timed.now(tree);
        let retired: SmallVec<[_; 4]> = runtime
            .active
            .armed_captures
            .values()
            .filter_map(|&id| {
                let (target, armed) = Self::armed_state(runtime, id)?;
                let control = &runtime.controls[id];
                let expired = matches!(
                    &control.behavior,
                    Behavior::InputCapture(capture)
                        if capture
                            .pending_chord
                            .as_ref()
                            .is_some_and(|pending| now >= pending.deadline)
                );
                (expired || !control.writable() || !armed.is_live(tree, target, control.root))
                    .then_some((id, target))
            })
            .collect();
        for (id, target) in retired {
            Self::disarm_and_cancel(runtime, tree, id, target, ChangeSource::Programmatic);
        }
    }
}

fn capture_route_allowed(tree: &UiTree, surface: NodeId, seat: SeatId, target: NodeId) -> bool {
    tree.interaction_root(target) == surface
        && tree.window_has_focus(surface)
        && tree.input_route_policy_for_seat(surface, seat, target) != InputRoutePolicy::EngineOnly
}

fn format_key_chord(stroke: &fret_core::input::KeyStroke, allow_modifiers: bool) -> SmolStr {
    let modifiers = stroke.modifiers;
    let key = &stroke.key;
    let mut out = String::new();
    if allow_modifiers {
        if modifiers.ctrl {
            out.push_str("Ctrl+");
        }
        if modifiers.alt {
            out.push_str("Alt+");
        }
        if modifiers.shift {
            out.push_str("Shift+");
        }
        if modifiers.meta {
            out.push_str("Meta+");
        }
    }
    match key {
        KeyCode::Character(ch) => {
            out.push_str("Key(");
            out.push_str(&ch.to_uppercase());
            out.push(')');
        }
        KeyCode::Unidentified => {
            if let Some(key) = stroke.physical_key {
                out.push_str(&format!("PhysicalKey({})", key.0));
            }
        }
        KeyCode::Space => out.push_str("Space"),
        KeyCode::Enter => out.push_str("Enter"),
        KeyCode::Tab => out.push_str("Tab"),
        KeyCode::Backspace => out.push_str("Backspace"),
        KeyCode::Delete => out.push_str("Delete"),
        KeyCode::Home => out.push_str("Home"),
        KeyCode::End => out.push_str("End"),
        KeyCode::PageUp => out.push_str("PageUp"),
        KeyCode::PageDown => out.push_str("PageDown"),
        KeyCode::Arrow(dir) => out.push_str(format_nav_binding(*dir).as_str()),
        other => out.push_str(&format!("{other:?}")),
    }
    SmolStr::new(out)
}

fn format_gamepad_button(button: &KeyCode) -> SmolStr {
    SmolStr::new_inline(match button {
        KeyCode::GamepadSouth => "Gamepad(South)",
        KeyCode::GamepadEast => "Gamepad(East)",
        KeyCode::GamepadWest => "Gamepad(West)",
        KeyCode::GamepadNorth => "Gamepad(North)",
        KeyCode::GamepadL1 => "Gamepad(L1)",
        KeyCode::GamepadR1 => "Gamepad(R1)",
        KeyCode::GamepadL2 => "Gamepad(L2)",
        KeyCode::GamepadR2 => "Gamepad(R2)",
        KeyCode::GamepadStart => "Gamepad(Start)",
        KeyCode::GamepadSelect => "Gamepad(Select)",
        KeyCode::GamepadL3 => "Gamepad(L3)",
        KeyCode::GamepadR3 => "Gamepad(R3)",
        _ => "Gamepad(Button)",
    })
}

#[test]
fn input_capture_formats_navigation_buttons() {
    assert_eq!(format_pointer_button(PointerButton::Back), "Mouse(Back)");
    assert_eq!(
        format_pointer_button(PointerButton::Forward),
        "Mouse(Forward)"
    );
}

fn format_pointer_button(button: PointerButton) -> SmolStr {
    SmolStr::new_inline(match button {
        PointerButton::Primary => "Mouse(Primary)",
        PointerButton::Secondary => "Mouse(Secondary)",
        PointerButton::Middle => "Mouse(Middle)",
        PointerButton::Back => "Mouse(Back)",
        PointerButton::Forward => "Mouse(Forward)",
        PointerButton::Other(code) => return smol_str::format_smolstr!("Mouse(Other({code}))"),
    })
}

fn format_nav_binding(direction: NavDirection) -> SmolStr {
    SmolStr::new_inline(match direction {
        NavDirection::Up => "Nav(Up)",
        NavDirection::Down => "Nav(Down)",
        NavDirection::Left => "Nav(Left)",
        NavDirection::Right => "Nav(Right)",
        NavDirection::UpLeft => "Nav(UpLeft)",
        NavDirection::UpRight => "Nav(UpRight)",
        NavDirection::DownLeft => "Nav(DownLeft)",
        NavDirection::DownRight => "Nav(DownRight)",
    })
}

impl BaseRuntime {
    /// Reports whether an `input_capture` control is currently armed and waiting for a binding.
    pub fn input_capture_is_armed(&self, id: ControlId) -> bool {
        matches!(
            self.controls.get(id).map(|c| &c.behavior),
            Some(Behavior::InputCapture(capture)) if capture.is_armed()
        )
    }

    /// Returns the recorded first stroke when an armed multi-stroke `input_capture` is waiting
    /// for its second stroke.
    pub fn input_capture_pending_prefix(&self, id: ControlId) -> Option<&str> {
        match self.controls.get(id).map(|c| &c.behavior) {
            Some(Behavior::InputCapture(capture)) => capture.pending_prefix(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intercepted_release_only_retires_the_matching_keyboard_and_seat_stamp() {
        let mut runtime = BaseRuntime::default();
        let tree = UiTree::new();
        let seat = tree.seat_stamp(SeatId::PRIMARY);
        let surface = NodeId::default();
        let first = InputDeviceId(1);
        let second = InputDeviceId(2);
        let physical = Some(PhysicalKey(30));
        for device in [first, second] {
            runtime.active.captured_presses.push(CapturedPress {
                surface,
                seat,
                button: CapturedButton::Key(device, KeyCode::Character("1".into()), physical),
            });
        }
        let stroke = KeyStroke {
            physical_key: physical,
            ..KeyStroke::logical(KeyCode::Character("!".into()), Default::default())
        };
        runtime.cancel_captured_key_release_for_cleanup(surface, seat, first, &stroke);
        let [remaining] = runtime.active.captured_presses.as_slice() else {
            panic!("only the other keyboard should remain");
        };
        assert_eq!(
            remaining.button,
            CapturedButton::Key(second, KeyCode::Character("1".into()), physical)
        );
    }

    #[test]
    fn pointer_cancel_with_sequence_preserves_the_sibling_button() {
        let mut runtime = BaseRuntime::default();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let device = InputDeviceId::DEFAULT;
        let surface = NodeId::default();
        let pointer = PointerId::Mouse;
        let sequence = PhysicalSequenceId(1);
        let event = InputEvent::PointerCancel { id: pointer };
        for button in [PointerButton::Primary, PointerButton::Secondary] {
            runtime.active.captured_presses.push(CapturedPress {
                surface,
                seat: tree.seat_stamp(SeatId::PRIMARY),
                button: CapturedButton::Pointer(device, pointer, button, Some(sequence)),
            });
        }
        let key = PointerSequenceKey {
            device,
            pointer,
            button: PointerButton::Primary,
            sequence,
        };
        for sequence in [Some(key), None] {
            let context = tree.input_context(surface, &event, device, None);
            InputCapture::intercept_pre_dispatch(
                &mut runtime,
                &mut tree,
                &mut store,
                context,
                &event,
                sequence,
            );
            if sequence.is_some() {
                let [remaining] = runtime.active.captured_presses.as_slice() else {
                    panic!("only the other pointer button should remain");
                };
                assert_eq!(
                    remaining.button,
                    CapturedButton::Pointer(
                        device,
                        pointer,
                        PointerButton::Secondary,
                        Some(key.sequence)
                    )
                );
            } else {
                assert!(runtime.active.captured_presses.is_empty());
            }
        }
    }
}
