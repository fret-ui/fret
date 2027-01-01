//! Viewport geometry, offset writes, reveal and anchor compensation.

use super::{AxisMotion, AxisOwner, RevealAlignment, ScrollMode, axis_vector};
use crate::layout::inset_rect;
use crate::tree::NodeCapabilities as Caps;
use crate::tree::update_sparse;
use crate::{InputDeviceId, NodeId, ScrollWriteLease, SeatId, UiTree};
use fret_render::Rect;

impl UiTree {
    /// Returns the scroll offset at the far edge of each axis, signed from its layout origin.
    pub fn scroll_limit(&self, id: NodeId) -> [f32; 2] {
        self.measured_scroll_limit(id).unwrap_or_default()
    }

    /// Returns the horizontal and vertical scroll offsets in logical pixels, defaulting to zero.
    pub fn scroll_offset(&self, id: NodeId) -> [f32; 2] {
        self.scroll_offset_f64(id).map(|offset| offset as f32)
    }

    /// Returns normalized horizontal and vertical progress from the layout origin
    /// towards the far edge. Axes without a finite scroll range report zero.
    pub fn scroll_progress(&self, id: NodeId) -> [f32; 2] {
        if !self.node_scrolls(id) {
            return [0.0; 2];
        }
        let range = self.scroll_limit(id);
        let offset = self.scroll_offset_f64(id);
        std::array::from_fn(|axis| {
            let limit = f64::from(range[axis]);
            if limit == 0.0 || !limit.is_finite() || !offset[axis].is_finite() {
                0.0
            } else {
                // Reversed axes have both a negative limit and a negative offset.
                (offset[axis] / limit).clamp(0.0, 1.0) as f32
            }
        })
    }

    /// Whether each axis has a positive scroll range, regardless of its direction or offset.
    pub fn can_scroll(&self, id: NodeId) -> [bool; 2] {
        self.scroll_limit(id).map(|limit| limit.abs() > 0.0)
    }

    /// Advances when a committed offset or measured scroll limit changes.
    pub fn scroll_revision(&self) -> u64 {
        self.scroll_changes.revision
    }

    /// Advances when tree order, visibility, or scroll-host eligibility changes.
    #[doc(hidden)]
    pub fn scroll_topology_revision(&self) -> u64 {
        self.scroll_changes.topology
    }

