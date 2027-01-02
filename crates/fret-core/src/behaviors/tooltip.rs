//! Clock-driven tooltip behavior for native and embedded surfaces.

use crate::tree::NodeCapabilities as Caps;
use std::time::Duration;

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
    FocusCause, Interaction, Layer, LayerKind, MountTimer, Placement, PlacementTarget, finite,
    scope::{ScopeId, ScopeKind},
};
use crate::{
    InputDeviceId, NodeId, PointerId, SeatId, SeatStamp, TreeError, UiTree,
    machine::{Attempt, Effects, Seq},
};

/// Default time that a recently closed tooltip keeps its group warm.
pub const DEFAULT_SKIP_DELAY: Duration = Duration::from_millis(400);

fn seconds_to_ns(seconds: f32) -> u64 {
    (f64::from(finite(seconds).max(0.0)) * 1e9).ceil() as u64
}

/// Maximum chain length, including the root.
pub const MAX_TOOLTIP_STACK_DEPTH: usize = 8;

/// Clock-driven lock shared by native and controller-managed hover presentations.
#[derive(Debug, Clone, Copy, Default)]
pub struct TooltipLock {
    locked: bool,
    lock_started_ns: Option<u64>,
    lock_deadline_ns: Option<u64>,
}

impl TooltipLock {
    /// Whether the card survives hover departure.
    pub fn locked(self) -> bool {
        self.locked
    }

    /// Pending transition in the owner's monotonic clock.
    pub fn deadline_ns(self) -> Option<u64> {
        self.lock_deadline_ns
    }

    /// Locks immediately and cancels the pending wake.
    pub fn lock(&mut self) -> bool {
        let changed = !self.locked;
        *self = Self {
            locked: true,
            ..Self::default()
        };
        changed
    }

    /// Samples continuous hover. A gap preserves the card but restarts dwell.
    pub fn sample(&mut self, now: u64, delay: Option<Duration>, hovered: bool) {
        let Some(delay) = delay else {
            *self = Self::default();
            return;
        };
        if self.locked {
            return;
        }
        if delay.is_zero()
            || self
                .lock_deadline_ns
                .is_some_and(|end| hovered && now >= end)
        {
            self.lock();
        } else if !hovered {
            *self = Self::default();
        } else if self.lock_started_ns.is_none() {
            self.lock_started_ns = Some(now);
            self.lock_deadline_ns =
                Some(now.saturating_add(delay.as_nanos().try_into().unwrap_or(u64::MAX)));
        }
    }

    /// Moves a pending dwell to a new clock origin.
    pub fn rebase(&mut self, old: u64, now: u64) {
        if let (Some(start), Some(end)) = (self.lock_started_ns, self.lock_deadline_ns) {
            self.lock_started_ns = Some(now.saturating_sub(old.saturating_sub(start)));
            self.lock_deadline_ns = Some(now.saturating_add(end.saturating_sub(old)));
        }
    }

    /// Fraction of the dwell completed at the supplied sample.
    pub fn progress(self, now: u64) -> f32 {
        if self.locked {
            return 1.0;
        }
        match (self.lock_started_ns, self.lock_deadline_ns) {
            (Some(start), Some(end)) => (now.saturating_sub(start) as f64
                / end.saturating_sub(start).max(1) as f64)
                .min(1.0) as f32,
            _ => 0.0,
        }
    }
}

/// A retained content subtree and its hover timing in seconds and logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tooltip {
    pub(crate) content: NodeId,
    pub(crate) dwell_seconds: f32,
    pub(crate) jitter: f32,
    pub(crate) placement: Placement,
    pub(crate) interactive: bool,
    lock_delay_seconds: Option<f32>,
}

impl Tooltip {
    /// Retained root presented when the tooltip is shown.
    pub const fn content(&self) -> NodeId {
        self.content
    }

    /// Hover time in seconds before a cold tooltip appears.
    pub const fn dwell_seconds(&self) -> f32 {
        self.dwell_seconds
    }

    /// Pointer travel in logical pixels allowed during the hover dwell.
    pub const fn jitter(&self) -> f32 {
        self.jitter
    }

    /// Positioning relative to the tooltip anchor.
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    /// Lets pointer input reach the tooltip and preserves hover during travel from the anchor.
    pub const fn interactive(&self) -> bool {
        self.interactive
    }

    /// Optional dwell after opening. Zero locks on presentation.
    pub const fn lock_delay_seconds(&self) -> Option<f32> {
        self.lock_delay_seconds
    }

    /// Enables hover lock, including Alt and middle click. Invalid delays disable it.
    #[must_use]
    pub fn with_lock_delay_seconds(mut self, delay: Option<f32>) -> Self {
        self.lock_delay_seconds = delay.filter(|s| s.is_finite() && *s >= 0.0);
        self
    }

    fn lock_delay(self) -> Option<Duration> {
        self.lock_delay_seconds
            .map(|s| Duration::from_nanos(seconds_to_ns(s)))
    }

    /// Sets the hover delay in seconds for a cold tooltip.
    #[must_use]
    pub const fn with_dwell_seconds(mut self, dwell_seconds: f32) -> Self {
        self.dwell_seconds = dwell_seconds;
        self
    }

    /// Sets the allowed pointer travel during hover in logical pixels.
    #[must_use]
    pub const fn with_jitter(mut self, jitter: f32) -> Self {
        self.jitter = jitter;
        self
    }

