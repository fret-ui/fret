use crate::controls::ControlAdmission;
use crate::controls::props::{TypedProps, pixel_property, value_props};
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, FocusMode, InputEvent, KeyCode, MotionSampleLease, NodeId,
    OccupantId, PointerButton, PseudoState as P, SeatId, UiTree, WakeReason,
    behaviors::{
        DragSpring, DragSpringConfig, Interaction, MotionProperty, SpringState, rubber_band,
    },
    input::{ArenaCandidateId, CandidateState, ControlKeys, DragAxis, arena::AxisDragOptions},
    layout::Direction,
    semantics::{AriaCurrent, LiveRegion, Orientation, SemanticsRole as Role},
};
use fret_data::{
    DataStore, UiValue,
    schema::{PropSpec, PropType},
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlEvent, ControlId, ControlInput, ControlKind, ControlPartSpec,
    ControlPortSpec, ControlProjector, ControlSpec, ControlState, EditKey, EditOrigin,
    PartCardinality as Count, PartId, PartPlacement, PortKind,
    controls::{
        Behavior,
        pointer_lease::{PointerLease, PointerLeaseExt},
    },
    logical_axis::{axis_step, drag_sign, horizontal_reversed, is_rtl},
    projector::{Projection, activatable, activation},
    registry::{project, schema_parts, value_ports},
    runtime::{RoutedInput, roving_keys, within},
};

const VIEWPORT: PartId = PartId("viewport");
const CAROUSEL_TRACK: PartId = PartId("carousel_track");
const SLIDE: PartId = PartId("slide");
const PREVIOUS: PartId = PartId("previous");
const NEXT: PartId = PartId("next");
const DOT: PartId = PartId("dot");
const CAROUSEL_THUMB: PartId = PartId("carousel_thumb");
const STATUS: PartId = PartId("status");
const AUTOPLAY_TOGGLE: PartId = PartId("autoplay_toggle");

const TRACK_PART: ControlPartSpec = ControlPartSpec {
    placement: PartPlacement::DescendantOf(VIEWPORT.0),
    ..ControlPartSpec::new(CAROUSEL_TRACK.0, Count::ZeroOrOne)
};
const PARTS: [ControlPartSpec; 9] = [
    ControlPartSpec::new(VIEWPORT.0, Count::ZeroOrOne),
    TRACK_PART,
    ControlPartSpec::new(SLIDE.0, Count::ZeroOrMore),
    ControlPartSpec::new(PREVIOUS.0, Count::ZeroOrOne),
    ControlPartSpec::new(NEXT.0, Count::ZeroOrOne),
    ControlPartSpec::new(DOT.0, Count::ZeroOrMore),
    ControlPartSpec::new(CAROUSEL_THUMB.0, Count::ZeroOrMore),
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
    "data-can-prev",
    "data-can-next",
    "data-loop",
    "data-align",
    "data-settling",
    "aria-roledescription",
];
const SLIDE_ATTRS: &[&str] = &["data-active", "data-in-view", "aria-roledescription"];
const BUTTON_ATTRS: &[&str] = &["data-active", "data-disabled"];

pub(in crate::runtime) const PAGE_COUNT: &str = "page_count";
pub(in crate::runtime) const CAN_PREV: &str = "can_prev";
pub(in crate::runtime) const CAN_NEXT: &str = "can_next";

const DEFAULT_SPRING_RESPONSE: f32 = 0.34;
const MIN_SPRING_RESPONSE: f32 = 0.08;
const MAX_SPRING_RESPONSE: f32 = 1.5;
const TRACK_MAX_VELOCITY: f32 = 4000.0;
const TRACK_FLICK_SPEED: f32 = 350.0;
const DRAG_FREE_COAST_TAU: f32 = 0.28;
const SKIP_SNAPS_COAST_TAU: f32 = 0.22;
const OVER_DRAG_SLOPE: f32 = 0.55;
const PIXEL_SETTLE_POS: f32 = 0.15;
const PIXEL_SETTLE_VEL: f32 = 1.0;