    /// Lists scroll hosts changed since the supplied revision of this tree.
    /// A host may occur more than once. Expired history returns `None`.
    #[doc(hidden)]
    pub fn scroll_changes_since(&self, revision: u64) -> Option<impl Iterator<Item = NodeId> + '_> {
        let history = &self.scroll_changes.hosts;
        let count = usize::try_from(self.scroll_revision().wrapping_sub(revision)).ok()?;
        let start = history.len().checked_sub(count)?;
        Some(history.range(start..).copied())
    }

    pub(crate) fn publish_scroll_limit(&mut self, id: NodeId) -> bool {
        let limit = self.scroll_limit(id);
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.scroll_progress_limits,
            id,
            (limit != [0.0; 2]).then_some(limit),
        );
        if changed {
            self.scroll_changes.record(id);
        }
        changed
    }

    /// Sets the origin used by caller-positioned content in this viewport. Lay out
    /// its content relative to this origin. Scroll offsets and ranges stay absolute.
    pub fn set_scroll_scene_origin(&mut self, id: NodeId, origin: [f64; 2]) -> bool {
        if self.kind(id).is_none() || !origin.into_iter().all(|v| (v as f32).is_finite()) {
            return false;
        }
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.scroll_scene_origins,
            id,
            (origin != [0.0; 2]).then_some(origin),
        );
        if changed {
            self.band_geometry_changed(id);
        }
        self.scroll_geometry_changed(id, changed)
    }

    /// Exclude pinned bands in this scrollport only. Use the union of the
    /// covered edges so overlapping headers and scroll padding do not add up.
    pub(crate) fn sticky_reveal_view(
        &self,
        port: NodeId,
        target: NodeId,
        item: Rect,
        view: Rect,
    ) -> Rect {
        let mut top = view.y;
        let mut bottom = view.y + view.height;
        for (id, &offset) in &self.layout.sticky_nodes {
            if offset[1] == 0.0 || self.layout.is_exiting(id) || self.is_within(target, id) {
                continue;
            }
            let mut ancestor = self.layout.parent(id);
            let mut space = crate::spatial::TransformSpace::IDENTITY;
            while let Some(parent) = ancestor {
                if self.styles.flags[parent].scrolls() {
                    break;
                }
                ancestor = self.layout.parent(parent);
                let Some(local) = self.content_parent_space(parent, ancestor) else {
                    break;
                };
                space = local.compose(space);
            }
            if ancestor != Some(port) {
                continue;
            }
            let Some(bounds) = self.local_bounds(id).and_then(|bounds| {
                self.scrolled_space(port, crate::spatial::TransformSpace::IDENTITY)
                    .compose(space)
                    .bounds(bounds.translated(offset))
            }) else {
                continue;
            };
            let Some(origin) = self.bounds(port) else {
                continue;
            };
            let band = bounds.translated([origin.x, origin.y]);
            if band.intersection(view).is_none()
                || band.x >= item.x + item.width
                || item.x >= band.x + band.width
            {
                continue;
            }
            if offset[1] > 0.0 {
                top = top.max(band.y + band.height);
            } else {
                bottom = bottom.min(band.y);
            }
        }
        Rect::new(view.x, top, view.width, (bottom - top).max(0.0))
    }

    /// Returns the scroll viewport's padding box, excluding reserved gutters, in node-local coordinates.
    pub fn scroll_viewport_rect(&self, id: NodeId) -> Option<Rect> {
        self.styles.flags.get(id).filter(|flags| flags.scrolls())?;
        let bounds = self.local_bounds(id)?;
        Some(inset_rect(
            Rect::new(0.0, 0.0, bounds.width, bounds.height),
            self.viewport_insets(id),
        ))
    }

    pub(crate) fn scroll_overflow_scale(&self, id: NodeId) -> f32 {
        let surface = self.presented_layout(id);
        surface
            .overflow_scale
            .or_else(|| surface.snap.map(|(scale, _)| scale))
            .unwrap_or(1.0)
    }

    fn measured_scroll_limit(&self, id: NodeId) -> Option<[f32; 2]> {
        let axes = self.styles.flags.get(id)?.scroll_axes();
        let scale = self.scroll_overflow_scale(id);
        let limit = self
            .layout
            .scroll_limit(id, self.local_bounds(id)?, scale)?;
        Some(std::array::from_fn(
            |i| if axes[i] { limit[i] } else { 0.0 },
        ))
    }

    /// Sets an offset in layout pixels, clamped to the current scroll range.
    #[must_use]
    pub fn set_scroll_offset(&mut self, id: NodeId, offset: [f32; 2]) -> bool {
        if self.kind(id).is_none() {
            return false;
        }
        self.stop_scroll_motion(id)
            | self.write_scroll(
                id,
                self.preserve_f32_scroll_round_trip(id, offset),
                self.scroll_limit(id),
            )
    }

    /// Revision of the occupant's direct or inertial scroll writes. Reveals and layout
    /// compensation leave it unchanged.
    pub fn user_scroll_revision(&self, node: NodeId) -> u64 {
        self.scroll_motion
            .user_revisions
            .get(node)
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn mark_user_scroll(&mut self, node: NodeId) {
        self.note(node, Caps::SCROLL_MOTION);
        let revision = self
            .scroll_motion
            .user_revisions
            .entry(node)
            .map(|entry| entry.or_default());
        if let Some(revision) = revision {
            *revision = revision.wrapping_add(1);
        }
    }

    /// Claims one scroll axis for a controller on this surface, preempting its previous writer.
    pub fn acquire_scroll_write_lease(
        &mut self,
        surface: NodeId,
        node: NodeId,
        axis: u8,
    ) -> Option<ScrollWriteLease> {
        self.acquire_scroll_write_lease_for_seat(surface, node, axis, self.event_seat(), None)
    }

    /// Claims an axis for an explicit seat. A pointer controller supplies its device
    /// so the lease is also retired when the device is reassigned.
    pub fn acquire_scroll_write_lease_for_seat(
        &mut self,
        surface: NodeId,
        node: NodeId,
        axis: u8,
        seat: SeatId,
        device: Option<InputDeviceId>,
    ) -> Option<ScrollWriteLease> {
        let index = usize::from(axis);
        let seat = self.seat_stamp(seat);
        if *self.scroll_limit(node).get(index)? == 0.0
            || device.is_some_and(|device| self.pointer_device_seat(device) != seat.seat)
            || !self.scroll_target_eligible(surface, seat.seat, node)
        {
            return None;
        }
        self.scroll_motion.generation = self.scroll_motion.generation.wrapping_add(1);
        let lease = self.new_scroll_lease(node, index, self.scroll_motion.generation)?;
        let max_overscroll = self.scroll_bounce_config(node).max_overscroll_ratio;
        self.stop_scroll_axes(node, axis_vector(index, 1.0).map(|value| value != 0.0));
        self.note(node, Caps::SCROLL_MOTION);
        self.scroll_motion.tracks.entry(node).or_default().axes[index] = AxisMotion {
            lease: Some(lease),
            owner: Some(AxisOwner::Controller(surface, device)),
            seat,
            max_overscroll,
            mode: ScrollMode::Held { overshoot: 0.0 },
        };
        self.mark_user_scroll(node);
        Some(lease)
    }

    /// Writes the leased axis if this lease still owns it. Other axes retain their motion.
    pub fn write_leased_scroll(&mut self, lease: ScrollWriteLease, value: f32) -> bool {
        self.write_leased_scroll_f64(lease, f64::from(value))
    }

    /// Writes a leased axis without rounding a large logical offset to device precision.
    pub fn write_leased_scroll_f64(&mut self, lease: ScrollWriteLease, value: f64) -> bool {
        if self.scroll_write_lease(lease.node(), lease.axis()) != Some(lease) || !value.is_finite()
        {
            return false;
        }
        let mut offset = self.scroll_offset_f64(lease.node());
        offset[usize::from(lease.axis())] = value;
        self.write_scroll(lease.node(), offset, self.scroll_limit(lease.node()));
        true
    }

    /// Releases this writer if it still owns the axis.
    pub fn release_scroll_write_lease(&mut self, lease: ScrollWriteLease) {
        if self.scroll_write_lease(lease.node(), lease.axis()) == Some(lease) {
            self.stop_scroll_axes(lease.node(), [lease.axis() == 0, lease.axis() == 1]);
        }
    }

    /// Reveals a node through its enclosing scroll views on this surface.
    #[must_use]
    pub fn scroll_into_view(&mut self, root: NodeId, id: NodeId) -> bool {
        self.scroll_into_view_aligned(root, id, [RevealAlignment::Nearest; 2])
    }

    /// Reveals a node with the requested logical horizontal and vertical alignment.
    #[must_use]
    pub fn scroll_into_view_aligned(
        &mut self,
        root: NodeId,
        id: NodeId,
        alignment: [RevealAlignment; 2],
    ) -> bool {
        if self.has_presentation_flag(id, crate::semantics::SemanticsFlags::HIDDEN) {
            return false;
        }
        let Some(rect) = self.bounds(id) else {
            return false;
        };
        self.reveal_rect_aligned(root, id, rect, alignment)
    }

    pub(super) fn write_scroll(&mut self, id: NodeId, offset: [f64; 2], limit: [f32; 2]) -> bool {
        let offset = Self::clamped_scroll(self.scroll_offset_f64(id), offset, limit);
        let changed = self.write_clamped_scroll(id, offset);
        if changed {
            self.mark_user_scroll(id);
        }
        changed
    }

    fn clamped_scroll(previous: [f64; 2], offset: [f64; 2], limit: [f32; 2]) -> [f64; 2] {
        std::array::from_fn(|i| {
            let value = if offset[i].is_finite() {
                offset[i]
            } else {
                previous[i]
            };
            let limit = f64::from(limit[i]);
            value.clamp(limit.min(0.0), limit.max(0.0))
        })
    }

    fn write_clamped_scroll(&mut self, id: NodeId, offset: [f64; 2]) -> bool {
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.scroll_offsets,
            id,
            (offset != [0.0; 2]).then_some(offset),
        );
        if changed {
            self.scroll_changes.record(id);
        }
        self.scroll_geometry_changed(id, changed)
    }

    pub(crate) fn reclamp_scroll(&mut self, id: NodeId) {
        let previous = self.scroll_offset_f64(id);
        let limit = self.scroll_limit(id);
        self.write_clamped_scroll(id, Self::clamped_scroll(previous, previous, limit));
        let offset = self.scroll_offset_f64(id);
        self.stop_scroll_axes(
            id,
            std::array::from_fn(|axis| limit[axis] == 0.0 || previous[axis] != offset[axis]),
        );
    }

    pub(crate) fn reveal_scroll_by(&mut self, id: NodeId, delta: [f32; 2]) -> bool {
        let previous = self.scroll_offset_f64(id);
        let offset = std::array::from_fn(|axis| previous[axis] + f64::from(delta[axis]));
        if let Some(limit) = self.measured_scroll_limit(id) {
            self.apply_reveal_offset(id, previous, offset, limit)
        } else {
            let Some(style) = self.styles.flags.get(id) else {
                return false;
            };
            let axes = style.scroll_axes();
            let limit = std::array::from_fn(|axis| {
                if axes[axis] && offset[axis].is_finite() {
                    offset[axis] as f32
                } else {
                    previous[axis] as f32
                }
            });
            self.apply_reveal_offset(id, previous, offset, limit)
        }
    }

    /// Reveals a caller-positioned item by moving to a clamped offset. Leases on
    /// axes whose offsets remain unchanged continue to own those axes.
    #[must_use]
    pub fn set_scroll_offset_for_reveal(&mut self, id: NodeId, offset: [f32; 2]) -> bool {
        self.set_scroll_offset_for_reveal_f64(id, self.preserve_f32_scroll_round_trip(id, offset))
    }

    fn preserve_f32_scroll_round_trip(&self, id: NodeId, offset: [f32; 2]) -> [f64; 2] {
        let previous = self.scroll_offset_f64(id);
        std::array::from_fn(|axis| {
            if offset[axis] == previous[axis] as f32 {
                previous[axis]
            } else {
                f64::from(offset[axis])
            }
        })
    }

    /// Reveals caller-positioned content using an absolute logical offset at full precision.
    #[must_use]
    pub fn set_scroll_offset_for_reveal_f64(&mut self, id: NodeId, offset: [f64; 2]) -> bool {
        self.measured_scroll_limit(id).is_some_and(|limit| {
            self.apply_reveal_offset(id, self.scroll_offset_f64(id), offset, limit)
        })
    }

    fn apply_reveal_offset(
        &mut self,
        id: NodeId,
        previous: [f64; 2],
        offset: [f64; 2],
        limit: [f32; 2],
    ) -> bool {
        let offset = Self::clamped_scroll(previous, offset, limit);
        if offset == previous {
            return false;
        }
        self.stop_scroll_axes(
            id,
            std::array::from_fn(|axis| previous[axis] != offset[axis]),
        );
        self.write_clamped_scroll(id, offset)
    }

    /// Compensates for a signed extent inserted before the visible content.
    /// Call after publishing the new scroll range, with node-based overflow
    /// anchoring disabled when the caller owns the keyed content anchor.
    #[must_use]
    pub fn compensate_prepend(&mut self, id: NodeId, delta: [f32; 2]) -> bool {
        self.compensate_prepend_f64(id, delta.map(f64::from))
    }

    /// Compensates a caller-positioned, potentially rebased viewport at full precision.
    #[must_use]
    pub fn compensate_prepend_f64(&mut self, id: NodeId, delta: [f64; 2]) -> bool {
        self.measured_scroll_limit(id)
            .is_some_and(|limit| self.write_anchored_scroll_with_limit(id, delta, limit))
    }

    pub(in crate::layout) fn write_anchored_scroll(&mut self, id: NodeId, delta: [f32; 2]) -> bool {
        self.write_anchored_scroll_with_limit(id, delta.map(f64::from), self.scroll_limit(id))
    }

    fn write_anchored_scroll_with_limit(
        &mut self,
        id: NodeId,
        delta: [f64; 2],
        limit: [f32; 2],
    ) -> bool {
        let before = self.scroll_offset_f64(id);
        let mut offset = before;
        for axis in 0..2 {
            let wheel = self.wheel_glide_target(id, axis);
            if wheel.is_none() && self.scroll_write_lease(id, axis as u8).is_some() {
                continue;
            }
            let limit = f64::from(limit[axis]);
            let clamp = |value: f64| value.clamp(limit.min(0.0), limit.max(0.0));
            let delta = if delta[axis].is_finite() {
                delta[axis]
            } else {
                0.0
            };
            let next = clamp(before[axis] + delta);
            offset[axis] = next;
            if let Some(target) = wheel
                && let Some(track) = self.scroll_motion.tracks.get_mut(&id)
            {
                let target = clamp(target + (next - before[axis]));
                track.axes[axis].mode = track.axes[axis].mode.wheel_to(target);
            }
        }
        self.write_clamped_scroll(id, Self::clamped_scroll(before, offset, limit))
    }

    pub(crate) fn retire_scroll_motion(&mut self, id: NodeId) {
        self.stop_scroll_motion(id);
        self.scroll_motion.user_revisions.remove(id);
    }

    pub(crate) fn stop_scroll_motion(&mut self, id: NodeId) -> bool {
        let changed = self
            .scroll_motion
            .tracks
            .remove(&id)
            .is_some_and(|track| track.overshoot() != [0.0; 2]);
        self.scroll_geometry_changed(id, changed)
    }

    pub(super) fn stop_scroll_axes(&mut self, id: NodeId, axes: [bool; 2]) -> bool {
        let Some(track) = self.scroll_motion.tracks.get_mut(&id) else {
            return false;
        };
        let before = track.overshoot();
        for (axis, stop) in track.axes.iter_mut().zip(axes) {
            if stop {
                *axis = AxisMotion::default();
            }
        }
        let changed = before != track.overshoot();
        if !track.axes.iter().any(|axis| axis.active()) {
            self.scroll_motion.tracks.remove(&id);
        }
        self.scroll_geometry_changed(id, changed)
    }

    pub(crate) fn scroll_geometry_changed(&mut self, id: NodeId, changed: bool) -> bool {
        if self.spatial_changed(id, changed) && self.has_sticky_nodes() {
            let surface = self.layout_surface_root(id);
            self.refresh_surface_sticky_offsets(surface);
        }
        changed
    }

    /// Returns the live visual scroll offset (committed offset plus any active bounce overshoot).
    pub fn visual_scroll_offset(&self, id: NodeId) -> [f32; 2] {
        let offset = self.scene_scroll_offset(id);
        match self.scroll_motion.tracks.get(&id) {
            Some(track) => std::array::from_fn(|i| offset[i] + track.axes[i].overshoot()),
            None => offset,
        }
    }

    pub(crate) fn scene_scroll_offset(&self, id: NodeId) -> [f32; 2] {
        let offset = self.scroll_offset_f64(id);
        let origin = self
            .scroll_scene_origins
            .get(id)
            .copied()
            .unwrap_or_default();
        std::array::from_fn(|axis| (offset[axis] - origin[axis]) as f32)
    }
}
