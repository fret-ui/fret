mod projection;
mod specs;
mod swipe;
mod timer;
mod track;

pub(crate) use specs::SPEC;
pub(in crate::runtime) use specs::{CAN_NEXT, CAN_PREV, PAGE_COUNT};

use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, FocusMode, InputEvent, KeyCode, NodeId, OccupantId, PointerButton,
    PseudoState as P, SeatId, UiTree, WakeReason,
    behaviors::{
        DragSpring, DragSpringConfig, Interaction, MotionProperty, SpringState, rubber_band,
    },
    input::{ArenaCandidateId, CandidateState, ControlKeys, DragAxis, arena::AxisDragOptions},
    layout::Direction,
    semantics::{AriaCurrent, LiveRegion, Orientation, SemanticsRole as Role},
};
use fret_data::{DataStore, UiValue};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlEvent, ControlId, ControlInput, ControlKind, ControlProjector,
    ControlState, EditKey, EditOrigin,
    controls::{
        Behavior, ControlAdmission,
        motion_channel::SampleChannel,
        pointer_lease::{PointerLease, PointerLeaseExt},
        props::TypedProps,
        subtree,
    },
    logical_axis::{axis_step, drag_sign, horizontal_reversed, is_rtl},
    projector::{Projection, activatable, activation},
    registry::project,
    runtime::{RoutedInput, roving_keys, within},
};