const META_PAGE_COUNT: u8 = 1 << 0;
const META_CAN_PREV: u8 = 1 << 1;
const META_CAN_NEXT: u8 = 1 << 2;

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
        PropSpec::new(
            "snap-align",
            PropType::Enum(fret_data::runtime::controller_keywords::ALIGN),
        ),
        PropSpec::new("wrap", PropType::Bool),
        PropSpec::new("loop", PropType::Bool),
        PropSpec::new("slides-per-page", PropType::Scalar),
        PropSpec::new("slides-per-move", PropType::Scalar),
        PropSpec::new("drag-free", PropType::Bool),
        PropSpec::new("drag-free-snap", PropType::Bool),
        PropSpec::new("contain-scroll", PropType::Bool),
        PropSpec::new("skip-snaps", PropType::Bool),
        PropSpec::new("autoplay", PropType::Scalar),
        PropSpec::new("stop-on-interaction", PropType::Bool),
        PropSpec::new("stop-on-last", PropType::Bool),
        PropSpec::new("spring-response", PropType::Scalar),
        PropSpec::new("swipe-threshold", PropType::Scalar),
        PropSpec::new("swipe", PropType::Bool),
        PropSpec::new("page-prefix", PropType::Text),
    ],
    projections: &[
        project(None, Role::Group, P::DRAGGING, ROOT_ATTRS),
        project(Some(SLIDE), Role::Group, P::empty(), SLIDE_ATTRS),
        project(Some(PREVIOUS), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(Some(NEXT), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(
            Some(DOT),
            Role::Button,
            P::DISABLED.union(P::SELECTED),
            BUTTON_ATTRS,
        ),
        project(
            Some(CAROUSEL_THUMB),
            Role::Button,
            P::DISABLED.union(P::SELECTED),
            BUTTON_ATTRS,
        ),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum CarouselAlign {
    #[default]
    Start,
    Center,
    End,
}

impl CarouselAlign {
    fn from_name(name: &str) -> Self {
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
enum Move {
    Previous,
    Next,
    Page(usize),
    Last,
}

#[derive(Clone, Debug)]
struct Snaps {
    page: usize,
    pages: usize,
    visible: std::ops::Range<usize>,
    writable: bool,
    looping: bool,
}

impl Snaps {
    fn compute(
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

    fn thumb_page(&self, thumb_index: usize, per_page: usize, per_move: Option<usize>) -> usize {
        if self.pages == 0 {
            return 0;
        }
        let step = per_move.unwrap_or(per_page).max(1);
        (thumb_index / step + 1).min(self.pages)
    }
}

#[derive(Debug, Clone, Copy)]
struct SampleChannel {
    lease: MotionSampleLease,
    axis: MotionProperty,
    base: f32,
    last_written: Option<f32>,
}

impl SampleChannel {
    fn acquire(tree: &mut UiTree, node: NodeId, axis: MotionProperty) -> Option<Self> {
        Some(Self {
            lease: tree.lease_motion_sample(node, axis)?,
            axis,
            base: tree.motion_sample(node, axis)?[0],
            last_written: None,
        })
    }

    fn is_live(&self, tree: &UiTree, occupant: OccupantId, axis: MotionProperty) -> bool {
        self.axis == axis
            && self.lease.occupant() == occupant
            && tree.motion_sample_lease_live(self.lease)
    }

    fn write_offset(&mut self, tree: &mut UiTree, offset: f32) -> bool {
        let value = self.base + offset;
        if !value.is_finite() {
            return false;
        }
        if self
            .last_written
            .is_some_and(|prev| (prev - value).abs() <= 1e-4)
            && tree.motion_sample_lease_live(self.lease)
        {
            return true;
        }
        if tree.write_leased_motion_sample(self.lease, Some([value, 0.0, 0.0, 0.0])) {
            self.last_written = Some(value);
            true
        } else {
            self.last_written = None;
            false
        }
    }

    fn release(self, tree: &mut UiTree) {
        let _ = tree.release_motion_sample(self.lease);
    }
}

#[derive(Debug, Clone, Copy)]
struct LoopSlideLease {
    occupant: OccupantId,
    channel: SampleChannel,
    shift: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GeometrySig {
    viewport: OccupantId,
    track: OccupantId,
    view_start_bits: u32,
    view_end_bits: u32,
    orientation: Orientation,
    rtl: bool,
    align: CarouselAlign,
    per_page: usize,
    per_move: Option<usize>,
    looping: bool,
    contain_scroll: bool,
}

#[derive(Debug, Default)]
struct TrackGeometry {
    sig: Option<GeometrySig>,
    slide_spans: SmallVec<[(OccupantId, f32, f32); 16]>,
    snap_offsets: SmallVec<[f32; 16]>,
    view_start: f32,
    view_end: f32,
    min_offset: f32,
    max_offset: f32,
    loop_span: f32,
    wrap_low: f32,
    can_loop: bool,
    rtl: bool,
}

impl TrackGeometry {
    fn view_size(&self) -> f32 {
        (self.view_end - self.view_start).max(0.0)
    }

    fn clear(&mut self) {
        self.sig = None;
        self.slide_spans.clear();
        self.snap_offsets.clear();
        self.view_start = 0.0;
        self.view_end = 0.0;
        self.min_offset = 0.0;
        self.max_offset = 0.0;
        self.loop_span = 0.0;
        self.wrap_low = 0.0;
        self.can_loop = false;
        self.rtl = false;
    }

    fn band_limit(&self) -> f32 {
        (self.view_size() * 0.35).clamp(48.0, 160.0)
    }

    fn has_scroll_range(&self) -> bool {
        self.can_loop || (self.max_offset - self.min_offset) > 0.5
    }

    fn apply_rubber_band(&self, raw_pos: f32) -> f32 {
        if self.can_loop {
            return raw_pos;
        }
        let limit = self.band_limit();
        if raw_pos < self.min_offset {
            self.min_offset + rubber_band(raw_pos - self.min_offset, limit, OVER_DRAG_SLOPE / limit)
        } else if raw_pos > self.max_offset {
            self.max_offset + rubber_band(raw_pos - self.max_offset, limit, OVER_DRAG_SLOPE / limit)
        } else {
            raw_pos
        }
    }

    fn invert_rubber_band(&self, display_pos: f32) -> f32 {
        if self.can_loop || !display_pos.is_finite() {
            return display_pos;
        }
        let limit = self.band_limit();
        let stiffness = OVER_DRAG_SLOPE / limit;
        if display_pos < self.min_offset {
            self.min_offset
                + fret_core::behaviors::rubber_band_inverse(
                    display_pos - self.min_offset,
                    limit,
                    stiffness,
                )
        } else if display_pos > self.max_offset {
            self.max_offset
                + fret_core::behaviors::rubber_band_inverse(
                    display_pos - self.max_offset,
                    limit,
                    stiffness,
                )
        } else {
            display_pos
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TrackSpring {
    drag: DragSpring,
    rel: SpringState,
    target: f32,
    resting_pos: f32,
    dragging: bool,
    traveling: bool,
}

impl TrackSpring {
    fn new(pos: f32, response: f32) -> Self {
        let pos = if pos.is_finite() { pos } else { 0.0 };
        Self {
            drag: DragSpring::new(pos, carousel_spring_config(response)),
            rel: SpringState::new(0.0, 0.0),
            target: pos,
            resting_pos: pos,
            dragging: false,
            traveling: false,
        }
    }

    fn position(&self) -> f32 {
        if self.dragging {
            self.drag.position()
        } else if self.traveling {
            self.target + self.rel.pos()
        } else {
            self.resting_pos
        }
    }

    fn velocity(&self) -> f32 {
        if self.dragging {
            self.drag.velocity()
        } else if self.traveling {
            self.rel.vel()
        } else {
            0.0
        }
    }

    fn target(&self) -> f32 {
        if self.dragging {
            self.drag.position()
        } else if self.traveling {
            self.target
        } else {
            self.resting_pos
        }
    }

    fn is_settling(&self) -> bool {
        self.traveling
    }

    fn snap_to(&mut self, pos: f32, response: f32) {
        *self = Self::new(pos, response);
    }

    fn set_response(&mut self, response: f32) {
        if !self.dragging && !self.traveling {
            self.drag = DragSpring::new(self.resting_pos, carousel_spring_config(response));
        }
    }

    fn begin_drag_at(&mut self, display_pos: f32, response: f32) {
        let pos = if display_pos.is_finite() {
            display_pos
        } else {
            0.0
        };
        self.drag = DragSpring::new(pos, carousel_spring_config(response));
        self.drag.begin_drag_at(pos);
        self.rel = SpringState::new(0.0, 0.0);
        self.target = pos;
        self.resting_pos = pos;
        self.dragging = true;
        self.traveling = false;
    }

    fn reset_drag_velocity_at(&mut self, display_pos: f32, response: f32) {
        let pos = if display_pos.is_finite() {
            display_pos
        } else {
            self.position()
        };
        self.begin_drag_at(pos, response);
    }

    fn track(&mut self, display_pos: f32, dt: f32) {
        self.drag.track(display_pos, dt);
        self.resting_pos = self.drag.position();
        self.target = self.resting_pos;
    }

    fn start_travel(&mut self, pos: f32, target: f32, vel: f32, response: f32) {
        if !pos.is_finite() || !target.is_finite() {
            self.snap_to(0.0, response);
            return;
        }
        let vel = if vel.is_finite() { vel } else { 0.0 };
        let offset = pos - target;
        if offset.abs() <= PIXEL_SETTLE_POS && vel.abs() <= PIXEL_SETTLE_VEL {
            self.snap_to(target, response);
            return;
        }
        self.dragging = false;
        self.traveling = true;
        self.target = target;
        self.resting_pos = pos;
        self.rel = SpringState::new(offset, 0.0).with_vel(vel);
    }

    fn shift_cycle(&mut self, shift: f32) {
        if !shift.is_finite() || shift == 0.0 {
            return;
        }
        self.target += shift;
        self.resting_pos += shift;
    }

    fn advance(&mut self, dt: f32, response: f32, clamp_bounds: Option<(f32, f32)>) -> bool {
        if !self.traveling {
            return true;
        }
        self.rel.advance(dt, response, 1.0);
        if !self.rel.pos().is_finite() || !self.rel.vel().is_finite() {
            self.snap_to(self.target, response);
            return true;
        }
        if let Some((low, high)) = clamp_bounds {
            let pos = self.target + self.rel.pos();
            if pos < low {
                self.rel = self.rel.with_pos(low - self.target);
                if self.rel.vel() < 0.0 {
                    self.rel = self.rel.with_vel(0.0);
                }
            } else if pos > high {
                self.rel = self.rel.with_pos(high - self.target);
                if self.rel.vel() > 0.0 {
                    self.rel = self.rel.with_vel(0.0);
                }
            }
        }
        if self.rel.pos().abs() <= PIXEL_SETTLE_POS && self.rel.vel().abs() <= PIXEL_SETTLE_VEL {
            self.snap_to(self.target, response);
            return true;
        }
        false
    }
}

#[derive(Debug)]
struct TrackState {
    geometry: TrackGeometry,
    track_channel: Option<SampleChannel>,
    loop_leases: SmallVec<[LoopSlideLease; 8]>,
    spring: TrackSpring,
    initialized: bool,
    in_view: SmallVec<[bool; 16]>,
    last_synced_page: Option<usize>,
    last_effective_loop: Option<bool>,
    settling_free_coast: bool,
    pending_drag_commit: Option<usize>,
    pending_drag_free_commit: Option<usize>,
    pending_move_dir: Option<f32>,
}

impl Default for TrackState {
    fn default() -> Self {
        Self {
            geometry: TrackGeometry::default(),
            track_channel: None,
            loop_leases: SmallVec::new(),
            spring: TrackSpring::new(0.0, DEFAULT_SPRING_RESPONSE),
            initialized: false,
            in_view: SmallVec::new(),
            last_synced_page: None,
            last_effective_loop: None,
            settling_free_coast: false,
            pending_drag_commit: None,
            pending_drag_free_commit: None,
            pending_move_dir: None,
        }
    }
}

impl TrackState {
    fn is_settling(&self) -> bool {
        self.spring.is_settling()
    }

    fn release_loop_leases(&mut self, tree: &mut UiTree) {
        for entry in self.loop_leases.drain(..) {
            entry.channel.release(tree);
        }
    }

    fn release_all_leases(&mut self, tree: &mut UiTree) {
        if let Some(channel) = self.track_channel.take() {
            channel.release(tree);
        }
        self.release_loop_leases(tree);
        self.geometry.clear();
        self.in_view.clear();
        self.initialized = false;
        self.last_synced_page = None;
        self.settling_free_coast = false;
        self.pending_drag_commit = None;
        self.pending_drag_free_commit = None;
        self.pending_move_dir = None;
        self.spring.snap_to(0.0, DEFAULT_SPRING_RESPONSE);
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct TrackSyncDelta {
    geometry_changed: bool,
    loop_changed: bool,
    channel_changed: bool,
    axis_changed: bool,
    rtl_changed: bool,
}

#[derive(Clone, Copy, Debug)]
struct Swipe {
    lease: PointerLease,
    candidate: ArenaCandidateId,
    pressed: OccupantId,
    slide: Option<OccupantId>,
    viewport: OccupantId,
    track: Option<OccupantId>,
    track_mode: bool,
    page: usize,
    orientation: Orientation,
    direction: Direction,
    origin: [f32; 2],
    drag_origin: f32,
    pre_drag_pos: f32,
    sampled_at: Duration,
    last_delta: f32,
    velocity: f32,
    caught_target: Option<f32>,
}

impl Swipe {
    fn sample(
        &mut self,
        tree: &UiTree,
        point: [f32; 2],
        now: Duration,
    ) -> Option<(f32, f32, bool)> {
        let root = self.lease.owner().node();
        let axis = usize::from(self.orientation == Orientation::Vertical);
        let delta =
            tree.layout_point(root, point)?[axis] - tree.layout_point(root, self.origin)?[axis];
        if !delta.is_finite() {
            return None;
        }
        let elapsed = now.saturating_sub(self.sampled_at);
        let dt = if now < self.sampled_at {
            0.0
        } else {
            elapsed.as_secs_f32()
        };
        // A stationary up normally repeats the last move. Don't discard that sample,
        // but don't let a flick survive a hold or a clock discontinuity either.
        let velocity_reset = now < self.sampled_at || elapsed > Duration::from_millis(170);
        if velocity_reset {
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
        Some((delta, dt, velocity_reset))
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
    Settling(bool),
    Autoplay { deadline: Duration },
    Paused { remaining: Option<Duration> },
}

#[derive(Debug)]
pub(crate) struct Carousel {
    orientation: Orientation,
    align: CarouselAlign,
    per_page: usize,
    per_move: Option<usize>,
    looping: bool,
    disabled: bool,
    page_prefix: Option<SmolStr>,
    drag_free: bool,
    drag_free_snap: bool,
    contain_scroll: bool,
    skip_snaps: bool,
    autoplay: Duration,
    autoplay_paused: bool,
    autoplay_resume_wrap: bool,
    stop_on_interaction: bool,
    stop_on_last: bool,
    spring_response: f32,
    threshold: Option<f32>,
    phase: CarouselPhase,
    swipe_enabled: bool,
    swipe: Option<Swipe>,
    last_page: Option<PageTransition>,
    track: TrackState,
    meta_output_mask: u8,
    pub(in crate::runtime) meta_outputs_pending: bool,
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
    fn motion_axis(&self) -> MotionProperty {
        match self.orientation {
            Orientation::Horizontal => MotionProperty::TranslateX,
            Orientation::Vertical => MotionProperty::TranslateY,
        }
    }

    fn page_prefix_str(&self) -> &str {
        self.page_prefix.as_deref().unwrap_or("Page")
    }

    fn can_navigate(&self, control: &ControlState) -> bool {
        control.writable() && !self.disabled
    }

    fn snap_to_canonical(&mut self, target: f32) {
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

    fn snap_settling_spring_to_target(&mut self, tree: &mut UiTree) {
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

    fn effective_looping(&self, control: &ControlState) -> bool {
        self.effective_looping_for_props(control, self.per_page, self.per_move, self.looping)
    }

    fn effective_looping_for_props(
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
        prop: TypedProps<impl Fn(&str) -> UiValue>,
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

    fn live_status(&self) -> bool {
        match self.phase {
            CarouselPhase::Autoplay { .. } => false,
            CarouselPhase::Settling(manual) => manual,
            CarouselPhase::Paused { .. } | CarouselPhase::Dragging { .. } => true,
            // Reaching the end of a non-looping rotation must not announce its last step.
            CarouselPhase::Idle => self.last_page.is_none_or(|page| page.manual),
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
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

    fn slides(control: &ControlState) -> usize {
        control
            .parts
            .iter()
            .filter(|part| part.owner.part == SLIDE)
            .count()
    }

    fn snaps(&self, control: &ControlState) -> Snaps {
        self.snaps_for_value(control, control.accepted_value())
    }

    fn snaps_for_value(&self, control: &ControlState, page_value: &UiValue) -> Snaps {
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
        prop: TypedProps<impl Fn(&str) -> UiValue>,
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
        prop: TypedProps<impl Fn(&str) -> UiValue>,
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

    fn activation(&self, control: &ControlState, target: NodeId) -> Option<Move> {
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

    fn is_settling(&self) -> bool {
        self.track.is_settling()
    }

    fn is_dragging(&self) -> bool {
        self.swipe
            .is_some_and(|swipe| swipe.lease.capture_token().is_some())
    }

    fn sync_track_geometry(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        parts: &[crate::PartBinding],
    ) -> TrackSyncDelta {
        let track_node = parts
            .iter()
            .find(|part| part.owner.part == CAROUSEL_TRACK)
            .map(|part| part.node);
        let Some(track_node) = track_node else {
            let had_state = self.track.track_channel.is_some()
                || !self.track.loop_leases.is_empty()
                || self.track.geometry.sig.is_some()
                || self.track.initialized
                || self.track.is_settling();
            let prev_eff = self.track.last_effective_loop.take();
            if had_state {
                self.track.release_all_leases(tree);
            }
            let loop_changed = prev_eff.is_some_and(|prev| prev != self.looping);
            return TrackSyncDelta {
                geometry_changed: had_state,
                loop_changed,
                channel_changed: had_state,
                axis_changed: false,
                rtl_changed: false,
            };
        };
        let viewport_node = parts
            .iter()
            .find(|part| part.owner.part == VIEWPORT)
            .map(|part| part.node);
        let prev_sig = self.track.geometry.sig;
        let axis = self.motion_axis();
        let axis_changed = prev_sig.is_some_and(|sig| sig.orientation != self.orientation);
        let mut channel_changed = false;

        let track_occ = tree.occupant_id(track_node);
        let viewport_occ = viewport_node.and_then(|node| tree.occupant_id(node));
        // Handle occupant or orientation changes before any early return on collapsed bounds.
        if self
            .track
            .track_channel
            .is_some_and(|ch| track_occ.is_none_or(|occ| !ch.is_live(tree, occ, axis)))
        {
            if let Some(old) = self.track.track_channel.take() {
                old.release(tree);
            }
            self.track.release_loop_leases(tree);
            channel_changed = true;
        }

        let (Some(viewport_node), Some(viewport_occ), Some(track_occ)) =
            (viewport_node, viewport_occ, track_occ)
        else {
            let had_state = self.track.track_channel.is_some()
                || !self.track.loop_leases.is_empty()
                || self.track.geometry.sig.is_some()
                || self.track.initialized
                || self.track.is_settling();
            let prev_eff = self.track.last_effective_loop.take();
            self.track.release_all_leases(tree);
            let loop_changed = prev_eff.is_some_and(|prev| prev != self.looping);
            return TrackSyncDelta {
                geometry_changed: had_state || axis_changed,
                loop_changed,
                channel_changed: channel_changed || had_state,
                axis_changed,
                rtl_changed: false,
            };
        };

        let vertical = self.orientation == Orientation::Vertical;
        let valid_view = tree.content_bounds(viewport_node).and_then(|view_bounds| {
            let (view_start, view_size) = if vertical {
                (view_bounds.y, view_bounds.height)
            } else {
                (view_bounds.x, view_bounds.width)
            };
            let view_end = view_start + view_size;
            (view_start.is_finite()
                && view_size.is_finite()
                && view_size > 0.0
                && view_end.is_finite())
            .then_some((view_start, view_end))
        });
        let Some((view_start, view_end)) = valid_view else {
            let had_state = self.track.track_channel.is_some()
                || !self.track.loop_leases.is_empty()
                || self.track.geometry.sig.is_some()
                || self.track.initialized
                || self.track.is_settling();
            let prev_eff = self.track.last_effective_loop.take();
            if had_state {
                self.track.release_all_leases(tree);
            }
            let loop_changed = prev_eff.is_some_and(|prev| prev != self.looping);
            return TrackSyncDelta {
                geometry_changed: had_state || axis_changed,
                loop_changed,
                channel_changed: channel_changed || had_state,
                axis_changed,
                rtl_changed: false,
            };
        };

        let rtl = !vertical && is_rtl(tree, root);
        let rtl_changed = prev_sig.is_some_and(|sig| sig.rtl != rtl);
        let sig = GeometrySig {
            viewport: viewport_occ,
            track: track_occ,
            view_start_bits: view_start.to_bits(),
            view_end_bits: view_end.to_bits(),
            orientation: self.orientation,
            rtl,
            align: self.align,
            per_page: self.per_page,
            per_move: self.per_move,
            looping: self.looping,
            contain_scroll: self.contain_scroll,
        };
        let mut slides_match = self.track.geometry.sig == Some(sig);
        if slides_match {
            let mut idx = 0usize;
            for part in parts {
                if part.owner.part != SLIDE {
                    continue;
                }
                let Some(occ) = tree.occupant_id(part.node) else {
                    slides_match = false;
                    break;
                };
                let Some(bounds) = tree.bounds(part.node) else {
                    slides_match = false;
                    break;
                };
                let (start, size) = if vertical {
                    (bounds.y, bounds.height)
                } else {
                    (bounds.x, bounds.width)
                };
                let end = start + size.max(0.0);
                if !start.is_finite()
                    || !size.is_finite()
                    || !end.is_finite()
                    || self.track.geometry.slide_spans.get(idx).is_none_or(|prev| {
                        prev.0 != occ
                            || prev.1.to_bits() != start.to_bits()
                            || prev.2.to_bits() != end.to_bits()
                    })
                {
                    slides_match = false;
                    break;
                }
                idx += 1;
            }
            if idx != self.track.geometry.slide_spans.len() {
                slides_match = false;
            }
        }
        let geometry_changed = !slides_match;
        if geometry_changed {
            self.track.geometry.sig = Some(sig);
            self.track.geometry.view_start = view_start;
            self.track.geometry.view_end = view_end;
            self.track.geometry.rtl = rtl;
            self.track.geometry.slide_spans.clear();
            for part in parts {
                if part.owner.part != SLIDE {
                    continue;
                }
                let (Some(occ), Some(bounds)) =
                    (tree.occupant_id(part.node), tree.bounds(part.node))
                else {
                    continue;
                };
                let (start, size) = if vertical {
                    (bounds.y, bounds.height)
                } else {
                    (bounds.x, bounds.width)
                };
                let end = start + size.max(0.0);
                if start.is_finite() && size.is_finite() && end.is_finite() {
                    self.track.geometry.slide_spans.push((occ, start, end));
                }
            }
            self.recompute_snap_offsets();
        }
        if self.track.track_channel.is_none() {
            self.track.track_channel = SampleChannel::acquire(tree, track_node, axis);
            if self.track.track_channel.is_some() {
                channel_changed = true;
            }
        }
        let effective_loop = self.looping && self.track.geometry.can_loop;
        let loop_changed = match self.track.last_effective_loop {
            None => effective_loop != self.looping,
            Some(prev) => prev != effective_loop,
        };
        self.track.last_effective_loop = Some(effective_loop);
        if !self.track.geometry.can_loop && !self.track.loop_leases.is_empty() {
            self.track.release_loop_leases(tree);
            channel_changed = true;
        }
        TrackSyncDelta {
            geometry_changed,
            loop_changed,
            channel_changed,
            axis_changed,
            rtl_changed,
        }
    }

    fn recompute_snap_offsets(&mut self) {
        let geom = &mut self.track.geometry;
        geom.snap_offsets.clear();
        let slides = geom.slide_spans.len();
        let view_size = geom.view_size();
        if slides == 0 || view_size <= 0.0 {
            geom.can_loop = false;
            geom.min_offset = 0.0;
            geom.max_offset = 0.0;
            geom.loop_span = 0.0;
            geom.wrap_low = 0.0;
            return;
        }
        let mut content_min = f32::INFINITY;
        let mut content_max = f32::NEG_INFINITY;
        let mut max_slide_size = 0.0_f32;
        for &(_, start, end) in &geom.slide_spans {
            content_min = content_min.min(start);
            content_max = content_max.max(end);
            max_slide_size = max_slide_size.max((end - start).max(0.0));
        }
        let content_span = (content_max - content_min).max(0.0);
        let trailing_gap = if slides >= 2 {
            if geom.rtl {
                (geom.slide_spans[0].1 - geom.slide_spans[1].2).max(0.0)
            } else {
                (geom.slide_spans[1].1 - geom.slide_spans[0].2).max(0.0)
            }
        } else {
            0.0
        };
        let loop_span = content_span + trailing_gap;
        let can_loop = self.looping
            && slides >= 2
            && view_size > 0.0
            && loop_span > view_size
            && (content_span - max_slide_size) >= view_size - 0.5;
        geom.loop_span = loop_span;
        geom.can_loop = can_loop;

        let step = self.per_move.unwrap_or(self.per_page);
        let tail = slides.saturating_sub(self.per_page);
        let pages = usize::from(slides > 0) + tail.div_ceil(step);
        for p in 0..pages {
            let mut start_idx = p * step;
            if step < self.per_page {
                start_idx = start_idx.min(tail);
            }
            let end_idx = start_idx.saturating_add(self.per_page).min(slides);
            let mut group_min = f32::INFINITY;
            let mut group_max = f32::NEG_INFINITY;
            for &(_, s0, s1) in &geom.slide_spans[start_idx..end_idx] {
                group_min = group_min.min(s0);
                group_max = group_max.max(s1);
            }
            let raw = aligned_offset(
                geom.view_start,
                geom.view_end,
                group_min,
                group_max,
                self.align,
                geom.rtl,
            );
            geom.snap_offsets.push(raw);
        }

        if can_loop {
            let mut min_snap = f32::INFINITY;
            let mut max_snap = f32::NEG_INFINITY;
            for &snap in &geom.snap_offsets {
                min_snap = min_snap.min(snap);
                max_snap = max_snap.max(snap);
            }
            let slack = (loop_span - (max_snap - min_snap)).max(0.0);
            let wrap_high = max_snap + 0.5 * slack;
            let wrap_low = wrap_high - loop_span;
            geom.wrap_low = wrap_low;
            geom.min_offset = wrap_low;
            geom.max_offset = wrap_high;
        } else if self.contain_scroll {
            if content_span <= view_size {
                let single = aligned_offset(
                    geom.view_start,
                    geom.view_end,
                    content_min,
                    content_max,
                    self.align,
                    geom.rtl,
                );
                geom.min_offset = single;
                geom.max_offset = single;
            } else {
                let low = geom.view_end - content_max;
                let high = geom.view_start - content_min;
                geom.min_offset = low.min(high);
                geom.max_offset = low.max(high);
            }
            for snap in &mut geom.snap_offsets {
                *snap = snap.clamp(geom.min_offset, geom.max_offset);
            }
            geom.wrap_low = geom.min_offset;
        } else {
            let mut min_snap = f32::INFINITY;
            let mut max_snap = f32::NEG_INFINITY;
            for &snap in &geom.snap_offsets {
                min_snap = min_snap.min(snap);
                max_snap = max_snap.max(snap);
            }
            geom.min_offset = min_snap;
            geom.max_offset = max_snap;
            geom.wrap_low = min_snap;
        }
    }

    fn apply_track_presentation(&mut self, tree: &mut UiTree) -> bool {
        let raw_pos = self.track.spring.position();
        let display_pos = if self.track.geometry.can_loop {
            raw_pos
                + wrap_loop_delta(
                    raw_pos,
                    self.track.geometry.wrap_low,
                    self.track.geometry.loop_span,
                )
        } else {
            raw_pos
        };
        let track_applied_pos = if let Some(channel) = &mut self.track.track_channel {
            if channel.write_offset(tree, display_pos) {
                display_pos
            } else {
                0.0
            }
        } else {
            0.0
        };
        let axis = self.motion_axis();
        let view_start = self.track.geometry.view_start;
        let view_end = self.track.geometry.view_end;
        let loop_span = self.track.geometry.loop_span;
        let can_loop = self.track.geometry.can_loop;

        // First collect needed boundary shifts based on the actually applied track offset.
        let mut needed: SmallVec<[(OccupantId, f32); 8]> = SmallVec::new();
        if can_loop && loop_span > 0.0 {
            for &(occ, s0, s1) in &self.track.geometry.slide_spans {
                let vis0 = s0 + track_applied_pos;
                let vis1 = s1 + track_applied_pos;
                let shift = slide_loop_shift(vis0, vis1, view_start, view_end, loop_span);
                if shift != 0.0 {
                    needed.push((occ, shift));
                }
            }
        }

        // Release loop leases that are no longer needed or changed axis/occupant.
        let mut idx = 0;
        while idx < self.track.loop_leases.len() {
            let entry = self.track.loop_leases[idx];
            let keep = entry.channel.is_live(tree, entry.occupant, axis)
                && needed.iter().any(|&(occ, _)| occ == entry.occupant);
            if keep {
                idx += 1;
            } else {
                let removed = self.track.loop_leases.swap_remove(idx);
                removed.channel.release(tree);
            }
        }
        // Acquire or update needed loop slide leases; drop if writing fails.
        for &(occ, shift) in &needed {
            if let Some(pos_idx) = self
                .track
                .loop_leases
                .iter()
                .position(|entry| entry.occupant == occ)
            {
                let entry = &mut self.track.loop_leases[pos_idx];
                if (entry.shift - shift).abs() > 1e-4 {
                    if entry.channel.write_offset(tree, shift) {
                        entry.shift = shift;
                    } else {
                        let removed = self.track.loop_leases.swap_remove(pos_idx);
                        removed.channel.release(tree);
                    }
                }
            } else if let Some(mut channel) = SampleChannel::acquire(tree, occ.node(), axis) {
                if channel.write_offset(tree, shift) {
                    self.track.loop_leases.push(LoopSlideLease {
                        occupant: occ,
                        channel,
                        shift,
                    });
                } else {
                    channel.release(tree);
                }
            }
        }

        // Compute in-view strictly from actually applied track offset and boundary shifts.
        let mut in_view_changed = self.track.in_view.len() != self.track.geometry.slide_spans.len();
        if in_view_changed {
            self.track
                .in_view
                .resize(self.track.geometry.slide_spans.len(), false);
        }
        for (idx, &(occ, s0, s1)) in self.track.geometry.slide_spans.iter().enumerate() {
            let applied_shift = self
                .track
                .loop_leases
                .iter()
                .find(|entry| entry.occupant == occ)
                .map_or(0.0, |entry| entry.shift);
            let final0 = s0 + track_applied_pos + applied_shift;
            let final1 = s1 + track_applied_pos + applied_shift;
            let eps = 0.5_f32.min(0.25 * (s1 - s0).max(0.0));
            let visible = final1 > view_start + eps && final0 < view_end - eps;
            if self.track.in_view[idx] != visible {
                self.track.in_view[idx] = visible;
                in_view_changed = true;
            }
        }
        in_view_changed
    }

    fn sync_track_state(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        parts: &[crate::PartBinding],
        accepted_value: &UiValue,
        writable: bool,
        waiting_for_receipt: bool,
    ) -> (bool, bool) {
        let delta = self.sync_track_geometry(tree, root, parts);
        let has_track = parts.iter().any(|part| part.owner.part == CAROUSEL_TRACK);
        if !has_track || self.track.geometry.snap_offsets.is_empty() {
            return (
                delta.geometry_changed || delta.channel_changed,
                delta.loop_changed,
            );
        }
        let slides = parts.iter().filter(|part| part.owner.part == SLIDE).count();
        let looping = self.looping && self.track.geometry.can_loop;
        let snaps = Snaps::compute(
            slides,
            self.per_page,
            self.per_move,
            accepted_value,
            writable && !self.disabled,
            looping,
        );
        let page = snaps.page;
        let snap_idx = page
            .saturating_sub(1)
            .min(self.track.geometry.snap_offsets.len() - 1);
        let desired_snap = self.track.geometry.snap_offsets[snap_idx];
        let mut state_changed =
            delta.geometry_changed || delta.loop_changed || delta.channel_changed;

        // If external page changed while dragging, immediately retire the stale capture
        // and fall through to settle smoothly to the new accepted page.
        if self
            .swipe
            .is_some_and(|swipe| swipe.track_mode && swipe.page != page)
        {
            self.cancel_swipe(tree);
            state_changed = true;
        }

        if !self.track.initialized {
            self.snap_to_canonical(desired_snap);
            self.track.initialized = true;
            self.track.last_synced_page = Some(page);
            self.track.pending_drag_commit = None;
            self.track.pending_drag_free_commit = None;
            self.track.pending_move_dir = None;
            state_changed |= self.apply_track_presentation(tree);
            return (state_changed, delta.loop_changed);
        }

        if self.is_dragging() {
            if delta.geometry_changed || delta.channel_changed {
                state_changed |= self.apply_track_presentation(tree);
            }
            return (state_changed, delta.loop_changed);
        }

        // Detect rejected controlled drag commits so the track rebounds cleanly.
        let rejected_drag = !waiting_for_receipt
            && (self.track.pending_drag_commit.is_some_and(|p| p != page)
                || self
                    .track
                    .pending_drag_free_commit
                    .is_some_and(|p| p != page));
        if rejected_drag {
            self.track.pending_drag_commit = None;
            self.track.pending_drag_free_commit = None;
        }

        if self.track.last_synced_page != Some(page) || rejected_drag {
            if self.track.pending_drag_free_commit == Some(page) {
                self.track.pending_drag_free_commit = None;
                self.track.last_synced_page = Some(page);
            } else if self.track.pending_drag_commit == Some(page) {
                self.track.pending_drag_commit = None;
                self.track.last_synced_page = Some(page);
            } else {
                let current_pos = self.track.spring.position();
                let current_vel = if delta.axis_changed || delta.rtl_changed {
                    0.0
                } else {
                    self.track.spring.velocity()
                };
                let preferred_dir = self.track.pending_move_dir.take();
                let target = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0
                {
                    modular_shortcut(
                        current_pos,
                        desired_snap,
                        self.track.geometry.loop_span,
                        preferred_dir,
                    )
                } else {
                    desired_snap
                };
                self.track.settling_free_coast = false;
                if tree.reduced_motion()
                    || delta.axis_changed
                    || ((current_pos - target).abs() <= PIXEL_SETTLE_POS
                        && current_vel.abs() <= PIXEL_SETTLE_VEL)
                {
                    self.snap_to_canonical(target);
                } else {
                    let vel = if self.track.geometry.can_loop {
                        current_vel
                    } else {
                        clamp_non_loop_launch_velocity(
                            current_pos,
                            target,
                            current_vel,
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                            self.track.geometry.band_limit(),
                            self.spring_response,
                        )
                    };
                    self.track
                        .spring
                        .start_travel(current_pos, target, vel, self.spring_response);
                }
                self.track.last_synced_page = Some(page);
                state_changed = true;
            }
            state_changed |= self.apply_track_presentation(tree);
            return (state_changed, delta.loop_changed);
        }

        if tree.reduced_motion() && self.track.is_settling() {
            let target =
                if !self.drag_free || self.drag_free_snap || !self.track.settling_free_coast {
                    desired_snap
                } else if self.track.geometry.can_loop {
                    self.track.spring.target()
                } else {
                    self.track.spring.target().clamp(
                        self.track.geometry.min_offset,
                        self.track.geometry.max_offset,
                    )
                };
            self.snap_to_canonical(target);
            state_changed = true;
            state_changed |= self.apply_track_presentation(tree);
            return (state_changed, delta.loop_changed);
        }

        if delta.geometry_changed {
            if self.track.is_settling() {
                if delta.axis_changed {
                    self.snap_to_canonical(desired_snap);
                } else if !self.drag_free || self.drag_free_snap || !self.track.settling_free_coast
                {
                    let raw_pos = self.track.spring.position();
                    let current_pos =
                        if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
                            raw_pos
                                + wrap_loop_delta(
                                    raw_pos,
                                    self.track.geometry.wrap_low,
                                    self.track.geometry.loop_span,
                                )
                        } else {
                            let band = self.track.geometry.band_limit();
                            raw_pos.clamp(
                                self.track.geometry.min_offset - band,
                                self.track.geometry.max_offset + band,
                            )
                        };
                    let current_vel = if delta.rtl_changed {
                        0.0
                    } else {
                        self.track.spring.velocity()
                    };
                    let target =
                        if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
                            modular_shortcut(
                                current_pos,
                                desired_snap,
                                self.track.geometry.loop_span,
                                None,
                            )
                        } else {
                            desired_snap
                        };
                    let vel = if self.track.geometry.can_loop {
                        current_vel
                    } else {
                        clamp_non_loop_launch_velocity(
                            current_pos,
                            target,
                            current_vel,
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                            self.track.geometry.band_limit(),
                            self.spring_response,
                        )
                    };
                    self.track
                        .spring
                        .start_travel(current_pos, target, vel, self.spring_response);
                } else {
                    let raw_pos = self.track.spring.position();
                    let mut target = self.track.spring.target();
                    let mut vel = if delta.rtl_changed {
                        0.0
                    } else {
                        self.track.spring.velocity()
                    };
                    let pos = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0
                    {
                        let shift = wrap_loop_delta(
                            raw_pos,
                            self.track.geometry.wrap_low,
                            self.track.geometry.loop_span,
                        );
                        target += shift;
                        raw_pos + shift
                    } else {
                        target = target.clamp(
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                        );
                        let band = self.track.geometry.band_limit();
                        let clamped = raw_pos.clamp(
                            self.track.geometry.min_offset - band,
                            self.track.geometry.max_offset + band,
                        );
                        vel = clamp_non_loop_launch_velocity(
                            clamped,
                            target,
                            vel,
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                            band,
                            self.spring_response,
                        );
                        clamped
                    };
                    self.track
                        .spring
                        .start_travel(pos, target, vel, self.spring_response);
                }
            } else {
                let next_pos = if !self.drag_free
                    || self.drag_free_snap
                    || delta.axis_changed
                    || delta.rtl_changed
                    || !self.track.geometry.has_scroll_range()
                {
                    desired_snap
                } else if self.track.geometry.can_loop {
                    let p = self.track.spring.position();
                    p + wrap_loop_delta(
                        p,
                        self.track.geometry.wrap_low,
                        self.track.geometry.loop_span,
                    )
                } else {
                    self.track.spring.position().clamp(
                        self.track.geometry.min_offset,
                        self.track.geometry.max_offset,
                    )
                };
                self.snap_to_canonical(next_pos);
            }
            state_changed |= self.apply_track_presentation(tree);
        } else if delta.channel_changed {
            state_changed |= self.apply_track_presentation(tree);
        }
        (state_changed, delta.loop_changed)
    }

    pub(in crate::runtime) fn sync_track(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
    ) -> bool {
        let Some(control) = runtime.controls.get_mut(id) else {
            return false;
        };
        let has_track = control
            .parts
            .iter()
            .any(|part| part.owner.part == CAROUSEL_TRACK);
        let root = control.root;
        let writable = control.value_state.writable();
        let waiting = control.waiting_for_receipt();
        let (changed, loop_changed) = match &mut control.behavior {
            Behavior::Carousel(carousel) => carousel.sync_track_state(
                tree,
                root,
                &control.parts,
                &control.value_state.accepted,
                writable,
                waiting,
            ),
            _ => return false,
        };
        if has_track {
            runtime.index.track_carousels.insert(id);
        } else {
            runtime.index.track_carousels.remove(&id);
        }
        if loop_changed {
            if let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior {
                carousel.meta_outputs_pending = true;
            }
            runtime.queue_value_output(id);
        }
        changed
    }

    pub(in crate::runtime) fn sync_all_tracks(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        if runtime.index.track_carousels.is_empty() {
            return;
        }
        let mut ids = std::mem::take(&mut runtime.scratch.carousel);
        ids.clear();
        ids.extend(runtime.index.track_carousels.iter().copied());
        for &id in &ids {
            if !runtime.controls.contains_key(id) {
                runtime.index.track_carousels.remove(&id);
                continue;
            }
            let changed = Self::sync_track(runtime, tree, id);
            if changed {
                let timer_changed = Self::sync_timer(runtime, tree, id);
                if timer_changed || changed {
                    runtime.project_synced_control(tree, id);
                }
            }
        }
        ids.clear();
        if ids.capacity() > runtime.scratch.carousel.capacity() {
            runtime.scratch.carousel = ids;
        }
    }

    fn advance_track_spring(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        elapsed: Duration,
        reduced_motion: bool,
    ) -> bool {
        let _ = Self::sync_track(runtime, tree, id);
        let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
            return false;
        };
        if !carousel.track.is_settling() {
            return false;
        }
        let mut projection_dirty = false;
        if reduced_motion {
            let target = carousel.track.spring.target();
            carousel.snap_to_canonical(target);
            projection_dirty = true;
        } else {
            let dt = elapsed.as_secs_f32().clamp(0.0, 0.25);
            let clamp_bounds = (!carousel.track.geometry.can_loop).then(|| {
                let band = carousel.track.geometry.band_limit();
                (
                    carousel.track.geometry.min_offset - band,
                    carousel.track.geometry.max_offset + band,
                )
            });
            let settled = carousel
                .track
                .spring
                .advance(dt, carousel.spring_response, clamp_bounds);
            if carousel.track.geometry.can_loop && carousel.track.geometry.loop_span > 0.0 {
                let pos = carousel.track.spring.position();
                let shift = wrap_loop_delta(
                    pos,
                    carousel.track.geometry.wrap_low,
                    carousel.track.geometry.loop_span,
                );
                if shift != 0.0 {
                    carousel.track.spring.shift_cycle(shift);
                }
            }
            if settled {
                carousel.track.settling_free_coast = false;
                projection_dirty = true;
            }
        }
        projection_dirty |= carousel.apply_track_presentation(tree);
        projection_dirty
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let snaps = self.snaps(control);
        let page = snaps.page;
        let has_track = control.part(CAROUSEL_TRACK).is_some();
        let rotating = matches!(self.phase, CarouselPhase::Autoplay { .. });
        let dragging = matches!(self.phase, CarouselPhase::Dragging { .. });
        let settling = self.is_settling();
        let can_prev = snaps.destination(Move::Previous).is_some();
        let can_next = snaps.destination(Move::Next).is_some();
        let loop_active = self.effective_looping(control);
        let navigable = self.can_navigate(control);
        let mut root = Projection::default();
        root.attr("aria-roledescription", "carousel");
        root.attr("data-autoplay", if rotating { "running" } else { "paused" });
        root.attr("data-dragging", if dragging { "true" } else { "false" });
        root.attr("data-can-prev", if can_prev { "true" } else { "false" });
        root.attr("data-can-next", if can_next { "true" } else { "false" });
        root.attr("data-loop", if loop_active { "true" } else { "false" });
        root.attr("data-align", self.align.as_str());
        root.attr("data-settling", if settling { "true" } else { "false" });
        root.pseudo.set(P::DRAGGING, dragging);
        root.semantics.orientation = Some(self.orientation);
        projector.project(tree, &SPEC, control.root, None, root);
        let keys = if navigable {
            let mut keys = roving_keys(self.orientation);
            // Core claims keys before ancestor scrolling, so advertise each direction separately.
            keys.set(ControlKeys::PAGE_UP, can_prev);
            keys.set(ControlKeys::PAGE_DOWN, can_next);
            keys
        } else {
            ControlKeys::empty()
        };
        tree.set_control_keys(control.root, keys);
        let dragged_slide = self
            .swipe
            .filter(|swipe| swipe.track_mode)
            .and_then(|swipe| swipe.slide)
            .map(|occ| occ.node());
        let mut slide = 0;
        let mut dot = 0;
        let mut thumb = 0;
        let mut dot_fallback = None;
        let mut nav_fallback = None;
        let mut active_in_view_slides: SmallVec<[NodeId; 4]> = SmallVec::new();
        let mut hidden_focus_seats: SmallVec<[SeatId; 2]> = SmallVec::new();
        let mut disabled_nav_seats: SmallVec<[SeatId; 2]> = SmallVec::new();
        for part in &control.parts {
            let node = part.node;
            let part = part.owner.part;
            let mut projection = Projection::default();
            match part {
                SLIDE => {
                    let slide_index = slide;
                    let active = snaps.visible.contains(&slide_index);
                    slide += 1;
                    let in_view = if has_track && self.track.initialized {
                        self.track
                            .in_view
                            .get(slide_index)
                            .copied()
                            .unwrap_or(active)
                    } else {
                        active
                    };
                    if has_track {
                        tree.set_control_hidden(node, false);
                        let inert = !in_view && dragged_slide != Some(node);
                        if inert {
                            for (seat, focused) in tree.focused_seats() {
                                if within(tree, focused, node)
                                    && !hidden_focus_seats.contains(&seat)
                                {
                                    hidden_focus_seats.push(seat);
                                }
                            }
                        } else if active {
                            active_in_view_slides.push(node);
                        }
                        projection.semantics.inert = inert;
                    } else {
                        if !active {
                            for (seat, focused) in tree.focused_seats() {
                                if within(tree, focused, node)
                                    && !hidden_focus_seats.contains(&seat)
                                {
                                    hidden_focus_seats.push(seat);
                                }
                            }
                        }
                        tree.set_control_hidden(node, !active);
                    }
                    projection.active = active;
                    projection.attr("data-in-view", if in_view { "true" } else { "false" });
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
                    let enabled = current && navigable || snaps.destination(movement).is_some();
                    let hidden = part == DOT && dot > snaps.pages;
                    if hidden {
                        for (seat, focused) in tree.focused_seats() {
                            if within(tree, focused, node) && !hidden_focus_seats.contains(&seat) {
                                hidden_focus_seats.push(seat);
                            }
                        }
                    } else if !enabled && matches!(part, PREVIOUS | NEXT) {
                        for (seat, focused) in tree.focused_seats() {
                            if within(tree, focused, node) && !disabled_nav_seats.contains(&seat) {
                                disabled_nav_seats.push(seat);
                            }
                        }
                    }
                    tree.set_control_hidden(node, hidden);
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    if part == DOT {
                        projection.pseudo.set(P::SELECTED, current);
                        if tree.authored_semantics(node).is_none_or(|semantics| {
                            semantics.label.is_none()
                                && semantics.labelled_by_targets().next().is_none()
                        }) {
                            projection.semantics.label =
                                Some(format!("{} {dot}", self.page_prefix_str()).into());
                        }
                    }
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
                CAROUSEL_THUMB => {
                    let thumb_index = thumb;
                    thumb += 1;
                    let target_page = snaps.thumb_page(thumb_index, self.per_page, self.per_move);
                    let current = if self.per_page == 1 {
                        page == thumb_index + 1
                    } else {
                        snaps.visible.contains(&thumb_index)
                    };
                    let enabled = navigable && target_page > 0;
                    tree.set_control_hidden(node, false);
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    projection.pseudo.set(P::SELECTED, current);
                    if tree.authored_semantics(node).is_none_or(|semantics| {
                        semantics.label.is_none()
                            && semantics.labelled_by_targets().next().is_none()
                    }) {
                        projection.semantics.label =
                            Some(format!("{} {thumb}", self.page_prefix_str()).into());
                    }
                    if current {
                        let mut properties = fret_core::semantics::SemanticsProperties::default();
                        properties.current = Some(AriaCurrent::Page);
                        projection.semantics.properties = Some(std::sync::Arc::new(properties));
                        if dot_fallback.is_none() {
                            dot_fallback = Some(node);
                        }
                    }
                    projection.active = current;
                    projection.semantics.actions = activatable(enabled && target_page != page);
                }
                AUTOPLAY_TOGGLE => {
                    let blocked_at_last = self.stop_on_last && self.autoplay_paused && !can_next;
                    let enabled = !self.autoplay.is_zero() && navigable && !blocked_at_last;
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
        if !hidden_focus_seats.is_empty() {
            let surface = tree.interaction_root(control.root);
            for seat in hidden_focus_seats {
                let slide_fallback = active_in_view_slides
                    .iter()
                    .find_map(|&slide_node| first_focusable_in(tree, surface, seat, slide_node));
                if let Some(target) = dot_fallback
                    .or(nav_fallback)
                    .or(slide_fallback)
                    .or(Some(control.root))
                {
                    let _ = tree.set_focus_for_seat(surface, seat, target);
                }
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

    fn commit(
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
            || !carousel.can_navigate(control)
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
        let track_node = control.part(CAROUSEL_TRACK);
        let track_mode = track_node.is_some();
        let track = if let Some(node) = track_node {
            Some(tree.occupant_id(node)?)
        } else {
            None
        };
        let viewport_node = control.part(VIEWPORT).unwrap_or(root);
        let slide = if track_mode {
            if !within(tree, target, viewport_node) {
                return None;
            }
            // Do not hijack drags initiated on nav arrows or autoplay toggles overlaid inside viewport.
            if std::iter::successors(Some(target), |&node| tree.parent(node))
                .take_while(|&node| node != root)
                .any(|node| {
                    runtime.part_owner(node).is_some_and(|owner| {
                        owner.control == id
                            && matches!(owner.part, PREVIOUS | NEXT | AUTOPLAY_TOGGLE)
                    })
                })
            {
                return None;
            }
            control
                .parts
                .iter()
                .find(|part| part.owner.part == SLIDE && within(tree, target, part.node))
                .and_then(|part| tree.occupant_id(part.node))
        } else {
            let slide_node = control
                .parts
                .iter()
                .filter(|part| part.owner.part == SLIDE)
                .enumerate()
                .find(|(index, part)| {
                    snaps.visible.contains(index) && within(tree, target, part.node)
                })?
                .1
                .node;
            Some(tree.occupant_id(slide_node)?)
        };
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
            || !ControlAdmission::Routed(input.surface, input.seat).allows(
                tree,
                target,
                Interaction::Pointer,
            )
        {
            return None;
        }
        let lease = PointerLease::new(input.tree, input.pointer_route(), root)?;
        let capture = tree.pointer_capture_for_device(lease.device(), lease.pointer())?;
        let pressed = tree.occupant_id(capture.target())?;
        let viewport = tree.occupant_id(viewport_node)?;
        if track_mode {
            if !within(tree, pressed.node(), viewport.node())
                || !lease.has_capture_at(tree, pressed)
            {
                return None;
            }
        } else {
            let slide_occ = slide?;
            if !within(tree, pressed.node(), slide_occ.node())
                || !lease.has_capture_at(tree, pressed)
            {
                return None;
            }
        }
        let horizontal = carousel.orientation == Orientation::Horizontal;
        let direction = tree.resolved_layout_direction(root);
        let (negative, positive) = if track_mode {
            if Self::slides(control) == 0 {
                return None;
            }
            // Track mode allows dragging past bounds for rubber-band resistance.
            (true, true)
        } else {
            let next = snaps.destination(Move::Next).is_some();
            let previous = snaps.destination(Move::Previous).is_some();
            if !next && !previous {
                return None;
            }
            if horizontal_reversed(carousel.orientation, direction.is_rtl()) {
                (previous, next)
            } else {
                (next, previous)
            }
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
            AxisDragOptions::default().with(|options| {
                options.negative = negative;
                options.positive = positive;
                options.claim_on_release = false;
                options.scroll_handoff = false;
            }),
        )?;
        let (drag_origin, pre_drag_pos, caught_target) = if track_mode {
            let current_pos = carousel.track.spring.position();
            let display_pos = if carousel.track.geometry.can_loop {
                current_pos
                    + wrap_loop_delta(
                        current_pos,
                        carousel.track.geometry.wrap_low,
                        carousel.track.geometry.loop_span,
                    )
            } else {
                current_pos
            };
            let caught = carousel
                .track
                .is_settling()
                .then(|| carousel.track.spring.target());
            let snap_idx = page
                .saturating_sub(1)
                .min(carousel.track.geometry.snap_offsets.len().saturating_sub(1));
            let fallback_snap = carousel
                .track
                .geometry
                .snap_offsets
                .get(snap_idx)
                .copied()
                .unwrap_or(0.0);
            let pre_drag_pos = if let Some(target) = caught {
                if carousel.drag_free && !carousel.drag_free_snap {
                    if carousel.track.geometry.can_loop {
                        target
                            + wrap_loop_delta(
                                target,
                                carousel.track.geometry.wrap_low,
                                carousel.track.geometry.loop_span,
                            )
                    } else {
                        target.clamp(
                            carousel.track.geometry.min_offset,
                            carousel.track.geometry.max_offset,
                        )
                    }
                } else {
                    fallback_snap
                }
            } else if carousel.drag_free && !carousel.drag_free_snap {
                if carousel.track.geometry.can_loop {
                    display_pos
                } else {
                    display_pos.clamp(
                        carousel.track.geometry.min_offset,
                        carousel.track.geometry.max_offset,
                    )
                }
            } else {
                fallback_snap
            };
            let drag_origin = carousel.track.geometry.invert_rubber_band(display_pos);
            (drag_origin, pre_drag_pos, caught)
        } else {
            (0.0, 0.0, None)
        };
        Some(Swipe {
            lease,
            candidate,
            pressed,
            slide,
            viewport,
            track,
            track_mode,
            page,
            orientation: carousel.orientation,
            direction,
            origin: point,
            drag_origin,
            pre_drag_pos,
            sampled_at: runtime.timed.now(input.tree),
            last_delta: 0.0,
            velocity: 0.0,
            caught_target,
        })
    }

    fn swipe_is_current(&self, tree: &UiTree, control: &ControlState, swipe: Swipe) -> bool {
        let snaps = self.snaps(control);
        let common = self.swipe_enabled
            && self.can_navigate(control)
            && !control.waiting_for_receipt()
            && self.orientation == swipe.orientation
            && swipe.lease.is_live(tree)
            && swipe.pressed.is_live_in(tree)
            && ControlAdmission::Routed(swipe.lease.surface(), swipe.lease.seat()).allows(
                tree,
                swipe.pressed.node(),
                Interaction::Pointer,
            );
        if !common {
            return false;
        }
        if swipe.track_mode {
            let Some(track) = swipe.track else {
                return false;
            };
            snaps.page == swipe.page
                && control.part(CAROUSEL_TRACK) == Some(track.node())
                && track.is_live_in(tree)
                && control.part(VIEWPORT) == Some(swipe.viewport.node())
                && swipe.viewport.is_live_in(tree)
                && within(tree, swipe.pressed.node(), swipe.viewport.node())
        } else {
            let Some(slide) = swipe.slide else {
                return false;
            };
            snaps.page == swipe.page
                && slide.is_live_in(tree)
                && within(tree, swipe.pressed.node(), slide.node())
                && control
                    .parts
                    .iter()
                    .filter(|part| part.owner.part == SLIDE)
                    .position(|part| part.node == slide.node())
                    .is_some_and(|index| snaps.visible.contains(&index))
        }
    }

    fn route_swipe(
        &mut self,
        input: &mut RoutedInput<'_>,
        mut swipe: Swipe,
        viewport: NodeId,
        live: bool,
        snaps: &Snaps,
        now: Duration,
    ) -> (Option<Move>, bool, bool) {
        let lease = swipe.lease;
        let route = input.pointer_route();
        if live && lease.is_stale_termination(input.tree, route) {
            return (None, false, false);
        }
        let matching = lease.matches_input(route);
        if !live || lease.matches_cancel(route) {
            let dirty = self.cancel_swipe_and_recover(input.tree, snaps, swipe);
            return (None, false, dirty);
        }
        if matching
            && let InputEvent::PointerUp {
                point,
                button: PointerButton::Primary,
                ..
            } = *input.event
        {
            self.swipe = None;
            let root = lease.owner().node();
            let held = lease.capture_token().is_some()
                && lease.accepts_release(input.pointer_route(), input.capture_before, root)
                && lease.ended_as_winner(input.tree, swipe.candidate);
            if swipe.track_mode && !self.track.geometry.snap_offsets.is_empty() {
                if !held {
                    let (movement, dirty) = self.recover_unheld_track(input.tree, snaps, swipe);
                    return (movement, false, dirty);
                }
                if let Some((delta, dt, velocity_reset)) = swipe.sample(input.tree, point, now) {
                    let raw_pos = swipe.drag_origin + delta;
                    let display_pos = self.track.geometry.apply_rubber_band(raw_pos);
                    if velocity_reset {
                        let prev_pos = self.track.spring.position();
                        self.track
                            .spring
                            .reset_drag_velocity_at(prev_pos, self.spring_response);
                    }
                    self.track.spring.track(display_pos, dt);
                }
                let (movement, dirty) = self.release_track_drag(input.tree, snaps, swipe);
                return (movement, true, dirty);
            }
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
                .map(|(delta, _, _)| delta)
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
            return (movement, held, false);
        }
        if !swipe.has_capture(input.tree) {
            let dirty = self.cancel_swipe_and_recover(input.tree, snaps, swipe);
            return (None, false, dirty);
        }
        if !input.cleanup_only
            && matching
            && let InputEvent::PointerMove { point, .. } = *input.event
        {
            let sampled = swipe.sample(input.tree, point, now);
            if lease.candidate_state(input.tree, swipe.candidate) != Some(CandidateState::Claimed) {
                self.swipe = Some(swipe);
                return (None, false, false);
            }
            let newly_claimed = lease.capture_token().is_none();
            if !newly_claimed || swipe.lease.claim(input.tree, Some(swipe.candidate)) {
                let mut dirty = newly_claimed;
                if newly_claimed && self.stop_on_interaction && !self.autoplay_paused {
                    self.autoplay_paused = true;
                    self.autoplay_resume_wrap = false;
                    self.phase = CarouselPhase::Idle;
                }
                if swipe.track_mode
                    && !self.track.geometry.snap_offsets.is_empty()
                    && let Some((delta, dt, velocity_reset)) = sampled
                {
                    let raw_pos = swipe.drag_origin + delta;
                    let display_pos = self.track.geometry.apply_rubber_band(raw_pos);
                    if velocity_reset {
                        let prev_pos = self.track.spring.position();
                        self.track
                            .spring
                            .reset_drag_velocity_at(prev_pos, self.spring_response);
                    }
                    self.track.spring.track(display_pos, dt);
                    dirty |= self.apply_track_presentation(input.tree);
                }
                self.swipe = Some(swipe);
                return (None, true, dirty);
            }
            let dirty = self.cancel_swipe_and_recover(input.tree, snaps, swipe);
            return (None, false, dirty);
        }
        (None, false, false)
    }

    fn recover_unheld_track(
        &mut self,
        tree: &mut UiTree,
        snaps: &Snaps,
        swipe: Swipe,
    ) -> (Option<Move>, bool) {
        if !swipe.track_mode || self.track.geometry.snap_offsets.is_empty() {
            return (None, false);
        }
        if self.drag_free && !self.drag_free_snap {
            // Tapping during a free coast stops it in place (rebounding if overscrolled)
            // and syncs the accepted page to the nearest snap with at most one commit.
            let pos = self.track.spring.position();
            let overscrolled = !self.track.geometry.can_loop
                && (pos < self.track.geometry.min_offset || pos > self.track.geometry.max_offset);
            let rest_pos = if overscrolled {
                let clamped = pos.clamp(
                    self.track.geometry.min_offset,
                    self.track.geometry.max_offset,
                );
                if tree.reduced_motion() {
                    self.snap_to_canonical(clamped);
                } else {
                    self.track.settling_free_coast = true;
                    self.track
                        .spring
                        .start_travel(pos, clamped, 0.0, self.spring_response);
                }
                clamped
            } else {
                let canonical = if self.track.geometry.can_loop {
                    pos + wrap_loop_delta(
                        pos,
                        self.track.geometry.wrap_low,
                        self.track.geometry.loop_span,
                    )
                } else {
                    pos
                };
                self.snap_to_canonical(canonical);
                canonical
            };
            self.apply_track_presentation(tree);
            if swipe.caught_target.is_some() && self.track.geometry.has_scroll_range() {
                let pages = self.track.geometry.snap_offsets.len();
                let current_idx = snaps.page.saturating_sub(1).min(pages - 1);
                let target_page = nearest_snap(
                    rest_pos,
                    &self.track.geometry.snap_offsets,
                    self.track.geometry.can_loop,
                    self.track.geometry.loop_span,
                    false,
                    current_idx,
                )
                .map_or(snaps.page, |(idx, _)| idx + 1);
                if target_page != snaps.page {
                    self.track.pending_drag_free_commit = Some(target_page);
                    self.track.pending_drag_commit = None;
                    return (Some(Move::Page(target_page)), true);
                }
            }
            return (None, overscrolled || swipe.caught_target.is_some());
        }
        let pos = self.track.spring.position();
        let snap_idx = snaps
            .page
            .saturating_sub(1)
            .min(self.track.geometry.snap_offsets.len() - 1);
        let desired = self.track.geometry.snap_offsets[snap_idx];
        let target = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
            modular_shortcut(pos, desired, self.track.geometry.loop_span, None)
        } else {
            desired
        };
        if (pos - target).abs() <= PIXEL_SETTLE_POS {
            self.snap_to_canonical(target);
            self.apply_track_presentation(tree);
            return (None, swipe.caught_target.is_some());
        }
        self.track.settling_free_coast = false;
        if tree.reduced_motion() {
            self.snap_to_canonical(target);
        } else {
            self.track
                .spring
                .start_travel(pos, target, 0.0, self.spring_response);
        }
        self.apply_track_presentation(tree);
        (None, true)
    }

    fn cancel_swipe_and_recover(&mut self, tree: &mut UiTree, snaps: &Snaps, swipe: Swipe) -> bool {
        self.cancel_swipe(tree);
        if !swipe.track_mode || self.track.geometry.snap_offsets.is_empty() {
            return false;
        }
        let pos = self.track.spring.position();
        let snap_idx = snaps
            .page
            .saturating_sub(1)
            .min(self.track.geometry.snap_offsets.len() - 1);
        let desired_snap = self.track.geometry.snap_offsets[snap_idx];
        let desired = if swipe.page != snaps.page || !self.drag_free || self.drag_free_snap {
            self.track.settling_free_coast = false;
            desired_snap
        } else {
            self.track.settling_free_coast = true;
            if self.track.geometry.can_loop {
                swipe.pre_drag_pos
            } else {
                swipe.pre_drag_pos.clamp(
                    self.track.geometry.min_offset,
                    self.track.geometry.max_offset,
                )
            }
        };
        let target = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
            modular_shortcut(pos, desired, self.track.geometry.loop_span, None)
        } else {
            desired
        };
        if (pos - target).abs() <= PIXEL_SETTLE_POS || tree.reduced_motion() {
            self.snap_to_canonical(target);
            self.apply_track_presentation(tree);
            return true;
        }
        self.track
            .spring
            .start_travel(pos, target, 0.0, self.spring_response);
        self.apply_track_presentation(tree);
        true
    }

    fn release_track_drag(
        &mut self,
        tree: &mut UiTree,
        snaps: &Snaps,
        swipe: Swipe,
    ) -> (Option<Move>, bool) {
        let geom = &self.track.geometry;
        let pages = geom.snap_offsets.len();
        if pages == 0 {
            return (None, false);
        }
        let raw_pos = self.track.spring.position();
        let vel = self.track.spring.velocity();
        let sign = drag_sign(swipe.orientation, swipe.direction.is_rtl());
        let reduced = tree.reduced_motion();
        let current_idx = snaps.page.saturating_sub(1).min(pages - 1);

        // Normalize starting position into the canonical loop window before computing release target.
        let pos = if geom.can_loop && geom.loop_span > 0.0 {
            raw_pos + wrap_loop_delta(raw_pos, geom.wrap_low, geom.loop_span)
        } else {
            raw_pos
        };
        let drag_delta = swipe.last_delta;
        let prefer_forward =
            (drag_delta * sign) < 0.0 || ((drag_delta == 0.0) && (vel * sign) < 0.0);

        let (target, target_page, is_drag_free_rest) = if !geom.has_scroll_range() {
            // No effective scroll range (all content fits inside viewport): rebound without
            // committing spurious page jumps while preserving direct clicks on thumbs/dots.
            (geom.min_offset, snaps.page, false)
        } else if self.drag_free {
            let mut projected = pos + vel * DRAG_FREE_COAST_TAU;
            if !geom.can_loop {
                projected = projected.clamp(geom.min_offset, geom.max_offset);
            }
            if self.drag_free_snap {
                let (idx, snap_target) = nearest_snap(
                    projected,
                    &geom.snap_offsets,
                    geom.can_loop,
                    geom.loop_span,
                    prefer_forward,
                    current_idx,
                )
                .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
                (snap_target, idx + 1, false)
            } else {
                let (idx, _) = nearest_snap(
                    projected,
                    &geom.snap_offsets,
                    geom.can_loop,
                    geom.loop_span,
                    prefer_forward,
                    current_idx,
                )
                .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
                (projected, idx + 1, true)
            }
        } else if !geom.can_loop && (pos < geom.min_offset || pos > geom.max_offset) {
            let clamped = pos.clamp(geom.min_offset, geom.max_offset);
            let (idx, snap_target) = nearest_snap(
                clamped,
                &geom.snap_offsets,
                false,
                0.0,
                pos < geom.min_offset && sign > 0.0 || pos > geom.max_offset && sign < 0.0,
                current_idx,
            )
            .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
            (snap_target, idx + 1, false)
        } else if self.skip_snaps {
            let mut projected = pos + vel * SKIP_SNAPS_COAST_TAU;
            if !geom.can_loop {
                projected = projected.clamp(geom.min_offset, geom.max_offset);
            }
            let (mut idx, mut snap_target) = nearest_snap(
                projected,
                &geom.snap_offsets,
                geom.can_loop,
                geom.loop_span,
                prefer_forward,
                current_idx,
            )
            .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
            if idx == current_idx {
                let view_size = geom.view_size();
                let threshold = self
                    .threshold
                    .unwrap_or_else(|| 36.0_f32.min(0.2 * view_size));
                let forward = drag_delta * sign <= -threshold
                    || (drag_delta * sign <= -12.0 && vel * sign <= -TRACK_FLICK_SPEED);
                let backward = drag_delta * sign >= threshold
                    || (drag_delta * sign >= 12.0 && vel * sign >= TRACK_FLICK_SPEED);
                let stepped = if forward {
                    snaps.destination(Move::Next)
                } else if backward {
                    snaps.destination(Move::Previous)
                } else {
                    None
                };
                if let Some(next_page) = stepped {
                    idx = next_page.saturating_sub(1).min(pages - 1);
                    let dir = if forward { Some(-sign) } else { Some(sign) };
                    snap_target = if geom.can_loop && geom.loop_span > 0.0 {
                        modular_shortcut(pos, geom.snap_offsets[idx], geom.loop_span, dir)
                    } else {
                        geom.snap_offsets[idx]
                    };
                }
            }
            (snap_target, idx + 1, false)
        } else {
            let view_size = geom.view_size();
            let threshold = self
                .threshold
                .unwrap_or_else(|| 36.0_f32.min(0.2 * view_size));
            let forward = drag_delta * sign <= -threshold
                || (drag_delta * sign <= -12.0 && vel * sign <= -TRACK_FLICK_SPEED);
            let backward = drag_delta * sign >= threshold
                || (drag_delta * sign >= 12.0 && vel * sign >= TRACK_FLICK_SPEED);
            let (idx, dir) = if forward {
                let dest = snaps.destination(Move::Next).unwrap_or(snaps.page);
                (dest.saturating_sub(1).min(pages - 1), Some(-sign))
            } else if backward {
                let dest = snaps.destination(Move::Previous).unwrap_or(snaps.page);
                (dest.saturating_sub(1).min(pages - 1), Some(sign))
            } else {
                (current_idx, None)
            };
            let snap_target = if geom.can_loop && geom.loop_span > 0.0 {
                modular_shortcut(pos, geom.snap_offsets[idx], geom.loop_span, dir)
            } else {
                geom.snap_offsets[idx]
            };
            (snap_target, idx + 1, false)
        };

        let can_loop = self.track.geometry.can_loop;
        let min_offset = self.track.geometry.min_offset;
        let max_offset = self.track.geometry.max_offset;
        let band_limit = self.track.geometry.band_limit();
        if reduced {
            self.snap_to_canonical(target);
        } else {
            let launch_vel = if can_loop {
                vel
            } else {
                clamp_non_loop_launch_velocity(
                    pos,
                    target,
                    vel,
                    min_offset,
                    max_offset,
                    band_limit,
                    self.spring_response,
                )
            };
            self.track.settling_free_coast = is_drag_free_rest;
            self.track
                .spring
                .start_travel(pos, target, launch_vel, self.spring_response);
        }

        self.apply_track_presentation(tree);
        if target_page != snaps.page {
            if is_drag_free_rest {
                self.track.pending_drag_free_commit = Some(target_page);
                self.track.pending_drag_commit = None;
            } else {
                self.track.pending_drag_commit = Some(target_page);
                self.track.pending_drag_free_commit = None;
            }
            (Some(Move::Page(target_page)), true)
        } else {
            (None, true)
        }
    }

    fn cancel_swipe(&mut self, tree: &mut UiTree) {
        if let Some(swipe) = self.swipe.take() {
            swipe.retire(tree);
        }
    }

    pub(super) fn cancel_swipes_for_seat(runtime: &mut BaseRuntime, input: &mut RoutedInput<'_>) {
        if !matches!(input.event, InputEvent::Cancel { .. })
            || runtime.active.autoplay_carousels.is_empty()
        {
            return;
        }
        let mut ids = std::mem::take(&mut runtime.scratch.carousel);
        ids.clear();
        ids.extend(runtime.active.autoplay_carousels.iter().copied());
        for &id in &ids {
            let matching = matches!(
                runtime.controls.get(id).map(|control| &control.behavior),
                Some(Behavior::Carousel(carousel))
                    if carousel
                        .swipe
                        .is_some_and(|swipe| swipe.lease.matches_cancel(input.pointer_route()))
            );
            if matching {
                let snaps = match &runtime.controls[id].behavior {
                    Behavior::Carousel(c) => c.snaps(&runtime.controls[id]),
                    _ => continue,
                };
                if let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior
                    && let Some(swipe) = carousel.swipe
                {
                    let dirty = carousel.cancel_swipe_and_recover(input.tree, &snaps, swipe);
                    if dirty {
                        runtime.project(input.tree, id);
                    }
                }
            }
        }
        ids.clear();
        if ids.capacity() > runtime.scratch.carousel.capacity() {
            runtime.scratch.carousel = ids;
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
            CarouselPhase::Idle | CarouselPhase::Settling(_) => None,
        };
        if self.is_dragging() {
            CarouselPhase::Dragging { remaining }
        } else if self.is_settling() {
            CarouselPhase::Settling(self.last_page.is_some_and(|page| page.manual))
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
            crate::controls::semantic_relation_target(tree, root, node)
                && tree
                    .text_content(node)
                    .is_none_or(|text| !text.as_str().is_empty())
        });
        let waiting = control.waiting_for_receipt();
        let rotating_write = !carousel.autoplay.is_zero()
            && waiting
            && control.reason() == ChangeReason::Programmatic;
        let interrupted = waiting
            || !tree.window_has_focus(surface)
            || tree
                .pseudo_state(root)
                .intersects(P::HOVERED | P::FOCUS_WITHIN)
            || control
                .parts
                .iter()
                .any(|part| tree.pseudo_state(part.node).contains(P::HOVERED));
        let now = runtime.timed.now(tree);
        let reduced_motion = tree.reduced_motion();
        let can_interact = ControlAdmission::Routed(surface, SeatId::PRIMARY).allows(
            tree,
            root,
            Interaction::Edit,
        );
        let has_next = snaps.destination(Move::Next).is_some();

        let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
            return false;
        };
        let mut presentation_changed = false;
        if stale_swipe && let Some(swipe) = carousel.swipe {
            presentation_changed |= carousel.cancel_swipe_and_recover(tree, &snaps, swipe);
        }
        if reduced_motion && carousel.is_settling() {
            carousel.snap_settling_spring_to_target(tree);
            presentation_changed = true;
        }
        let previous = carousel.last_page;
        let changed = previous.is_some_and(|old| old.visible != page);
        let manually_changed =
            changed && manual && previous.is_some_and(|old| old.accepted != accepted);
        let at_last = pages > 0 && page >= pages;
        if changed {
            if !at_last {
                carousel.autoplay_resume_wrap = false;
            } else if carousel.stop_on_last && !carousel.autoplay.is_zero() {
                carousel.autoplay_paused = true;
                carousel.autoplay_resume_wrap = false;
            }
        } else if previous.is_none()
            && at_last
            && carousel.stop_on_last
            && !carousel.autoplay.is_zero()
            && !carousel.autoplay_resume_wrap
        {
            carousel.autoplay_paused = true;
        }
        let blocked_by_stop_on_last =
            carousel.stop_on_last && at_last && !carousel.autoplay_resume_wrap;
        let eligible = !carousel.autoplay.is_zero()
            && !reduced_motion
            && can_interact
            && has_next
            && !blocked_by_stop_on_last;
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
            CarouselPhase::Settling(false)
        } else {
            carousel.next_phase(now, changed, eligible, interrupted)
        };
        let settling_spring = carousel.is_settling();
        if settling_spring {
            if !runtime
                .timed
                .schedule_motion(tree, id, root, WakeReason::Controller)
            {
                carousel.snap_settling_spring_to_target(tree);
                presentation_changed = true;
                carousel.phase = if rotating_write {
                    CarouselPhase::Settling(false)
                } else {
                    carousel.next_phase(now, false, eligible, interrupted)
                };
                if let CarouselPhase::Autoplay { deadline } = carousel.phase {
                    if !runtime.timed.schedule_deadline(
                        tree,
                        id,
                        root,
                        WakeReason::Controller,
                        deadline,
                    ) {
                        carousel.phase = CarouselPhase::Idle;
                    }
                } else {
                    runtime.timed.remove(&id);
                }
            }
        } else if let CarouselPhase::Autoplay { deadline } = carousel.phase {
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
        let active = carousel.autoplay();
        if active {
            runtime.active.autoplay_carousels.insert(id);
        } else {
            runtime.active.autoplay_carousels.remove(&id);
        }
        before != carousel.phase || presentation_changed
    }

    pub(super) fn refresh_timers(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        if runtime.active.autoplay_carousels.is_empty() {
            return;
        }
        let mut ids = std::mem::take(&mut runtime.scratch.carousel);
        ids.clear();
        ids.extend(runtime.active.autoplay_carousels.iter().copied());
        for &id in &ids {
            if !runtime.controls.contains_key(id) {
                runtime.active.autoplay_carousels.remove(&id);
                continue;
            }
            if Self::sync_timer(runtime, tree, id) {
                runtime.project(tree, id);
            }
            if matches!(&runtime.controls[id].behavior, Behavior::Carousel(carousel) if !carousel.autoplay())
            {
                runtime.active.autoplay_carousels.remove(&id);
            }
        }
        ids.clear();
        if ids.capacity() > runtime.scratch.carousel.capacity() {
            runtime.scratch.carousel = ids;
        }
    }

    pub(super) fn autoplay(&self) -> bool {
        // The timer refresh also reconciles swipes and settling springs when events target elsewhere.
        !self.autoplay.is_zero() && !self.autoplay_paused
            || self.swipe.is_some()
            || self.is_settling()
    }

    pub(super) fn rebase_deadlines(&mut self, old: Duration, now: Duration) -> Option<Duration> {
        if let Some(swipe) = &mut self.swipe {
            swipe.sampled_at = now.saturating_sub(old.saturating_sub(swipe.sampled_at));
        }
        if let CarouselPhase::Autoplay { deadline } = &mut self.phase {
            *deadline = now.saturating_add(deadline.saturating_sub(old));
            Some(*deadline)
        } else {
            None
        }
    }

    pub(crate) fn advance(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        elapsed: Duration,
        reduced_motion: bool,
    ) {
        let has_track = runtime.controls[id].part(CAROUSEL_TRACK).is_some();
        let mut need_project = false;
        if has_track {
            need_project |= Self::advance_track_spring(runtime, tree, id, elapsed, reduced_motion);
        }
        if reduced_motion {
            if Self::sync_timer(runtime, tree, id) || need_project {
                runtime.project(tree, id);
            }
            return;
        }
        let settling = matches!(
            &runtime.controls[id].behavior,
            Behavior::Carousel(carousel) if carousel.is_settling()
        );
        if settling {
            if need_project {
                runtime.project_synced_control(tree, id);
            }
            return;
        }
        let due = {
            let control = &runtime.controls[id];
            match &control.behavior {
                Behavior::Carousel(carousel) => matches!(
                    carousel.phase,
                    CarouselPhase::Autoplay { deadline } if deadline <= runtime.timed.now(tree)
                ),
                _ => false,
            }
        };
        if due {
            let root = runtime.controls[id].root;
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
            if Self::sync_timer(runtime, tree, id) || need_project {
                runtime.project(tree, id);
            }
            return;
        }
        if Self::sync_timer(runtime, tree, id) || need_project {
            runtime.project(tree, id);
        }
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

fn carousel_spring_config(response: f32) -> DragSpringConfig {
    let mut config = DragSpringConfig::default();
    config.response = response.clamp(MIN_SPRING_RESPONSE, MAX_SPRING_RESPONSE);
    config.damping = 1.0;
    config.max_velocity = TRACK_MAX_VELOCITY;
    config.velocity_smoothing = 0.72;
    config
}

fn clamp_non_loop_launch_velocity(
    pos: f32,
    target: f32,
    mut vel: f32,
    min_offset: f32,
    max_offset: f32,
    band_limit: f32,
    response: f32,
) -> f32 {
    if !vel.is_finite() {
        return 0.0;
    }
    if (pos < min_offset && vel < 0.0) || (pos > max_offset && vel > 0.0) {
        vel = 0.0;
    }
    let omega = std::f32::consts::TAU / response.max(MIN_SPRING_RESPONSE);
    let max_boundary_vel = 0.85 * band_limit * std::f32::consts::E * omega;
    if target <= min_offset + 1e-3 && vel < -max_boundary_vel {
        vel = -max_boundary_vel;
    } else if target >= max_offset - 1e-3 && vel > max_boundary_vel {
        vel = max_boundary_vel;
    }
    vel
}

fn first_focusable_in(
    tree: &UiTree,
    surface: NodeId,
    seat: SeatId,
    root: NodeId,
) -> Option<NodeId> {
    let mut stack: SmallVec<[NodeId; 16]> = SmallVec::new();
    stack.push(root);
    while let Some(node) = stack.pop() {
        if tree.focus_mode(node) != FocusMode::None
            && ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Focus)
        {
            return Some(node);
        }
        for &child in tree.children(node).iter().rev() {
            stack.push(child);
        }
    }
    None
}

fn aligned_offset(
    view_start: f32,
    view_end: f32,
    target_min: f32,
    target_max: f32,
    align: CarouselAlign,
    rtl: bool,
) -> f32 {
    match (align, rtl) {
        (CarouselAlign::Start, false) | (CarouselAlign::End, true) => view_start - target_min,
        (CarouselAlign::End, false) | (CarouselAlign::Start, true) => view_end - target_max,
        (CarouselAlign::Center, _) => {
            0.5 * (view_start + view_end) - 0.5 * (target_min + target_max)
        }
    }
}

fn wrap_loop_delta(pos: f32, wrap_low: f32, loop_span: f32) -> f32 {
    if !pos.is_finite() || !loop_span.is_finite() || loop_span <= 0.0 {
        return 0.0;
    }
    let wrapped = wrap_low + (pos - wrap_low).rem_euclid(loop_span);
    let delta = wrapped - pos;
    if delta.abs() <= 1e-4 { 0.0 } else { delta }
}

fn modular_shortcut(from: f32, to: f32, period: f32, preferred_dir: Option<f32>) -> f32 {
    if !from.is_finite() || !to.is_finite() || !period.is_finite() || period <= 0.0 {
        return to;
    }
    let mut diff = (to - from).rem_euclid(period);
    if diff > 0.5 * period {
        diff -= period;
    } else if (diff - 0.5 * period).abs() < 1e-3
        && let Some(dir) = preferred_dir
        && dir < 0.0
    {
        diff -= period;
    }
    from + diff
}

fn slide_loop_shift(s0: f32, s1: f32, view_start: f32, view_end: f32, loop_span: f32) -> f32 {
    if s1 > view_start && s0 < view_end {
        return 0.0;
    }
    let view_center = 0.5 * (view_start + view_end);
    let slide_center = 0.5 * (s0 + s1);
    let k = ((view_center - slide_center) / loop_span).round();
    if k != 0.0 && k.is_finite() {
        let shift = k * loop_span;
        if s1 + shift > view_start && s0 + shift < view_end {
            return shift;
        }
    }
    0.0
}

fn nearest_snap(
    pos: f32,
    snap_offsets: &[f32],
    can_loop: bool,
    loop_span: f32,
    prefer_forward: bool,
    current_idx: usize,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32, f32)> = None;
    for (idx, &snap) in snap_offsets.iter().enumerate() {
        let target = if can_loop && loop_span > 0.0 {
            modular_shortcut(pos, snap, loop_span, None)
        } else {
            snap
        };
        let dist = (target - pos).abs();
        let replace = match best {
            None => true,
            Some((best_idx, best_target, best_dist)) => {
                if dist < best_dist - 1e-3 {
                    true
                } else if (dist - best_dist).abs() <= 1e-3 {
                    if idx == current_idx {
                        true
                    } else if best_idx == current_idx {
                        false
                    } else if (target - best_target).abs() <= 1e-3 {
                        idx.abs_diff(current_idx) < best_idx.abs_diff(current_idx)
                    } else {
                        prefer_forward
                    }
                } else {
                    false
                }
            }
        };
        if replace {
            best = Some((idx, target, dist));
        }
    }
    best.map(|(idx, target, _)| (idx, target))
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

    #[test]
    fn modular_shortcut_picks_shortest_path_and_respects_half_period_direction() {
        assert!((modular_shortcut(0.0, -600.0, 800.0, None) - 200.0).abs() < 1e-3);
        assert!((modular_shortcut(-600.0, 0.0, 800.0, None) - -800.0).abs() < 1e-3);
        assert!((modular_shortcut(0.0, -400.0, 800.0, Some(-1.0)) - -400.0).abs() < 1e-3);
        assert!((modular_shortcut(0.0, -400.0, 800.0, Some(1.0)) - 400.0).abs() < 1e-3);
    }

    #[test]
    fn slide_loop_shift_only_moves_boundary_slides_into_viewport() {
        // 4 slides of 200px, viewport [0, 400], align center at t = +100 -> slide 3 [700, 900] shifts -800 to [-100, 100].
        assert_eq!(slide_loop_shift(100.0, 300.0, 0.0, 400.0, 800.0), 0.0);
        assert_eq!(slide_loop_shift(300.0, 500.0, 0.0, 400.0, 800.0), 0.0);
        assert_eq!(slide_loop_shift(500.0, 700.0, 0.0, 400.0, 800.0), 0.0);
        assert_eq!(slide_loop_shift(700.0, 900.0, 0.0, 400.0, 800.0), -800.0);
    }
}
