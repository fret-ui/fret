use crate::controls::props::{TypedProps, pixel_property, value_props};
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, FocusMode, InputEvent, KeyCode, NodeId, OccupantId, PointerButton,
    PseudoState as P, SeatId, UiTree, WakeReason,
    behaviors::Interaction,
    input::{ArenaCandidateId, CandidateState, ControlKeys, DragAxis, arena::AxisDragOptions},
    layout::Direction,
    semantics::{AriaCurrent, LiveRegion, Orientation, SemanticsRole as Role},
};
use fret_data::{
    DataStore, UiValue,
    schema::{PropSpec, PropType},
};

use crate::{
    BaseRuntime, ControlEvent, ControlId, ControlInput, ControlKind, ControlPartSpec,
    ControlPortSpec, ControlProjector, ControlSpec, ControlState, EditKey, EditOrigin,
    PartCardinality as Count, PartId, PortKind,
    controls::{
        Behavior,
        pointer_lease::{PointerLease, PointerLeaseExt},
    },
    logical_axis::{axis_step, drag_sign, horizontal_reversed, is_rtl},
    projector::{Projection, activatable, activation},
    registry::{project, schema_parts, value_ports},
    runtime::{RoutedInput, roving_keys, within},
};

const SLIDE: PartId = PartId("slide");
const PREVIOUS: PartId = PartId("previous");
const NEXT: PartId = PartId("next");
const DOT: PartId = PartId("dot");
const STATUS: PartId = PartId("status");
const AUTOPLAY_TOGGLE: PartId = PartId("autoplay_toggle");
const VIEWPORT: PartId = PartId("viewport");
const PARTS: [ControlPartSpec; 7] = [
    ControlPartSpec::new(VIEWPORT.0, Count::ZeroOrOne),
    ControlPartSpec::new(SLIDE.0, Count::ZeroOrMore),
    ControlPartSpec::new(PREVIOUS.0, Count::ZeroOrOne),
    ControlPartSpec::new(NEXT.0, Count::ZeroOrOne),
    ControlPartSpec::new(DOT.0, Count::ZeroOrMore),
    ControlPartSpec::new(STATUS.0, Count::ZeroOrOne),
    ControlPartSpec::new(AUTOPLAY_TOGGLE.0, Count::ZeroOrOne),
];
const PAGE: ControlPortSpec = ControlPortSpec {
    name: "page",
    default_prop: Some("default-page"),
    ..ControlPortSpec::value(PortKind::Value)
};
const ROOT_ATTRS: &[&str] = &[
    "data-orientation",
    "data-autoplay",
    "data-dragging",
    "aria-roledescription",
];
const SLIDE_ATTRS: &[&str] = &["data-active", "aria-roledescription"];
const BUTTON_ATTRS: &[&str] = &["data-active", "data-disabled"];

