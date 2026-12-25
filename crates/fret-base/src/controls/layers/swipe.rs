use fret_core::{
    behaviors::{DragSpringConfig, rubber_band},
    input::{ArenaCandidateId, CandidateState, DragAxis, GestureSpec, arena::AxisDragOptions},
};

use crate::controls::pointer_lease::{PointerLease, PointerLeaseExt};

use super::*;

const SWIPE_FLING_SPEED: f32 = 650.0;
const SNAP_VELOCITY_THRESHOLD: f32 = 400.0;
const SNAP_FAST_FLING_SPEED: f32 = 2000.0;
const SWIPE_SAMPLE_WINDOW: Duration = Duration::from_millis(100);
const OVER_DRAG_LIMIT: f32 = 64.0;
const OVER_DRAG_SLOPE: f32 = 0.55;

pub(super) fn retarget_spring_c1(spring: DragSpring, target: f32) -> Option<DragSpring> {
    let pos = spring.position();
    if (pos - target).abs() < 0.1 && spring.velocity().abs() < 0.5 {
        return None;
    }
    let mut config = spring.config();
    config.velocity_smoothing = 1.0;
    let vel = spring
        .velocity()
        .clamp(-config.max_velocity, config.max_velocity);
    let mut next = DragSpring::new(pos - vel * 0.001, config);
    next.track(pos, 0.001);
    next.release(target);
    (!next.settled()).then_some(next)
}

pub(super) fn start_snap_spring(from: f32, target: f32) -> Option<DragSpring> {
    if (from - target).abs() < 0.1 {
        return None;
    }
    let mut config = DragSpringConfig::default();
    config.response = BACKDROP_RESPONSE;
    config.velocity_smoothing = 1.0;
    let mut spring = DragSpring::new(from, config);
    spring.release(target);
    (!spring.settled()).then_some(spring)
}

impl SnapPoints {
    pub(super) fn select_target(&self, offset: f32, velocity: f32) -> Option<f32> {
        let extent = self.extent?;
        let opening = 1.0 - (offset / extent).clamp(0.0, 1.0);
        if velocity >= SNAP_FAST_FLING_SPEED {
            self.fractions.first().copied()
        } else if velocity <= -SNAP_FAST_FLING_SPEED {
            self.fractions.last().copied()
        } else if velocity >= SNAP_VELOCITY_THRESHOLD {
            self.fractions
                .iter()
                .rfind(|&&point| point < opening)
                .or_else(|| self.fractions.first())
                .copied()
        } else if velocity <= -SNAP_VELOCITY_THRESHOLD {
            self.fractions
                .iter()
                .find(|&&point| point > opening)
                .or_else(|| self.fractions.last())
                .copied()
        } else {
            Self::nearest(&self.fractions, opening)
        }
    }
}

impl Layers {
    pub(super) fn at_edge(&self) -> bool {
        matches!(self.kind, ControlKind::Sheet | ControlKind::Drawer)
    }

    pub(super) fn swipe_offset(&self) -> Option<f32> {
        self.swipe
            .filter(|swipe| swipe.claimed || swipe.offset() != 0.0 || self.snap_points.is_some())
            .map(Swipe::offset)
            .or_else(|| self.release.map(SwipeRelease::offset))
            .or_else(|| self.recovery.map(DragSpring::position))
            .or_else(|| {
                let offset = self
                    .snap_points
                    .as_ref()?
                    .presented_offset(self.placement.side);
                (offset != 0.0).then_some(offset)
            })
    }

    pub(super) fn swipe_extent(&self, tree: &UiTree, content: NodeId) -> Option<f32> {
        if let Some(clip) = &self.snap_clip
            && clip.side == self.placement.side
            && clip.full_extent > 0.0
            && clip.full_extent.is_finite()
        {
            return Some(clip.full_extent);
        }
        let bounds = tree.local_bounds(content)?;
        let extent = match self.placement.side {
            PlacementSide::Above | PlacementSide::Below => bounds.height,
            PlacementSide::Left | PlacementSide::Right => bounds.width,
        };
        (extent > 0.0 && extent.is_finite()).then_some(extent)
    }

