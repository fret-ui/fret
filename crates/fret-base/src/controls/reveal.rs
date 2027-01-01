//! Animate a clip in logical pixels. Use fractions only until layout measures the content.
use fret_core::{
    NodeId, NodeStyle, OccupantEpoch, UiTree,
    behaviors::{PanelPresence, SpringState},
    layout::Length,
    semantics::Orientation,
};
use fret_data::{
    UiValue,
    schema::{PropSpec, PropType},
};
use std::time::Duration;

pub(crate) const REVEAL: PropSpec = PropSpec::new("reveal-duration", PropType::Scalar);

pub(crate) fn motion_suppressed(tree: &UiTree, root: NodeId, surface_high_contrast: bool) -> bool {
    tree.reduced_motion() || tree.theme_high_contrast(root) || surface_high_contrast
}

fn extent(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[derive(Debug)]
pub(crate) struct Reveal {
    spring: SpringState,
    extent: f32,
}

impl Reveal {
    pub(super) fn between(from: f32, to: f32) -> Self {
        let (from, to) = (extent(from), extent(to));
        Self {
            spring: SpringState::new(from, to),
            extent: from.max(to),
        }
    }

    pub(super) fn retarget(&mut self, to: f32) {
        self.spring = self.spring.with_target(extent(to));
        self.extent = self.spring.pos().max(self.spring.target());
    }

    // Closing changes the clip destination, not the expanded content size.
    pub(super) fn close_to(&mut self, rail: f32) {
        self.spring = self.spring.with_target(extent(rail).min(self.extent));
    }

    pub(super) fn natural_extent(&self) -> f32 {
        self.extent
    }

    pub(super) fn position(&self) -> f32 {
        self.spring.pos()
    }

    pub(super) fn moving(&self) -> bool {
        let scale = self.extent.max(1.0);
        (self.spring.pos() - self.spring.target()).abs() > 1e-4 * scale
            || self.spring.vel().abs() > 1e-3 * scale
    }

    pub(super) fn advance(&mut self, elapsed: Duration, duration: Duration) {
        if !duration.is_zero() && elapsed != Duration::MAX {
            let (response, damping) =
                SpringState::from_visual_duration(duration.as_secs_f32(), 0.0);
            self.spring
                .advance(elapsed.as_secs_f32(), response, damping);
            if self.spring.pos() < 0.0 {
                self.spring = self.spring.with_pos(0.0);
                self.spring = self.spring.with_vel(self.spring.vel().max(0.0));
            }
            if self.moving() {
                return;
            }
        }
        self.spring = SpringState::new(self.spring.target(), self.spring.target());
    }

    pub(super) fn apply(&self, tree: &mut UiTree, node: NodeId, axis: Orientation, pixels: bool) {
        let moving = self.moving();
        let start_extent = (pixels && moving).then_some(self.spring.pos().max(0.0));
        let factor = if pixels {
            0.0
        } else {
            self.spring.pos().clamp(0.0, 1.0)
        };
        let axis_index = usize::from(axis == Orientation::Vertical);
        tree.set_reveal_start_extent(node, axis_index, start_extent);
        tree.set_reveal_start_extent(node, 1 - axis_index, None);
        if let Ok(mut slot) = tree.node_mut(node) {
            let factor = if moving {
                UiValue::F64(f64::from(factor.min(1.0 - f32::EPSILON)))
            } else {
                UiValue::Null
            };
            let (property, other) = if axis == Orientation::Vertical {
                ("reveal-height", "reveal-width")
            } else {
                ("reveal-width", "reveal-height")
            };
            let _ = slot.apply_property(other, &UiValue::Null);
            let _ = slot.apply_property(property, &factor);
        }
    }
}

/// Unlike an interactive rail, a closed disclosure parks its entire subtree.
#[derive(Debug)]
pub(crate) struct DisclosurePanel {
    pub(crate) occupant: OccupantEpoch,
    pub(crate) open: bool,
    pub(crate) collapsed_extent: f32,
    reveal: Reveal,
    pixel_axis: Option<Orientation>,
    frozen: Option<FrozenSize>,
}

#[derive(Debug)]
struct FrozenSize {
    axis: Orientation,
    size: Length,
    original: [Length; 4],
    grow: f32,
    slot: Option<fret_core::layout::AxisSizing>,
}

impl FrozenSize {
    fn slot(
        axis: Orientation,
        style: &mut NodeStyle,
    ) -> &mut Option<fret_core::layout::AxisSizing> {
        match axis {
            Orientation::Horizontal => &mut style.w,
            Orientation::Vertical => &mut style.h,
        }
    }

    fn fields(axis: Orientation, style: &mut NodeStyle) -> [&mut Length; 4] {
        if axis == Orientation::Vertical {
            [
                &mut style.height,
                &mut style.min_height,
                &mut style.max_height,
                &mut style.flex_basis,
            ]
        } else {
            [
                &mut style.width,
                &mut style.min_width,
                &mut style.max_width,
                &mut style.flex_basis,
            ]
        }
    }

    // Use a fixed clamp, distinct from an authored length of the same size. A
    // reversal can then rebind the expanded length before we thaw the panel.
    fn imposed(&self) -> fret_core::layout::AxisSizing {
        fret_core::layout::AxisSizing::Clamp {
            min: self.size,
            value: self.size,
            max: Some(self.size),
        }
    }

    fn apply(&mut self, style: &mut NodeStyle, first: bool) {
        let imposed = self.imposed();
        let slot = Self::slot(self.axis, style);
        if first || *slot != Some(imposed) {
            self.slot = *slot;
            if slot.is_some() {
                *slot = Some(imposed);
            }
        }
        for (index, field) in Self::fields(self.axis, style).into_iter().enumerate() {
            let imposed = if index == 3 { Length::Auto } else { self.size };
            if first || *field != imposed {
                self.original[index] = *field;
                *field = imposed;
            }
        }
        if first || style.flex_grow != 0.0 {
            self.grow = std::mem::replace(&mut style.flex_grow, 0.0);
        }
    }

    fn restore(self, style: &mut NodeStyle) {
        let slot = Self::slot(self.axis, style);
        if *slot == Some(self.imposed()) {
            *slot = self.slot;
        }
        for (index, field) in Self::fields(self.axis, style).into_iter().enumerate() {
            let imposed = if index == 3 { Length::Auto } else { self.size };
            if *field == imposed {
                *field = self.original[index];
            }
        }
        if style.flex_grow == 0.0 {
            style.flex_grow = self.grow;
        }
    }
}

impl DisclosurePanel {
    pub(crate) fn new(occupant: OccupantEpoch, open: bool) -> Self {
        let rest = f32::from(open);
        Self {
            occupant,
            open,
            collapsed_extent: 0.0,
            reveal: Reveal::between(rest, rest),
            pixel_axis: None,
            frozen: None,
        }
    }

    pub(crate) fn moving(&self) -> bool {
        self.reveal.moving()
    }

    pub(crate) fn frozen(&self) -> bool {
        self.frozen.is_some()
    }

    pub(crate) fn restore(&mut self, tree: &mut UiTree, node: NodeId) {
        if let Some(frozen) = self.frozen.take()
            && let Ok(mut slot) = tree.node_mut(node)
        {
            let _ = slot.edit_style(|style| frozen.restore(style));
        }
    }

    fn factor(&self) -> f32 {
        (self.reveal.spring.pos() / self.reveal.extent.max(1.0)).clamp(0.0, 1.0)
    }

    fn natural_extent(&self, tree: &UiTree, node: NodeId, axis: Orientation) -> Option<f32> {
        let axis_index = usize::from(axis == Orientation::Vertical);
        tree.reveal_natural_extent(node, axis_index).or_else(|| {
            (!self.moving() && self.open)
                .then(|| Self::visible_extent(tree, node, axis))
                .flatten()
                .filter(|&v| v > 0.0 && v.is_finite())
        })
    }

    pub(crate) fn sync_pixel_target(&mut self, tree: &UiTree, node: NodeId, axis: Orientation) {
        self.sync_target(axis, self.natural_extent(tree, node, axis));
    }

    fn sync_target(&mut self, axis: Orientation, natural: Option<f32>) {
        let reveal = &mut self.reveal;
        if self.pixel_axis.is_some_and(|old| old != axis) {
            reveal.spring = reveal
                .spring
                .with_pos((reveal.spring.pos() / reveal.extent.max(1.0)).clamp(0.0, 1.0));
            reveal.spring = reveal
                .spring
                .with_vel(reveal.spring.vel() / reveal.extent.max(1.0));
            self.pixel_axis = None;
        }
        if let Some(px) = natural {
            if self.pixel_axis.is_none() {
                let start = self.collapsed_extent.min(px);
                reveal.spring = reveal
                    .spring
                    .with_pos(start + reveal.spring.pos() * (px - start));
                reveal.spring = reveal.spring.with_vel(reveal.spring.vel() * (px - start));
            }
            self.pixel_axis = Some(axis);
            reveal.extent = px;
        } else if self.pixel_axis.is_none() {
            reveal.extent = 1.0;
        }
        if self.open {
            reveal.spring = reveal.spring.with_target(reveal.extent);
        } else {
            reveal.close_to(if self.pixel_axis.is_some() {
                self.collapsed_extent
            } else {
                0.0
            });
        }
    }

    pub(crate) fn set_open(&mut self, tree: &UiTree, node: NodeId, axis: Orientation, open: bool) {
        if self.open != open {
            let natural = self.natural_extent(tree, node, axis);
            self.open = open;
            self.sync_target(axis, natural);
        }
    }

    pub(crate) fn snap_to(&mut self, open: bool) {
        let rest = f32::from(open);
        self.open = open;
        self.reveal = Reveal::between(rest, rest);
        self.pixel_axis = None;
    }

    pub(crate) fn advance(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        axis: Orientation,
        elapsed: Duration,
        duration: Duration,
    ) {
        self.sync_pixel_target(tree, node, axis);
        self.reveal.advance(elapsed, duration);
        if !self.moving() {
            self.snap_to(self.open);
        }
    }

    fn visible_extent(tree: &UiTree, node: NodeId, axis: Orientation) -> Option<f32> {
        let bounds = tree.local_bounds(node)?;
        Some(if axis == Orientation::Vertical {
            bounds.height
        } else {
            bounds.width
        })
    }

    pub(crate) fn freeze(&mut self, tree: &mut UiTree, node: NodeId, axis: Orientation) {
        let natural = self.natural_extent(tree, node, axis).or_else(|| {
            let visible = Self::visible_extent(tree, node, axis)?;
            let factor = self.factor();
            (visible > 0.0 && factor > 0.0).then_some(visible / factor)
        });
        let Some(natural) = natural.filter(|&v| v > 0.0 && v.is_finite()) else {
            return;
        };
        let mut frozen = FrozenSize {
            axis,
            size: Length::Px(natural),
            original: [Length::Auto; 4],
            grow: 0.0,
            slot: None,
        };
        if let Ok(mut slot) = tree.node_mut(node) {
            let _ = slot.edit_style(|style| frozen.apply(style, true));
            self.frozen = Some(frozen);
        }
    }

    pub(crate) fn update(&mut self, tree: &mut UiTree, node: NodeId, axis: Orientation) {
        if self.moving() {
            self.sync_pixel_target(tree, node, axis);
        }
        let moving = self.moving();
        self.reveal
            .apply(tree, node, axis, self.pixel_axis.is_some());
        // The first opening layout has not measured the natural size yet.
        if moving && self.pixel_axis.is_none() && self.collapsed_extent > 0.0 {
            tree.set_reveal_start_extent(
                node,
                usize::from(axis == Orientation::Vertical),
                Some(self.collapsed_extent),
            );
        }
        if let Some(owner) = tree
            .occupant_id(node)
            .filter(|owner| owner.epoch() == self.occupant)
        {
            tree.set_panel_presence(
                owner,
                if self.open || moving || self.collapsed_extent > 0.0 {
                    PanelPresence::InFlowReveal
                } else {
                    PanelPresence::Park {
                        reserve_layout: false,
                    }
                },
            );
        }
        if self.open
            || !moving
            || self
                .frozen
                .as_ref()
                .is_some_and(|freeze| freeze.axis != axis)
        {
            self.restore(tree, node);
        } else if let Some(frozen) = &mut self.frozen
            && let Ok(mut slot) = tree.node_mut(node)
        {
            let _ = slot.edit_style(|style| frozen.apply(style, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_sanitizes_extents_and_retargets_without_losing_velocity() {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0] {
            let mut reveal = Reveal::between(invalid, invalid);
            assert_eq!(reveal.position(), 0.0);
            assert!(!reveal.moving());
            reveal.retarget(invalid);
            assert_eq!(reveal.natural_extent(), 0.0);
        }
        let duration = Duration::from_millis(180);
        let mut reveal = Reveal::between(48.0, 240.0);
        reveal.advance(Duration::ZERO, duration);
        assert_eq!(reveal.position(), 48.0);
        reveal.advance(Duration::from_millis(64), duration);
        let live = reveal.position();
        let velocity = reveal.spring.vel();
        assert!(live > 48.0 && live < 240.0 && velocity > 0.0);
        reveal.retarget(100.0);
        assert_eq!(reveal.natural_extent(), live.max(100.0));
        assert_eq!(reveal.position(), live);
        assert_eq!(reveal.spring.vel(), velocity);
        reveal.advance(Duration::from_secs(60), duration);
        assert!(!reveal.moving());
        assert_eq!(reveal.position(), 100.0);
    }
}