pub(crate) const SPEC: ControlSpec = ControlSpec {
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[pixel_property("swipe-threshold")],
        ..crate::spec::TagMetadata::EMPTY
    },
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &value_ports(PAGE),
    properties: &[
        value_props(PAGE)[0],
        value_props(PAGE)[1],
        PropSpec::new(
            "orientation",
            PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
        ),
        PropSpec::new("wrap", PropType::Bool),
        PropSpec::new("loop", PropType::Bool),
        PropSpec::new("slides-per-page", PropType::Scalar),
        PropSpec::new("slides-per-move", PropType::Scalar),
        PropSpec::new("autoplay", PropType::Scalar),
        PropSpec::new("swipe-threshold", PropType::Scalar),
        PropSpec::new("swipe", PropType::Bool),
    ],
    projections: &[
        project(None, Role::Group, P::DRAGGING, ROOT_ATTRS),
        project(Some(SLIDE), Role::Group, P::empty(), SLIDE_ATTRS),
        project(Some(PREVIOUS), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(Some(NEXT), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(Some(DOT), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(Some(STATUS), Role::Status, P::empty(), &[]),
        project(
            Some(AUTOPLAY_TOGGLE),
            Role::Button,
            P::DISABLED.union(P::CHECKED),
            &["data-autoplay", "data-disabled"],
        ),
    ],
    visual_outputs: ROOT_ATTRS,
    ..ControlSpec::leaf("carousel", ControlKind::Carousel)
};

#[derive(Clone, Copy, Debug)]
enum Move {
    Previous,
    Next,
    Page(usize),
    Last,
}

struct Snaps {
    page: usize,
    pages: usize,
    visible: std::ops::Range<usize>,
    writable: bool,
    looping: bool,
}

impl Snaps {
    fn destination(&self, movement: Move) -> Option<usize> {
        let page = self.page;
        let last = self.pages;
        if last == 0 || !self.writable {
            return None;
        }
        let next = match movement {
            Move::Previous if page > 1 => page - 1,
            Move::Previous if self.looping => last,
            Move::Next if page < last => page + 1,
            Move::Next if self.looping => 1,
            Move::Last => last,
            Move::Page(next) if (1..=last).contains(&next) => next,
            _ => return None,
        };
        (next != page).then_some(next)
    }
}

#[derive(Clone, Copy, Debug)]
struct Swipe {
    lease: PointerLease,
    candidate: ArenaCandidateId,
    pressed: OccupantId,
    slide: OccupantId,
    page: usize,
    orientation: Orientation,
    direction: Direction,
    origin: [f32; 2],
    sampled_at: Duration,
    last_delta: f32,
    velocity: f32,
}

impl Swipe {
    fn sample(&mut self, tree: &UiTree, point: [f32; 2], now: Duration) -> Option<f32> {
        let root = self.lease.owner().node;
        let axis = usize::from(self.orientation == Orientation::Vertical);
        let delta =
            tree.layout_point(root, point)?[axis] - tree.layout_point(root, self.origin)?[axis];
        if !delta.is_finite() {
            return None;
        }
        let elapsed = now.saturating_sub(self.sampled_at);
        // A stationary up normally repeats the last move. Don't discard that sample,
        // but don't let a flick survive a hold or a clock discontinuity either.
        if now < self.sampled_at || elapsed > Duration::from_millis(170) {
            self.velocity = 0.0;
        } else if delta != self.last_delta && !elapsed.is_zero() {
            self.velocity = (delta - self.last_delta) / (elapsed.as_secs_f32() * 1000.0);
        } else if (delta - self.last_delta) * self.velocity < 0.0 {
            self.velocity = 0.0;
        }
        if delta != self.last_delta {
            self.last_delta = delta;
            self.sampled_at = now;
        }
        Some(delta)
    }

    fn has_capture(self, tree: &UiTree) -> bool {
        let owner = if self.lease.capture_token().is_some() {
            self.lease.owner()
        } else {
            self.pressed
        };
        self.lease.has_capture_at(tree, owner)
            && matches!(
                self.lease.candidate_state(tree, self.candidate),
                Some(CandidateState::Pending | CandidateState::Claimed)
            )
    }

    fn retire(self, tree: &mut UiTree) {
        if self.lease.capture_token().is_some() {
            self.lease.release(tree);
        } else {
            self.lease.cancel_candidate(tree, self.candidate);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarouselPhase {
    Idle,
    Dragging { remaining: Option<Duration> },
    Settling,
    Autoplay { deadline: Duration },
    Paused { remaining: Option<Duration> },
}

#[derive(Debug)]
pub(crate) struct Carousel {
    orientation: Orientation,
    per_page: usize,
    per_move: Option<usize>,
    looping: bool,
    autoplay: Duration,
    autoplay_paused: bool,
    threshold: Option<f32>,
    phase: CarouselPhase,
    swipe_enabled: bool,
    swipe: Option<Swipe>,
    last_page: Option<PageTransition>,
}

#[derive(Debug, Clone, Copy)]
struct PageTransition {
    accepted: usize,
    visible: usize,
    manual: bool,
}

impl Default for Carousel {
    fn default() -> Self {
        Self {
            orientation: Orientation::Horizontal,
            per_page: 1,
            per_move: None,
            looping: false,
            autoplay: Duration::ZERO,
            autoplay_paused: false,
            threshold: None,
            phase: CarouselPhase::Idle,
            swipe_enabled: true,
            swipe: None,
            last_page: None,
        }
    }
}

impl Carousel {
    fn live_status(&self) -> bool {
        match self.phase {
            CarouselPhase::Autoplay { .. } | CarouselPhase::Settling => false,
            CarouselPhase::Paused { .. } | CarouselPhase::Dragging { .. } => true,
            // Reaching the end of a non-looping rotation must not announce its last step.
            CarouselPhase::Idle => self.last_page.is_none_or(|page| page.manual),
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.orientation = prop.orientation("orientation", Orientation::Horizontal);
        self.per_page = positive(&prop.raw("slides-per-page"));
        self.per_move = prop
            .finite_f64("slides-per-move")
            .map(|step| (step as usize).clamp(1, self.per_page));
        self.looping = prop
            .opt_bool("wrap")
            .or_else(|| prop.opt_bool("loop"))
            .unwrap_or(false);
        let autoplay = prop.clamped_duration_ms("autoplay", 0, Duration::MAX);
        if autoplay != self.autoplay {
            self.phase = CarouselPhase::Idle;
            self.autoplay = autoplay;
        }
        self.swipe_enabled = prop.bool("swipe", true);
        self.threshold = prop.pixels("swipe-threshold").filter(|value| *value > 0.0);
    }

    pub(crate) fn default_value(&self) -> UiValue {
        UiValue::I64(1)
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        *value == UiValue::Null || value.as_i64().is_some()
    }

    fn slides(control: &ControlState) -> usize {
        control
            .parts
            .iter()
            .filter(|part| part.owner.part == SLIDE)
            .count()
    }

    fn snaps(&self, control: &ControlState) -> Snaps {
        let slides = Self::slides(control);
        let step = self.per_move.unwrap_or(self.per_page);
        let tail = slides.saturating_sub(self.per_page);
        let pages = usize::from(slides > 0) + tail.div_ceil(step);
        let page = positive(control.accepted_value()).min(pages);
        let mut start = page.saturating_sub(1) * step;
        // Grouped pages keep a partial tail. Overlapping pages align the final
        // window to the end, including when the stride doesn't divide the tail.
        if step < self.per_page {
            start = start.min(tail);
        }
        Snaps {
            page,
            pages,
            visible: start..start.saturating_add(self.per_page).min(slides),
            writable: control.writable(),
            looping: self.looping,
        }
    }

    fn activation(&self, control: &ControlState, target: NodeId) -> Option<Move> {
        let mut dots = 0;
        for part in &control.parts {
            let movement = match part.owner.part {
                PREVIOUS => Move::Previous,
                NEXT => Move::Next,
                DOT => {
                    dots += 1;
                    Move::Page(dots)
                }
                _ => continue,
            };
            if part.node == target {
                return Some(movement);
            }
        }
        None
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let snaps = self.snaps(control);
        let page = snaps.page;
        let rotating = matches!(self.phase, CarouselPhase::Autoplay { .. });
        let dragging = matches!(self.phase, CarouselPhase::Dragging { .. });
        let mut root = Projection::default();
        root.attr("aria-roledescription", "carousel");
        root.attr("data-autoplay", if rotating { "running" } else { "paused" });
        root.attr("data-dragging", if dragging { "true" } else { "false" });
        root.pseudo.set(P::DRAGGING, dragging);
        root.semantics.orientation = Some(self.orientation);
        projector.project(tree, &SPEC, control.root, None, root);
        let keys = if control.writable() {
            let mut keys = roving_keys(self.orientation);
            // Core claims keys before ancestor scrolling, so advertise each direction separately.
            keys.set(
                ControlKeys::PAGE_UP,
                snaps.destination(Move::Previous).is_some(),
            );
            keys.set(
                ControlKeys::PAGE_DOWN,
                snaps.destination(Move::Next).is_some(),
            );
            keys
        } else {
            ControlKeys::empty()
        };
        tree.set_control_keys(control.root, keys);
        let mut slide = 0;
        let mut dot = 0;
        let mut dot_fallback = None;
        let mut nav_fallback = None;
        let mut hidden_focus_seats: smallvec::SmallVec<[fret_core::SeatId; 2]> =
            smallvec::SmallVec::new();
        let mut disabled_nav_seats: smallvec::SmallVec<[fret_core::SeatId; 2]> =
            smallvec::SmallVec::new();
        for part in &control.parts {
            let node = part.node;
            let part = part.owner.part;
            let mut projection = Projection::default();
            match part {
                SLIDE => {
                    let active = snaps.visible.contains(&slide);
                    slide += 1;
                    if !active {
                        for (seat, focused) in tree.focused_seats() {
                            if crate::runtime::within(tree, focused, node)
                                && !hidden_focus_seats.contains(&seat)
                            {
                                hidden_focus_seats.push(seat);
                            }
                        }
                    }
                    tree.set_control_hidden(node, !active);
                    projection.active = active;
                    projection.attr("aria-roledescription", "slide");
                    projection.semantics.position_in_set = Some(slide);
                    if tree
                        .authored_semantics(node)
                        .and_then(|s| s.label.as_ref())
                        .is_none()
                    {
                        projection.semantics.label = Some(format!("Slide {slide}").into());
                    }
                }
                PREVIOUS | NEXT | DOT => {
                    let movement = match part {
                        PREVIOUS => Move::Previous,
                        NEXT => Move::Next,
                        _ => {
                            dot += 1;
                            Move::Page(dot)
                        }
                    };
                    let current = part == DOT && page == dot;
                    let enabled =
                        current && control.writable() || snaps.destination(movement).is_some();
                    let hidden = part == DOT && dot > snaps.pages;
                    if hidden {
                        for (seat, focused) in tree.focused_seats() {
                            if crate::runtime::within(tree, focused, node)
                                && !hidden_focus_seats.contains(&seat)
                            {
                                hidden_focus_seats.push(seat);
                            }
                        }
                    } else if !enabled && matches!(part, PREVIOUS | NEXT) {
                        for (seat, focused) in tree.focused_seats() {
                            if crate::runtime::within(tree, focused, node)
                                && !disabled_nav_seats.contains(&seat)
                            {
                                disabled_nav_seats.push(seat);
                            }
                        }
                    }
                    tree.set_control_hidden(node, hidden);
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    if current {
                        let mut properties = fret_core::semantics::SemanticsProperties::default();
                        properties.current = Some(AriaCurrent::Page);
                        projection.semantics.properties = Some(std::sync::Arc::new(properties));
                        dot_fallback = Some(node);
                    } else if enabled && !hidden && matches!(part, PREVIOUS | NEXT) {
                        nav_fallback = Some(node);
                    }
                    projection.active = current;
                    projection.semantics.actions = activatable(enabled && !current);
                }
                AUTOPLAY_TOGGLE => {
                    let enabled = !self.autoplay.is_zero() && control.writable();
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    projection.pseudo.set(P::CHECKED, self.autoplay_paused);
                    projection.attr(
                        "data-autoplay",
                        if self.autoplay_paused {
                            "paused"
                        } else {
                            "playing"
                        },
                    );
                    projection.semantics.pressed = Some(self.autoplay_paused);
                    projection.semantics.actions = activatable(enabled);
                    if tree.authored_semantics(node).is_none_or(|semantics| {
                        semantics.label.is_none()
                            && semantics.labelled_by_targets().next().is_none()
                    }) {
                        projection.semantics.label = Some("Pause autoplay".into());
                    }
                }
                STATUS if self.live_status() => {
                    projection.semantics.live = Some(LiveRegion::Polite)
                }
                STATUS => {
                    projection.semantics.live = Some(LiveRegion::Off);
                    // A text role also avoids the implicit live region of an ARIA status.
                    const SILENT_STATUS: crate::ProjectionSpec =
                        project(Some(STATUS), Role::Text, P::empty(), &[]);
                    projector.project_rules(tree, node, &[SILENT_STATUS], Some(STATUS), projection);
                    continue;
                }
                _ => continue,
            }
            projector.project(tree, &SPEC, node, Some(part), projection);
        }
        if !hidden_focus_seats.is_empty()
            && let Some(target) = dot_fallback.or(nav_fallback).or(Some(control.root))
        {
            let surface = tree.interaction_root(control.root);
            for seat in hidden_focus_seats {
                let _ = tree.set_focus_for_seat(surface, seat, target);
            }
        }
        if !disabled_nav_seats.is_empty()
            && let Some(target) = nav_fallback.or(dot_fallback)
        {
            let surface = tree.interaction_root(control.root);
            for seat in disabled_nav_seats {
                let _ = tree.set_focus_for_seat(surface, seat, target);
            }
        }
    }

    fn key(&self, tree: &UiTree, node: NodeId, key: KeyCode) -> Option<Move> {
        match key {
            KeyCode::PageUp => Some(Move::Previous),
            KeyCode::PageDown => Some(Move::Next),
            KeyCode::Home => Some(Move::Page(1)),
            KeyCode::End => Some(Move::Last),
            KeyCode::Arrow(direction) => {
                let rtl = self.orientation == Orientation::Horizontal && is_rtl(tree, node);
                axis_step(self.orientation, direction, rtl)
                    .map(|step| if step > 0 { Move::Next } else { Move::Previous })
            }
            _ => None,
        }
    }

    pub(super) fn activate(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        if !tree.can_interact_for_seat(
            origin.surface,
            origin.seat,
            origin.target,
            Interaction::Activate,
        ) {
            return None;
        }
        if Self::activate_autoplay_toggle(runtime, tree, id, origin) {
            return None;
        }
        let Behavior::Carousel(carousel) = &runtime.controls[id].behavior else {
            return None;
        };
        let movement = carousel.activation(&runtime.controls[id], origin.target)?;
        Self::commit(
            runtime,
            tree,
            store,
            id,
            origin,
            movement,
            ChangeReason::TriggerToggle,
        )
    }

    pub(super) fn activate_autoplay_toggle(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        origin: EditOrigin,
    ) -> bool {
        let control = &runtime.controls[id];
        let Behavior::Carousel(carousel) = &control.behavior else {
            return false;
        };
        if carousel.autoplay.is_zero()
            || !control.writable()
            || control.part(AUTOPLAY_TOGGLE) != Some(origin.target)
            || !tree.can_interact_for_seat(
                origin.surface,
                origin.seat,
                origin.target,
                Interaction::Activate,
            )
        {
            return false;
        }
        runtime.set_carousel_autoplay_paused(tree, id, !carousel.autoplay_paused)
    }

    fn commit(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        movement: Move,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let Behavior::Carousel(carousel) = &runtime.controls[id].behavior else {
            return None;
        };
        let next = carousel
            .snaps(&runtime.controls[id])
            .destination(movement)?;
        runtime.handle_with_reason(
            tree,
            store,
            origin.surface,
            ControlInput {
                target: origin.target,
                seat: origin.seat,
                source: origin.source,
                event: ControlEvent::Commit(UiValue::I64(i64::try_from(next).ok()?)),
            },
            reason,
        )
    }

    pub(super) fn route(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        if !input.composing
            && !input.cleanup_only
            && let Some(target) = input.tree.input_activation()
            && !input.confirmed_field_edit
            && !matches!(input.event, InputEvent::KeyDown { repeat: true, .. })
            && Self::activate_autoplay_toggle(
                runtime,
                input.tree,
                id,
                EditOrigin {
                    target,
                    surface: input.surface,
                    seat: input.seat,
                    source: input.source(),
                },
            )
        {
            return true;
        }
        let control = &runtime.controls[id];
        let root = control.root;
        let Behavior::Carousel(carousel) = &control.behavior else {
            return false;
        };
        let key_move = input
            .key()
            .filter(|_| {
                control.writable()
                    && input.tree.can_interact_for_seat(
                        input.surface,
                        input.seat,
                        root,
                        Interaction::Edit,
                    )
                    && input.tree.input_control_key().is_some()
                    && !input.composing
                    && !input.cleanup_only
            })
            .and_then(|key| carousel.key(input.tree, root, key));
        let (movement, reason, consumed) = if let Some(movement) = key_move {
            if matches!(input.key(), Some(KeyCode::PageUp | KeyCode::PageDown))
                && carousel.snaps(control).destination(movement).is_none()
            {
                return false;
            }
            (Some(movement), ChangeReason::StepKey, false)
        } else if let Some(swipe) = carousel.swipe {
            let viewport = control.part(VIEWPORT).unwrap_or(root);
            let live = carousel.swipe_is_current(input.tree, control, swipe);
            let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
                return false;
            };
            let (movement, consumed) =
                carousel.route_swipe(input, swipe, viewport, live, runtime.timed.now(input.tree));
            (movement, ChangeReason::Drag, consumed)
        } else {
            if let Some(swipe) = Self::begin_swipe(runtime, input, id)
                && let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior
            {
                carousel.swipe = Some(swipe);
                runtime.autoplay_carousels.insert(id);
            }
            return false;
        };
        if let Some(movement) = movement {
            Self::commit(
                runtime,
                input.tree,
                input.store,
                id,
                EditOrigin {
                    target: root,
                    surface: input.surface,
                    seat: input.seat,
                    source: input.source(),
                },
                movement,
                reason,
            );
            return true;
        }
        consumed
    }

    fn begin_swipe(
        runtime: &BaseRuntime,
        input: &mut RoutedInput<'_>,
        id: ControlId,
    ) -> Option<Swipe> {
        let InputEvent::PointerDown {
            point,
            button: PointerButton::Primary,
            ..
        } = *input.event
        else {
            return None;
        };
        let control = &runtime.controls[id];
        let Behavior::Carousel(carousel) = &control.behavior else {
            return None;
        };
        if !carousel.swipe_enabled
            || !control.writable()
            || control.waiting_for_receipt()
            || input.cleanup_only
            || !input.physical_pointer
            || !point.into_iter().all(f32::is_finite)
        {
            return None;
        }
        let target = input.target?;
        let tree = &*input.tree;
        let root = control.root;
        let snaps = carousel.snaps(control);
        let page = snaps.page;
        let slide = control
            .parts
            .iter()
            .filter(|part| part.owner.part == SLIDE)
            .enumerate()
            .find(|(index, part)| snaps.visible.contains(index) && within(tree, target, part.node))?
            .1
            .node;
        if std::iter::successors(Some(target), |&node| tree.parent(node))
            .take_while(|&node| node != root)
            .any(|node| {
                tree.text_edit(node)
                    .is_some_and(|edit| edit.config().is_some())
                    || runtime.part_owner(node).is_some_and(|owner| {
                        owner.control != id
                            && matches!(
                                runtime.controls[owner.control].spec.kind,
                                ControlKind::Carousel
                                    | ControlKind::DragNumber
                                    | ControlKind::Slider
                                    | ControlKind::SplitPane
                                    | ControlKind::ScrollBar
                                    | ControlKind::Drawer
                                    | ControlKind::Sheet
                            )
                    })
            })
            || !tree.can_interact_for_seat(input.surface, input.seat, target, Interaction::Pointer)
        {
            return None;
        }
        let lease = PointerLease::new(input.tree, input.pointer_route(), root)?;
        let capture = tree.pointer_capture_for_device(lease.device(), lease.pointer())?;
        let pressed = tree.occupant_id(capture.target)?;
        let slide = tree.occupant_id(slide)?;
        if !within(tree, pressed.node, slide.node) || !lease.has_capture_at(tree, pressed) {
            return None;
        }
        let next = snaps.destination(Move::Next).is_some();
        let previous = snaps.destination(Move::Previous).is_some();
        if !next && !previous {
            return None;
        }
        let horizontal = carousel.orientation == Orientation::Horizontal;
        let direction = tree.resolved_layout_direction(root);
        let (negative, positive) = if horizontal_reversed(carousel.orientation, direction.is_rtl())
        {
            (previous, next)
        } else {
            (next, previous)
        };
        let candidate = lease.register_axis_drag(
            runtime,
            input.tree,
            id,
            if horizontal {
                DragAxis::Horizontal
            } else {
                DragAxis::Vertical
            },
            AxisDragOptions {
                negative,
                positive,
                claim_on_release: false,
                scroll_handoff: false,
            },
        )?;
        Some(Swipe {
            lease,
            candidate,
            pressed,
            slide,
            page,
            orientation: carousel.orientation,
            direction,
            origin: point,
            sampled_at: runtime.timed.now(input.tree),
            last_delta: 0.0,
            velocity: 0.0,
        })
    }

    fn swipe_is_current(&self, tree: &UiTree, control: &ControlState, swipe: Swipe) -> bool {
        let snaps = self.snaps(control);
        self.swipe_enabled
            && control.writable()
            && !control.waiting_for_receipt()
            && self.orientation == swipe.orientation
            && snaps.page == swipe.page
            && swipe.lease.is_live(tree)
            && swipe.pressed.is_live_in(tree)
            && swipe.slide.is_live_in(tree)
            && within(tree, swipe.pressed.node, swipe.slide.node)
            && tree.can_interact_for_seat(
                swipe.lease.surface(),
                swipe.lease.seat(),
                swipe.pressed.node,
                Interaction::Pointer,
            )
            && control
                .parts
                .iter()
                .filter(|part| part.owner.part == SLIDE)
                .position(|part| part.node == swipe.slide.node)
                .is_some_and(|index| snaps.visible.contains(&index))
    }

    fn route_swipe(
        &mut self,
        input: &mut RoutedInput<'_>,
        mut swipe: Swipe,
        viewport: NodeId,
        live: bool,
        now: Duration,
    ) -> (Option<Move>, bool) {
        let lease = swipe.lease;
        let route = input.pointer_route();
        if live && lease.is_stale_termination(input.tree, route) {
            return (None, false);
        }
        let matching = lease.matches_input(route);
        if !live || lease.matches_cancel(route) {
            self.cancel_swipe(input.tree);
            return (None, false);
        }
        if matching
            && let InputEvent::PointerUp {
                point,
                button: PointerButton::Primary,
                ..
            } = *input.event
        {
            self.swipe = None;
            let root = lease.owner().node;
            let held = lease.capture_token().is_some()
                && lease.accepts_release(input.pointer_route(), input.capture_before, root)
                && lease.ended_as_winner(input.tree, swipe.candidate);
            let horizontal = self.orientation == Orientation::Horizontal;
            let threshold = self.threshold.unwrap_or_else(|| {
                input
                    .tree
                    .content_bounds(viewport)
                    .map(|bounds| {
                        if horizontal {
                            bounds.width
                        } else {
                            bounds.height
                        }
                    })
                    .filter(|extent| *extent > 0.0)
                    .map_or(36.0, |extent| 36.0_f32.min(0.2 * extent))
            });
            let movement = swipe
                .sample(input.tree, point, now)
                .filter(|delta| {
                    held && (delta.abs() >= threshold
                        || delta.abs() >= 12.0 && swipe.velocity * delta.signum() >= 0.35)
                })
                .map(|delta| {
                    if delta * drag_sign(swipe.orientation, swipe.direction.is_rtl()) < 0.0 {
                        Move::Next
                    } else {
                        Move::Previous
                    }
                });
            return (movement, held);
        }
        if !swipe.has_capture(input.tree) {
            self.cancel_swipe(input.tree);
            return (None, false);
        }
        if !input.cleanup_only
            && matching
            && let InputEvent::PointerMove { point, .. } = *input.event
        {
            swipe.sample(input.tree, point, now);
            if lease.candidate_state(input.tree, swipe.candidate) != Some(CandidateState::Claimed) {
                self.swipe = Some(swipe);
                return (None, false);
            }
            if lease.capture_token().is_some()
                || swipe.lease.claim(input.tree, Some(swipe.candidate))
            {
                self.swipe = Some(swipe);
                return (None, true);
            }
            self.cancel_swipe(input.tree);
        }
        (None, false)
    }

    fn cancel_swipe(&mut self, tree: &mut UiTree) {
        if let Some(swipe) = self.swipe.take() {
            swipe.retire(tree);
        }
    }

    pub(super) fn cancel_swipes_for_seat(runtime: &mut BaseRuntime, input: &mut RoutedInput<'_>) {
        if !matches!(input.event, InputEvent::Cancel { .. }) {
            return;
        }
        for &id in &runtime.autoplay_carousels {
            let control = &mut runtime.controls[id];
            if let Behavior::Carousel(carousel) = &mut control.behavior
                && carousel
                    .swipe
                    .is_some_and(|swipe| swipe.lease.matches_cancel(input.pointer_route()))
            {
                carousel.cancel_swipe(input.tree);
            }
        }
    }

    fn next_phase(
        &self,
        now: Duration,
        changed: bool,
        eligible: bool,
        interrupted: bool,
    ) -> CarouselPhase {
        let countdown = if changed {
            CarouselPhase::Idle
        } else {
            self.phase
        };
        let remaining = match countdown {
            CarouselPhase::Autoplay { deadline } => Some(deadline.saturating_sub(now)),
            CarouselPhase::Paused { remaining } | CarouselPhase::Dragging { remaining } => {
                remaining
            }
            CarouselPhase::Idle | CarouselPhase::Settling => None,
        };
        if self
            .swipe
            .is_some_and(|s| s.lease.capture_token().is_some())
        {
            CarouselPhase::Dragging { remaining }
        } else if self.autoplay_paused {
            CarouselPhase::Paused { remaining: None }
        } else if !eligible {
            CarouselPhase::Idle
        } else if interrupted || self.swipe.is_some() {
            CarouselPhase::Paused { remaining }
        } else {
            let deadline = match countdown {
                CarouselPhase::Autoplay { deadline } => deadline,
                _ => now.saturating_add(remaining.unwrap_or(self.autoplay)),
            };
            CarouselPhase::Autoplay { deadline }
        }
    }

    pub(super) fn sync_timer(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) -> bool {
        let control = &runtime.controls[id];
        let root = control.root;
        let surface = tree.interaction_root(root);
        let Behavior::Carousel(carousel) = &control.behavior else {
            return false;
        };
        let stale_swipe = carousel.swipe.is_some_and(|swipe| {
            !carousel.swipe_is_current(tree, control, swipe) || !swipe.has_capture(tree)
        });
        let snaps = carousel.snaps(control);
        let pages = snaps.pages;
        let accepted = positive(control.accepted_value());
        let page = snaps.page;
        let manual = matches!(
            control.value_state.reason,
            ChangeReason::StepKey | ChangeReason::Drag | ChangeReason::TriggerToggle
        );
        let has_status = control.part(STATUS).is_some_and(|node| {
            !matches!(tree.text_content(node), Some(fret_core::text::TextContent::Plain(text)) if text.is_empty())
        });
        let waiting = control.waiting_for_receipt();
        let eligible = !carousel.autoplay.is_zero()
            && !tree.reduced_motion()
            && tree.can_interact_for_seat(surface, SeatId::PRIMARY, root, Interaction::Edit)
            && snaps.destination(Move::Next).is_some();
        let rotating_write = !carousel.autoplay.is_zero()
            && waiting
            && control.reason() == ChangeReason::Programmatic;
        let interrupted = waiting
            || !tree.window_has_focus(surface)
            || tree
                .pseudo_state(root)
                .intersects(P::HOVERED | P::FOCUS_WITHIN);
        let now = runtime.timed.now(tree);
        let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
            return false;
        };
        if stale_swipe {
            carousel.cancel_swipe(tree);
        }
        let previous = carousel.last_page;
        let changed = previous.is_some_and(|old| old.visible != page);
        let manually_changed =
            changed && manual && previous.is_some_and(|old| old.accepted != accepted);
        // A controlled rotation stops the timer while its write is in flight.
        // Keep the old page silent until the host publishes the new one.
        carousel.last_page = Some(PageTransition {
            accepted,
            visible: page,
            manual: if changed {
                manually_changed
            } else {
                previous.is_none_or(|old| old.manual)
            },
        });
        let before = carousel.phase;
        carousel.phase = if rotating_write {
            CarouselPhase::Settling
        } else {
            carousel.next_phase(now, changed, eligible, interrupted)
        };
        if let CarouselPhase::Autoplay { deadline } = carousel.phase {
            if !runtime
                .timed
                .schedule_deadline(tree, id, root, WakeReason::Controller, deadline)
            {
                carousel.phase = CarouselPhase::Idle;
            }
        } else {
            runtime.timed.remove(&id);
        }
        if manually_changed && page > 0 && !(has_status && carousel.live_status()) {
            tree.announce(
                surface,
                format!("Page {page} of {pages}"),
                LiveRegion::Polite,
            );
        }
        before != carousel.phase
    }

    pub(super) fn refresh_timers(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        let ids: smallvec::SmallVec<[_; 4]> = runtime.autoplay_carousels.iter().copied().collect();
        for id in ids {
            if Self::sync_timer(runtime, tree, id) {
                runtime.project(tree, id);
            }
            if matches!(&runtime.controls[id].behavior, Behavior::Carousel(carousel) if !carousel.autoplay())
            {
                runtime.autoplay_carousels.remove(&id);
            }
        }
    }

    pub(super) fn autoplay(&self) -> bool {
        // The timer refresh also reconciles swipes when an event has no carousel target.
        !self.autoplay.is_zero() && !self.autoplay_paused || self.swipe.is_some()
    }

    pub(super) fn rebase_deadlines(&mut self, old: Duration, now: Duration) {
        if let CarouselPhase::Autoplay { deadline } = &mut self.phase {
            *deadline = now.saturating_add(deadline.saturating_sub(old));
        }
        if let Some(swipe) = &mut self.swipe {
            swipe.sampled_at = now.saturating_sub(old.saturating_sub(swipe.sampled_at));
        }
    }

    pub(crate) fn advance(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) {
        let control = &runtime.controls[id];
        let Behavior::Carousel(carousel) = &control.behavior else {
            return;
        };
        if !matches!(carousel.phase, CarouselPhase::Autoplay { deadline } if deadline <= runtime.timed.now(tree))
        {
            return;
        }
        let root = control.root;
        let origin = EditOrigin {
            target: root,
            surface: tree.interaction_root(root),
            seat: SeatId::PRIMARY,
            source: ChangeSource::Programmatic,
        };
        Self::commit(
            runtime,
            tree,
            store,
            id,
            origin,
            Move::Next,
            ChangeReason::Programmatic,
        );
        Self::sync_timer(runtime, tree, id);
    }
}

impl BaseRuntime {
    /// Returns a carousel's explicit autoplay pause state, independent of temporary pauses.
    pub fn carousel_autoplay_paused(&self, id: ControlId) -> Option<bool> {
        match &self.controls.get(id)?.behavior {
            Behavior::Carousel(carousel) => Some(carousel.autoplay_paused),
            _ => None,
        }
    }

    /// Sets a carousel's persistent autoplay pause and returns whether it changed.
    /// Resuming starts a full interval once the carousel is eligible to rotate.
    /// Supply the transition time with [`Self::sample_timer_time`] between clocked frames.
    pub fn set_carousel_autoplay_paused(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        paused: bool,
    ) -> bool {
        if self.owner.is_none_or(|(owner, _)| owner != tree.id()) {
            return false;
        }
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let Behavior::Carousel(carousel) = &mut control.behavior else {
            return false;
        };
        if !tree.interaction_mount_live(control.root) || carousel.autoplay_paused == paused {
            return false;
        }
        carousel.autoplay_paused = paused;
        carousel.phase = CarouselPhase::Idle;
        self.project(tree, id);
        true
    }
}

fn positive(value: &UiValue) -> usize {
    value
        .as_i64()
        .map(|value| usize::try_from(value.max(1)).unwrap_or(usize::MAX))
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 1.0)
                .map(|v| v as usize)
        })
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positive_saturates_at_the_target_word_size() {
        assert_eq!(
            positive(&UiValue::I64(i64::MAX)),
            usize::try_from(i64::MAX).unwrap_or(usize::MAX)
        );
        assert_eq!(positive(&UiValue::I64(i64::MIN)), 1);
    }

    #[test]
    fn explicit_slide_stride_is_bounded_and_unset_uses_grouping() {
        let mut carousel = Carousel::default();
        for (step, expected) in [
            (Some(1), Some(1)),
            (Some(2), Some(2)),
            (Some(4), Some(3)),
            (None, None),
        ] {
            carousel.configure(TypedProps::new(|key: &str| match key {
                "slides-per-page" => UiValue::I64(3),
                "slides-per-move" => step.map_or(UiValue::Null, UiValue::I64),
                _ => UiValue::Null,
            }));
            assert_eq!(carousel.per_move, expected);
        }
    }
}
