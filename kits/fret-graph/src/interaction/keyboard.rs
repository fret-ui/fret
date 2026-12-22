use fret_core::{InputDeviceId, NavDirection};
use smallvec::SmallVec;

use crate::GraphNode;

use super::{
    ConnectionGesture, ConnectionStart, ConnectionTarget, EdgeEnd, EditPhase, EditSession,
    GraphController, GraphEdit, GraphHit, GraphPoint, GraphSelectId, GraphTransaction,
    GraphValidator, KeyCode, Modifiers, MoveBaseline, PortDirection, PortRef, Rect, SeatId,
    TransactionId, TransactionSink, group_rect, node_rect, node_visible, port_anchor, submit_edit,
    world_to_screen,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct KeyboardOwner {
    pub(super) device: InputDeviceId,
    pub(super) seat: SeatId,
}

#[derive(Debug)]
pub(super) enum KeyboardEdit {
    Nudge {
        owner: KeyboardOwner,
        held: SmallVec<[NavDirection; 4]>,
        edit: EditSession<MoveBaseline, GraphPoint>,
    },
    Connect {
        owner: KeyboardOwner,
        gesture: Box<ConnectionGesture>,
    },
}

impl KeyboardEdit {
    fn owner(&self) -> KeyboardOwner {
        match self {
            Self::Nudge { owner, .. } | Self::Connect { owner, .. } => *owner,
        }
    }
}

impl GraphController {
    pub(super) fn handle_key<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        owner: KeyboardOwner,
        key: &KeyCode,
        modifiers: Modifiers,
        pressed: bool,
        validator: &dyn GraphValidator,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        // Releases must reach their original owner even during another seat's edit.
        let blocked = match (key, pressed) {
            (KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape, true) => {
                !self.blocked_until_release.insert((owner, key.clone()))
            }
            (KeyCode::Arrow(_), true) => self.blocked_until_release.contains(&(owner, key.clone())),
            (
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape | KeyCode::Arrow(_),
                false,
            ) => self.blocked_until_release.remove(&(owner, key.clone())),
            _ => false,
        };
        if blocked {
            return Ok(false);
        }
        if self
            .keyboard
            .as_ref()
            .is_some_and(|edit| edit.owner() != owner)
        {
            return Ok(false);
        }
        if pressed && *key == KeyCode::Escape {
            if modifiers.shortcut()
                || self
                    .routed_capture
                    .is_some_and(|capture| capture.owns_gesture(self))
                || self
                    .drag
                    .as_ref()
                    .is_some_and(|drag| drag.owner.seat != owner.seat)
                || self.view.captured_pointer().is_some() && self.pan_owner.seat != owner.seat
            {
                return Ok(false);
            }
            if self.cancel(None, sink)? {
                return Ok(true);
            }
            if self.selection.is_empty() {
                return Ok(false);
            }
            self.selection
                .area(owner.seat, &self.snapshot, std::iter::empty(), false);
            self.keyboard_ports.remove(&owner.seat);
            return Ok(true);
        }
        if let Some(KeyboardEdit::Nudge { .. }) = self.keyboard {
            return self.nudge(owner, key, modifiers, pressed, sink);
        }
        if pressed
            && !self.is_busy()
            && (modifiers.ctrl || modifiers.meta)
            && !modifiers.alt
            && !modifiers.shift
            && matches!(key, KeyCode::Character(label) if label.eq_ignore_ascii_case("a"))
        {
            let nodes = self
                .snapshot
                .nodes()
                .filter(|node| node_visible(&self.snapshot, node))
                .map(|node| GraphSelectId::Node(node.id));
            self.selection
                .area(owner.seat, &self.snapshot, nodes, false);
            self.keyboard_ports.remove(&owner.seat);
            return Ok(true);
        }
        if !pressed || modifiers.shortcut() {
            return Ok(false);
        }
        if let Some(KeyboardEdit::Connect { .. }) = self.keyboard {
            return match key {
                KeyCode::Tab => self.cycle_wire_target(modifiers.shift, validator, sink),
                KeyCode::Enter | KeyCode::NumpadEnter => {
                    let Some(KeyboardEdit::Connect { gesture, .. }) = self.keyboard.take() else {
                        return Ok(false);
                    };
                    self.finish_connection(gesture.edit, validator, sink)?;
                    Ok(true)
                }
                _ => Ok(false),
            };
        }
        if self.is_busy() {
            return Ok(false);
        }
        match key {
            KeyCode::Tab => Ok(self.cycle_node(owner.seat, modifiers.shift)),
            KeyCode::Arrow(_) => self.nudge(owner, key, modifiers, true, sink),
            KeyCode::Delete | KeyCode::Backspace => self.remove_selection(sink),
            KeyCode::Character(label) if matches!(label.as_str(), "+" | "=" | "-" | "0") => {
                let zoom = match label.as_str() {
                    "0" => 1.0,
                    "-" => self.view.zoom() / 1.25,
                    _ => self.view.zoom() * 1.25,
                };
                Ok(self.set_view(self.view.center(), zoom))
            }
            KeyCode::Character(label) if label.eq_ignore_ascii_case("f") => {
                Ok(self.frame(modifiers.shift))
            }
            KeyCode::Character(label) if matches!(label.as_str(), "[" | "]") => {
                Ok(self.cycle_source_port(owner.seat, label == "["))
            }
            KeyCode::Enter | KeyCode::NumpadEnter => self.start_keyboard_wire(owner, sink),
            _ => Ok(false),
        }
    }

    pub(super) fn cancel_keyboard<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        gesture: KeyboardEdit,
        sink: &mut S,
    ) -> Result<(), S::Rejection> {
        self.hover = GraphHit::Canvas;
        match gesture {
            KeyboardEdit::Nudge { owner, held, edit } => {
                self.blocked_until_release
                    .extend(held.into_iter().map(|dir| (owner, KeyCode::Arrow(dir))));
                self.cancel_move(edit, sink)
            }
            KeyboardEdit::Connect { gesture, .. } => Self::cancel_connection(gesture.edit, sink),
        }
    }

    pub(super) fn keyboard_connection_preview(&self) -> Option<&super::ConnectionPreview> {
        match &self.keyboard {
            Some(KeyboardEdit::Connect { gesture, .. }) => Some(&gesture.preview),
            _ => None,
        }
    }

    fn cycle_node(&mut self, seat: SeatId, back: bool) -> bool {
        let current = self.active_node_for_seat(seat).map(|node| node.id);
        let nodes = || {
            self.snapshot
                .nodes()
                .filter(|node| node_visible(&self.snapshot, node))
        };
        let next = if back {
            let mut order = nodes().rev();
            order.find(|node| current.is_none_or(|current| node.id < current))
        } else {
            nodes().find(|node| current.is_none_or(|current| node.id > current))
        };
        let Some(node) = next else {
            return false;
        };
        let (id, rect) = (node.id, node_rect(node));
        self.selection
            .click(seat, &self.snapshot, GraphSelectId::Node(id), false);
        self.keyboard_ports.remove(&seat);
        self.reveal(rect);
        true
    }

    fn reveal(&mut self, rect: Rect) {
        if self
            .pane_geometry()
            .rect(rect)
            .is_none_or(|pane_rect| pane_rect.bounds != pane_rect.clipped)
        {
            let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
            self.set_view([x + width * 0.5, y + height * 0.5], self.view.zoom());
        }
    }

    fn frame(&mut self, all: bool) -> bool {
        let bounds = {
            let mut selected = self.selection.iter().filter_map(|key| match key {
                GraphSelectId::Node(node) => self
                    .snapshot
                    .node(node)
                    .filter(|node| node_visible(&self.snapshot, node))
                    .map(node_rect),
                GraphSelectId::Group(group) => self.snapshot.group(group).map(group_rect),
                GraphSelectId::Edge(edge) => self.geometry.wire(edge).map(|wire| wire.bounds),
            });
            if !all && let Some(first) = selected.next() {
                selected.try_fold(first, Rect::bounding_union)
            } else {
                self.geometry.cached_content_bounds(&self.snapshot)
            }
        };
        let padding = f64::from(self.viewport.width.min(self.viewport.height) * 0.12).min(32.0);
        if let Some(bounds) = bounds.filter(|r| r.width > 0.0 && r.height > 0.0)
            && self.camera.profile().is_some()
        {
            return self.frame_bounds_with_motion(bounds, crate::ViewInsets::all(padding as f32));
        }
        if self.update_view(|view| view.fit_to_bounds(bounds, padding)) {
            self.camera.cancel();
            self.hover = GraphHit::Canvas;
            true
        } else {
            false
        }
    }

    fn nudge<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        owner: KeyboardOwner,
        key: &KeyCode,
        modifiers: Modifiers,
        pressed: bool,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let KeyCode::Arrow(direction) = *key else {
            return Ok(false);
        };
        let (axis, sign) = match direction {
            NavDirection::Left => (0, -1.0),
            NavDirection::Right => (0, 1.0),
            NavDirection::Up => (1, -1.0),
            NavDirection::Down => (1, 1.0),
            _ => return Ok(false),
        };
        if pressed && (modifiers.ctrl || modifiers.meta || modifiers.alt) {
            return Ok(false);
        }
        let (mut held, mut edit) = match self.keyboard.take() {
            Some(KeyboardEdit::Nudge { held, edit, .. }) => (held, edit),
            _ if pressed && self.selection.is_empty() => {
                let mut center = self.view.center();
                center[axis] += f64::from(sign) * 40.0 / self.view.zoom();
                return Ok(self.set_view(center, self.view.zoom()));
            }
            _ if pressed => {
                let Some(node) = self.selected_movable_nodes().min_by_key(|node| node.id) else {
                    return Ok(false);
                };
                let Some(baseline) = self.move_baseline(GraphSelectId::Node(node.id)) else {
                    return Ok(false);
                };
                let id = TransactionId::allocate();
                sink.apply(baseline.sample(id, EditPhase::Begin, [0.0; 2]))?;
                let mut edit = EditSession::default();
                edit.begin(id, baseline, [0.0; 2]);
                (SmallVec::new(), edit)
            }
            _ => return Ok(false),
        };
        if !pressed {
            let was_held = held.contains(&direction);
            held.retain(|dir| *dir != direction);
            if held.is_empty() {
                self.finish_move(edit, None, sink)?;
            } else {
                self.keyboard = Some(KeyboardEdit::Nudge { owner, held, edit });
            }
            return Ok(was_held);
        }
        if !held.contains(&direction) {
            held.push(direction);
        }
        if let EditSession::Active {
            tx,
            baseline,
            draft,
            ..
        } = &edit
        {
            let mut delta = *draft;
            delta[axis] += sign * if modifiers.shift { 1.0 } else { 10.0 };
            if delta != *draft && baseline.can_project(&self.snapshot, delta) {
                let id = *tx;
                if let Err(error) = sink.apply(baseline.sample(id, EditPhase::Live, delta)) {
                    let _ = self.cancel_keyboard(KeyboardEdit::Nudge { owner, held, edit }, sink);
                    return Err(error);
                }
                self.project_move(baseline, delta);
                edit.update_live(id, delta);
            }
        }
        self.keyboard = Some(KeyboardEdit::Nudge { owner, held, edit });
        Ok(true)
    }

    fn remove_selection<S: TransactionSink<GraphTransaction> + ?Sized>(
        &self,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let mut nodes: Vec<_> = self
            .selection
            .iter()
            .filter_map(|key| match key {
                GraphSelectId::Node(node)
                    if self.snapshot.node(node).is_some_and(|node| {
                        !node.flags.locked && node_visible(&self.snapshot, node)
                    }) =>
                {
                    Some(node)
                }
                _ => None,
            })
            .collect();
        nodes.sort_unstable();
        let edges: Vec<_> = self
            .snapshot
            .edges()
            .filter(|edge| {
                (self.selection.contains(GraphSelectId::Edge(edge.id))
                    && self.geometry.wire(edge.id).is_some())
                    || nodes.binary_search(&edge.from_node).is_ok()
                    || nodes.binary_search(&edge.to_node).is_ok()
            })
            .map(|edge| edge.id)
            .collect();
        if nodes.is_empty() && edges.is_empty() {
            return Ok(false);
        }
        submit_edit(GraphEdit::RemoveSelection { nodes, edges }, sink)?;
        Ok(true)
    }

    fn source_node(&self, seat: SeatId) -> Option<&crate::GraphNode> {
        let has_ports = |node: &&GraphNode| !node.collapsed && !node.ports.is_empty();
        self.active_node_for_seat(seat)
            .filter(|node| self.selection.contains(GraphSelectId::Node(node.id)))
            .filter(has_ports)
            .or_else(|| {
                self.selection
                    .iter()
                    .filter_map(|key| match key {
                        GraphSelectId::Node(id) => self.snapshot.node(id),
                        _ => None,
                    })
                    .filter(has_ports)
                    .filter(|node| node_visible(&self.snapshot, node))
                    .min_by_key(|node| node.id)
            })
    }

    fn cycle_source_port(&mut self, seat: SeatId, back: bool) -> bool {
        let Some(node) = self.source_node(seat) else {
            return false;
        };
        let len = node.ports.len();
        let focused = self
            .focused_port_for_seat(seat)
            .filter(|port| port.node == node.id)
            .and_then(|focused| node.ports.iter().position(|port| port.key == focused.port));
        let index = if back {
            focused
                .and_then(|index| index.checked_sub(1))
                .unwrap_or(len - 1)
        } else {
            focused.map_or(0, |index| (index + 1) % len)
        };
        self.keyboard_ports
            .insert(seat, PortRef::new(node.id, node.ports[index].key));
        true
    }

    fn start_keyboard_wire<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        owner: KeyboardOwner,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let Some(node) = self.source_node(owner.seat) else {
            return Ok(false);
        };
        let port = self
            .focused_port_for_seat(owner.seat)
            .filter(|focused| focused.node == node.id)
            .and_then(|focused| self.snapshot.port(focused))
            .or_else(|| {
                node.ports
                    .iter()
                    .find(|port| port.direction != PortDirection::Input)
            })
            .or_else(|| node.ports.first());
        let Some(port) = port else {
            return Ok(false);
        };
        let fixed = PortRef::new(node.id, port.key);
        let point = port_anchor(node, port).point;
        let start = ConnectionStart::new(fixed, port.direction);
        self.reveal(Rect::new(point[0] - 8.0, point[1] - 8.0, 16.0, 16.0));
        let position = world_to_screen(&self.view, point);
        let Some(gesture) = self.start_connection(position, start, sink)? else {
            return Ok(false);
        };
        self.keyboard_ports.insert(owner.seat, fixed);
        self.keyboard = Some(KeyboardEdit::Connect {
            owner,
            gesture: Box::new(gesture),
        });
        Ok(true)
    }

    fn cycle_wire_target<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        back: bool,
        validator: &dyn GraphValidator,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let Some(KeyboardEdit::Connect { owner, mut gesture }) = self.keyboard.take() else {
            return Ok(false);
        };
        if let Some(start) = gesture.edit.baseline() {
            let current = gesture.preview.target.as_ref().map(ConnectionTarget::port);
            let mut next = None;
            for node in self
                .snapshot
                .nodes()
                .filter(|node| !node.collapsed && node_visible(&self.snapshot, node))
            {
                for port in &node.ports {
                    let reference = PortRef::new(node.id, port.key);
                    let wrong_direction = match start.free_end {
                        EdgeEnd::From => port.direction == PortDirection::Input,
                        EdgeEnd::To => port.direction == PortDirection::Output,
                    };
                    if wrong_direction && !start.try_reverse {
                        continue;
                    }
                    let target = self.validate_target(start, reference, validator);
                    if !matches!(target, ConnectionTarget::Valid { .. }) {
                        continue;
                    }
                    let precedes = |left, right| if back { left > right } else { left < right };
                    if current.is_none_or(|key| precedes(key, reference))
                        && next
                            .as_ref()
                            .is_none_or(|(key, _, _)| precedes(reference, *key))
                    {
                        next = Some((reference, port_anchor(node, port).point, target));
                    }
                }
            }
            let Some((_, point, target)) = next else {
                Self::cancel_connection(gesture.edit, sink)?;
                return Ok(false);
            };
            self.reveal(Rect::new(point[0] - 8.0, point[1] - 8.0, 16.0, 16.0));
            if let Err(error) = self.publish_connection_target(
                &mut gesture,
                world_to_screen(&self.view, point),
                Some(target),
                sink,
            ) {
                let _ = Self::cancel_connection(gesture.edit, sink);
                return Err(error);
            }
        }
        self.keyboard = Some(KeyboardEdit::Connect { owner, gesture });
        Ok(true)
    }
}
