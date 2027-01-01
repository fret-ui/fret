//! Normalized resource layers advanced by the caller's frame delta.

use crate::{seconds, unit};
use fret_core::WakeDemand;

/// Law governing how the delayed damage fill catches up after its hold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrailDecay {
    /// Removes this fraction of the full bar per second.
    Linear {
        /// Fraction of full capacity removed from the trail each second.
        units_per_second: f32,
    },
    /// Halves the gap between the ghost and current fill after this many seconds.
    Exponential {
        /// Seconds required to halve the remaining gap.
        half_life_secs: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Trail {
    Settled,
    Holding(f64),
    Decaying,
}

/// Tracks normalized resource fill, delayed damage, preview and shield layers.
#[derive(Debug, Clone)]
pub struct ResourceBar {
    current: f32,
    ghost_trail: f64,
    preview_delta: f32,
    shield: f32,
    hold_secs: f64,
    decay: TrailDecay,
    trail: Trail,
    flash_secs: f64,
    flash_remaining: f64,
    last_damage_span: Option<(f32, f32)>,
    reduced_motion: bool,
}

/// Layer endpoints and damage feedback for painting one resource bar.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ResourceBarProjection {
    /// Immediate resource fraction after clamping to the unit interval.
    pub current: f32,
    /// Delayed fill endpoint that trails losses and follows gains immediately.
    pub ghost_trail: f32,
    /// The clamped endpoint if the previewed change is applied.
    pub preview: f32,
    /// An independent overlay fraction, including when the resource is already full.
    pub shield: f32,
    hit_flash: f32,
    last_damage_span: Option<(f32, f32)>,
}

impl ResourceBarProjection {
    /// Ordered endpoints of the preview fill. Compare `preview` with `current` for its sign.
    pub fn preview_span(self) -> [f32; 2] {
        [
            self.current.min(self.preview),
            self.current.max(self.preview),
        ]
    }

    /// Normalized flash intensity, from one on impact to zero at rest.
    pub fn hit_flash(self) -> f32 {
        self.hit_flash
    }

    /// The lost interval as `(after, before)`. Consecutive hits expand this interval
    /// until both the flash and the ghost trail settle.
    pub fn last_damage_span(self) -> Option<(f32, f32)> {
        self.last_damage_span
    }
}

impl ResourceBar {
    /// `hold_secs` applies on each damage update. An invalid decay setting snaps after the hold.
    pub fn new(current: f32, hold_secs: f32, decay: TrailDecay) -> Self {
        let current = unit(current);
        Self {
            current,
            ghost_trail: f64::from(current),
            preview_delta: 0.0,
            shield: 0.0,
            hold_secs: f64::from(seconds(hold_secs)),
            decay,
            trail: Trail::Settled,
            flash_secs: 0.2,
            flash_remaining: 0.0,
            last_damage_span: None,
            reduced_motion: false,
        }
    }

    /// Sets the linear flash duration in seconds, preserving any active flash intensity.
    /// Zero or invalid duration disables the flash. The default is 200 ms.
    pub fn set_hit_flash_duration(&mut self, duration_secs: f32) {
        let intensity = self.hit_flash();
        self.flash_secs = f64::from(seconds(duration_secs));
        self.flash_remaining = self.flash_secs * f64::from(intensity);
        self.clear_settled_damage();
    }

    /// Applies the host's motion preference. Enabling it immediately settles both tracks.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.reduced_motion = reduced;
        if reduced {
            self.ghost_trail = f64::from(self.current);
            self.trail = Trail::Settled;
            self.flash_remaining = 0.0;
            self.last_damage_span = None;
        }
    }

    /// Clamps the new fill and starts damage feedback on a decrease when motion is enabled.
    pub fn set_current(&mut self, ratio: f32) {
        let next = unit(ratio);
        if self.reduced_motion || next > self.current {
            self.ghost_trail = f64::from(next);
            self.trail = Trail::Settled;
        } else if next < self.current {
            self.trail = Trail::Holding(self.hold_secs);
            self.flash_remaining = self.flash_secs;
            let (after, before) = self.last_damage_span.unwrap_or((next, self.current));
            self.last_damage_span = Some((after.min(next), before.max(self.current)));
        }
        self.current = next;
        self.clear_settled_damage();
    }

    /// Stages a signed change between minus and plus one full bar for preview.
    pub fn set_preview_delta(&mut self, delta: f32) {
        self.preview_delta = if delta.is_nan() {
            0.0
        } else {
            delta.clamp(-1.0, 1.0)
        };
    }

    /// Sets the independent shield overlay as a clamped fraction of full capacity.
    pub fn set_shield(&mut self, ratio: f32) {
        self.shield = unit(ratio);
    }

    /// Advances the hit flash, hold and trail decay by elapsed seconds.
    pub fn tick(&mut self, dt: f32) {
        let dt = f64::from(seconds(dt));
        self.flash_remaining = (self.flash_remaining - dt).max(0.0);
        self.advance_trail(dt);
        self.clear_settled_damage();
    }

    /// The host schedules frames while either finite damage track is active.
    pub fn wake_demand(&self) -> WakeDemand {
        if self.flash_remaining > 0.0 || self.trail != Trail::Settled {
            WakeDemand::ContinuousFrame
        } else {
            WakeDemand::Parked
        }
    }

    fn hit_flash(&self) -> f32 {
        if self.flash_remaining == 0.0 {
            0.0
        } else {
            (self.flash_remaining / self.flash_secs) as f32
        }
    }

    fn clear_settled_damage(&mut self) {
        if self.wake_demand() == WakeDemand::Parked {
            self.last_damage_span = None;
        }
    }

    fn advance_trail(&mut self, mut dt: f64) {
        match self.trail {
            Trail::Settled => return,
            Trail::Holding(remaining) if dt < remaining => {
                self.trail = Trail::Holding(remaining - dt);
                return;
            }
            Trail::Holding(remaining) => dt -= remaining,
            Trail::Decaying => {}
        }
        self.trail = Trail::Decaying;
        let current = f64::from(self.current);
        let gap = self.ghost_trail - current;
        let remaining = match self.decay {
            TrailDecay::Linear { units_per_second } if seconds(units_per_second) > 0.0 => {
                gap - f64::from(units_per_second) * dt
            }
            TrailDecay::Exponential { half_life_secs } if seconds(half_life_secs) > 0.0 => {
                gap * (-dt / f64::from(half_life_secs)).exp2()
            }
            _ => 0.0,
        };
        if remaining <= f64::from(f32::EPSILON) {
            self.ghost_trail = current;
            self.trail = Trail::Settled;
        } else {
            self.ghost_trail = (current + remaining).min(self.ghost_trail);
        }
    }

    /// Returns current paint fractions without advancing any timers.
    pub fn project(&self) -> ResourceBarProjection {
        ResourceBarProjection {
            current: self.current,
            ghost_trail: self.ghost_trail as f32,
            preview: unit(self.current + self.preview_delta),
            shield: self.shield,
            hit_flash: self.hit_flash(),
            last_damage_span: self.last_damage_span,
        }
    }
}

