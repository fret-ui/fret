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

/// A retained content subtree and its hover timing in seconds and logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tooltip {
    pub(crate) content: NodeId,
    pub(crate) dwell_seconds: f32,
    pub(crate) jitter: f32,
    pub(crate) placement: Placement,
    pub(crate) interactive: bool,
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
            layer.occlude = spec.interactive;
            layer.safe_corridor = spec.interactive;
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
    Waiting {
        dwell: Dwell,
        warm: Option<Warm>,
    },
    Opening {
        attempt: Attempt,
        fallback: Resting,
    },
    Shown {
        tip: Shown,
        suppressed: Option<Hover>,
    },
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
            Self::Shown { suppressed, .. } => Resting {
                warm: None,
                suppressed,
            },
        }
    }

    fn shown(self) -> Option<Shown> {
        match self {
            Self::Shown { tip, .. } => Some(tip),
            _ => None,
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

fn step(seq: &mut Seq, state: &mut TooltipPhase, event: TooltipEvent) -> Effects<TooltipEffect> {
    let mut effects = Effects::None;
    let close = |effects: &mut Effects<_>| {
        if let Some(tip) = state.shown() {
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
            close(&mut effects);
            let mut rest = rest(now, transfer);
            if let Some(candidate) = candidate {
                let hover = candidate.hover;
                let same = |previous: Hover| previous.within_jitter(hover, candidate.jitter);
                let warm = rest.warm.is_some_and(|warm| warm.mount == candidate.mount);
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
                let warm = rest.warm.is_some_and(|warm| warm.mount == candidate.mount);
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
            if let Some(mut tip) = state
                .shown()
                .filter(|tip| tip.anchor == anchor && tip.owner.mount == owner.mount)
            {
                if tip.owner != owner || !matches!(tip.trigger, Trigger::Focus) {
                    tip.trigger = Trigger::Focus;
                    tip.owner = owner;
                    effects.push(TooltipEffect::Transfer(tip));
                }
                TooltipPhase::Shown {
                    tip,
                    suppressed: rest.suppressed,
                }
            } else {
                close(&mut effects);
                if let Some(request) = request {
                    open(request, rest, &mut effects)
                } else {
                    TooltipPhase::Resting(rest)
                }
            }
        }
        TooltipEvent::Semantic { request, reuse } => {
            if let Some(mut tip) = state.shown().filter(|_| reuse) {
                tip.trigger = Trigger::Semantic;
                TooltipPhase::Shown {
                    tip,
                    suppressed: None,
                }
            } else {
                close(&mut effects);
                open(request, Resting::default(), &mut effects)
            }
        }
        TooltipEvent::Dismiss(suppressed) => {
            close(&mut effects);
            TooltipPhase::Resting(Resting {
                suppressed,
                warm: None,
            })
        }
        TooltipEvent::Closed(content) => {
            if state.shown().is_some_and(|tip| tip.content == content) {
                TooltipPhase::Resting(state.rest())
            } else {
                *state
            }
        }
        TooltipEvent::Forget(anchor) => {
            let mut rest = state.rest();
            rest.suppressed = rest.suppressed.filter(|hover| hover.anchor != anchor);
            match *state {
                TooltipPhase::Waiting { dwell, .. } if dwell.hover.anchor == anchor => {
                    TooltipPhase::Resting(rest)
                }
                TooltipPhase::Shown { tip, .. } if tip.anchor == anchor => {
                    TooltipPhase::Resting(rest)
                }
                TooltipPhase::Shown { tip, .. } => TooltipPhase::Shown {
                    tip,
                    suppressed: rest.suppressed,
                },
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
                tip.map_or(TooltipPhase::Resting(fallback), |tip| TooltipPhase::Shown {
                    tip,
                    suppressed: fallback.suppressed,
                })
            }
            _ => *state,
        },
    };
    effects
}

#[derive(Debug, Default)]
struct SurfaceTooltips {
    phase: TooltipPhase,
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
    }

    fn shown(&self) -> Option<Shown> {
        self.phase.shown()
    }

    fn tracked_focus(&self) -> Option<NodeId> {
        let shown = self.shown()?;
        matches!(shown.trigger, Trigger::Focus).then_some(shown.anchor)
    }

    fn step(&mut self, seq: &mut Seq, event: TooltipEvent) -> Effects<TooltipEffect> {
        let attempt = self.phase.dwell().map(|dwell| dwell.attempt);
        let effects = step(seq, &mut self.phase, event);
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
                TooltipPhase::Shown { .. } => continue,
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
            if let Some(root) = self.layers.surface(provider.spec.content)
                && let Some(shown) = self
                    .tooltips
                    .surfaces
                    .get(&root)
                    .and_then(SurfaceTooltips::shown)
                && shown.anchor == anchor
            {
                self.close_tooltip(root, shown);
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
        if !shown.is_some_and(|shown| {
            matches!(shown.trigger, Trigger::Semantic) || self.tooltip_contains_focus(root, shown)
        }) && let Some(anchor) = self
            .tooltip_focus_candidates(root)
            .map(|(anchor, _)| anchor)
            .find(|anchor| surface.is_none_or(|surface| !surface.suppressed_focus.contains(anchor)))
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
        Some((
            Hover {
                anchor,
                device,
                pointer,
                seat: self.seat_stamp(self.pointer_device_seat(device)),
                origin,
            },
            self.tooltips.providers[&anchor],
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
            && self.tooltips.providers[&shown.anchor].spec.interactive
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
        self.tooltips
            .surfaces
            .remove(&root)
            .and_then(|surface| surface.shown())
            .is_some_and(|shown| self.close_tooltip(root, shown))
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
                    let OpenRequest {
                        anchor,
                        trigger,
                        seat,
                    } = request;
                    let tip = self
                        .tooltips
                        .providers
                        .get(&anchor)
                        .copied()
                        .and_then(|provider| {
                            self.open_tooltip(root, anchor, provider, trigger, seat)
                        });
                    surface.step(
                        &mut self.tooltips.attempts,
                        TooltipEvent::Opened(attempt, tip),
                    );
                    changed |= tip.is_some();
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
        let provider = self.tooltips.providers[&anchor];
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
        anchor: NodeId,
        provider: Provider,
        trigger: Trigger,
        seat: SeatId,
    ) -> Option<Shown> {
        let spec = provider.spec;
        if self.layers().contains(spec.content)
            || self.visible_anchor_bounds(root, anchor).is_none()
        {
            return None;
        }
        if self
            .open_presentation(
                crate::behaviors::OpenPresentation::surface(root, provider.layer(anchor))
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
        Some(Shown {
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
        let mut surface = self.tooltips.surfaces.remove(&root).unwrap_or_default();
        let reuse = surface.shown().is_some_and(|tip| {
            tip.anchor == anchor
                && tip.owner == self.tooltip_owner(anchor, SeatId::PRIMARY)
                && self.tooltip_is_open(root, tip)
        });
        surface.suppressed_focus.clear();
        surface.elapsed_ns = 0;
        self.apply_tooltip_event(
            root,
            &mut surface,
            TooltipEvent::Semantic {
                request: OpenRequest {
                    anchor,
                    trigger: Trigger::Semantic,
                    seat: SeatId::PRIMARY,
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
        if !self
            .tooltips
            .surfaces
            .get(&root)
            .and_then(SurfaceTooltips::shown)
            .is_some_and(|tip| tip.anchor == anchor)
        {
            return false;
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
        if opened {
            self.cancel_tooltip(root);
        }
        opened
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
        &self,
        root: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        seat: SeatId,
        target: Option<NodeId>,
    ) -> bool {
        let stamp = self.seat_stamp(seat);
        self.tooltips
            .surfaces
            .get(&root)
            .and_then(SurfaceTooltips::shown)
            .is_some_and(|shown| {
                shown.owner.seat == stamp
                    && self.pointer_device_seat(device) == seat
                    && match shown.trigger {
                        Trigger::Hover { sample, .. } => {
                            (sample.device, sample.pointer, sample.seat) == (device, pointer, stamp)
                        }
                        _ => true,
                    }
                    && self.tooltips.providers[&shown.anchor].spec.interactive
                    && self.tooltip_is_open(root, shown)
                    && (target.is_some_and(|target| self.is_within(target, shown.content))
                        || self
                            .pointer_hit_in_for_device(root, device, pointer)
                            .is_some_and(|hit| self.is_within(hit, shown.content)))
            })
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
        self.cancel_tooltip_except_focus(root, new_focus);
    }

    /// Dismisses the old tooltip while allowing a new keyboard focus target to show its own.
    pub(crate) fn cancel_tooltip_except_focus(&mut self, root: NodeId, new_focus: Option<NodeId>) {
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
        let changed = self.tick_surface_tooltip(root, now, dwell_start, &mut surface);
        self.note(root, Caps::INPUT);
        self.tooltips.store(root, surface);
        changed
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
        let shown = surface.shown();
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
        if let Some((anchor, seat)) = focus {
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

        let hover = self.tooltip_candidate(root);
        if let Some(tip) = shown
            && (match tip.trigger {
                Trigger::Hover { sample, .. } => {
                    hover.is_some_and(|(hover, _)| sample.same_trigger(hover))
                        || self.tooltip_bridge_contains(root, tip, sample, hover.is_none())
                }
                _ => {
                    self.tooltips.providers[&tip.anchor].spec.interactive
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
        let interactive = self.tooltips.providers[&shown.anchor].spec.interactive;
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

    #[test]
    fn restarted_dwell_rejects_the_previous_attempt() {
        use super::*;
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
        };
        let mut seq = Seq::default();
        let mut state = TooltipPhase::default();
        let wait = |x| TooltipEvent::Hover {
            candidate: Some(candidate(x)),
            now: 0,
            transfer: None,
        };
        let Effects::One(TooltipEffect::Reserve(old)) = step(&mut seq, &mut state, wait(0.0))
        else {
            panic!("expected first dwell")
        };
        let Effects::One(TooltipEffect::Reserve(new)) = step(&mut seq, &mut state, wait(4.0))
        else {
            panic!("expected replacement dwell")
        };
        let due = |attempt| TooltipEvent::Deadline {
            attempt,
            now: 10,
            candidate: candidate(4.0),
        };
        assert!(matches!(
            step(&mut seq, &mut state, due(old.attempt)),
            Effects::None
        ));
        assert!(matches!(
            step(&mut seq, &mut state, due(new.attempt)),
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
}