    pub(super) fn swipe_is_current(
        &self,
        tree: &UiTree,
        swipe: Swipe,
        content: Option<NodeId>,
    ) -> bool {
        self.swipe_enabled
            && swipe.direction == self.placement.side.into()
            && swipe
                .drawer
                .is_some_and(|drawer| Some(drawer.content.node) == content)
            && swipe.is_live(tree)
    }

    pub(super) fn target_resting_offset(&self) -> f32 {
        self.snap_points
            .as_ref()
            .map_or(0.0, |points| points.presented_offset(self.placement.side))
    }

    pub(super) fn recover_swipe(&mut self, tree: &UiTree, release: Option<SwipeRelease>) {
        let target = self.target_resting_offset();
        self.recover_swipe_to(tree, release, target);
    }

    pub(super) fn recover_swipe_to(
        &mut self,
        tree: &UiTree,
        release: Option<SwipeRelease>,
        target: f32,
    ) {
        let Some(release) = release.filter(|release| {
            self.swipe_enabled
                && release.direction == self.placement.side.into()
                && release.lease.owner().is_live_in(tree)
                && !tree.reduced_motion()
        }) else {
            return;
        };
        let mut spring = release.motion;
        spring.release(target);
        self.recovery = (!spring.settled()).then_some(spring);
    }

    pub(super) fn reset_swipe(&mut self, tree: &mut UiTree) {
        cancel_swipe(tree, &mut self.swipe);
        self.release = None;
        self.recovery = None;
    }

    pub(super) fn lost_swipe_capture(&self, tree: &UiTree) -> bool {
        self.swipe
            .is_some_and(|swipe| !swipe.has_capture(tree) && !swipe.scroll_capture(tree))
    }

    pub(super) fn swipe_extent_changed(&self, tree: &UiTree, content: NodeId) -> bool {
        let extent = self.swipe_extent(tree, content);
        self.snap_points
            .as_ref()
            .is_some_and(|points| points.extent != extent)
            || self
                .swipe
                .and_then(|swipe| swipe.drawer)
                .is_some_and(|drawer| Some(drawer.extent) != extent)
    }

    fn sync_swipe_geometry(&mut self, tree: &mut UiTree, content: NodeId, now: Duration) {
        let prev_extent = self.snap_points.as_ref().and_then(|points| points.extent);
        let extent = self.swipe_extent(tree, content);
        if let Some(points) = &mut self.snap_points {
            points.extent = extent;
        }
        let Some(extent) = extent else {
            self.reset_swipe(tree);
            return;
        };
        let extent_changed = prev_extent.is_some_and(|prev| (prev - extent).abs() > f32::EPSILON);
        // A panel that shrank beyond the pointer's offset has no visible grab point.
        if self.swipe.is_some_and(|swipe| {
            swipe.drawer.is_some_and(|drawer| {
                drawer.extent != extent && swipe.offset() * swipe.direction.sign() >= extent
            })
        }) {
            self.reset_swipe(tree);
            return;
        }
        if let Some(swipe) = &mut self.swipe {
            swipe.rebase_drawer(extent, self.snap_points.as_deref(), now);
        }
        let target = self.target_resting_offset();
        if let Some(spring) = self.recovery {
            if tree.reduced_motion() {
                self.recovery = None;
            } else if (spring.target() - target).abs() > f32::EPSILON {
                if extent_changed {
                    // Discard the original release sample instead of replaying its fling on resize.
                    let mut next = spring;
                    next.begin_drag();
                    next.release(target);
                    self.recovery = (!next.settled()).then_some(next);
                } else if self
                    .snap_points
                    .as_ref()
                    .is_none_or(|points| points.retarget_from.is_none())
                {
                    // Preserve live momentum on snap target changes (C^1 continuity).
                    self.recovery = retarget_spring_c1(spring, target);
                }
            } else if spring.settled() {
                self.recovery = None;
            }
        }
    }