    /// Sets the placement.
    #[must_use]
    pub const fn with_placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Controls whether the tooltip accepts pointer input.
    #[must_use]
    pub const fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Creates a passive tooltip with a 0.45-second dwell and five logical pixels of hover tolerance.
    pub fn new(content: NodeId) -> Self {
        Self {
            content,
            dwell_seconds: 0.45,
            jitter: 5.0,
            interactive: false,
            lock_delay_seconds: None,
            placement: Placement {
                gap: 8.0,
                margin: 4.0,
                ..Placement::default()
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Provider {
    spec: Tooltip,
    owned: bool,
}

impl Provider {
    fn layer(self, anchor: NodeId) -> Layer {
        let spec = self.spec;
        Layer::new(spec.content, LayerKind::Tooltip).with(|layer| {
            layer.anchor = Some(anchor);
            layer.placement_target = Some(PlacementTarget::Anchor(anchor));
            layer.placement = Some(spec.placement);
            layer.occlude = spec.interactive || spec.lock_delay_seconds.is_some();
            layer.safe_corridor = layer.occlude;
            layer.hide_when_detached = true;
            layer.hide_on_close = true;
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Hover {
    anchor: NodeId,
    device: InputDeviceId,
    pointer: PointerId,
    seat: SeatStamp,
    origin: [f32; 2],
}

impl Hover {
    fn same_trigger(self, other: Self) -> bool {
        (self.anchor, self.device, self.pointer, self.seat)
            == (other.anchor, other.device, other.pointer, other.seat)
    }

    fn within_jitter(self, next: Self, jitter: f32) -> bool {
        self.same_trigger(next)
            && (self.origin[0] - next.origin[0]).hypot(self.origin[1] - next.origin[1]) <= jitter
    }
}

#[derive(Debug, Clone, Copy)]
struct Dwell {
    attempt: Attempt,
    hover: Hover,
    deadline_ns: u64,
}

#[derive(Debug, Clone, Copy)]
struct Shown {
    anchor: NodeId,
    content: NodeId,
    owner: TooltipOwner,
    trigger: Trigger,
    lock: TooltipLock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TooltipOwner {
    seat: SeatStamp,
    mount: Option<ScopeId>,
}

#[derive(Debug, Clone, Copy)]
enum Trigger {
    Hover { sample: Hover, warm: bool },
    Focus,
    Semantic,
}

#[derive(Debug, Clone, Copy)]
struct Warm {
    until: u64,
    mount: Option<NodeId>,
}

#[derive(Debug, Default, Clone, Copy)]
struct Resting {
    warm: Option<Warm>,
    suppressed: Option<Hover>,
}

#[derive(Debug, Clone, Copy)]
enum TooltipPhase {
    Resting(Resting),
    Waiting { dwell: Dwell, warm: Option<Warm> },
    Opening { attempt: Attempt, fallback: Resting },
}

impl Default for TooltipPhase {
    fn default() -> Self {
        Self::Resting(Resting::default())
    }
}

impl TooltipPhase {
    fn rest(self) -> Resting {
        match self {
            Self::Resting(rest) | Self::Opening { fallback: rest, .. } => rest,
            Self::Waiting { warm, .. } => Resting {
                warm,
                suppressed: None,
            },
        }
    }

    fn dwell(self) -> Option<Dwell> {
        match self {
            Self::Waiting { dwell, .. } => Some(dwell),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct OpenRequest {
    anchor: NodeId,
    trigger: Trigger,
    seat: SeatId,
}

#[derive(Clone, Copy)]
struct HoverCandidate {
    hover: Hover,
    mount: Option<NodeId>,
    jitter: f32,
    deadline_ns: u64,
    allow_warm: bool,
}

impl HoverCandidate {
    fn request(self, warm: bool) -> OpenRequest {
        let sample = self.hover;
        OpenRequest {
            anchor: sample.anchor,
            trigger: Trigger::Hover { sample, warm },
            seat: sample.seat.seat,
        }
    }
}

enum TooltipEvent {
    Hover {
        candidate: Option<HoverCandidate>,
        now: u64,
        transfer: Option<Warm>,
    },
    Deadline {
        attempt: Attempt,
        now: u64,
        candidate: HoverCandidate,
    },
    Focus {
        anchor: NodeId,
        owner: TooltipOwner,
        open: Option<OpenRequest>,
        transfer: Option<Warm>,
        now: u64,
    },
    Semantic {
        request: OpenRequest,
        reuse: bool,
    },
    Dismiss(Option<Hover>),
    Closed(NodeId),
    Forget(NodeId),
    TimerDenied(Attempt),
    Opened(Attempt, Option<Shown>),
}

#[derive(Debug, Clone, Copy)]
enum TooltipEffect {
    Close(Shown),
    Transfer(Shown),
    Reserve(Dwell),
    Open {
        attempt: Attempt,
        request: OpenRequest,
    },
}

fn step(
    seq: &mut Seq,
    state: &mut TooltipPhase,
    stack: &mut SmallVec<[Shown; 4]>,
    event: TooltipEvent,
) -> Effects<TooltipEffect> {
    let mut effects = Effects::None;
    // Only an unlocked tail participates in ordinary hover transfer.
    let shown = stack.last().copied().filter(|tip| !tip.lock.locked());
    let close = |stack: &mut SmallVec<[Shown; 4]>, effects: &mut Effects<_>| {
        if let Some(tip) = shown {
            stack.pop();
            effects.push(TooltipEffect::Close(tip));
        }
    };
    let rest = |now, transfer: Option<Warm>| {
        let mut rest = state.rest();
        rest.warm = transfer.or(rest.warm.filter(|warm| now < warm.until));
        rest
    };
    let mut open = |request, fallback, effects: &mut Effects<_>| {
        let attempt = seq.issue();
        effects.push(TooltipEffect::Open { attempt, request });
        TooltipPhase::Opening { attempt, fallback }
    };
    *state = match event {
        TooltipEvent::Hover {
            candidate,
            now,
            transfer,
        } => {
            close(stack, &mut effects);
            let mut rest = rest(now, transfer);
            if let Some(candidate) = candidate {
                let hover = candidate.hover;
                let same = |previous: Hover| previous.within_jitter(hover, candidate.jitter);
                let warm = candidate.allow_warm
                    && rest.warm.is_some_and(|warm| warm.mount == candidate.mount);
                if rest.suppressed.is_some_and(same) {
                    TooltipPhase::Resting(rest)
                } else if let Some(dwell) = state.dwell().filter(|dwell| same(dwell.hover)) {
                    TooltipPhase::Waiting {
                        dwell,
                        warm: rest.warm,
                    }
                } else {
                    rest.suppressed = None;
                    if now >= candidate.deadline_ns || warm {
                        open(candidate.request(warm), rest, &mut effects)
                    } else {
                        let dwell = Dwell {
                            attempt: seq.issue(),
                            hover,
                            deadline_ns: candidate.deadline_ns,
                        };
                        effects.push(TooltipEffect::Reserve(dwell));
                        TooltipPhase::Waiting {
                            dwell,
                            warm: rest.warm,
                        }
                    }
                }
            } else {
                rest.suppressed = None;
                TooltipPhase::Resting(rest)
            }
        }
        TooltipEvent::Deadline {
            attempt,
            now,
            candidate,
        } => {
            let rest = rest(now, None);
            if state.dwell().is_some_and(|dwell| {
                dwell.attempt == attempt
                    && now >= dwell.deadline_ns
                    && dwell.hover.within_jitter(candidate.hover, candidate.jitter)
            }) {
                let warm = candidate.allow_warm
                    && rest.warm.is_some_and(|warm| warm.mount == candidate.mount);
                open(candidate.request(warm), rest, &mut effects)
            } else {
                *state
            }
        }
        TooltipEvent::Focus {
            anchor,
            owner,
            open: request,
            transfer,
            now,
        } => {
            let rest = rest(now, transfer);
            if let Some(tip) = stack.last_mut().filter(|tip| {
                !tip.lock.locked() && tip.anchor == anchor && tip.owner.mount == owner.mount
            }) {
                if tip.owner != owner || !matches!(tip.trigger, Trigger::Focus) {
                    tip.trigger = Trigger::Focus;
                    tip.owner = owner;
                    effects.push(TooltipEffect::Transfer(*tip));
                }
                TooltipPhase::Resting(Resting {
                    warm: None,
                    suppressed: rest.suppressed,
                })
            } else {
                close(stack, &mut effects);
                if let Some(request) = request {
                    open(request, rest, &mut effects)
                } else {
                    TooltipPhase::Resting(rest)
                }
            }
        }
        TooltipEvent::Semantic { request, reuse } => {
            if let Some(tip) = stack.last_mut().filter(|_| reuse) {
                tip.trigger = Trigger::Semantic;
                TooltipPhase::default()
            } else {
                close(stack, &mut effects);
                open(request, Resting::default(), &mut effects)
            }
        }
        TooltipEvent::Dismiss(suppressed) => {
            close(stack, &mut effects);
            TooltipPhase::Resting(Resting {
                suppressed,
                warm: None,
            })
        }
        TooltipEvent::Closed(content) => {
            if let Some(index) = stack.iter().position(|tip| tip.content == content) {
                stack.truncate(index);
                TooltipPhase::Resting(state.rest())
            } else {
                *state
            }
        }
        TooltipEvent::Forget(anchor) => {
            let truncated = if let Some(index) = stack.iter().position(|tip| tip.anchor == anchor) {
                stack.truncate(index);
                true
            } else {
                false
            };
            let mut rest = state.rest();
            rest.suppressed = rest.suppressed.filter(|hover| hover.anchor != anchor);
            match *state {
                TooltipPhase::Waiting { dwell, .. }
                    if truncated || dwell.hover.anchor == anchor =>
                {
                    TooltipPhase::Resting(rest)
                }
                TooltipPhase::Resting(_) => TooltipPhase::Resting(rest),
                TooltipPhase::Waiting { .. } | TooltipPhase::Opening { .. } => *state,
            }
        }
        TooltipEvent::TimerDenied(attempt) => {
            if state.dwell().is_some_and(|dwell| dwell.attempt == attempt) {
                TooltipPhase::Resting(state.rest())
            } else {
                *state
            }
        }
        TooltipEvent::Opened(attempt, tip) => match *state {
            TooltipPhase::Opening {
                attempt: expected,
                fallback,
            } if expected == attempt => {
                if let Some(tip) = tip {
                    stack.push(tip);
                    TooltipPhase::Resting(Resting {
                        warm: None,
                        suppressed: fallback.suppressed,
                    })
                } else {
                    TooltipPhase::Resting(fallback)
                }
            }
            _ => *state,
        },
    };
    effects
}

#[derive(Debug, Default)]
struct SurfaceTooltips {
    phase: TooltipPhase,
    stack: SmallVec<[Shown; 4]>,
    press: Option<(InputDeviceId, PointerId)>,
    timer: Option<MountTimer>,
    suppressed_focus: SmallVec<[NodeId; 2]>,
    elapsed_ns: u64,
}

impl SurfaceTooltips {
    fn is_empty(&self) -> bool {
        matches!(
            self.phase,
            TooltipPhase::Resting(Resting {
                warm: None,
                suppressed: None
            })
        ) && self.suppressed_focus.is_empty()
            && self.stack.is_empty()
    }

    fn shown(&self) -> Option<Shown> {
        self.stack.last().copied()
    }

    fn has_locked_parent(&self) -> bool {
        self.stack.first().is_some_and(|tip| tip.lock.locked())
    }

    fn tracked_focus(&self) -> Option<NodeId> {
        let shown = self.shown()?;
        (!shown.lock.locked() && matches!(shown.trigger, Trigger::Focus)).then_some(shown.anchor)
    }

    fn step(&mut self, seq: &mut Seq, event: TooltipEvent) -> Effects<TooltipEffect> {
        let attempt = self.phase.dwell().map(|dwell| dwell.attempt);
        let effects = step(seq, &mut self.phase, &mut self.stack, event);
        if self.phase.dwell().map(|dwell| dwell.attempt) != attempt {
            self.timer = None;
        }
        effects
    }
}

#[derive(Debug, Default)]
pub(crate) struct TooltipState {
    providers: FxHashMap<NodeId, Provider>,
    anchors: FxHashMap<NodeId, NodeId>,
    surfaces: FxHashMap<NodeId, SurfaceTooltips>,
    attempts: Seq,
    rescan: bool,
}

impl TooltipState {
    fn store(&mut self, root: NodeId, surface: SurfaceTooltips) {
        if !surface.is_empty() {
            self.surfaces.insert(root, surface);
        }
    }

    pub(crate) fn rebase_clock(&mut self, now: u64) {
        for surface in self.surfaces.values_mut() {
            if let Some(tip) = surface.stack.last_mut() {
                tip.lock.rebase(surface.elapsed_ns, now);
            }
            let rebase =
                |deadline: u64| now.saturating_add(deadline.saturating_sub(surface.elapsed_ns));
            let warm = match &mut surface.phase {
                TooltipPhase::Waiting { dwell, warm } => {
                    dwell.deadline_ns = rebase(dwell.deadline_ns);
                    warm
                }
                TooltipPhase::Resting(rest) | TooltipPhase::Opening { fallback: rest, .. } => {
                    &mut rest.warm
                }
            };
            *warm = warm
                .filter(|warm| warm.until > surface.elapsed_ns)
                .map(|warm| Warm {
                    until: rebase(warm.until),
                    ..warm
                });
        }
    }
}

impl UiTree {
    pub(super) fn tooltip_layers(&self, content: NodeId) -> impl Iterator<Item = Layer> + '_ {
        std::iter::successors(self.layers().layer(content), |layer| {
            self.layers().layer(layer.parent_layer?)
        })
        .take_while(|layer| matches!(layer.kind, LayerKind::Tooltip | LayerKind::HoverCard))
        .take(MAX_TOOLTIP_STACK_DEPTH)
    }

    /// One-based depth of an open tooltip or hover card, including portaled parents.
    pub fn tooltip_layer_depth(&self, content: NodeId) -> usize {
        self.tooltip_layers(content).count()
    }

    /// Checks depth and repeated nodes before replacing the parent's current child.
    pub fn can_nest_tooltip(&self, parent: NodeId, anchor: NodeId, content: NodeId) -> bool {
        let mut depth = 0;
        for layer in self.tooltip_layers(parent) {
            depth += 1;
            if depth >= MAX_TOOLTIP_STACK_DEPTH
                || [anchor, content]
                    .iter()
                    .any(|&node| layer.root == node || layer.anchor == Some(node))
            {
                return false;
            }
        }
        depth > 0 && anchor != content
    }

    fn tooltip_surface(&self, root: NodeId, seat: SeatId) -> Option<&SurfaceTooltips> {
        self.tooltips.surfaces.get(&root).filter(|s| {
            s.stack
                .last()
                .is_some_and(|tip| tip.owner.seat == self.seat_stamp(seat))
        })
    }

    /// Number of visible cards owned by this seat.
    pub fn tooltip_stack_depth(&self, surface: NodeId, seat: SeatId) -> usize {
        self.tooltip_surface(surface, seat)
            .map_or(0, |s| s.stack.len())
    }

    /// Returns zero for an absent card or a card without lock support.
    pub fn tooltip_lock_progress(&self, surface: NodeId, seat: SeatId, content: NodeId) -> f32 {
        self.tooltip_surface(surface, seat)
            .and_then(|s| {
                s.stack
                    .iter()
                    .find(|tip| tip.content == content)
                    .map(|tip| {
                        tip.lock
                            .progress(self.frame_monotonic_ns.unwrap_or(s.elapsed_ns))
                    })
            })
            .unwrap_or_default()
    }

    /// Whether the given card stays open on hover departure.
    pub fn is_tooltip_locked(&self, surface: NodeId, seat: SeatId, content: NodeId) -> bool {
        self.tooltip_surface(surface, seat).is_some_and(|s| {
            s.stack
                .iter()
                .any(|tip| tip.content == content && tip.lock.locked())
        })
    }

    /// Locks the current card if its provider opted in.
    pub fn lock_active_tooltip(&mut self, surface: NodeId, seat: SeatId) -> bool {
        let stamp = self.seat_stamp(seat);
        let providers = &self.tooltips.providers;
        self.tooltips
            .surfaces
            .get_mut(&surface)
            .and_then(|s| s.stack.last_mut())
            .is_some_and(|tip| {
                tip.owner.seat == stamp
                    && providers
                        .get(&tip.anchor)
                        .is_some_and(|provider| provider.spec.lock_delay_seconds.is_some())
                    && tip.lock.lock()
            })
    }

    /// Closes only the top card and suppresses re-opening under a stationary pointer.
    pub fn pop_tooltip(&mut self, surface: NodeId, seat: SeatId) -> bool {
        let depth = self.tooltip_stack_depth(surface, seat);
        if depth == 0 {
            return false;
        }
        self.dismiss_tooltip_tail(surface, None, depth - 1);
        true
    }

    /// Dismisses the entire chain for this seat.
    pub fn clear_tooltip_stack(&mut self, surface: NodeId, seat: SeatId) -> bool {
        if self.tooltip_surface(surface, seat).is_none() {
            return false;
        }
        self.cancel_tooltip(surface);
        true
    }

    fn truncate_tooltips(
        &mut self,
        root: NodeId,
        surface: &mut SurfaceTooltips,
        keep: usize,
    ) -> bool {
        let mut changed = false;
        for tip in surface.stack.drain(keep..).rev() {
            changed |= self.close_tooltip(root, tip);
        }
        changed
    }

    /// Registers retained tooltip content for a trigger. The manager controls its display.
    /// Triggers on the same surface share a warm window for hover transfers.
    pub fn set_tooltip(&mut self, anchor: NodeId, spec: Option<Tooltip>) -> Result<(), TreeError> {
        let provider = if let Some(spec) = spec {
            self.kind(anchor).ok_or(TreeError::MissingNode)?;
            self.kind(spec.content).ok_or(TreeError::MissingNode)?;
            if self.is_within(anchor, spec.content)
                || self
                    .tooltips
                    .anchors
                    .get(&spec.content)
                    .is_some_and(|&owner| owner != anchor)
            {
                return Err(TreeError::InvalidLayer);
            }
            let owned = self
                .tooltips
                .providers
                .get(&anchor)
                .is_some_and(|old| old.spec.content == spec.content && old.owned);
            Some(Provider { spec, owned })
        } else {
            None
        };
        if self.tooltips.providers.get(&anchor).map(|p| p.spec) == spec {
            return Ok(());
        }
        self.remove_tooltip_for_anchor(anchor, anchor, spec.map(|tip| tip.content));
        if let Some(provider) = provider {
            self.set_layer_hidden(provider.spec.content, true);
            self.note(anchor, Caps::INPUT);
            self.note(provider.spec.content, Caps::INPUT);
            self.tooltips.anchors.insert(provider.spec.content, anchor);
            self.tooltips.providers.insert(anchor, provider);
            self.tooltips.rescan = true;
            self.mark_semantics(anchor);
        }
        Ok(())
    }

    /// Registers a plain-text tooltip with native default styling.
    pub fn set_tooltip_text(
        &mut self,
        anchor: NodeId,
        text: Option<&str>,
    ) -> Result<(), TreeError> {
        let owned = self
            .tooltips
            .providers
            .get(&anchor)
            .filter(|provider| provider.owned);
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return if owned.is_some() {
                self.set_tooltip(anchor, None)
            } else {
                Ok(())
            };
        };
        if let Some(provider) = owned {
            return self.set_text(provider.spec.content, text);
        }
        self.kind(anchor).ok_or(TreeError::MissingNode)?;
        let style = crate::NodeStyle::default().with(|style| {
            use crate::layout::{EdgeInsets, Length};
            style.padding = EdgeInsets::all(Length::Px(6.0));
            style.background = fret_render::Color::from_srgb8(32, 32, 36, 255);
            style.text_color = fret_render::Color::WHITE;
        });
        let content = self.spawn(crate::NodeKind::Text(text.into()), style);
        if let Err(error) = self.set_tooltip(anchor, Some(Tooltip::new(content))) {
            let _ = self.remove_subtree(content);
            return Err(error);
        }
        if let Some(provider) = self.tooltips.providers.get_mut(&anchor) {
            provider.owned = true;
        }
        Ok(())
    }

    #[cfg(debug_assertions)]
    pub(crate) fn tooltip_retired(&self, id: NodeId) -> bool {
        !self.tooltips.providers.contains_key(&id)
            && !self.tooltips.anchors.contains_key(&id)
            && !self.tooltips.surfaces.contains_key(&id)
    }

    pub(crate) fn remove_tooltip(&mut self, node: NodeId) {
        self.retire_tooltip_surface(node);
        // A node may simultaneously serve as tooltip content for one anchor
        // and as the anchor providing a tooltip to another content node.
        if let Some(&anchor) = self.tooltips.anchors.get(&node) {
            self.remove_tooltip_for_anchor(anchor, node, None);
        }
        self.remove_tooltip_for_anchor(node, node, None);
    }

    fn remove_tooltip_for_anchor(
        &mut self,
        anchor: NodeId,
        removing: NodeId,
        retained: Option<NodeId>,
    ) {
        if let Some(provider) = self.tooltips.providers.remove(&anchor) {
            self.tooltips.anchors.remove(&provider.spec.content);
            let stack_tail = self
                .layers
                .surface(provider.spec.content)
                .and_then(|root| {
                    let s = self.tooltips.surfaces.get(&root)?;
                    let index = s.stack.iter().position(|tip| tip.anchor == anchor)?;
                    Some((
                        root,
                        s.stack[index..]
                            .iter()
                            .copied()
                            .collect::<SmallVec<[Shown; 4]>>(),
                    ))
                })
                .or_else(|| {
                    self.tooltips.surfaces.iter().find_map(|(&root, s)| {
                        let index = s.stack.iter().position(|tip| tip.anchor == anchor)?;
                        Some((
                            root,
                            s.stack[index..]
                                .iter()
                                .copied()
                                .collect::<SmallVec<[Shown; 4]>>(),
                        ))
                    })
                });
            if let Some((root, to_close)) = stack_tail {
                for shown in to_close.into_iter().rev() {
                    self.close_tooltip(root, shown);
                }
            }
            let content = provider.spec.content;
            if retained != Some(content) && removing != content {
                if provider.owned {
                    let _ = self.remove_subtree(content);
                } else if self.layers.is_closed(content)
                    || self.layers.layer(content).is_some_and(|layer| {
                        layer.kind == LayerKind::Tooltip && layer.anchor == Some(anchor)
                    })
                {
                    self.unregister_layer(content);
                } else {
                    self.set_layer_hidden(content, false);
                }
            }
            if self.tooltips.providers.is_empty() {
                self.tooltips.surfaces.clear();
                self.tooltips.rescan = false;
                self.mark_semantics(anchor);
                return;
            }
            let tooltips = &mut self.tooltips;
            tooltips.surfaces.retain(|_, surface| {
                surface.step(&mut tooltips.attempts, TooltipEvent::Forget(anchor));
                surface.suppressed_focus.retain(|id| *id != anchor);
                !surface.is_empty()
            });
            self.mark_semantics(anchor);
        }
    }

    pub(crate) fn has_tooltip(&self, anchor: NodeId) -> bool {
        self.tooltips.providers.contains_key(&anchor)
    }

    pub(crate) fn tooltip_hover_changed(&mut self) {
        self.tooltips.rescan |= !self.tooltips.providers.is_empty();
    }

    pub(crate) fn has_tooltip_work(&self) -> bool {
        if self.tooltips.providers.is_empty() {
            return false;
        }
        self.tooltips
            .surfaces
            .keys()
            .copied()
            .chain(self.pointer_surfaces())
            .chain(self.tooltip_focus_roots())
            .any(|root| self.tooltip_wake(root, self.frame_monotonic_ns()).is_some())
    }

    pub(crate) fn tooltip_wake(&self, root: NodeId, now: u64) -> Option<(Option<NodeId>, u64)> {
        if self.tooltips.providers.is_empty() {
            return None;
        }
        let surface = self.tooltips.surfaces.get(&root);
        let deadline_in_host_clock = |surface: &SurfaceTooltips, deadline: u64| {
            if self.frame_monotonic_ns.is_some() {
                deadline
            } else {
                now.saturating_add(deadline.saturating_sub(surface.elapsed_ns))
            }
        };
        let shown = surface.and_then(SurfaceTooltips::shown);
        if let Some(tip) = shown
            && let Some(end) = tip.lock.deadline_ns()
            && let Some(surface) = surface
        {
            return Some((Some(tip.anchor), deadline_in_host_clock(surface, end)));
        }
        if !surface.is_some_and(SurfaceTooltips::has_locked_parent)
            && !shown.is_some_and(|shown| {
                matches!(shown.trigger, Trigger::Semantic)
                    || self.tooltip_contains_focus(root, shown)
            })
            && let Some(anchor) = self
                .tooltip_focus_candidates(root)
                .map(|(anchor, _)| anchor)
                .find(|anchor| {
                    surface.is_none_or(|surface| !surface.suppressed_focus.contains(anchor))
                })
            && surface.and_then(SurfaceTooltips::tracked_focus) != Some(anchor)
            && (shown.is_some_and(|shown| shown.anchor == anchor)
                || self.can_open_focus_tooltip(anchor, shown))
        {
            return Some((Some(anchor), now));
        }
        if let Some(surface) = surface
            && let Some(pending) = surface.phase.dwell()
            && let Some((candidate, provider)) = self.tooltip_candidate(root)
            && pending
                .hover
                .within_jitter(candidate, finite(provider.spec.jitter).max(0.0))
        {
            return Some((
                Some(pending.hover.anchor),
                deadline_in_host_clock(surface, pending.deadline_ns),
            ));
        }
        let hover_update = self.tooltips.rescan
            && (self.pointer_surfaces().any(|surface| surface == root)
                || surface.is_some_and(|surface| surface.phase.rest().suppressed.is_some())
                || shown.is_some_and(|shown| !matches!(shown.trigger, Trigger::Focus)));
        let pending_cleanup = surface.is_some_and(|surface| {
            surface.phase.dwell().is_some()
                || surface.suppressed_focus.iter().any(|anchor| {
                    !self
                        .tooltip_focus_candidates(root)
                        .any(|(id, _)| id == *anchor)
                })
                || surface.tracked_focus().is_some_and(|anchor| {
                    !self
                        .tooltip_focus_candidates(root)
                        .any(|(id, _)| id == anchor)
                        && !shown.is_some_and(|shown| self.tooltip_contains_focus(root, shown))
                })
        });
        if hover_update || pending_cleanup {
            return Some((shown.map(|shown| shown.anchor), now));
        }
        let surface = surface?;
        Some((
            None,
            deadline_in_host_clock(surface, surface.phase.rest().warm?.until),
        ))
    }

    pub(crate) fn tick_all_tooltips(&mut self, dt: f32) -> bool {
        if !self.has_tooltip_work() {
            return false;
        }
        let mut roots: SmallVec<[_; 4]> = self.tooltips.surfaces.keys().copied().collect();
        for root in self.pointer_surfaces().chain(self.tooltip_focus_roots()) {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        let mut changed = false;
        for root in roots {
            changed |= self.tick_tooltips(root, dt);
        }
        self.tooltips.rescan = false;
        changed
    }

    fn tooltip_candidate(&self, root: NodeId) -> Option<(Hover, Provider)> {
        if !self.window_has_focus(root) {
            return None;
        }
        let (device, pointer, anchor, origin) = self.hovered_trigger(root, |id, seat| {
            self.tooltips.providers.contains_key(&id)
                && self.can_interact_for_seat(root, seat, id, Interaction::Pointer)
        })?;
        let provider = *self.tooltips.providers.get(&anchor)?;
        Some((
            Hover {
                anchor,
                device,
                pointer,
                seat: self.seat_stamp(self.pointer_device_seat(device)),
                origin,
            },
            provider,
        ))
    }

    fn tooltip_focus_candidates(
        &self,
        root: NodeId,
    ) -> impl Iterator<Item = (NodeId, SeatId)> + '_ {
        let active = self.window_has_focus(root);
        self.focused_seats().filter_map(move |(seat, focus)| {
            if !active
                || self.focus_surface(seat) != Some(root)
                || !self.focus_visible_for_seat(seat)
                || self.focus_cause_for_seat(seat) == Some(FocusCause::Restored)
            {
                return None;
            }
            let anchor = self.tooltip_anchor_for_focus(focus)?;
            (self.can_interact_for_seat(root, seat, focus, Interaction::Focus)
                && self.visible_anchor_bounds(root, focus).is_some()
                && (anchor == focus || self.visible_anchor_bounds(root, anchor).is_some()))
            .then_some((anchor, seat))
        })
    }

    fn tooltip_contains_focus(&self, root: NodeId, shown: Shown) -> bool {
        self.window_has_focus(root)
            && self
                .tooltips
                .providers
                .get(&shown.anchor)
                .is_some_and(|provider| provider.spec.interactive)
            && self.focused_seats().any(|(seat, focus)| {
                self.focus_surface(seat) == Some(root) && self.is_within(focus, shown.content)
            })
    }

    fn tooltip_anchor_for_focus(&self, focus: NodeId) -> Option<NodeId> {
        self.ancestors(focus).find(|&id| self.has_tooltip(id))
    }

    fn tooltip_focus_roots(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.focused_seats()
            .filter(|&(seat, _)| self.focus_visible_for_seat(seat))
            .filter_map(|(seat, _)| self.focus_surface(seat))
    }

    pub(crate) fn retire_tooltip_surface(&mut self, root: NodeId) -> bool {
        let Some(surface) = self.tooltips.surfaces.remove(&root) else {
            return false;
        };
        let mut changed = false;
        for shown in surface.stack.into_iter().rev() {
            changed |= self.close_tooltip(root, shown);
        }
        changed
    }

    pub(crate) fn tooltip_layer_closed(&mut self, root: NodeId, content: NodeId) {
        if let Some(surface) = self.tooltips.surfaces.get_mut(&root) {
            surface.step(&mut self.tooltips.attempts, TooltipEvent::Closed(content));
            if surface.is_empty() {
                self.tooltips.surfaces.remove(&root);
            }
        }
    }

    fn apply_tooltip_event(
        &mut self,
        root: NodeId,
        surface: &mut SurfaceTooltips,
        event: TooltipEvent,
    ) -> bool {
        let mut changed = false;
        for effect in surface.step(&mut self.tooltips.attempts, event) {
            match effect {
                TooltipEffect::Close(tip) => changed |= self.close_tooltip(root, tip),
                TooltipEffect::Transfer(tip) => {
                    self.transfer_tooltip_seat(tip.content, tip.owner.seat);
                    let channel = self.intern_state_attr_channel("core-tooltip");
                    self.set_state_attr(tip.content, channel, "data-instant", None);
                    changed = true;
                }
                TooltipEffect::Reserve(dwell) => match self.reserve_mount_timer(dwell.hover.anchor)
                {
                    Ok(timer) => surface.timer = timer,
                    Err(_) => {
                        surface.step(
                            &mut self.tooltips.attempts,
                            TooltipEvent::TimerDenied(dwell.attempt),
                        );
                    }
                },
                TooltipEffect::Open { attempt, request } => {
                    let before_len = surface.stack.len();
                    let tip = self
                        .tooltips
                        .providers
                        .get(&request.anchor)
                        .copied()
                        .and_then(|provider| self.open_tooltip(root, surface, provider, request));
                    surface.step(
                        &mut self.tooltips.attempts,
                        TooltipEvent::Opened(attempt, tip),
                    );
                    changed |= tip.is_some() || surface.stack.len() != before_len;
                }
            }
        }
        changed
    }

    fn close_tooltip(&mut self, root: NodeId, shown: Shown) -> bool {
        self.tooltip_is_open(root, shown) && self.retire_layer(shown.content)
    }

    fn tooltip_is_open(&self, root: NodeId, shown: Shown) -> bool {
        self.layers().surface(shown.content) == Some(root)
            && self.layers().layer(shown.content).is_some_and(|layer| {
                layer.kind == LayerKind::Tooltip && layer.anchor == Some(shown.anchor)
            })
    }

    fn can_open_focus_tooltip(&self, anchor: NodeId, shown: Option<Shown>) -> bool {
        let Some(provider) = self.tooltips.providers.get(&anchor).copied() else {
            return false;
        };
        (!self.layers().contains(provider.spec.content)
            || shown.is_some_and(|tip| tip.content == provider.spec.content))
            && self
                .can_admit_mount_overlay(provider.layer(anchor), shown.map(|shown| shown.content))
    }

    fn tooltip_mount(&self, anchor: NodeId) -> Option<ScopeId> {
        self.live_scope_at(self.mount_scope(anchor)?, ScopeKind::Mount)
            .map(|scope| scope.id)
    }

    fn tooltip_owner(&self, anchor: NodeId, seat: SeatId) -> TooltipOwner {
        TooltipOwner {
            seat: self.seat_stamp(seat),
            mount: self.tooltip_mount(anchor),
        }
    }

    fn open_tooltip(
        &mut self,
        root: NodeId,
        surface: &mut SurfaceTooltips,
        provider: Provider,
        request: OpenRequest,
    ) -> Option<Shown> {
        let OpenRequest {
            anchor,
            trigger,
            seat,
        } = request;
        let spec = provider.spec;
        let mut layer = provider.layer(anchor);
        let truncate_to = if !surface.stack.is_empty() {
            let owner = self.tooltip_owner(anchor, seat);
            let index = surface.stack.iter().rposition(|tip| {
                tip.lock.locked() && tip.owner == owner && self.is_within(anchor, tip.content)
            })?;
            let parent = surface.stack[index];
            if !self.can_nest_tooltip(parent.content, anchor, spec.content) {
                return None;
            }
            layer.parent_layer = Some(parent.content);
            layer.safe_corridor = true;
            Some(index + 1)
        } else {
            None
        };
        if self.layers().contains(spec.content)
            || self.visible_anchor_bounds(root, anchor).is_none()
        {
            return None;
        }
        if let Some(keep) = truncate_to
            && surface.stack.len() > keep
        {
            self.truncate_tooltips(root, surface, keep);
        }
        if self
            .open_presentation(
                crate::behaviors::OpenPresentation::surface(root, layer)
                    .with_parent_opening(layer.parent_layer.and_then(|id| self.opening_id(id)))
                    .with_seat(self.capture_presentation_seat(seat)),
            )
            .is_err()
        {
            return None;
        }
        let channel = self.intern_state_attr_channel("core-tooltip");
        self.set_state_attr(
            spec.content,
            channel,
            "data-instant",
            matches!(trigger, Trigger::Hover { warm: true, .. }).then_some("group"),
        );
        let mut lock = TooltipLock::default();
        lock.sample(
            self.frame_monotonic_ns.unwrap_or(surface.elapsed_ns),
            spec.lock_delay(),
            matches!(trigger, Trigger::Hover { .. }),
        );
        Some(Shown {
            lock,
            anchor,
            content: spec.content,
            owner: self.tooltip_owner(anchor, seat),
            trigger,
        })
    }

    pub(crate) fn show_semantic_tooltip(&mut self, root: NodeId, anchor: NodeId) -> bool {
        if !self.has_tooltip(anchor) {
            return false;
        }
        let seat = self.current_input_seat().unwrap_or(SeatId::PRIMARY);
        let owner = self.tooltip_owner(anchor, seat);
        if self.tooltips.surfaces.get(&root).is_some_and(|surface| {
            surface.has_locked_parent()
                && surface
                    .shown()
                    .is_some_and(|tip| tip.owner.seat != owner.seat)
        }) {
            return false;
        }
        let mut surface = self.tooltips.surfaces.remove(&root).unwrap_or_default();
        let reuse = surface.shown().is_some_and(|tip| {
            tip.anchor == anchor && tip.owner == owner && self.tooltip_is_open(root, tip)
        });
        if !reuse {
            self.truncate_tooltips(root, &mut surface, 0);
        }
        surface.suppressed_focus.clear();
        surface.elapsed_ns = 0;
        self.apply_tooltip_event(
            root,
            &mut surface,
            TooltipEvent::Semantic {
                request: OpenRequest {
                    anchor,
                    trigger: Trigger::Semantic,
                    seat,
                },
                reuse,
            },
        );
        let shown = surface.shown().is_some();
        self.note(root, Caps::INPUT);
        self.tooltips.store(root, surface);
        shown
    }

    pub(crate) fn hide_semantic_tooltip(&mut self, root: NodeId, anchor: NodeId) -> bool {
        let Some(shown) = self
            .tooltips
            .surfaces
            .get(&root)
            .and_then(SurfaceTooltips::shown)
            .filter(|tip| tip.anchor == anchor)
        else {
            return false;
        };
        if self
            .tooltips
            .surfaces
            .get(&root)
            .is_some_and(SurfaceTooltips::has_locked_parent)
        {
            return self.pop_tooltip(root, shown.owner.seat.seat);
        }
        let suppressed_hover = self
            .tooltip_candidate(root)
            .map(|(hover, _)| hover)
            .filter(|hover| hover.anchor == anchor);
        let mut surface = self.tooltips.surfaces.remove(&root).unwrap_or_default();
        surface.suppressed_focus = self
            .tooltip_focus_candidates(root)
            .map(|(anchor, _)| anchor)
            .filter(|&id| id == anchor)
            .collect();
        surface.elapsed_ns = 0;
        let closed =
            self.apply_tooltip_event(root, &mut surface, TooltipEvent::Dismiss(suppressed_hover));
        self.note(root, Caps::INPUT);
        self.tooltips.store(root, surface);
        closed
    }

    pub(crate) fn dismiss_visible_tooltip(
        &mut self,
        root: NodeId,
        target: Option<NodeId>,
        seat: SeatId,
    ) -> bool {
        let opened = self
            .tooltips
            .surfaces
            .get(&root)
            .and_then(SurfaceTooltips::shown)
            .is_some_and(|shown| {
                shown.owner.seat == self.seat_stamp(seat)
                    && self.tooltip_is_open(root, shown)
                    && shown.owner.mount == self.tooltip_mount(shown.anchor)
                    && shown.owner.mount.is_none_or(|owner| {
                        target.and_then(|node| self.tooltip_mount(node)) == Some(owner)
                    })
            });
        opened && self.pop_tooltip(root, seat)
    }

    pub(crate) fn cancel_tooltip(&mut self, root: NodeId) {
        self.cancel_tooltip_except_focus(root, None);
    }

    pub(crate) fn suppress_restored_tooltips(&mut self, root: NodeId) {
        if self.tooltips.providers.is_empty() {
            return;
        }
        let mut roots = SmallVec::<[NodeId; 4]>::new();
        roots.push(root);
        for child in self.tooltip_focus_roots() {
            if !roots.contains(&child) && self.surface_ancestors(child).any(|id| id == root) {
                roots.push(child);
            }
        }
        for root in roots {
            self.cancel_tooltip(root);
        }
    }

    /// Dismisses a tooltip whose trigger is being activated without a pointer press.
    pub fn dismiss_tooltip_on_activation(&mut self, root: NodeId, target: NodeId) {
        if let Some(shown) = self
            .tooltips
            .surfaces
            .get(&root)
            .and_then(SurfaceTooltips::shown)
            && self.is_within(target, shown.anchor)
        {
            self.hide_semantic_tooltip(root, shown.anchor);
        }
    }

    pub(crate) fn interactive_tooltip_contains_press(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        seat: SeatId,
        target: Option<NodeId>,
    ) -> bool {
        let Some(surface) = self.tooltip_surface(root, seat) else {
            return false;
        };
        let middle_press = self.is_active_middle_press_for_device(root, device, pointer);
        let hit = self.pointer_hit_in_for_device(root, device, pointer);
        let inside = |node| {
            [target, hit]
                .into_iter()
                .flatten()
                .any(|id| self.is_within(id, node))
        };
        for tip in surface.stack.iter().rev() {
            let Some(spec) = self.tooltips.providers.get(&tip.anchor).map(|p| p.spec) else {
                continue;
            };
            if self.pointer_device_seat(device) != seat || !self.tooltip_is_open(root, *tip) {
                continue;
            }
            if matches!(tip.trigger, Trigger::Hover {sample,..} if (sample.device,sample.pointer) != (device,pointer))
            {
                continue;
            }
            if middle_press
                && spec.lock_delay_seconds.is_some()
                && (inside(tip.anchor) || inside(tip.content))
            {
                // Core confirms a middle click on release, after checking travel and liveness.
                if let Some(surface) = self.tooltips.surfaces.get_mut(&root) {
                    surface.press = Some((device, pointer));
                }
                return true;
            }
            if (spec.interactive || spec.lock_delay_seconds.is_some()) && inside(tip.content) {
                return true;
            }
        }
        if surface.has_locked_parent() {
            return self.clear_tooltip_stack(root, seat);
        }
        false
    }

    pub(crate) fn cancel_tooltip_for_target(
        &mut self,
        root: NodeId,
        target: Option<NodeId>,
        new_focus: Option<NodeId>,
        seat: SeatId,
    ) {
        if let Some(surface) = self.tooltips.surfaces.get(&root)
            && let Some(owner) = surface.shown().map(|shown| shown.owner).or_else(|| {
                surface.phase.dwell().map(|pending| TooltipOwner {
                    seat: pending.hover.seat,
                    mount: self.tooltip_mount(pending.hover.anchor),
                })
            })
            && (owner.seat != self.seat_stamp(seat)
                || owner.mount.is_some_and(|mount| {
                    target.and_then(|node| self.tooltip_mount(node)) != Some(mount)
                }))
        {
            return;
        }
        if let Some(surface) = self.tooltip_surface(root, seat) {
            if self.input_modifiers_for_seat(root, seat).alt
                && surface.shown().is_some_and(|tip| {
                    tip.lock.deadline_ns().is_some() || self.tooltip_hovered(root, tip)
                })
                && self.lock_active_tooltip(root, seat)
            {
                return;
            }
            if let Some(surface) = self.tooltip_surface(root, seat) {
                if surface.shown().is_some_and(|tip| tip.lock.locked()) {
                    // Escape has already popped its target. Generic key cleanup must spare locked cards.
                    return;
                }
                if surface.has_locked_parent() {
                    let keep = surface
                        .stack
                        .iter()
                        .rposition(|tip| tip.lock.locked())
                        .map_or(0, |index| index + 1);
                    self.dismiss_tooltip_tail(root, new_focus, keep);
                    return;
                }
            }
        }
        self.cancel_tooltip_except_focus(root, new_focus);
    }

    /// Dismisses the old tooltip while allowing a new keyboard focus target to show its own.
    pub(crate) fn cancel_tooltip_except_focus(&mut self, root: NodeId, new_focus: Option<NodeId>) {
        self.dismiss_tooltip_tail(root, new_focus, 0);
    }

    fn dismiss_tooltip_tail(&mut self, root: NodeId, new_focus: Option<NodeId>, keep: usize) {
        if self.tooltips.providers.is_empty() {
            return;
        }
        let mut surface = self.tooltips.surfaces.remove(&root).unwrap_or_default();
        let suppressed_hover = self
            .tooltip_candidate(root)
            .map(|(hover, _)| hover)
            .or_else(|| surface.phase.dwell().map(|dwell| dwell.hover))
            .or_else(|| match surface.shown()?.trigger {
                Trigger::Hover { sample, .. } => Some(sample),
                _ => None,
            })
            .or(surface.phase.rest().suppressed);
        let new_anchor = new_focus.and_then(|id| self.tooltip_anchor_for_focus(id));
        surface.suppressed_focus = self
            .tooltip_focus_candidates(root)
            .map(|(anchor, _)| anchor)
            .filter(|&anchor| Some(anchor) != new_anchor)
            .collect();
        if surface.stack.len() > keep {
            surface.press = None;
        }
        self.truncate_tooltips(root, &mut surface, keep);
        surface.elapsed_ns = 0;
        self.apply_tooltip_event(root, &mut surface, TooltipEvent::Dismiss(suppressed_hover));
        self.note(root, Caps::INPUT);
        self.tooltips.store(root, surface);
    }

    /// Settles hover dwell and warm transfer on the latest frame time sample.
    /// Without a sampled frame clock, `dt` advances this surface's elapsed time.
    #[must_use]
    pub fn tick_tooltips(&mut self, root: NodeId, dt: f32) -> bool {
        if self.tooltips.providers.is_empty() {
            return false;
        }
        let mut surface = self.tooltips.surfaces.remove(&root).unwrap_or_default();
        let before = surface.elapsed_ns;
        surface.elapsed_ns = before.saturating_add(seconds_to_ns(dt));
        let now = self.frame_monotonic_ns.unwrap_or(surface.elapsed_ns);
        let dwell_start = self.frame_monotonic_ns.unwrap_or(before);
        let mut changed = false;
        if let Some((device, pointer)) = surface.press {
            if self.current_input_seat().is_some()
                && let Some(hit) = self.take_middle_click_for_device(root, device, pointer)
            {
                surface.press = None;
                if let Some(tip) = surface.stack.last_mut()
                    && self
                        .tooltips
                        .providers
                        .get(&tip.anchor)
                        .is_some_and(|provider| provider.spec.lock_delay_seconds.is_some())
                    && (self.is_within(hit, tip.anchor) || self.is_within(hit, tip.content))
                {
                    changed |= tip.lock.lock();
                }
            } else if !self.has_pending_middle_press_for_device(root, device, pointer) {
                surface.press = None;
            }
        }
        if let Some(tip) = surface.stack.last_mut()
            && !tip.lock.locked()
            && let Some(delay) = self
                .tooltips
                .providers
                .get(&tip.anchor)
                .and_then(|provider| provider.spec.lock_delay())
        {
            tip.lock
                .sample(now, Some(delay), self.tooltip_hovered(root, *tip));
            changed |= tip.lock.locked();
        }
        changed |= self.tick_surface_tooltip(root, now, dwell_start, &mut surface);
        self.note(root, Caps::INPUT);
        self.tooltips.store(root, surface);
        changed
    }

    fn tooltip_hovered(&self, root: NodeId, tip: Shown) -> bool {
        self.hovered_trigger(root, |id, seat| {
            self.seat_stamp(seat) == tip.owner.seat && (id == tip.anchor || id == tip.content)
        })
        .is_some()
    }

    fn tick_surface_tooltip(
        &mut self,
        root: NodeId,
        now: u64,
        dwell_start: u64,
        surface: &mut SurfaceTooltips,
    ) -> bool {
        if let Some(tip) = surface.shown()
            && !self.tooltip_is_open(root, tip)
        {
            surface.step(
                &mut self.tooltips.attempts,
                TooltipEvent::Closed(tip.content),
            );
        }
        let mut hover = self.tooltip_candidate(root);
        let nested = surface.has_locked_parent();
        let mut hit_locked_ancestor_anchor = false;
        let mut replacing_locked_sibling = false;
        if nested {
            let child = hover.and_then(|(sample, provider)| {
                let index = surface.stack.iter().rposition(|tip| {
                    tip.lock.locked()
                        && tip.owner.seat == sample.seat
                        && self.is_within(sample.anchor, tip.content)
                })?;
                let keep = index + 1;
                if !self.can_nest_tooltip(
                    surface.stack[index].content,
                    sample.anchor,
                    provider.spec.content,
                ) {
                    return None;
                }
                Some((keep, sample))
            });
            if let Some((keep, sample)) = child {
                if let Some(existing) = surface.stack.get(keep) {
                    if existing.anchor == sample.anchor && existing.lock.locked() {
                        hit_locked_ancestor_anchor = true;
                        hover = None;
                    } else if existing.anchor != sample.anchor && existing.lock.locked() {
                        replacing_locked_sibling = true;
                    }
                }
            } else {
                hover = None;
            }
        }
        let shown = surface.shown().filter(|tip| !tip.lock.locked());
        if let Some(tip) = shown
            && matches!(tip.trigger, Trigger::Semantic)
        {
            return !self.can_interact_in(root, tip.anchor, Interaction::Focus)
                && self.apply_tooltip_event(root, surface, TooltipEvent::Dismiss(None));
        }

        surface.suppressed_focus.retain(|id| {
            self.tooltip_focus_candidates(root)
                .any(|(anchor, _)| anchor == *id)
        });
        if shown.is_some_and(|tip| self.tooltip_contains_focus(root, tip)) {
            return false;
        }
        let transfer = shown.map(|tip| Warm {
            until: now.saturating_add(DEFAULT_SKIP_DELAY.as_nanos() as u64),
            mount: self.mount_scope(tip.anchor),
        });
        let focus = self
            .tooltip_focus_candidates(root)
            .find(|(id, _)| !surface.suppressed_focus.contains(id));
        if !nested && let Some((anchor, seat)) = focus {
            let open = self
                .can_open_focus_tooltip(anchor, shown)
                .then_some(OpenRequest {
                    anchor,
                    trigger: Trigger::Focus,
                    seat,
                });
            return self.apply_tooltip_event(
                root,
                surface,
                TooltipEvent::Focus {
                    anchor,
                    owner: self.tooltip_owner(anchor, seat),
                    open,
                    transfer,
                    now,
                },
            );
        }

        if let Some(tip) = shown
            && (match tip.trigger {
                Trigger::Hover { sample, .. } => {
                    hover.is_some_and(|(hover, _)| sample.same_trigger(hover))
                        || self.tooltip_bridge_contains(
                            root,
                            tip,
                            sample,
                            hover.is_none() && !hit_locked_ancestor_anchor,
                        )
                }
                _ => {
                    self.tooltips
                        .providers
                        .get(&tip.anchor)
                        .is_some_and(|provider| provider.spec.interactive)
                        && self
                            .hovered_trigger(root, |node, seat| {
                                tip.owner.seat == self.seat_stamp(seat)
                                    && self.is_within(node, tip.content)
                            })
                            .is_some()
                }
            })
        {
            return false;
        }
        let candidate = hover.map(|(hover, provider)| HoverCandidate {
            hover,
            mount: self.mount_scope(hover.anchor),
            jitter: finite(provider.spec.jitter).max(0.0),
            deadline_ns: dwell_start.saturating_add(seconds_to_ns(provider.spec.dwell_seconds)),
            allow_warm: !replacing_locked_sibling,
        });
        let event = match (surface.phase.dwell(), candidate) {
            (Some(dwell), Some(candidate))
                if now >= dwell.deadline_ns
                    && dwell.hover.within_jitter(candidate.hover, candidate.jitter) =>
            {
                TooltipEvent::Deadline {
                    attempt: dwell.attempt,
                    now,
                    candidate,
                }
            }
            _ => TooltipEvent::Hover {
                candidate,
                now,
                transfer,
            },
        };
        self.apply_tooltip_event(root, surface, event)
    }

    fn tooltip_bridge_contains(
        &self,
        root: NodeId,
        shown: Shown,
        sample: Hover,
        allow_corridor: bool,
    ) -> bool {
        let Hover {
            device,
            pointer,
            seat,
            ..
        } = sample;
        if seat != self.seat_stamp(self.pointer_device_seat(device))
            || !self.pointer_hover_eligible_for_device(device, pointer)
            || !self.window_has_focus(root)
            || !self.can_interact_for_seat(root, seat.seat, shown.anchor, Interaction::Pointer)
        {
            return false;
        }
        let Some(spec) = self.tooltips.providers.get(&shown.anchor).map(|p| p.spec) else {
            return false;
        };
        let interactive = spec.interactive || spec.lock_delay_seconds.is_some();
        if interactive
            && self
                .pointer_hit_in_for_device(root, device, pointer)
                .is_some_and(|hit| self.is_within(hit, shown.content))
        {
            return true;
        }
        let Some(point) = allow_corridor
            .then(|| self.pointer_point_in_for_device(root, device, pointer))
            .flatten()
        else {
            return false;
        };
        let Some(anchor) = self.visible_anchor_bounds(root, shown.anchor) else {
            return false;
        };
        let Some(placement) = self.layer_placement(shown.content) else {
            return false;
        };
        let Some(popup) = self
            .bounds(shown.content)
            .and_then(|bounds| self.visible_rect(shown.content, bounds))
        else {
            return false;
        };
        if interactive && popup.contains(point[0], point[1]) {
            return false;
        }
        crate::input::SafeCorridor::rect_poly_contains(anchor, popup, placement.side, point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarted_dwell_rejects_the_previous_attempt() {
        let mut tree = UiTree::new();
        let anchor = tree.spawn(crate::NodeKind::Box, Default::default());
        let sample = Hover {
            anchor,
            device: InputDeviceId::DEFAULT,
            origin: [0.0; 2],
            pointer: PointerId::Mouse,
            seat: tree.seat_stamp(SeatId::PRIMARY),
        };
        let candidate = |x| HoverCandidate {
            hover: Hover {
                origin: [x, 0.0],
                ..sample
            },
            mount: None,
            jitter: 1.0,
            deadline_ns: 10,
            allow_warm: true,
        };
        let mut seq = Seq::default();
        let mut state = TooltipPhase::default();
        let mut stack = SmallVec::new();
        let wait = |x| TooltipEvent::Hover {
            candidate: Some(candidate(x)),
            now: 0,
            transfer: None,
        };
        let Effects::One(TooltipEffect::Reserve(old)) =
            step(&mut seq, &mut state, &mut stack, wait(0.0))
        else {
            panic!("expected first dwell")
        };
        let Effects::One(TooltipEffect::Reserve(new)) =
            step(&mut seq, &mut state, &mut stack, wait(4.0))
        else {
            panic!("expected replacement dwell")
        };
        let due = |attempt| TooltipEvent::Deadline {
            attempt,
            now: 10,
            candidate: candidate(4.0),
        };
        assert!(matches!(
            step(&mut seq, &mut state, &mut stack, due(old.attempt)),
            Effects::None
        ));
        assert!(matches!(
            step(&mut seq, &mut state, &mut stack, due(new.attempt)),
            Effects::One(TooltipEffect::Open { .. })
        ));
        assert!(matches!(state, TooltipPhase::Opening { .. }));
    }

    #[test]
    fn removing_dual_role_tooltip_content_and_provider_retires_both_relations() {
        use super::*;
        let mut tree = UiTree::new();
        let a = tree.spawn(crate::NodeKind::Box, Default::default());
        let b = tree.spawn(crate::NodeKind::Box, Default::default());
        let c = tree.spawn(crate::NodeKind::Box, Default::default());
        tree.set_tooltip(b, Some(Tooltip::new(c))).unwrap();
        tree.set_tooltip(a, Some(Tooltip::new(b))).unwrap();
        assert!(tree.has_tooltip(a));
        assert!(tree.has_tooltip(b));

        assert!(tree.remove_subtree(b));
        assert!(!tree.has_tooltip(a));
        assert!(!tree.has_tooltip(b));
        #[cfg(debug_assertions)]
        assert!(tree.tooltip_retired(b));
        assert!(tree.kind(a).is_some());
        assert!(tree.kind(c).is_some());

        // Replacing b's own tooltip must not break a -> b, and deleting an owned child cleans it up.
        let root = tree.spawn(crate::NodeKind::Box, Default::default());
        let a2 = tree
            .spawn_child(root, crate::NodeKind::Box, Default::default())
            .unwrap();
        let b2 = tree
            .spawn_child(root, crate::NodeKind::Box, Default::default())
            .unwrap();
        tree.set_tooltip(a2, Some(Tooltip::new(b2))).unwrap();
        tree.set_tooltip_text(b2, Some("nested")).unwrap();
        assert!(tree.has_tooltip(a2));
        assert!(tree.has_tooltip(b2));
        assert!(tree.remove_subtree(root));
        assert!(tree.tooltips.providers.is_empty());
        assert!(tree.tooltips.anchors.is_empty());
    }

    fn test_box(tree: &mut UiTree, parent: Option<NodeId>, rect: fret_render::Rect) -> NodeId {
        use crate::layout::{Length, Position};
        let id = tree.spawn(
            crate::NodeKind::Box,
            crate::NodeStyle::default().with(|style| {
                style.width = Length::Px(rect.width);
                style.height = Length::Px(rect.height);
                if parent.is_some() {
                    style.position = Position::Absolute;
                    style.inset.start = Length::Px(rect.x);
                    style.inset.top = Length::Px(rect.y);
                }
            }),
        );
        if let Some(parent) = parent {
            tree.append_child(parent, id).unwrap();
        }
        tree.node_mut(id).unwrap().set_bounds(rect).unwrap();
        id
    }

    fn test_card(
        tree: &mut UiTree,
        parent: NodeId,
        x: f32,
        dwell: f32,
        lock_delay: f32,
    ) -> (NodeId, NodeId) {
        let trigger = test_box(tree, Some(parent), fret_render::Rect::new(x, 4., 28., 20.));
        let content = test_box(tree, None, fret_render::Rect::new(0., 0., 108., 32.));
        let placement = Placement {
            side: super::super::PlacementSide::Below,
            ..Placement::default()
        };
        tree.set_tooltip(
            trigger,
            Some(
                Tooltip::new(content)
                    .with_placement(placement)
                    .with_dwell_seconds(dwell)
                    .with_lock_delay_seconds(Some(lock_delay)),
            ),
        )
        .unwrap();
        (trigger, content)
    }

    fn test_mouse(
        tree: &mut UiTree,
        root: NodeId,
        phase: crate::input::PointerPhase,
        point: [f32; 2],
    ) -> crate::InputResponse {
        tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default())
    }

    fn test_enter(tree: &mut UiTree, root: NodeId, id: NodeId) -> [f32; 2] {
        tree.layout(crate::layout::LayoutPass::new(
            crate::layout::ViewportMetrics::new([600., 500.]),
        ));
        let rect = tree.visual_bounds(id).unwrap();
        let point = [rect.x + 10., rect.y + 10.];
        assert_eq!(
            test_mouse(
                tree,
                root,
                crate::input::PointerPhase::Move([8.0, 0.0]),
                point,
            )
            .target,
            Some(id)
        );
        point
    }

    #[test]
    fn forgetting_exiting_tooltip_anchor_truncates_stack_without_panicking() {
        use super::super::{Animation, KeyframeTrack, MotionProperty};
        let mut tree = UiTree::new();
        let root = test_box(&mut tree, None, fret_render::Rect::new(0., 0., 600., 500.));
        let (a, first) = test_card(&mut tree, root, 120., 0., 0.);
        let (b, second) = test_card(&mut tree, first, 4., 0., 0.);
        let (keep, keep_content) = test_card(&mut tree, root, 320., 0., 1.);
        let animation = std::sync::Arc::new(Animation {
            tracks: vec![
                KeyframeTrack::new(
                    MotionProperty::Opacity,
                    vec![(0.0, 1.0.into()), (0.2, 0.0.into())],
                )
                .unwrap(),
            ],
            ..Animation::default()
        });
        tree.set_exit_animation(first, Some(animation));

        test_enter(&mut tree, root, a);
        test_enter(&mut tree, root, b);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);

        // Removing `a` while `first` has an exit animation must close descendant `second`,
        // truncate `surface.stack`, and leave zero dangling provider lookups.
        tree.set_tooltip(a, None).unwrap();
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 0);
        assert!(!tree.layers().contains(second));
        assert!(!tree.lock_active_tooltip(root, SeatId::PRIMARY));
        let _ = tree.tick_tooltips(root, 0.01);
        test_enter(&mut tree, root, keep);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 1);
        assert!(tree.layers().contains(keep_content));

        // Direct state-machine check: Forget(anchor) truncates stack at the matching entry
        // and cancels any pending Waiting dwell.
        let mut seq = Seq::default();
        let mut state = TooltipPhase::Waiting {
            dwell: Dwell {
                attempt: seq.issue(),
                hover: Hover {
                    anchor: b,
                    device: InputDeviceId::DEFAULT,
                    pointer: PointerId::Mouse,
                    seat: tree.seat_stamp(SeatId::PRIMARY),
                    origin: [0.0; 2],
                },
                deadline_ns: 100,
            },
            warm: None,
        };
        let owner = TooltipOwner {
            seat: tree.seat_stamp(SeatId::PRIMARY),
            mount: None,
        };
        let mut stack = SmallVec::from_slice(&[
            Shown {
                anchor: keep,
                content: keep_content,
                owner,
                trigger: Trigger::Focus,
                lock: TooltipLock::default(),
            },
            Shown {
                anchor: a,
                content: first,
                owner,
                trigger: Trigger::Focus,
                lock: TooltipLock::default(),
            },
            Shown {
                anchor: b,
                content: second,
                owner,
                trigger: Trigger::Focus,
                lock: TooltipLock::default(),
            },
        ]);
        let _ = step(&mut seq, &mut state, &mut stack, TooltipEvent::Forget(a));
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].anchor, keep);
        assert!(state.dwell().is_none());
    }

    #[test]
    fn middle_click_lock_survives_micro_move_and_primary_click_dismisses() {
        let mut tree = UiTree::new();
        let root = test_box(&mut tree, None, fret_render::Rect::new(0., 0., 600., 500.));
        let (a, content_a) = test_card(&mut tree, root, 120., 0., 1.);
        let (b, content_b) = test_card(&mut tree, root, 260., 0., 1.);

        let point = test_enter(&mut tree, root, a);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 1);
        assert!(!tree.is_tooltip_locked(root, SeatId::PRIMARY, content_a));

        test_mouse(
            &mut tree,
            root,
            crate::input::PointerPhase::Down(crate::PointerButton::Middle),
            point,
        );
        // A 1px jitter move before release must not consume or clear the pending middle press.
        let jitter = [point[0] + 1.0, point[1]];
        test_mouse(
            &mut tree,
            root,
            crate::input::PointerPhase::Move([1.0, 0.0]),
            jitter,
        );
        assert!(!tree.is_tooltip_locked(root, SeatId::PRIMARY, content_a));
        test_mouse(
            &mut tree,
            root,
            crate::input::PointerPhase::Up(crate::PointerButton::Middle),
            jitter,
        );
        assert!(tree.is_tooltip_locked(root, SeatId::PRIMARY, content_a));
        assert!(tree.clear_tooltip_stack(root, SeatId::PRIMARY));

        // Primary click on a lockable anchor must still dismiss the tooltip cleanly.
        let point_b = test_enter(&mut tree, root, b);
        assert!(tree.layers().contains(content_b));
        test_mouse(
            &mut tree,
            root,
            crate::input::PointerPhase::Down(crate::PointerButton::Primary),
            point_b,
        );
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 0);
        assert!(!tree.layers().contains(content_b));
    }

    #[test]
    fn hovering_locked_ancestor_cancels_waiting_descendant_and_sibling_graze_preserves_locked() {
        let mut tree = UiTree::new();
        let root = test_box(&mut tree, None, fret_render::Rect::new(0., 0., 600., 500.));
        let (a, first) = test_card(&mut tree, root, 220., 0., 0.);
        let (b, second) = test_card(&mut tree, first, 4., 0., 0.);
        let (other, sibling) = test_card(&mut tree, first, 70., 0.5, 1.);
        let (c, third) = test_card(&mut tree, second, 4., 0.5, 1.);

        tree.sample_frame_time(1_000_000_000);
        test_enter(&mut tree, root, a);
        test_enter(&mut tree, root, b);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);

        // Start waiting dwell on C inside locked B, then hover back to B's anchor in A.
        test_enter(&mut tree, root, c);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);
        assert_eq!(
            tree.tooltip_wake(root, 1_000_000_000),
            Some((Some(c), 1_500_000_000))
        );
        test_enter(&mut tree, root, b);
        let _ = tree.tick_animations(0.0);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);
        assert_eq!(tree.tooltip_wake(root, 1_000_000_000), None);

        // Open unlocked C, then hover back to B's anchor in A: unlocked C must dismiss.
        test_enter(&mut tree, root, c);
        tree.sample_frame_time(1_500_000_000);
        assert!(tree.tick_tooltips(root, 0.0));
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 3);
        assert!(!tree.is_tooltip_locked(root, SeatId::PRIMARY, third));
        test_enter(&mut tree, root, b);
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);
        assert!(!tree.layers().contains(third));
        assert!(tree.layers().contains(second));

        // Grazing sibling `other` before its 0.5s dwell expires must preserve locked B.
        tree.sample_frame_time(2_000_000_000);
        test_enter(&mut tree, root, other);
        assert!(tree.layers().contains(second));
        assert!(!tree.layers().contains(sibling));
        test_mouse(
            &mut tree,
            root,
            crate::input::PointerPhase::Move([8.0, 0.0]),
            [500., 400.],
        );
        assert!(tree.layers().contains(second));
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);

        // Completing `other`'s dwell truncates locked B and opens `sibling`.
        tree.sample_frame_time(2_500_000_000);
        test_enter(&mut tree, root, other);
        tree.sample_frame_time(3_000_000_000);
        assert!(tree.tick_tooltips(root, 0.0));
        assert_eq!(tree.tooltip_stack_depth(root, SeatId::PRIMARY), 2);
        assert!(tree.layers().contains(sibling));
        assert!(!tree.layers().contains(second));
    }
}