// HudFillEdge stays mounted even when its scale is zero. Resolve only the
// direct, keyed child so custom fills never lend unrelated artwork to us.
pub(crate) fn fill_edge(
    tree: &fret_core::UiTree,
    current: fret_core::NodeId,
) -> Option<fret_core::OccupantId> {
    let &edge = tree.children(current).first()?;
    (tree.key(edge) == Some("hud-fill-edge"))
        .then(|| tree.occupant_id(edge))
        .flatten()
}

// Mirror HudFillEdge's fraction gate and bounded counter-scale.
pub(crate) fn project_edge(
    tree: &mut fret_core::UiTree,
    edge: fret_core::OccupantId,
    current: f32,
    trail: f32,
    rtl: bool,
) -> bool {
    if !edge.is_live_in(tree) {
        return false;
    }
    let mut transform = tree.transform(edge.node()).unwrap_or_default();
    transform.origin = [if rtl { 0. } else { 1. }, 0.5];
    transform.scale[0] = if current >= 0.03 && trail > current {
        1. / current.max(0.1)
    } else {
        0.
    };
    tree.node_mut(edge.node())
        .and_then(|mut part| part.set_transform(transform))
        .is_ok()
}

/// Retained numeric projection for an unsegmented VitalBar between authored state changes.
/// Rebind after a reload. Publish threshold changes, localized copy and shield changes
/// through the authored inputs. The host supplies the root, current and trail parts.
#[derive(Debug, Clone, Copy)]
pub struct VitalBarFills {
    root: fret_core::OccupantId,
    current: fret_core::OccupantId,
    trail: fret_core::OccupantId,
    edge: Option<fret_core::OccupantId>,
}

impl VitalBarFills {
    /// Binds distinct sibling fills beneath a root with numeric semantics.
    pub fn bind(
        tree: &fret_core::UiTree,
        root: fret_core::NodeId,
        current: fret_core::NodeId,
        trail: fret_core::NodeId,
    ) -> Option<Self> {
        tree.authored_semantics(root)?.numeric?;
        if current == trail || tree.parent(current) != tree.parent(trail) {
            return None;
        }
        let mut parent = tree.parent(current)?;
        while parent != root {
            parent = tree.parent(parent)?;
        }
        Some(Self {
            root: tree.occupant_id(root)?,
            current: tree.occupant_id(current)?,
            trail: tree.occupant_id(trail)?,
            edge: fill_edge(tree, current),
        })
    }

    /// Updates the visible fractions and accessible percentage without a store flush.
    pub fn project(&self, tree: &mut fret_core::UiTree, current: f32, trail: f32) -> bool {
        if ![self.root, self.current, self.trail]
            .iter()
            .all(|id| id.is_live_in(tree))
        {
            return false;
        }
        let Some(mut semantics) = tree.authored_semantics(self.root.node()).cloned() else {
            return false;
        };
        let Some(numeric) = semantics.numeric.as_mut() else {
            return false;
        };
        let current = unit(current);
        *numeric = numeric.with_value(f64::from(current) * 100.);
        let rtl = tree.resolved_layout_direction(self.root.node()) == fret_core::Direction::Rtl;
        let trail = unit(trail).max(current);
        if let Some(edge) = self.edge
            && !project_edge(tree, edge, current, trail, rtl)
        {
            return false;
        }
        for (node, fraction) in [(self.current.node(), current), (self.trail.node(), trail)] {
            let mut transform = tree.transform(node).unwrap_or_default();
            transform.origin = [if rtl { 1. } else { 0. }, 0.5];
            transform.scale[0] = fraction;
            if tree
                .node_mut(node)
                .and_then(|mut part| part.set_transform(transform))
                .is_err()
            {
                return false;
            }
        }
        tree.node_mut(self.root.node())
            .and_then(|mut bar| bar.set_semantics(Some(semantics)))
            .is_ok()
    }
}