    pub(super) fn reconcile_swipe(
        &mut self,
        tree: &mut UiTree,
        content: Option<NodeId>,
        now: Duration,
    ) {
        if self.swipe_enabled
            && let Some(content) = content
        {
            self.sync_swipe_geometry(tree, content, now);
        }
        if !self.swipe_enabled
            || self
                .swipe
                .is_some_and(|swipe| !self.swipe_is_current(tree, swipe, content))
            || self
                .release
                .is_some_and(|swipe| swipe.direction != self.placement.side.into())
        {
            self.reset_swipe(tree);
        } else if self.lost_swipe_capture(tree) {
            let release = self.swipe.map(|swipe| swipe.finish(false, true, now));
            cancel_swipe(tree, &mut self.swipe);
            self.recover_swipe(tree, release);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum SwipeDirection {
    Left,
    Right,
    Up,
    Down,
}

impl From<PlacementSide> for SwipeDirection {
    fn from(side: PlacementSide) -> Self {
        match side {
            PlacementSide::Above => Self::Up,
            PlacementSide::Below => Self::Down,
            PlacementSide::Left => Self::Left,
            PlacementSide::Right => Self::Right,
        }
    }
}

impl SwipeDirection {
    fn axis(self) -> DragAxis {
        match self {
            Self::Left | Self::Right => DragAxis::Horizontal,
            Self::Up | Self::Down => DragAxis::Vertical,
        }
    }

    pub(super) fn sign(self) -> f32 {
        match self {
            Self::Left | Self::Up => -1.0,
            Self::Right | Self::Down => 1.0,
        }
    }

    fn axes(self, delta: [f32; 2]) -> (f32, f32) {
        let axis = usize::from(self.axis() == DragAxis::Vertical);
        (delta[axis] * self.sign(), delta[1 - axis])
    }
}

#[derive(Debug, Clone, Copy)]
struct DrawerCandidate {
    id: ArenaCandidateId,
    content: OccupantId,
    opening: u64,
    scroll_has_room: bool,
    extent: f32,
    open_offset: f32,
    dismiss_offset: Option<f32>,
    drag_origin: f32,
    band_limit: f32,
}

impl DrawerCandidate {
    fn limits(extent: f32, points: Option<&SnapPoints>) -> (f32, Option<f32>) {
        points.map_or((0.0, None), |points| {
            let (min, max) = points.limits();
            ((1.0 - max) * extent, Some((1.0 - min) * extent))
        })
    }

    // Invert resistance so a re-grab or a resize preserves the displayed position.
    fn origin(position: f32, open_offset: f32) -> (f32, f32) {
        let over_drag = (open_offset - position).max(0.0);
        let band_limit = OVER_DRAG_LIMIT.max(2.0 * over_drag);
        let raw = over_drag * (band_limit / (band_limit - over_drag)) / OVER_DRAG_SLOPE;
        (position + over_drag - raw, band_limit)
    }

    fn offset(self, distance: f32) -> f32 {
        let offset = self.drag_origin + distance;
        if offset < self.open_offset {
            self.open_offset
                + rubber_band(
                    offset - self.open_offset,
                    self.band_limit,
                    OVER_DRAG_SLOPE / self.band_limit,
                )
        } else {
            offset.min(self.extent.max(self.drag_origin))
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::runtime) struct Swipe {
    pub(super) lease: PointerLease,
    pressed: OccupantId,
    direction: SwipeDirection,
    drawer: Option<DrawerCandidate>,
    origin: [f32; 2],
    // A sample from before the injected clock's epoch can have a negative timestamp.
    sample_at_ns: i128,
    sample_distance: f32,
    distance: f32,
    toast_origin: f32,
    motion: DragSpring,
    pub(in crate::runtime) claimed: bool,
}

impl Swipe {
    fn begin(
        input: &RoutedInput<'_>,
        owner: NodeId,
        direction: SwipeDirection,
        now: Duration,
    ) -> Option<Self> {
        let tree = &*input.tree;
        let InputEvent::PointerDown {
            point,
            button: PointerButton::Primary,
            ..
        } = *input.event
        else {
            return None;
        };
        let pressed = input.target.filter(|&target| within(tree, target, owner))?;
        if input.cleanup_only
            || !point.into_iter().all(f32::is_finite)
            || tree.swipe_press_reserved(pressed, owner)
        {
            return None;
        }
        let mut config = DragSpringConfig::default();
        config.response = 0.32;
        config.velocity_smoothing = 1.0;
        let swipe = Self {
            lease: PointerLease::new(input.tree, input.pointer_route(), owner)?,
            pressed: tree.occupant_id(pressed)?,
            direction,
            drawer: None,
            origin: point,
            sample_at_ns: now.as_nanos() as i128,
            sample_distance: 0.0,
            distance: 0.0,
            toast_origin: 0.0,
            motion: DragSpring::new(0.0, config),
            claimed: false,
        };
        (swipe.has_capture(tree)
            && tree
                .pointer_press_count_for_device(swipe.lease.device(), swipe.lease.pointer())
                .is_some())
        .then_some(swipe)
    }

    pub(in crate::runtime) fn owner(self) -> NodeId {
        self.lease.owner().node
    }

    pub(in crate::runtime) fn offset(self) -> f32 {
        self.motion.position()
    }

    fn is_live(self, tree: &UiTree) -> bool {
        self.lease.is_live(tree)
            && self.pressed.is_live_in(tree)
            && within(tree, self.pressed.node, self.owner())
            && tree.can_interact_for_seat(
                self.lease.surface(),
                self.lease.seat(),
                self.pressed.node,
                Interaction::Pointer,
            )
            && self.drawer.is_none_or(|drawer| {
                drawer.content.is_live_in(tree)
                    && within(tree, self.owner(), drawer.content.node)
                    && tree.layer_surface(drawer.content.node) == Some(self.lease.surface())
                    && tree.layer_open_generation(drawer.content.node) == Some(drawer.opening)
                    && !tree.layer_dismissal_blocked(self.lease.surface(), drawer.content.node)
            })
    }

    pub(in crate::runtime) fn has_capture(self, tree: &UiTree) -> bool {
        let owner = if self.claimed {
            self.lease.owner()
        } else {
            self.pressed
        };
        self.is_live(tree)
            && self.lease.has_capture_at(tree, owner)
            && self.drawer.is_none_or(|drawer| {
                matches!(
                    self.lease.candidate_state(tree, drawer.id),
                    Some(CandidateState::Pending | CandidateState::Claimed)
                )
            })
    }

    pub(super) fn scroll_capture(self, tree: &UiTree) -> bool {
        self.is_live(tree)
            && self.drawer.is_some_and(|drawer| {
                self.lease.candidate_state(tree, drawer.id) == Some(CandidateState::Pending)
            })
            && self
                .lease
                .gesture()
                .and_then(|gesture| tree.gesture_arena().winner_registration(gesture))
                .is_some_and(|registration| {
                    matches!(registration.spec, GestureSpec::ScrollPan { .. })
                })
            && tree
                .pointer_capture_for_device(self.lease.device(), self.lease.pointer())
                .is_some_and(|capture| {
                    within(tree, capture.target, self.owner())
                        && within(tree, self.pressed.node, capture.target)
                })
    }

    pub(in crate::runtime) fn regrab_toast(&mut self, position: f32) {
        self.toast_origin = position * self.direction.sign();
        self.motion.begin_drag_at(position);
    }

    fn rebase_drawer(&mut self, extent: f32, points: Option<&SnapPoints>, now: Duration) {
        let Some(drawer) = &mut self.drawer else {
            return;
        };
        let (open, dismiss) = DrawerCandidate::limits(extent, points);
        if (drawer.extent, drawer.open_offset, drawer.dismiss_offset) == (extent, open, dismiss) {
            return;
        }
        let position = self.motion.position() * self.direction.sign();
        let (origin, limit) = DrawerCandidate::origin(position, open);
        drawer.extent = extent;
        drawer.open_offset = open;
        drawer.dismiss_offset = dismiss;
        drawer.drag_origin = origin - self.distance;
        drawer.band_limit = limit;
        self.sample_distance = self.distance;
        self.sample_at_ns = now.as_nanos() as i128;
        self.motion.begin_drag();
    }

    fn offset_at(self, distance: f32) -> f32 {
        let offset = self.drawer.map_or_else(
            || (self.toast_origin + distance).max(0.0),
            |drawer| drawer.offset(distance),
        );
        offset * self.direction.sign()
    }

    fn track(&mut self, distance: f32, now: Duration) {
        self.distance = distance;
        let offset = self.offset_at(distance);
        let elapsed = self.sample_age_ns(now);
        if distance == self.sample_distance || elapsed == 0 {
            self.motion.track(offset, 0.0);
            return;
        }
        if elapsed <= SWIPE_SAMPLE_WINDOW.as_nanos() as i128 {
            // Several events can share the injected timestamp. Measure from the last timed sample.
            self.motion.track(self.offset_at(self.sample_distance), 0.0);
            self.motion
                .track(offset, (elapsed as f32 * 1e-9).max(0.004));
        } else {
            self.motion.begin_drag_at(offset);
            self.motion.track(offset, 0.0);
        }
        self.sample_at_ns = now.as_nanos() as i128;
        self.sample_distance = distance;
    }

    fn sample_age_ns(&self, now: Duration) -> i128 {
        (now.as_nanos() as i128 - self.sample_at_ns).max(0)
    }

    pub(super) fn rebase_sample(&mut self, old: Duration, now: Duration) {
        self.sample_at_ns = now.as_nanos() as i128 - self.sample_age_ns(old);
    }

    fn handoff_scroll(&mut self, tree: &mut UiTree, point: [f32; 2], now: Duration) {
        let owner = self.owner();
        let Some(drawer) = &mut self.drawer else {
            return;
        };
        let had_room = drawer.scroll_has_room;
        drawer.scroll_has_room = !at_scroll_edge(tree, self.pressed.node, owner, self.direction);
        let (distance, _) = self
            .direction
            .axes([point[0] - self.origin[0], point[1] - self.origin[1]]);
        if had_room || drawer.scroll_has_room || distance < 0.0 {
            self.origin = point;
            self.sample_at_ns = now.as_nanos() as i128;
            self.sample_distance = 0.0;
            self.motion.begin_drag_at(self.offset());
        } else if let Some(gesture) = self.lease.gesture() {
            tree.handoff_scroll_pan(gesture, drawer.id, self.origin);
        }
    }

    fn finish(mut self, dismissed: bool, cancelled: bool, now: Duration) -> SwipeRelease {
        if self.sample_age_ns(now) > SWIPE_SAMPLE_WINDOW.as_nanos() as i128 {
            self.motion.begin_drag_at(self.offset());
        }
        SwipeRelease {
            lease: self.lease,
            direction: self.direction,
            motion: self.motion,
            dismissed,
            cancelled,
        }
    }

    fn release_result(
        mut self,
        input: &RoutedInput<'_>,
        point: [f32; 2],
        threshold: f32,
        now: Duration,
    ) -> SwipeResult {
        let target = if self.claimed {
            self.owner()
        } else {
            self.pressed.node
        };
        let held = self
            .lease
            .accepts_release(input.pointer_route(), input.capture_before, target)
            && self
                .drawer
                .is_none_or(|drawer| self.lease.ended_as_winner(input.tree, drawer.id));
        let (distance, cross) = self
            .direction
            .axes([point[0] - self.origin[0], point[1] - self.origin[1]]);
        let fresh = self.sample_age_ns(now) <= SWIPE_SAMPLE_WINDOW.as_nanos() as i128;
        let valid = held && distance.is_finite() && cross.is_finite();
        let forward = distance >= self.sample_distance - 1.0;
        if valid {
            self.track(distance, now);
        }
        let mut travel = self.toast_origin + distance;
        let mut threshold = threshold;
        if let Some(drawer) = self.drawer
            && let Some(dismiss_offset) = drawer.dismiss_offset
        {
            travel = drawer.drag_origin + distance - dismiss_offset;
            threshold = threshold.min(drawer.extent - dismiss_offset);
        }
        let fling = fresh
            && self.motion.velocity() * self.direction.sign() >= SWIPE_FLING_SPEED
            && forward
            && travel >= 0.0
            && distance > input.tree.gesture_slop(self.lease.pointer());
        let eligible = self.claimed || self.drawer.is_some();
        let dismissed =
            valid && distance >= cross.abs() && (eligible && travel >= threshold || fling);
        SwipeResult {
            changed: true,
            consumed: held && (eligible || dismissed),
            release: Some(self.finish(dismissed, !valid, now)),
        }
    }
}

impl BaseRuntime {
    pub(super) fn begin_drawer_swipe(
        &self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        content: NodeId,
        owner: NodeId,
        direction: SwipeDirection,
        now: Duration,
    ) -> Option<Swipe> {
        if !input.physical_pointer {
            return None;
        }
        let mut swipe = Swipe::begin(input, owner, direction, now)?;
        let Behavior::Layers(layers) = &self.controls[id].behavior else {
            return None;
        };
        let mut motion = layers.recovery.unwrap_or_else(|| {
            DragSpring::new(layers.swipe_offset().unwrap_or(0.0), swipe.motion.config())
        });
        motion.begin_drag_at(motion.position());
        swipe.motion = motion;
        let tree = &mut *input.tree;
        let extent = layers.swipe_extent(tree, content)?;
        let (open_offset, dismiss_offset) =
            DrawerCandidate::limits(extent, layers.snap_points.as_deref());
        let position = motion.position() * direction.sign();
        let (drag_origin, band_limit) = DrawerCandidate::origin(position, open_offset);
        let opening = tree.layer_open_generation(content)?;
        let content_identity = tree.occupant_id(content)?;
        let scroll_handoff =
            owner == content && matches!(swipe.lease.pointer(), PointerId::Touch(_));
        let candidate = swipe.lease.register_axis_drag(
            self,
            tree,
            id,
            direction.axis(),
            AxisDragOptions {
                negative: true,
                positive: true,
                claim_on_release: true,
                scroll_handoff,
            },
        )?;
        swipe.drawer = Some(DrawerCandidate {
            id: candidate,
            content: content_identity,
            opening,
            scroll_has_room: scroll_handoff
                && !at_scroll_edge(tree, swipe.pressed.node, owner, direction),
            extent,
            open_offset,
            dismiss_offset,
            drag_origin,
            band_limit,
        });
        Some(swipe)
    }
}

pub(in crate::runtime) fn cancel_swipe(tree: &mut UiTree, swipe: &mut Option<Swipe>) {
    if let Some(swipe) = swipe.take() {
        if let Some(drawer) = swipe.drawer.filter(|_| !swipe.claimed) {
            swipe.lease.cancel_candidate(tree, drawer.id);
        }
        swipe.lease.release(tree);
    }
}

#[derive(Debug, Default)]
pub(in crate::runtime) struct SwipeResult {
    pub(in crate::runtime) changed: bool,
    pub(in crate::runtime) consumed: bool,
    pub(in crate::runtime) release: Option<SwipeRelease>,
}

/// The final axis sample and identity of the press that produced it.
#[derive(Debug, Clone, Copy)]
pub(in crate::runtime) struct SwipeRelease {
    pub(in crate::runtime) lease: PointerLease,
    pub(in crate::runtime) direction: SwipeDirection,
    motion: DragSpring,
    pub(in crate::runtime) dismissed: bool,
    pub(in crate::runtime) cancelled: bool,
}

impl SwipeRelease {
    pub(in crate::runtime) fn owner(self) -> NodeId {
        self.lease.owner().node
    }

    pub(in crate::runtime) fn offset(self) -> f32 {
        self.motion.position()
    }

    pub(in crate::runtime) fn velocity(self) -> f32 {
        self.motion.velocity()
    }
}

pub(in crate::runtime) fn route_swipe(
    input: &mut RoutedInput<'_>,
    swipe: &mut Option<Swipe>,
    owner: NodeId,
    direction: SwipeDirection,
    threshold: f32,
    scroll_handoff: bool,
    now: Duration,
) -> SwipeResult {
    let Some(mut active) = *swipe else {
        *swipe = Swipe::begin(input, owner, direction, now);
        return SwipeResult {
            changed: swipe.is_some(),
            ..Default::default()
        };
    };
    let route = input.pointer_route();
    if active.lease.is_stale_termination(input.tree, route) {
        return SwipeResult::default();
    }
    let cancelled = active.lease.matches_cancel(route);
    if cancelled
        || !active.is_live(input.tree)
        || active.owner() != owner
        || active.direction != direction
    {
        cancel_swipe(input.tree, swipe);
        return SwipeResult {
            changed: true,
            consumed: cancelled && active.claimed,
            release: Some(active.finish(false, true, now)),
        };
    }
    let matching = active.lease.matches_input(input.pointer_route());
    if matching
        && let InputEvent::PointerUp {
            point,
            button: PointerButton::Primary,
            ..
        } = *input.event
    {
        cancel_swipe(input.tree, swipe);
        return active.release_result(input, point, threshold, now);
    }
    let scrolling = scroll_handoff && active.scroll_capture(input.tree);
    if !active.has_capture(input.tree) && !scrolling {
        cancel_swipe(input.tree, swipe);
        return SwipeResult {
            changed: true,
            release: Some(active.finish(false, true, now)),
            ..Default::default()
        };
    }
    let InputEvent::PointerMove { point, .. } = *input.event else {
        return SwipeResult::default();
    };
    if !matching || input.cleanup_only || !point.into_iter().all(f32::is_finite) {
        return SwipeResult::default();
    }
    let tree = &mut *input.tree;
    if scrolling {
        active.handoff_scroll(tree, point, now);
        *swipe = Some(active);
    }
    let (distance, cross) =
        direction.axes([point[0] - active.origin[0], point[1] - active.origin[1]]);
    if !distance.is_finite() || !cross.is_finite() {
        return SwipeResult::default();
    }
    if !active.claimed {
        let candidate = if let Some(drawer) = active.drawer {
            if active.lease.candidate_state(tree, drawer.id) != Some(CandidateState::Claimed) {
                return SwipeResult::default();
            }
            Some(drawer.id)
        } else {
            let slop = tree.gesture_slop(active.lease.pointer());
            if distance < -slop || cross.abs() > slop && cross.abs() > distance {
                *swipe = None;
                return SwipeResult {
                    changed: true,
                    ..Default::default()
                };
            }
            if distance <= slop {
                return SwipeResult::default();
            }
            None
        };
        if !active.lease.claim(tree, candidate) {
            cancel_swipe(tree, swipe);
            return SwipeResult {
                changed: true,
                release: Some(active.finish(false, true, now)),
                ..Default::default()
            };
        }
    }
    active.track(distance, now);
    active.claimed = true;
    *swipe = Some(active);
    SwipeResult {
        changed: true,
        consumed: true,
        release: None,
    }
}

fn at_scroll_edge(
    tree: &UiTree,
    pressed: NodeId,
    owner: NodeId,
    direction: SwipeDirection,
) -> bool {
    let axis = usize::from(matches!(
        direction,
        SwipeDirection::Up | SwipeDirection::Down
    ));
    let toward_start = matches!(direction, SwipeDirection::Right | SwipeDirection::Down);
    std::iter::successors(Some(pressed), |&node| tree.parent(node))
        .take_while(|&node| within(tree, node, owner))
        .all(|node| {
            let limit = tree.scroll_limit(node)[axis];
            let offset = tree.scroll_offset(node)[axis];
            if toward_start {
                offset <= limit.min(0.0)
            } else {
                offset >= limit.max(0.0)
            }
        })
}
