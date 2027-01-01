use crate::controls::ControlAdmission;
use fret_core::{
    PointerId,
    input::{CueTrigger, Modifiers, PointerButton},
};

use crate::{controls::pointer_lease::PointerLease, virtual_axis::VirtualRange};

use super::*;

#[derive(Debug)]
struct EnterState {
    composing: bool,
    repeat: bool,
    modifiers: Modifiers,
    fallback: EnterFallback,
    chip: bool,
    blocked: bool,
    highlighted: Option<usize>,
    create: Option<EnterDecision>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum EnterDecision {
    DeferToIme,
    ChipAction,
    NoOp,
    SelectHighlighted(usize),
    CreateItem,
    ImplicitCreate,
    AllowFormSubmit(EnterFallback),
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum EnterFallback {
    None,
    Open,
    CommitText,
    SubmitPalette,
}

#[derive(Copy, Clone)]
pub(in crate::runtime) struct CollectionEnter {
    id: ControlId,
    origin: EditOrigin,
    decision: EnterDecision,
}

impl CollectionEnter {
    pub(in crate::runtime) fn allows_form(self) -> bool {
        matches!(self.decision, EnterDecision::AllowFormSubmit(_))
    }
}

fn decide_enter(state: EnterState) -> EnterDecision {
    if state.composing {
        EnterDecision::DeferToIme
    } else if state.repeat
        || state.modifiers.shortcut()
        || state.modifiers.shift && state.fallback == EnterFallback::SubmitPalette
    {
        EnterDecision::NoOp
    } else if state.chip {
        EnterDecision::ChipAction
    } else if state.blocked {
        EnterDecision::NoOp
    } else if let Some(index) = state.highlighted {
        EnterDecision::SelectHighlighted(index)
    } else if let Some(create) = state.create {
        create
    } else {
        EnterDecision::AllowFormSubmit(state.fallback)
    }
}

#[test]
fn exhaustive_enter_precedence() {
    use EnterDecision::*;
    // Each successive bit outranks all lower bits combined.
    let table = [
        AllowFormSubmit(EnterFallback::None),
        CreateItem,
        SelectHighlighted(7),
        NoOp,
        ChipAction,
        DeferToIme,
    ];
    for bits in 0u32..32 {
        let state = EnterState {
            composing: bits & 16 != 0,
            modifiers: Modifiers::default(),
            repeat: false,
            fallback: EnterFallback::None,
            chip: bits & 8 != 0,
            blocked: bits & 4 != 0,
            highlighted: (bits & 2 != 0).then_some(7),
            create: (bits & 1 != 0).then_some(EnterDecision::CreateItem),
        };
        assert_eq!(
            decide_enter(state),
            table[(32 - bits.leading_zeros()) as usize],
            "{bits:05b}"
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectPressBinding {
    PendingOpen(TransactionId),
    Attached(fret_core::behaviors::OpeningId),
}

#[derive(Debug)]
pub(super) struct SelectPress {
    lease: PointerLease,
    trigger: OccupantId,
    seat: SeatId,
    binding: SelectPressBinding,
    origin: [f32; 2],
    dragged: bool,
}

#[derive(Debug)]
pub(super) enum CollectionOpenIntent {
    Typeahead {
        buffer: Typeahead,
        matched: Option<RowKey>,
    },
    Navigate(KeyCode),
}

enum CollectionTarget {
    Option(usize),
    Create,
}

impl Collection {
    pub(super) fn keys(&self) -> ControlKeys {
        if self.editable() {
            let edges = if self.open.presented
                && (self.palette() && self.authored_virtual && self.external
                    || self.create_row().is_some())
            {
                ControlKeys::EDGES
            } else {
                ControlKeys::empty()
            };
            return edges
                | ControlKeys::VERTICAL
                | ControlKeys::PAGE
                | ControlKeys::ENTER
                | ControlKeys::EDITING
                | ControlKeys::PRESERVE_SHIFT;
        }
        self.navigation_keys()
    }

    pub(super) fn navigation_keys(&self) -> ControlKeys {
        let mut keys =
            ControlKeys::VERTICAL | ControlKeys::EDGES | ControlKeys::PAGE | Typeahead::KEYS;
        if self.range_selection() && (!self.popup() || self.open.presented) {
            keys |= ControlKeys::SELECT_ALL;
        }
        keys
    }

    fn open_navigation_index(
        &self,
        tree: &UiTree,
        accepted: &UiValue,
        key: &KeyCode,
        seat: SeatId,
    ) -> Option<usize> {
        match key {
            KeyCode::Arrow(NavDirection::Up) if self.selected_index(tree, accepted).is_none() => {
                self.navigate(tree, None, &KeyCode::End)
            }
            KeyCode::Arrow(_) => self.active,
            _ => self.move_active(tree, accepted, key, seat),
        }
    }

    fn navigation_target(
        &self,
        tree: &UiTree,
        accepted: &UiValue,
        key: &KeyCode,
        seat: SeatId,
        opening: bool,
    ) -> Option<CollectionTarget> {
        let create = self.create_row().is_some();
        let from_create = self.create_is_active(tree, seat);
        let forward = matches!(key, KeyCode::Arrow(NavDirection::Down) | KeyCode::PageDown);
        if create && (matches!(key, KeyCode::End) || from_create && forward) {
            return Some(CollectionTarget::Create);
        }
        let next =
            if from_create && matches!(key, KeyCode::Arrow(NavDirection::Up) | KeyCode::PageUp) {
                self.navigate(tree, None, &KeyCode::End)
            } else if opening {
                self.open_navigation_index(tree, accepted, key, seat)
            } else {
                self.move_active(tree, accepted, key, seat).or_else(|| {
                    (self.kind == ControlKind::Autocomplete && matches!(key, KeyCode::Arrow(_)))
                        .then_some(self.active)
                        .flatten()
                        .filter(|&index| self.enabled_live(tree, index))
                })
            };
        next.map(CollectionTarget::Option).or_else(|| {
            (create && (forward || from_create || self.initial_active(tree).is_none()))
                .then_some(CollectionTarget::Create)
        })
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn activate_collection(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        semantic: bool,
        modifiers: Modifiers,
    ) -> crate::SemanticDispatch {
        let mut consumed_activate = false;
        let edit_key = self.activate_collection_inner(
            tree,
            store,
            id,
            origin,
            (semantic, modifiers),
            &mut consumed_activate,
        );
        crate::SemanticDispatch {
            handled: consumed_activate || edit_key.is_some(),
            edit_key,
            consumed_activate,
        }
    }

    fn activate_collection_inner(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        (semantic, modifiers): (bool, Modifiers),
        consumed_activate: &mut bool,
    ) -> Option<EditKey> {
        let EditOrigin {
            surface,
            seat,
            target,
            source,
        } = origin;
        let control = self.state(id)?;
        let collection = self.collection(id)?;
        if self
            .part_owner(target)
            .is_some_and(|part| part.part == CHIP_REMOVE)
        {
            let key = collection.chip_keys.get(&target)?.clone();
            return self.remove_combobox_key(tree, store, id, origin, &key);
        }
        let click = |tree: &mut UiTree| {
            tree.with_input_origin(surface, seat, |tree| {
                tree.trigger_for_seat(target, &fret_core::input::EventKind::Click, source, seat)
            })
        };
        let is_wrapper = collection.palette() && Collection::is_display_contents(tree, target);
        if collection.parts.close == Some(target) && collection.open.presented {
            if !is_wrapper && (semantic || tree.input_activation() != Some(target)) {
                *consumed_activate = click(tree);
            } else if is_wrapper {
                *consumed_activate = true;
            }
            self.close_collection(tree, store, id, source);
            return self.collection_event_key(id, seat);
        }
        if collection.parts.clear == Some(target) {
            if semantic || tree.input_activation() != Some(target) {
                *consumed_activate = click(tree);
            }
            return self.clear_collection_selection(tree, store, id, origin);
        }
        let trigger = collection.parts.trigger == Some(target);
        let opener = trigger || collection.parts.input == Some(target);
        let dismiss = (trigger
            || opener && !collection.palette() && source == ChangeSource::Programmatic)
            && collection.open.presented
            && (collection.editable()
                || !matches!(source, ChangeSource::Keyboard | ChangeSource::Gamepad));
        if dismiss || opener && !collection.open.presented {
            if dismiss {
                if semantic && trigger && !is_wrapper {
                    *consumed_activate = click(tree);
                } else if is_wrapper {
                    *consumed_activate = true;
                }
                self.close_collection(tree, store, id, source);
            } else {
                let opened = self.request_collection_open(tree, surface, id, seat, source);
                if trigger && !is_wrapper {
                    *consumed_activate = click(tree);
                } else if is_wrapper && opened {
                    *consumed_activate = true;
                }
                if !opened && !*consumed_activate {
                    return None;
                }
            }
            return self.collection_event_key(id, seat);
        }
        if collection.popup() && !collection.open.presented {
            return None;
        }
        if collection.blocked() || collection.composing(tree) {
            return None;
        }
        let submit_editor = Some(target) == collection.editor_owner(control)
            && (!collection.editable() || source == ChangeSource::Gamepad);
        if collection.parts.create_option == Some(target)
            || submit_editor && collection.create_is_active(tree, seat)
        {
            let edit = self.activate_create(tree, id, origin);
            *consumed_activate = edit.is_some();
            return edit;
        }
        if submit_editor
            && collection.kind == ControlKind::Autocomplete
            && !collection.explicit_highlight
        {
            return self.submit_autocomplete_text(tree, store, id, origin);
        }
        let index = match collection.row_nodes.get(&target).copied() {
            Some(index) if collection.bound_node(tree, index) == Some(target) => index,
            None if submit_editor
                && collection
                    .pending_focus_index_for_seat(tree, seat)
                    .is_none() =>
            {
                let index = collection.activation_index(tree, &control.accepted, seat)?;
                if collection.external && collection.bound_node(tree, index).is_none() {
                    return None;
                }
                index
            }
            _ => return None,
        };
        let choice = if (!semantic || source != ChangeSource::Programmatic)
            && modifiers.shift
            && collection.range_selection()
        {
            OptionChoice::Extend {
                fallback_anchor: None,
            }
        } else if collection.click_replaces
            && !semantic
            && matches!(
                source,
                ChangeSource::Mouse | ChangeSource::Touch | ChangeSource::Pen | ChangeSource::Ray3D
            )
            && !modifiers.ctrl
            && !modifiers.meta
        {
            OptionChoice::Replace
        } else {
            OptionChoice::Toggle
        };
        let palette = collection.palette();
        let direct_option = collection.bound_node(tree, index) == Some(target);
        if semantic && !palette && direct_option && collection.enabled_live(tree, index) {
            *consumed_activate = click(tree);
        }
        let edit =
            self.choose_collection_item(tree, store, (surface, seat, source), id, index, choice);
        if palette && direct_option && edit.is_some() {
            *consumed_activate = true;
        }
        edit
    }

    pub(super) fn collection_event_key(&self, id: ControlId, seat: SeatId) -> Option<EditKey> {
        Some(EditKey::new(
            id,
            self.state(id)?.generation,
            seat,
            TransactionId::allocate().0,
        ))
    }

    fn begin_select_press(
        &mut self,
        input: &mut RoutedInput<'_>,
        pointer: PointerId,
        origin: [f32; 2],
    ) -> bool {
        let device = input.pointer_device;
        if input.cleanup_only
            || !input.physical_pointer
            || input.composing
            || !origin.into_iter().all(f32::is_finite)
            || !input
                .tree
                .pointer_hover_eligible_for_device(device, pointer)
        {
            return false;
        }
        let Some((id, trigger)) = input
            .target
            .and_then(|target| self.target(input.tree, target))
        else {
            return false;
        };
        let Some(content) = self
            .collection(id)
            .filter(|collection| {
                collection.kind == ControlKind::Select
                    && collection.parts.trigger == Some(trigger)
                    && !collection.open.presented
            })
            .and_then(|collection| collection.content)
        else {
            return false;
        };
        let route = input.pointer_route();
        let seat = input.seat;
        let source = input.source();
        if !ControlAdmission::Routed(input.surface, seat).allows(
            input.tree,
            trigger,
            Interaction::Activate,
        ) {
            return false;
        }
        let Some(trigger_occupant) = input.tree.occupant_id(trigger) else {
            return false;
        };
        let Some(mut lease) = PointerLease::new_pointer_with_button(
            input.tree,
            route,
            trigger,
            PointerButton::Primary,
        ) else {
            return false;
        };
        if !lease.claim_pointer_pressed(input.tree, true) {
            return false;
        }
        self.resume_collection_hover(id);
        let modifiers = input.modifiers();
        let result = self.activate_collection(
            input.tree,
            input.store,
            id,
            EditOrigin {
                target: trigger,
                surface: input.surface,
                seat,
                source,
            },
            false,
            modifiers,
        );
        let binding = if !result.handled {
            None
        } else if self
            .collection(id)
            .is_some_and(|collection| collection.open.presented && collection.opening_seat == seat)
        {
            self.floating
                .opening(input.tree, content)
                .filter(|_| lease.transfer_capture_preserving_press(input.tree, content))
                .map(SelectPressBinding::Attached)
        } else if lease.has_capture(input.tree) {
            self.collection(id)
                .and_then(|collection| collection.open_request.as_ref())
                .filter(|request| {
                    request.open
                        && request.origin.seat() == seat
                        && request.origin.is_on_surface(input.surface)
                        && request.origin.target == trigger_occupant
                })
                .map(|request| SelectPressBinding::PendingOpen(request.origin.key))
        } else {
            None
        };
        if let Some(binding) = binding {
            let collection = self.collection_mut(id).expect("select exists");
            collection.clear_select_press(input.tree);
            collection.select_press = Some(SelectPress {
                lease,
                trigger: trigger_occupant,
                seat,
                binding,
                origin,
                dragged: false,
            });
            if !self.floating.select_presses.contains(&id) {
                self.floating.select_presses.push(id);
            }
        } else {
            lease.release(input.tree);
        }
        true
    }

    fn route_select_press(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let route = input.pointer_route();
        if input.event.pointer_id().is_none() {
            let mut idx = 0;
            while idx < self.floating.select_presses.len() {
                let id = self.floating.select_presses[idx];
                let should_clear = self
                    .collection(id)
                    .and_then(|collection| collection.select_press.as_ref())
                    .is_none_or(|press| press.lease.matches_cancel(route));
                if should_clear {
                    if let Some(collection) = self.collection_mut(id) {
                        collection.clear_select_press(input.tree);
                    }
                    self.floating.select_presses.remove(idx);
                } else {
                    idx += 1;
                }
            }
            return false;
        }
        if let InputEvent::PointerDown {
            id,
            point,
            button: PointerButton::Primary,
        } = *input.event
        {
            return self.begin_select_press(input, id, point);
        }
        let Some(capture) = input.capture_before else {
            return false;
        };
        let Some(owner) = self.part_owner(capture.target()) else {
            return false;
        };
        let id = owner.control;
        let current_opening = self
            .collection(id)
            .and_then(|collection| collection.content)
            .and_then(|content| self.floating.opening(input.tree, content));
        let Some(collection) = self.collection_mut(id) else {
            return false;
        };
        let Some(press) = collection.select_press.as_ref() else {
            return false;
        };
        let lease = press.lease;
        if (collection.content != Some(capture.target())
            && collection.parts.trigger != Some(capture.target()))
            || lease.owner().node() != capture.target()
            || !lease.matches_input(route)
            || lease.is_stale_termination(input.tree, route)
        {
            return false;
        }
        let binding_live = collection.select_press_binding_live(input.tree, current_opening);
        if lease.matches_cancel(route) || !lease.is_pointer_live(input.tree) || !binding_live {
            collection.clear_select_press(input.tree);
            self.floating.select_presses.retain(|other| *other != id);
            return true;
        }
        let press = collection
            .select_press
            .as_mut()
            .expect("active select press");
        let attached = matches!(press.binding, SelectPressBinding::Attached(_));
        let (point, release) = match *input.event {
            InputEvent::PointerMove { point, .. }
                if !input.cleanup_only
                    && input.physical_pointer
                    && input.target == Some(capture.target()) =>
            {
                if !lease.has_capture(input.tree) {
                    collection.clear_select_press(input.tree);
                    self.floating.select_presses.retain(|other| *other != id);
                    return false;
                }
                let was_dragged = press.dragged;
                press.dragged |=
                    (point[0] - press.origin[0]).hypot(point[1] - press.origin[1]) >= 5.0;
                if !was_dragged && press.dragged {
                    lease.clear_visual_press(input.tree);
                }
                if !attached {
                    return true;
                }
                (point, false)
            }
            InputEvent::PointerUp {
                point,
                button: PointerButton::Primary,
                ..
            } => {
                let press = collection.select_press.take().expect("active select press");
                self.floating.select_presses.retain(|other| *other != id);
                let moved = press.dragged
                    || (point[0] - press.origin[0]).hypot(point[1] - press.origin[1]) >= 5.0;
                if !attached
                    || !lease.accepts_release(route, Some(capture), capture.target())
                    || !moved
                {
                    return true;
                }
                (point, true)
            }
            _ => return false,
        };
        let seat = input.seat;
        let Some((option, index)) = self.select_drag_option(input, id, point) else {
            return true;
        };
        if release {
            let source = input.source();
            let modifiers = input.modifiers();
            let _ = input
                .tree
                .emit_cue(option, CueTrigger::Click, source, seat, point);
            self.activate_collection(
                input.tree,
                input.store,
                id,
                EditOrigin {
                    target: option,
                    surface: input.surface,
                    seat,
                    source,
                },
                true,
                modifiers,
            );
        } else {
            self.highlight(input.tree, input.surface, id, index, seat, false);
        }
        true
    }

    fn select_drag_option(
        &self,
        input: &RoutedInput<'_>,
        id: ControlId,
        point: [f32; 2],
    ) -> Option<(NodeId, usize)> {
        let hit = input.hit_at(point)?;
        let (owner, option) = self.target(input.tree, hit)?;
        let collection = self.collection(id)?;
        let index = *collection.row_nodes.get(&option)?;
        (owner == id
            && collection.position(index).is_some()
            && collection.bound_node(input.tree, index) == Some(option)
            && collection.enabled_live(input.tree, index)
            && ControlAdmission::Routed(input.surface, input.seat).allows(
                input.tree,
                option,
                Interaction::Activate,
            )
            && input.hit_filter.is_none_or(|filter| {
                input
                    .tree
                    .layout_point(option, point)
                    .zip(input.tree.bounds(option))
                    .is_some_and(|(point, bounds)| {
                        filter(option, [point[0] - bounds.x, point[1] - bounds.y])
                    })
            }))
        .then_some((option, index))
    }

    pub(in crate::runtime) fn collection_enter(
        &self,
        input: &RoutedInput<'_>,
    ) -> Option<CollectionEnter> {
        let InputEvent::KeyDown { stroke, repeat } = input.event else {
            return None;
        };
        if !matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter) {
            return None;
        }
        let (id, target) = self.target(input.tree, input.before?)?;
        let collection = self.collection(id)?;
        if !collection.editable() || collection.editor_owner(&self.controls[id]) != Some(target) {
            return None;
        }
        let fallback = match collection.kind {
            ControlKind::Combobox if !collection.open.presented => EnterFallback::Open,
            ControlKind::Autocomplete if !collection.explicit_highlight => {
                EnterFallback::CommitText
            }
            ControlKind::CommandPalette => EnterFallback::SubmitPalette,
            _ => EnterFallback::None,
        };
        let origin = EditOrigin {
            target,
            surface: input.surface,
            seat: input.seat,
            source: input.source(),
        };
        let index =
            collection.activation_index(input.tree, self.controls[id].accepted_value(), input.seat);
        let create_highlighted = collection.create_is_active(input.tree, input.seat);
        let decision = decide_enter(EnterState {
            repeat: *repeat,
            modifiers: stroke.modifiers,
            fallback,
            composing: input.composing || collection.composing(input.tree),
            chip: collection.active_chip(input.tree).is_some(),
            blocked: collection.blocked()
                || input.tree.semantic_flags(target).contains(F::SECRET)
                || !ControlAdmission::Routed(input.surface, input.seat).allows(
                    input.tree,
                    target,
                    Interaction::Focus,
                )
                || (input.target != Some(target) && input.tree.input_control_key() != Some(target))
                || collection
                    .pending_focus_index_for_seat(input.tree, input.seat)
                    .is_some(),
            highlighted: index.filter(|_| {
                !create_highlighted
                    && collection.open.presented
                    && (collection.palette()
                        || collection.selection_writable(input.tree, &self.controls[id]))
                    && (collection.kind != ControlKind::Autocomplete
                        || collection.explicit_highlight)
            }),
            create: if create_highlighted || index.is_none() {
                if self.create_origin(input.tree, id, origin).is_some() {
                    Some(EnterDecision::CreateItem)
                } else if collection.implicit_create_query().is_some()
                    && self.control_action_route(id, target, CREATE).is_some()
                    && ControlAdmission::Routed(input.surface, input.seat).allows(
                        input.tree,
                        target,
                        Interaction::Edit,
                    )
                {
                    Some(EnterDecision::ImplicitCreate)
                } else {
                    None
                }
            } else {
                None
            },
        });
        Some(CollectionEnter {
            id,
            origin,
            decision,
        })
    }

    pub(in crate::runtime) fn execute_collection_enter(
        &mut self,
        input: &mut RoutedInput<'_>,
        enter: CollectionEnter,
    ) -> bool {
        let CollectionEnter {
            id,
            origin,
            decision,
        } = enter;
        let EditOrigin {
            surface,
            seat,
            source,
            target,
        } = origin;
        match decision {
            EnterDecision::NoOp | EnterDecision::ChipAction | EnterDecision::DeferToIme => {}
            EnterDecision::SelectHighlighted(index) => {
                self.choose_collection_item(
                    input.tree,
                    input.store,
                    (surface, seat, source),
                    id,
                    index,
                    OptionChoice::Toggle,
                );
            }
            EnterDecision::CreateItem => {
                self.activate_create(input.tree, id, origin);
            }
            EnterDecision::ImplicitCreate => {
                let Some(query) = self
                    .collection(id)
                    .and_then(Collection::implicit_create_query)
                else {
                    return false;
                };
                self.emit_control_action(
                    input.tree,
                    id,
                    origin,
                    CREATE,
                    Some(UiValue::from(query)),
                );
            }
            EnterDecision::AllowFormSubmit(fallback) => match fallback {
                EnterFallback::None => return false,
                EnterFallback::Open => {
                    return self.request_collection_open(input.tree, surface, id, seat, source);
                }
                EnterFallback::CommitText => {
                    return self
                        .submit_autocomplete_text(input.tree, input.store, id, origin)
                        .is_some();
                }
                EnterFallback::SubmitPalette => {
                    let _ = input
                        .tree
                        .trigger_for_seat(target, &EventKind::Submit, source, seat);
                }
            },
        }
        true
    }

    fn project_chip_navigation(&self, tree: &mut UiTree, id: ControlId) {
        if let (Some(projector), Some(collection)) = (&self.projector, self.collection(id)) {
            collection.project_chip_navigation(projector, tree, &self.controls[id]);
        }
    }

    fn clear_chip_cursor(&mut self, tree: &mut UiTree, id: ControlId) {
        if let Some(collection) = self.collection_mut(id)
            && collection.parts.chip_cursor.take().is_some()
        {
            self.project_chip_navigation(tree, id);
        }
    }

    // The input remains the sole tab stop. Publish the roving chip through its active descendant.
    fn route_chip_key(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        target: NodeId,
    ) -> bool {
        let Some(collection) = self.collection(id) else {
            return false;
        };
        let seat = input.seat;
        let control = &self.controls[id];
        let active = collection
            .parts
            .chip_cursor
            .as_ref()
            .filter(|(owner, _)| *owner == seat)
            .filter(|_| collection.active_chip(input.tree).is_some())
            .map(|(_, key)| key);
        let key = match input.event {
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if stroke.modifiers.without_locks() == Modifiers::default() => Some(&stroke.key),
            _ => None,
        };
        let at_start = input.before == Some(target) && input.editor_at_start;
        let backspace = matches!(key, Some(KeyCode::Backspace))
            && collection.inline_input_value.is_empty()
            && at_start;
        let remove = backspace
            || active.is_some() && matches!(key, Some(KeyCode::Backspace | KeyCode::Delete));
        let flow = input.tree.parent(target).unwrap_or(target);
        let (previous, next) = if input.tree.resolved_layout_direction(flow).is_rtl() {
            (NavDirection::Right, NavDirection::Left)
        } else {
            (NavDirection::Left, NavDirection::Right)
        };
        let backward = matches!(key, Some(KeyCode::Arrow(dir)) if *dir == previous)
            && (active.is_some() || at_start);
        let forward = active.is_some() && matches!(key, Some(KeyCode::Arrow(dir)) if *dir == next);
        if !(backward || forward || remove) {
            if active.is_some()
                && matches!(
                    input.event,
                    InputEvent::KeyDown { .. }
                        | InputEvent::TextCommit(_)
                        | InputEvent::PointerDown { .. }
                )
            {
                self.clear_chip_cursor(input.tree, id);
            }
            return false;
        }
        if !collection.parts.authored_chips || control.accepted_value().as_list().is_none() {
            return false;
        }
        // The accepted order is already typed. Borrow it through the entire scan.
        let mut mounted = collection
            .chip_order
            .iter()
            .filter(|key| collection.mounted_chip(input.tree, key).is_some());
        let next = if let Some(current) = active {
            if remove {
                Some(current)
            } else if forward {
                mounted.find(|&key| key == current);
                mounted.next()
            } else {
                mounted
                    .take_while(|&key| key != current)
                    .last()
                    .or(Some(current))
            }
        } else if remove {
            mounted.rfind(|key| collection.removable(input.tree, key))
        } else {
            mounted.next_back()
        }
        .cloned();
        if remove {
            let Some(chip) = next else {
                return false;
            };
            return self
                .remove_combobox_key(
                    input.tree,
                    input.store,
                    id,
                    EditOrigin {
                        target,
                        surface: input.surface,
                        seat,
                        source: input.source(),
                    },
                    &chip,
                )
                .is_some();
        }
        if next.is_none() && active.is_none() {
            return false;
        }
        self.collection_mut(id)
            .expect("collection exists")
            .parts
            .chip_cursor = next.map(|key| (seat, key));
        self.project_chip_navigation(input.tree, id);
        true
    }

    pub(in crate::runtime) fn route_collection(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let seat = input.seat;
        if matches!(input.event, InputEvent::WindowFocus(false)) {
            let blurred: SmallVec<[ControlId; 2]> = input
                .tree
                .focused_seats()
                .filter_map(|(_, node)| self.target(input.tree, node).map(|(id, _)| id))
                .collect();
            for id in blurred {
                if let Some(collection) = self.collection_mut(id) {
                    collection.open_request.take_if(|request| {
                        request.origin.is_on_surface(input.surface) && request.has_typeahead()
                    });
                }
            }
        }
        for focus in [input.before, input.tree.focused_for_seat(seat)]
            .into_iter()
            .flatten()
        {
            let Some((id, _)) = self.target(input.tree, focus) else {
                continue;
            };
            let Some(collection) = self.collection(id) else {
                continue;
            };
            let control = &self.controls[id];
            let focused = input.tree.focused_for_seat(seat);
            if collection.parts.chip_cursor.is_some() && focused != collection.parts.input {
                self.clear_chip_cursor(input.tree, id);
            } else if !collection.popup() {
                let entered = focused.is_some_and(|node| within(input.tree, node, control.root));
                if entered && collection.focus_seat.is_none() {
                    let collection = self.collection_mut(id).expect("collection exists");
                    collection.focus_seat = Some(seat);
                    self.project(input.tree, id);
                } else if !entered && input.before == Some(focus) {
                    let owner = control.root;
                    let collection = self.collection_mut(id).expect("collection exists");
                    collection.leave_focus(input.tree, owner, seat);
                    self.project(input.tree, id);
                }
            }
        }
        if self.route_select_press(input) {
            return true;
        }
        if let Some((id, _)) = input
            .before
            .and_then(|target| self.target(input.tree, target))
            && let Some(collection) = self.collection_mut(id)
            && collection.focus.get(seat).is_some()
            && collection
                .pending_focus_index_for_seat(input.tree, seat)
                .is_none()
        {
            collection.focus.cancel(seat);
        }
        if input.cleanup_only {
            return false;
        }
        if let Some(scroll) = input.event.scroll_delta()
            && !matches!(input.event, InputEvent::Wheel { modifiers, .. }
                | InputEvent::TrackpadScroll { modifiers, .. } if modifiers.ctrl)
            && let Some((id, _)) = input
                .target
                .and_then(|target| self.target(input.tree, target))
            && let Some(collection) = self
                .collection_mut(id)
                .filter(|collection| collection.registered_palette() && collection.open.presented)
            && let Some(content) = collection.content
            && input.target.is_some_and(|target| {
                within(
                    input.tree,
                    target,
                    collection.parts.results.unwrap_or(content),
                )
            })
        {
            return self.scroll_command_results(input.tree, id, scroll[1]);
        }
        let pointer = matches!(
            input.event,
            InputEvent::PointerDown { .. } | InputEvent::PointerMove { .. }
        );
        let target = if pointer { input.target } else { input.before };
        let Some((id, target)) = target.and_then(|target| self.target(input.tree, target)) else {
            return false;
        };
        if self.collection(id).is_none() || input.tree.kind(target).is_none() {
            return false;
        }
        if let InputEvent::PointerMove {
            id: pointer,
            point,
            delta,
        } = *input.event
        {
            if !input.physical_pointer
                || input.composing
                || matches!(pointer, fret_core::PointerId::Touch(_))
            {
                return false;
            }
            let resumed_hover = if let Some(motion) = self
                .collection_mut(id)
                .and_then(|collection| collection.keyboard_hover.as_mut())
            {
                if delta.iter().all(|component| component.is_finite()) {
                    motion[0] += delta[0];
                    motion[1] += delta[1];
                }
                if motion[0].hypot(motion[1]) <= 1.0 {
                    return false;
                }
                if input.tree.pointer_hover_eligible(pointer) {
                    self.resume_collection_hover(id);
                }
                true
            } else {
                false
            };
            let Some(collection) = self.collection(id) else {
                return false;
            };
            let hovered =
                input
                    .tree
                    .pointer_hovers_for_device(input.pointer_device, pointer, target)
                    || resumed_hover
                        && input
                            .hit_at(point)
                            .and_then(|hit| self.target(input.tree, hit))
                            == Some((id, target));
            if !hovered || collection.popup() && !collection.open.presented {
                return false;
            }
            if collection
                .parts
                .create_option
                .is_some_and(|row| within(input.tree, target, row))
                && collection.create_row().is_some()
            {
                self.highlight_create(input.tree, input.surface, id, seat, false);
            } else if let Some(index) = successors(Some(target), |&node| input.tree.parent(node))
                .take_while(|node| *node != self.controls[id].root)
                .find_map(|node| {
                    collection
                        .row_nodes
                        .get(&node)
                        .copied()
                        .filter(|&index| collection.bound_node(input.tree, index) == Some(node))
                })
                && (collection.active != Some(index) || collection.create.active_seat.is_some())
                && collection.position(index).is_some()
                && collection.enabled_live(input.tree, index)
            {
                self.highlight(input.tree, input.surface, id, index, seat, false);
            }
            return false;
        }
        if matches!(input.event, InputEvent::PointerDown { .. }) {
            self.resume_collection_hover(id);
        }
        let Some(collection) = self.collection(id) else {
            return false;
        };
        if let Some(editor) = collection.inline_editor
            && input.before == Some(editor)
        {
            if !input.composing
                && input.tree.marked_range_utf16(editor).is_none()
                && matches!(
                    input.key(),
                    Some(KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape)
                )
            {
                if matches!(input.key(), Some(KeyCode::Escape)) {
                    let _ = input.tree.cancel_text_editing(editor);
                }
                return input
                    .tree
                    .set_focus_for_seat(input.surface, seat, self.controls[id].root);
            }
            return false;
        }
        let editor = Some(target) == collection.editor_owner(&self.controls[id]);
        let trigger = collection.parts.trigger == Some(target);
        if !editor && !trigger {
            return false;
        }
        let editable = editor && collection.editable();
        let palette = collection.palette();
        if palette
            && collection.open.presented
            && matches!(input.key(), Some(KeyCode::Escape))
            && !input.composing
            && !collection.composing(input.tree)
        {
            if collection.has_parent_page {
                self.emit_control_action(
                    input.tree,
                    id,
                    EditOrigin {
                        target,
                        surface: input.surface,
                        seat,
                        source: input.source(),
                    },
                    "back",
                    None,
                );
                return true;
            }
            if collection.embedded {
                self.close_collection(input.tree, input.store, id, input.source());
                return true;
            }
        }
        if palette
            && editable
            && collection.open.presented
            && collection.has_parent_page
            && !input.composing
            && !collection.composing(input.tree)
            && collection.inline_input_value.is_empty()
            && input.editor_at_start
            && matches!(
                input.event,
                InputEvent::KeyDown {
                    stroke,
                    repeat: false,
                } if stroke.key == KeyCode::Backspace
                    && stroke.modifiers.without_locks() == Modifiers::default()
            )
        {
            self.emit_control_action(
                input.tree,
                id,
                EditOrigin {
                    target,
                    surface: input.surface,
                    seat,
                    source: input.source(),
                },
                "back",
                None,
            );
            return true;
        }
        if editable && input.tree.semantic_flags(target).contains(F::SECRET) {
            return false;
        }
        if input.composing || input.tree.marked_range_utf16(target).is_some() {
            if editable
                && matches!(input.event, InputEvent::TextCommit(_))
                && input.tree.marked_range_utf16(target).is_none()
            {
                let changed = self.update_collection_query(input, id, target);
                self.clear_chip_cursor(input.tree, id);
                return changed;
            }
            if editable {
                if matches!(input.key(), Some(KeyCode::Escape))
                    && input.tree.marked_range_utf16(target).is_none()
                {
                    self.sync_collection_editor_text(input.tree, id, target);
                } else {
                    self.read_collection_editor(input.tree, id, target, QueryUpdate::Preedit);
                    self.clear_chip_cursor(input.tree, id);
                }
                // Empty preedit can precede a same-batch commit. Wait for publication
                // before announcing the outcome of the previous query.
                if input.composing && input.tree.marked_range_utf16(target).is_none() {
                    self.queue_collection_ime_announcement(input.tree, id, target);
                }
                self.project(input.tree, id);
            }
            return false;
        }
        if input.target != Some(target) && input.tree.input_control_key() != Some(target) {
            return false;
        }
        if !ControlAdmission::Routed(input.surface, seat).allows(
            input.tree,
            target,
            Interaction::Focus,
        ) {
            return false;
        }
        let multi = collection.multi_combobox();
        if editable
            && matches!(
                input.event,
                InputEvent::TextCommit(_) | InputEvent::KeyDown { .. }
            )
        {
            self.update_collection_query(input, id, target);
        }
        if editable && multi && self.route_chip_key(input, id, target) {
            return true;
        }
        if matches!(
            input.event,
            InputEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        ) && editable
            && !palette
        {
            if !self
                .collection(id)
                .is_some_and(|collection| collection.open.presented)
            {
                self.request_collection_open(input.tree, input.surface, id, seat, input.source());
            }
            return false;
        }
        if !editable
            && Typeahead::input_owner(
                input.tree,
                input.surface,
                input.event,
                input.before,
                input.target,
            ) == Some(target)
            && let Some(text) = Typeahead::input_text(input.event, input.composing)
        {
            return self.route_collection_typeahead(input, id, target, text);
        }
        let (key, modifiers) = match input.event {
            InputEvent::KeyDown { stroke, .. } => (&stroke.key, stroke.modifiers),
            InputEvent::Navigate {
                direction: NavDirection::Up,
                ..
            } => (&KeyCode::Arrow(NavDirection::Up), Modifiers::default()),
            InputEvent::Navigate {
                direction: NavDirection::Down,
                ..
            } => (&KeyCode::Arrow(NavDirection::Down), Modifiers::default()),
            _ => return false,
        };
        let source = input.source();
        let open = self
            .collection(id)
            .is_some_and(|collection| collection.open.presented);
        let popup = self.collection(id).is_some_and(Collection::popup);
        let ctrl_nav = if palette
            && (!popup || open)
            && modifiers.ctrl
            && !modifiers.alt
            && !modifiers.meta
            && !modifiers.shift
        {
            match key {
                KeyCode::Character(ch) if ch.eq_ignore_ascii_case("n") => {
                    Some(KeyCode::Arrow(NavDirection::Down))
                }
                KeyCode::Character(ch) if ch.eq_ignore_ascii_case("p") => {
                    Some(KeyCode::Arrow(NavDirection::Up))
                }
                _ => None,
            }
        } else {
            None
        };
        let effective_key = ctrl_nav.as_ref().unwrap_or(key);
        let alt_group_jump = palette
            && (!popup || open)
            && modifiers.alt
            && !modifiers.ctrl
            && !modifiers.meta
            && !modifiers.shift
            && matches!(
                effective_key,
                KeyCode::Arrow(NavDirection::Down | NavDirection::Up)
            );
        let claimed_by_control = input.tree.input_control_key() == Some(target)
            || ((ctrl_nav.is_some() || alt_group_jump) && input.target == Some(target));
        if !claimed_by_control || (editable && modifiers.shift) {
            return false;
        }
        match effective_key {
            KeyCode::Arrow(NavDirection::Down | NavDirection::Up)
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => {
                let key = effective_key;
                let was_closed = popup && !open;
                if was_closed
                    && self.collection(id).is_some_and(|collection| {
                        collection.authored_open == Some(false)
                            && (collection.kind == ControlKind::Select
                                || collection.kind == ControlKind::Combobox
                                    && matches!(key, KeyCode::Arrow(_)))
                    })
                {
                    return self.request_collection_open_with_intent(
                        input.tree,
                        input.surface,
                        id,
                        seat,
                        source,
                        Some(CollectionOpenIntent::Navigate(key.clone())),
                    );
                }
                if was_closed
                    && !self.request_collection_open(
                        input.tree,
                        input.surface,
                        id,
                        seat,
                        input.source(),
                    )
                {
                    return false;
                }
                let Some(collection) = self.collection(id) else {
                    return false;
                };
                if popup && !collection.open.presented {
                    return true;
                }
                let accepted = self.controls[id].accepted_value();
                let next = if alt_group_jump {
                    let current = collection.current_index(input.tree, accepted, seat);
                    let forward = matches!(key, KeyCode::Arrow(NavDirection::Down));
                    collection
                        .navigate_group(input.tree, &self.controls[id], current, forward)
                        .or_else(|| collection.move_active(input.tree, accepted, key, seat))
                        .map(CollectionTarget::Option)
                } else {
                    collection.navigation_target(input.tree, accepted, key, seat, was_closed)
                };
                if matches!(next, Some(CollectionTarget::Create)) {
                    self.suspend_collection_hover(id);
                    self.highlight_create(input.tree, input.surface, id, seat, true);
                } else if let Some(CollectionTarget::Option(index)) = next {
                    let range =
                        (modifiers.shift && collection.range_selection()).then(|| VirtualRange {
                            fallback_anchor: collection.focus.range_anchor(
                                input.tree,
                                seat,
                                || {
                                    collection
                                        .current_index(input.tree, accepted, seat)
                                        .and_then(|index| collection.items.get(index))
                                        .map(|item| item.key.clone())
                                },
                            ),
                            source,
                        });
                    self.suspend_collection_hover(id);
                    self.highlight(input.tree, input.surface, id, index, seat, true);
                    if let Some(range) = range {
                        if self.collection_mut(id).is_some_and(|collection| {
                            collection.focus.set_range(seat, range.clone())
                        }) {
                            return true;
                        }
                        self.choose_collection_item(
                            input.tree,
                            input.store,
                            (input.surface, seat, source),
                            id,
                            index,
                            OptionChoice::Extend {
                                fallback_anchor: range.fallback_anchor,
                            },
                        );
                    }
                } else if !popup && let InputEvent::Navigate { direction, .. } = input.event {
                    return input.tree.continue_nav_at_boundary(
                        input.surface,
                        seat,
                        self.controls[id].root,
                        *direction,
                    );
                }
            }
            KeyCode::Character(_)
                if (!popup || open)
                    && matches!(
                        input.event,
                        InputEvent::KeyDown { stroke, .. }
                            if stroke.primary_letter_for(input.tree.shortcut_platform(), b'a')
                    )
                    && self.collection(id).is_some_and(Collection::range_selection) =>
            {
                let writable = self.collection(id).is_some_and(|collection| {
                    collection.selection_writable(input.tree, &self.controls[id])
                });
                if !writable {
                    return false;
                }
                let control = &mut self.controls[id];
                let Behavior::Collection(collection) = &mut control.behavior else {
                    return false;
                };
                let mut selection = std::mem::take(&mut collection.selection);
                let mut delta = std::mem::take(&mut collection.selection_delta);
                let value = {
                    let topology = OptionsTopology::new(collection, input.tree);
                    propose_select_all(&mut selection, &mut delta, &topology, |selection| {
                        ordered_selection(selection, |key| collection.indices.get(key).copied())
                    })
                };
                collection.selection = selection;
                collection.selection_delta = delta;
                collection.sync_selection(input.tree, &control.value_state.accepted);
                return self
                    .submit_collection_value(
                        input.tree,
                        input.store,
                        id,
                        EditOrigin {
                            target,
                            surface: input.surface,
                            seat,
                            source,
                        },
                        value,
                        None,
                    )
                    .is_some();
            }
            _ => return false,
        }
        true
    }

    fn route_collection_typeahead(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        owner: NodeId,
        text: &str,
    ) -> bool {
        let seat = input.seat;
        let now = Typeahead::input_time(input.tree);
        let control = &mut self.controls[id];
        let Behavior::Collection(collection) = &mut control.behavior else {
            return false;
        };
        let Some(owner) = input.tree.occupant_id(owner) else {
            return false;
        };
        let closed = collection.popup() && !collection.open.presented;
        if closed
            && collection.kind == ControlKind::Select
            && collection.authored_open == Some(false)
        {
            let selected = collection.selected_index(input.tree, &control.value_state.accepted);
            if let Some(request) = collection.open_request.as_ref()
                && request.open
                && request.origin.seat() == seat
                && request.origin.is_on_surface(input.surface)
                && request.is_live(input.tree, owner.node())
                && request.typeahead_focus_is_current(input.tree)
                && request.has_typeahead()
            {
                let mut request = collection.open_request.take().unwrap();
                let Some(CollectionOpenIntent::Typeahead { buffer, matched }) =
                    &mut request.origin.payload
                else {
                    unreachable!();
                };
                if !buffer.is_active(now) {
                    *matched = None;
                }
                let handled = buffer.push_for(input.tree, owner, now, text);
                if handled {
                    let current = matched.as_ref().and_then(|key| collection.indices.get(key));
                    if let Some(index) = collection.match_typeahead(
                        input.tree,
                        current.copied().or(selected),
                        buffer,
                    ) {
                        *matched = Some(collection.items[index].key.clone());
                    }
                }
                collection.open_request = Some(request);
                return handled;
            }
            let mut buffer = Typeahead::default();
            if !buffer.push_for(input.tree, owner, now, text) {
                return false;
            }
            let matched = collection
                .match_typeahead(input.tree, selected, &buffer)
                .map(|index| collection.items[index].key.clone());
            return self.request_collection_open_with_intent(
                input.tree,
                input.surface,
                id,
                seat,
                input.source(),
                Some(CollectionOpenIntent::Typeahead { buffer, matched }),
            );
        }
        if !collection.typeahead.push_for(input.tree, owner, now, text) {
            return false;
        }
        let current = if closed {
            collection.selected_index(input.tree, &control.value_state.accepted)
        } else {
            collection.current_index(input.tree, &control.value_state.accepted, seat)
        };
        if closed
            && !self.request_collection_open(input.tree, input.surface, id, seat, input.source())
        {
            return false;
        }
        if let Some(index) = self
            .collection(id)
            .filter(|collection| !collection.popup() || collection.open.presented)
            .and_then(|collection| collection.typeahead_match(input.tree, current))
        {
            self.suspend_collection_hover(id);
            self.highlight(input.tree, input.surface, id, index, seat, true);
        }
        true
    }

    pub(super) fn apply_collection_open_intent(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        seat: SeatId,
        intent: CollectionOpenIntent,
    ) {
        let control = &mut self.controls[id];
        let Behavior::Collection(collection) = &mut control.behavior else {
            return;
        };
        let accepted = &control.value_state.accepted;
        let target = match intent {
            CollectionOpenIntent::Typeahead { buffer, matched } => {
                collection.typeahead = buffer;
                matched
                    .as_ref()
                    .and_then(|key| collection.indices.get(key).copied())
                    .filter(|&index| collection.enabled_live(tree, index))
                    .or_else(|| {
                        collection.typeahead_match(tree, collection.selected_index(tree, accepted))
                    })
                    .map(CollectionTarget::Option)
            }
            CollectionOpenIntent::Navigate(key) => {
                collection.navigation_target(tree, accepted, &key, seat, true)
            }
        };
        if let Some(target) = target {
            self.suspend_collection_hover(id);
            match target {
                CollectionTarget::Option(index) => {
                    self.highlight(tree, surface, id, index, seat, true)
                }
                CollectionTarget::Create => self.highlight_create(tree, surface, id, seat, true),
            }
        }
    }

    fn suspend_collection_hover(&mut self, id: ControlId) {
        if let Some(collection) = self.collection_mut(id) {
            collection.keyboard_hover = Some([0.0; 2]);
        }
    }

    fn resume_collection_hover(&mut self, id: ControlId) {
        if let Some(collection) = self.collection_mut(id) {
            collection.keyboard_hover = None;
        }
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn reconcile_select_presses(&mut self, tree: &mut UiTree) {
        let mut idx = 0;
        while idx < self.floating.select_presses.len() {
            let id = self.floating.select_presses[idx];
            let current_opening = self
                .collection(id)
                .and_then(|collection| collection.content)
                .and_then(|content| self.floating.opening(tree, content));
            let keep = self
                .controls
                .get_mut(id)
                .and_then(|control| match &mut control.behavior {
                    Behavior::Collection(collection) => {
                        collection.reconcile_select_press(tree, current_opening);
                        Some(collection.select_press.is_some())
                    }
                    _ => None,
                })
                .unwrap_or(false);
            if keep {
                idx += 1;
            } else {
                self.floating.select_presses.remove(idx);
            }
        }
    }
}

impl Collection {
    pub(super) fn select_press_binding_live(
        &self,
        tree: &UiTree,
        current_opening: Option<fret_core::behaviors::OpeningId>,
    ) -> bool {
        let Some(press) = self.select_press.as_ref() else {
            return false;
        };
        if !press.trigger.is_live_in(tree) || self.parts.trigger != Some(press.trigger.node()) {
            return false;
        }
        match press.binding {
            SelectPressBinding::PendingOpen(tx) => {
                !self.open.presented
                    && self.open_request.as_ref().is_some_and(|request| {
                        request.open
                            && request.origin.key == tx
                            && request.origin.target == press.trigger
                            && request.origin.seat() == press.seat
                    })
            }
            SelectPressBinding::Attached(opening) => {
                self.open.presented
                    && self.opening_seat == press.seat
                    && self.content == Some(press.lease.owner().node())
                    && current_opening == Some(opening)
            }
        }
    }

    pub(super) fn bind_presented_select_press(
        &mut self,
        tree: &mut UiTree,
        admitted_tx: Option<TransactionId>,
        opening: Option<fret_core::behaviors::OpeningId>,
    ) {
        let Some(press) = self.select_press.as_mut() else {
            return;
        };
        let matched = self.open.presented
            && press.trigger.is_live_in(tree)
            && self.parts.trigger == Some(press.trigger.node())
            && self.opening_seat == press.seat
            && press.lease.is_pointer_live(tree)
            && press.lease.has_capture(tree)
            && matches!(
                (press.binding, admitted_tx),
                (SelectPressBinding::PendingOpen(tx), Some(admitted)) if tx == admitted
            );
        if matched
            && let (Some(content), Some(opening)) = (self.content, opening)
            && press.lease.transfer_capture_preserving_press(tree, content)
        {
            press.binding = SelectPressBinding::Attached(opening);
        } else {
            self.clear_select_press(tree);
        }
    }

    pub(super) fn reconcile_select_press(
        &mut self,
        tree: &mut UiTree,
        current_opening: Option<fret_core::behaviors::OpeningId>,
    ) {
        if self.select_press.as_ref().is_some_and(|press| {
            !press.lease.is_pointer_live(tree)
                || !press.lease.has_capture(tree)
                || !self.select_press_binding_live(tree, current_opening)
        }) {
            self.clear_select_press(tree);
        }
    }

    pub(super) fn clear_select_press(&mut self, tree: &mut UiTree) {
        if let Some(press) = self.select_press.take() {
            press.lease.release(tree);
        }
    }
}