use specs::{
    AUTOPLAY_TOGGLE, CAROUSEL_THUMB, CAROUSEL_TRACK, DEFAULT_SPRING_RESPONSE, DOT,
    DRAG_FREE_COAST_TAU, MAX_SPRING_RESPONSE, META_CAN_NEXT, META_CAN_PREV, META_PAGE_COUNT,
    MIN_SPRING_RESPONSE, NEXT, OVER_DRAG_SLOPE, PIXEL_SETTLE_POS, PIXEL_SETTLE_VEL, PREVIOUS,
    SKIP_SNAPS_COAST_TAU, SLIDE, STATUS, TRACK_FLICK_SPEED, TRACK_MAX_VELOCITY, VIEWPORT,
};
use swipe::Swipe;
#[cfg(test)]
use track::slide_loop_shift;
use track::{
    TrackState, clamp_non_loop_launch_velocity, modular_shortcut, nearest_snap, wrap_loop_delta,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum CarouselAlign {
    #[default]
    Start,
    Center,
    End,
}

impl CarouselAlign {
    pub(super) fn from_name(name: &str) -> Self {
        match name {
            "center" => Self::Center,
            "end" => Self::End,
            _ => Self::Start,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Move {
    Previous,
    Next,
    Page(usize),
    Last,
}

#[derive(Clone, Debug)]
pub(super) struct Snaps {
    pub(super) page: usize,
    pub(super) pages: usize,
    pub(super) visible: std::ops::Range<usize>,
    pub(super) writable: bool,
    pub(super) looping: bool,
}

impl Snaps {
    pub(super) fn compute(
        slides: usize,
        per_page: usize,
        per_move: Option<usize>,
        page_value: &UiValue,
        writable: bool,
        looping: bool,
    ) -> Self {
        let step = per_move.unwrap_or(per_page);
        let tail = slides.saturating_sub(per_page);
        let pages = usize::from(slides > 0) + tail.div_ceil(step);
        let page = positive(page_value).min(pages);
        let mut start = page.saturating_sub(1) * step;
        // Grouped pages keep a partial tail. Overlapping pages align the final
        // window to the end, including when the stride doesn't divide the tail.
        if step < per_page {
            start = start.min(tail);
        }
        Self {
            page,
            pages,
            visible: start..start.saturating_add(per_page).min(slides),
            writable,
            looping,
        }
    }

    pub(super) fn destination(&self, movement: Move) -> Option<usize> {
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

    pub(super) fn thumb_page(
        &self,
        thumb_index: usize,
        per_page: usize,
        per_move: Option<usize>,
    ) -> usize {
        if self.pages == 0 {
            return 0;
        }
        let step = per_move.unwrap_or(per_page).max(1);
        (thumb_index / step + 1).min(self.pages)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CarouselPhase {
    Idle,
    Dragging { remaining: Option<Duration> },
    Settling(bool),
    Autoplay { deadline: Duration },
    Paused { remaining: Option<Duration> },
}

#[derive(Debug)]
pub(crate) struct Carousel {
    pub(super) orientation: Orientation,
    pub(super) align: CarouselAlign,
    pub(super) per_page: usize,
    pub(super) per_move: Option<usize>,
    pub(super) looping: bool,
    pub(super) disabled: bool,
    pub(super) page_prefix: Option<SmolStr>,
    pub(super) drag_free: bool,
    pub(super) drag_free_snap: bool,
    pub(super) contain_scroll: bool,
    pub(super) skip_snaps: bool,
    pub(super) autoplay: Duration,
    pub(super) autoplay_paused: bool,
    pub(super) autoplay_resume_wrap: bool,
    pub(super) stop_on_interaction: bool,
    pub(super) stop_on_last: bool,
    pub(super) spring_response: f32,
    pub(super) threshold: Option<f32>,
    pub(super) phase: CarouselPhase,
    pub(super) swipe_enabled: bool,
    swipe: Option<Swipe>,
    pub(super) last_page: Option<PageTransition>,
    track: TrackState,
    pub(super) meta_output_mask: u8,
    pub(in crate::runtime) meta_outputs_pending: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PageTransition {
    pub(super) accepted: usize,
    pub(super) visible: usize,
    pub(super) manual: bool,
}

impl Default for Carousel {
    fn default() -> Self {
        Self {
            orientation: Orientation::Horizontal,
            align: CarouselAlign::Start,
            per_page: 1,
            per_move: None,
            looping: false,
            disabled: false,
            page_prefix: None,
            drag_free: false,
            drag_free_snap: false,
            contain_scroll: true,
            skip_snaps: false,
            autoplay: Duration::ZERO,
            autoplay_paused: false,
            autoplay_resume_wrap: false,
            stop_on_interaction: false,
            stop_on_last: false,
            spring_response: DEFAULT_SPRING_RESPONSE,
            threshold: None,
            phase: CarouselPhase::Idle,
            swipe_enabled: true,
            swipe: None,
            last_page: None,
            track: TrackState::default(),
            meta_output_mask: 0,
            meta_outputs_pending: false,
        }
    }
}

impl Carousel {
    pub(super) fn motion_axis(&self) -> MotionProperty {
        match self.orientation {
            Orientation::Horizontal => MotionProperty::TranslateX,
            Orientation::Vertical => MotionProperty::TranslateY,
        }
    }

    pub(super) fn page_prefix_str(&self) -> &str {
        self.page_prefix.as_deref().unwrap_or("Page")
    }

    pub(super) fn can_navigate(&self, control: &ControlState) -> bool {
        control.writable() && !self.disabled
    }

    pub(super) fn snap_to_canonical(&mut self, target: f32) {
        let final_pos = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
            target
                + wrap_loop_delta(
                    target,
                    self.track.geometry.wrap_low,
                    self.track.geometry.loop_span,
                )
        } else {
            target
        };
        self.track.settling_free_coast = false;
        self.track.spring.snap_to(final_pos, self.spring_response);
    }

    pub(super) fn snap_settling_spring_to_target(&mut self, tree: &mut UiTree) {
        let target = self.track.spring.target();
        self.snap_to_canonical(target);
        let _ = self.apply_track_presentation(tree);
    }

    pub(in crate::runtime) fn set_meta_output_mask(
        &mut self,
        page_count: bool,
        can_prev: bool,
        can_next: bool,
    ) {
        self.meta_output_mask = (u8::from(page_count) * META_PAGE_COUNT)
            | (u8::from(can_prev) * META_CAN_PREV)
            | (u8::from(can_next) * META_CAN_NEXT);
    }

    pub(in crate::runtime) fn has_meta_outputs(&self) -> bool {
        self.meta_output_mask != 0
    }

    pub(in crate::runtime) fn release_motion_leases(&mut self, tree: &mut UiTree) {
        self.cancel_swipe(tree);
        self.track.release_all_leases(tree);
        self.track.last_effective_loop = None;
    }

    pub(super) fn effective_looping(&self, control: &ControlState) -> bool {
        self.effective_looping_for_props(control, self.per_page, self.per_move, self.looping)
    }

    pub(super) fn effective_looping_for_props(
        &self,
        control: &ControlState,
        per_page: usize,
        per_move: Option<usize>,
        authored_loop: bool,
    ) -> bool {
        if !authored_loop {
            return false;
        }
        if control.part(CAROUSEL_TRACK).is_some()
            && let Some(sig) = self.track.geometry.sig
            && sig.looping == authored_loop
            && sig.per_page == per_page
            && sig.per_move == per_move
        {
            self.track.geometry.can_loop
        } else {
            true
        }
    }

    pub(in crate::runtime) fn measured_can_loop_if_matching(
        &self,
        slides: usize,
        prop: TypedProps<'_>,
    ) -> Option<bool> {
        let sig = self.track.geometry.sig?;
        let per_page = positive(&prop.raw("slides-per-page"));
        let per_move = prop
            .finite_f64("slides-per-move")
            .map(|step| (step as usize).clamp(1, per_page));
        let authored_loop = prop
            .opt_bool("wrap")
            .or_else(|| prop.opt_bool("loop"))
            .unwrap_or(false);
        (self.track.geometry.slide_spans.len() == slides
            && sig.per_page == per_page
            && sig.per_move == per_move
            && sig.looping == authored_loop)
            .then_some(self.track.geometry.can_loop)
    }

    pub(super) fn live_status(&self) -> bool {
        match self.phase {
            CarouselPhase::Autoplay { .. } => false,
            CarouselPhase::Settling(manual) => manual,
            CarouselPhase::Paused { .. } | CarouselPhase::Dragging { .. } => true,
            // Reaching the end of a non-looping rotation must not announce its last step.
            CarouselPhase::Idle => self.last_page.is_none_or(|page| page.manual),
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<'_>) {
        self.orientation = prop.orientation("orientation", Orientation::Horizontal);
        self.align = prop
            .str("snap-align", CarouselAlign::from_name)
            .unwrap_or(CarouselAlign::Start);
        self.per_page = positive(&prop.raw("slides-per-page"));
        self.per_move = prop
            .finite_f64("slides-per-move")
            .map(|step| (step as usize).clamp(1, self.per_page));
        self.looping = prop
            .opt_bool("wrap")
            .or_else(|| prop.opt_bool("loop"))
            .unwrap_or(false);
        self.disabled = prop.bool("disabled", false);
        self.page_prefix = prop
            .raw("page-prefix")
            .as_str()
            .filter(|s| !s.is_empty())
            .map(SmolStr::new);
        self.drag_free = prop.bool("drag-free", false);
        self.drag_free_snap = prop.bool("drag-free-snap", false);
        self.contain_scroll = prop.bool("contain-scroll", true);
        self.skip_snaps = prop.bool("skip-snaps", false);
        let autoplay = prop.clamped_duration_ms("autoplay", 0, Duration::MAX);
        if autoplay != self.autoplay {
            self.phase = CarouselPhase::Idle;
            self.autoplay_resume_wrap = false;
            self.autoplay = autoplay;
        }
        self.stop_on_interaction = prop.bool("stop-on-interaction", false);
        self.stop_on_last = prop.bool("stop-on-last", false);
        let response = prop
            .f32("spring-response")
            .unwrap_or(DEFAULT_SPRING_RESPONSE)
            .clamp(MIN_SPRING_RESPONSE, MAX_SPRING_RESPONSE);
        if (response - self.spring_response).abs() > 1e-4 {
            self.spring_response = response;
            self.track.spring.set_response(response);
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

    pub(super) fn slides(control: &ControlState) -> usize {
        control
            .parts
            .iter()
            .filter(|part| part.owner.part == SLIDE)
            .count()
    }

    pub(super) fn snaps(&self, control: &ControlState) -> Snaps {
        self.snaps_for_value(control, control.accepted_value())
    }

    pub(super) fn snaps_for_value(&self, control: &ControlState, page_value: &UiValue) -> Snaps {
        Snaps::compute(
            Self::slides(control),
            self.per_page,
            self.per_move,
            page_value,
            self.can_navigate(control),
            self.effective_looping(control),
        )
    }

    pub(in crate::runtime) fn scalar_output(
        &self,
        control: &ControlState,
        name: &str,
    ) -> Option<UiValue> {
        let snaps = self.snaps(control);
        match name {
            PAGE_COUNT => Some(UiValue::I64(i64::try_from(snaps.pages).unwrap_or(i64::MAX))),
            CAN_PREV => Some(UiValue::Bool(snaps.destination(Move::Previous).is_some())),
            CAN_NEXT => Some(UiValue::Bool(snaps.destination(Move::Next).is_some())),
            _ => None,
        }
    }

    pub(in crate::runtime) fn scalar_outputs_for_props(
        &self,
        control: &ControlState,
        prop: TypedProps<'_>,
        page_value: &UiValue,
        port_writable: bool,
    ) -> (i64, bool, bool) {
        let per_page = positive(&prop.raw("slides-per-page"));
        let per_move = prop
            .finite_f64("slides-per-move")
            .map(|step| (step as usize).clamp(1, per_page));
        let authored_loop = prop
            .opt_bool("wrap")
            .or_else(|| prop.opt_bool("loop"))
            .unwrap_or(false);
        let read_only = prop.bool("read-only", false);
        let disabled = prop.bool("disabled", false);
        let writable = port_writable && !read_only && !disabled;
        let effective_loop =
            self.effective_looping_for_props(control, per_page, per_move, authored_loop);
        let snaps = Snaps::compute(
            Self::slides(control),
            per_page,
            per_move,
            page_value,
            writable,
            effective_loop,
        );
        (
            i64::try_from(snaps.pages).unwrap_or(i64::MAX),
            snaps.destination(Move::Previous).is_some(),
            snaps.destination(Move::Next).is_some(),
        )
    }

    pub(in crate::runtime) fn candidate_outputs(
        slides: usize,
        prop: TypedProps<'_>,
        page_value: &UiValue,
        writable: bool,
        measured_can_loop: Option<bool>,
    ) -> (i64, bool, bool) {
        let per_page = positive(&prop.raw("slides-per-page"));
        let per_move = prop
            .finite_f64("slides-per-move")
            .map(|step| (step as usize).clamp(1, per_page));
        let authored_loop = prop
            .opt_bool("wrap")
            .or_else(|| prop.opt_bool("loop"))
            .unwrap_or(false);
        let looping = authored_loop && measured_can_loop.unwrap_or(true);
        let snaps = Snaps::compute(slides, per_page, per_move, page_value, writable, looping);
        (
            i64::try_from(snaps.pages).unwrap_or(i64::MAX),
            snaps.destination(Move::Previous).is_some(),
            snaps.destination(Move::Next).is_some(),
        )
    }

    pub(super) fn activation(&self, control: &ControlState, target: NodeId) -> Option<Move> {
        let mut dots = 0;
        let mut thumbs = 0;
        for part in &control.parts {
            let movement = match part.owner.part {
                PREVIOUS => Move::Previous,
                NEXT => Move::Next,
                DOT => {
                    dots += 1;
                    Move::Page(dots)
                }
                CAROUSEL_THUMB => {
                    let index = thumbs;
                    thumbs += 1;
                    let snaps = self.snaps(control);
                    let target_page = snaps.thumb_page(index, self.per_page, self.per_move);
                    if target_page == 0 {
                        continue;
                    }
                    Move::Page(target_page)
                }
                _ => continue,
            };
            if part.node == target {
                return Some(movement);
            }
        }
        None
    }

    pub(super) fn is_settling(&self) -> bool {
        self.track.is_settling()
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.swipe
            .is_some_and(|swipe| swipe.lease.capture_token().is_some())
    }

    pub(super) fn key(&self, tree: &UiTree, node: NodeId, key: KeyCode) -> Option<Move> {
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

    pub(in crate::runtime) fn activate(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        if !ControlAdmission::Routed(origin.surface, origin.seat).allows(
            tree,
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
        if carousel.stop_on_interaction
            && !carousel.autoplay_paused
            && let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior
        {
            carousel.autoplay_paused = true;
            carousel.autoplay_resume_wrap = false;
            carousel.phase = CarouselPhase::Idle;
        }
        let edit = Self::commit(
            runtime,
            tree,
            store,
            id,
            origin,
            movement,
            ChangeReason::TriggerToggle,
        );
        if edit.is_none()
            && matches!(&runtime.controls[id].behavior, Behavior::Carousel(c) if c.stop_on_interaction && c.autoplay_paused)
        {
            runtime.project(tree, id);
        }
        edit
    }

    pub(in crate::runtime) fn activate_autoplay_toggle(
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
            || !carousel.can_navigate(control)
            || control.part(AUTOPLAY_TOGGLE) != Some(origin.target)
            || !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                origin.target,
                Interaction::Activate,
            )
        {
            return false;
        }
        runtime.set_carousel_autoplay_paused(tree, id, !carousel.autoplay_paused)
    }

    pub(super) fn commit(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        movement: Move,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let root = runtime.controls[id].root;
        let (next, move_dir) = {
            let control = &runtime.controls[id];
            let Behavior::Carousel(carousel) = &control.behavior else {
                return None;
            };
            let next = carousel.snaps(control).destination(movement)?;
            let rtl = carousel.orientation == Orientation::Horizontal && is_rtl(tree, root);
            let sign = drag_sign(carousel.orientation, rtl);
            let dir = match movement {
                Move::Next => Some(-sign),
                Move::Previous => Some(sign),
                _ => None,
            };
            (next, dir)
        };
        if let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior {
            carousel.track.pending_move_dir = move_dir;
        }
        runtime.handle_with_reason(
            tree,
            store,
            origin.surface,
            ControlInput::new(
                origin.target,
                origin.source,
                origin.seat,
                ControlEvent::Commit(UiValue::I64(i64::try_from(next).ok()?)),
            ),
            reason,
        )
    }

    pub(in crate::runtime) fn route(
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
        if runtime.controls[id].part(CAROUSEL_TRACK).is_some() {
            let _ = Self::sync_track(runtime, input.tree, id);
        }
        let control = &runtime.controls[id];
        let root = control.root;
        let Behavior::Carousel(carousel) = &control.behavior else {
            return false;
        };
        let key_move = input
            .key()
            .filter(|_| {
                carousel.can_navigate(control)
                    && ControlAdmission::Routed(input.surface, input.seat).allows(
                        input.tree,
                        root,
                        Interaction::Edit,
                    )
                    && input.tree.input_control_key().is_some()
                    && !input.composing
                    && !input.cleanup_only
            })
            .and_then(|key| carousel.key(input.tree, root, key));
        let (movement, reason, consumed, need_project) = if let Some(movement) = key_move {
            if matches!(input.key(), Some(KeyCode::PageUp | KeyCode::PageDown))
                && carousel.snaps(control).destination(movement).is_none()
            {
                return false;
            }
            if carousel.stop_on_interaction
                && !carousel.autoplay_paused
                && let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior
            {
                carousel.autoplay_paused = true;
                carousel.autoplay_resume_wrap = false;
                carousel.phase = CarouselPhase::Idle;
            }
            (Some(movement), ChangeReason::StepKey, false, false)
        } else if let Some(swipe) = carousel.swipe {
            let viewport = control.part(VIEWPORT).unwrap_or(root);
            let live = carousel.swipe_is_current(input.tree, control, swipe);
            let snaps = carousel.snaps(control);
            let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
                return false;
            };
            let (movement, consumed, dirty) = carousel.route_swipe(
                input,
                swipe,
                viewport,
                live,
                &snaps,
                runtime.timed.now(input.tree),
            );
            (movement, ChangeReason::Drag, consumed, dirty)
        } else {
            if let Some(swipe) = Self::begin_swipe(runtime, input, id)
                && let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior
            {
                if swipe.track_mode {
                    let current = carousel.track.spring.position();
                    let display_pos = if carousel.track.geometry.can_loop {
                        current
                            + wrap_loop_delta(
                                current,
                                carousel.track.geometry.wrap_low,
                                carousel.track.geometry.loop_span,
                            )
                    } else {
                        current
                    };
                    carousel
                        .track
                        .spring
                        .begin_drag_at(display_pos, carousel.spring_response);
                }
                let caught = swipe.caught_target.is_some();
                carousel.swipe = Some(swipe);
                runtime.active.autoplay_carousels.insert(id);
                if caught {
                    runtime.project(input.tree, id);
                }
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
        if need_project {
            if matches!(&runtime.controls[id].behavior, Behavior::Carousel(c) if c.autoplay()) {
                runtime.active.autoplay_carousels.insert(id);
            }
            runtime.project(input.tree, id);
        }
        consumed
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn carousel(&self, id: ControlId) -> Option<&Carousel> {
        match &self.controls.get(id)?.behavior {
            Behavior::Carousel(carousel) => Some(carousel),
            _ => None,
        }
    }

    /// Returns a carousel's explicit autoplay pause state, independent of temporary pauses.
    pub fn carousel_autoplay_paused(&self, id: ControlId) -> Option<bool> {
        Some(self.carousel(id)?.autoplay_paused)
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
        let (root, snaps, currently_paused, stop_on_last) = {
            let Some(control) = self.controls.get(id) else {
                return false;
            };
            let Behavior::Carousel(carousel) = &control.behavior else {
                return false;
            };
            (
                control.root,
                carousel.snaps(control),
                carousel.autoplay_paused,
                carousel.stop_on_last,
            )
        };
        if !tree.interaction_mount_live(root) || currently_paused == paused {
            return false;
        }
        let at_last = snaps.pages > 0 && snaps.page >= snaps.pages;
        let can_wrap_from_last = snaps.destination(Move::Next).is_some();
        if !paused && stop_on_last && at_last && !can_wrap_from_last {
            return false;
        }
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let Behavior::Carousel(carousel) = &mut control.behavior else {
            return false;
        };
        carousel.autoplay_paused = paused;
        carousel.autoplay_resume_wrap = !paused && stop_on_last && at_last && can_wrap_from_last;
        carousel.phase = CarouselPhase::Idle;
        self.project(tree, id);
        true
    }
}

pub(super) fn positive(value: &UiValue) -> usize {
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
    pub(super) fn positive_saturates_at_the_target_word_size() {
        assert_eq!(
            positive(&UiValue::I64(i64::MAX)),
            usize::try_from(i64::MAX).unwrap_or(usize::MAX)
        );
        assert_eq!(positive(&UiValue::I64(i64::MIN)), 1);
    }

    #[test]
    pub(super) fn explicit_slide_stride_is_bounded_and_unset_uses_grouping() {
        let mut carousel = Carousel::default();
        for (step, expected) in [
            (Some(1), Some(1)),
            (Some(2), Some(2)),
            (Some(4), Some(3)),
            (None, None),
        ] {
            carousel.configure(TypedProps::new(&|key: &str| match key {
                "slides-per-page" => UiValue::I64(3),
                "slides-per-move" => step.map_or(UiValue::Null, UiValue::I64),
                _ => UiValue::Null,
            }));
            assert_eq!(carousel.per_move, expected);
        }
    }

    #[test]
    pub(super) fn modular_shortcut_picks_shortest_path_and_respects_half_period_direction() {
        assert!((modular_shortcut(0.0, -600.0, 800.0, None) - 200.0).abs() < 1e-3);
        assert!((modular_shortcut(-600.0, 0.0, 800.0, None) - -800.0).abs() < 1e-3);
        assert!((modular_shortcut(0.0, -400.0, 800.0, Some(-1.0)) - -400.0).abs() < 1e-3);
        assert!((modular_shortcut(0.0, -400.0, 800.0, Some(1.0)) - 400.0).abs() < 1e-3);
    }

    #[test]
    pub(super) fn slide_loop_shift_only_moves_boundary_slides_into_viewport() {
        // 4 slides of 200px, viewport [0, 400], align center at t = +100 -> slide 3 [700, 900] shifts -800 to [-100, 100].
        assert_eq!(slide_loop_shift(100.0, 300.0, 0.0, 400.0, 800.0), 0.0);
        assert_eq!(slide_loop_shift(300.0, 500.0, 0.0, 400.0, 800.0), 0.0);
        assert_eq!(slide_loop_shift(500.0, 700.0, 0.0, 400.0, 800.0), 0.0);
        assert_eq!(slide_loop_shift(700.0, 900.0, 0.0, 400.0, 800.0), -800.0);
    }
}
