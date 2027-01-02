use super::*;

#[derive(Debug, Clone, Copy)]
pub(super) struct LoopSlideLease {
    pub(super) occupant: OccupantId,
    pub(super) channel: SampleChannel,
    pub(super) shift: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GeometrySig {
    pub(super) viewport: OccupantId,
    pub(super) track: OccupantId,
    pub(super) view_start_bits: u32,
    pub(super) view_end_bits: u32,
    pub(super) orientation: Orientation,
    pub(super) rtl: bool,
    pub(super) align: CarouselAlign,
    pub(super) per_page: usize,
    pub(super) per_move: Option<usize>,
    pub(super) looping: bool,
    pub(super) contain_scroll: bool,
}

#[derive(Debug, Default)]
pub(super) struct TrackGeometry {
    pub(super) sig: Option<GeometrySig>,
    pub(super) slide_spans: SmallVec<[(OccupantId, f32, f32); 16]>,
    pub(super) snap_offsets: SmallVec<[f32; 16]>,
    pub(super) view_start: f32,
    pub(super) view_end: f32,
    pub(super) min_offset: f32,
    pub(super) max_offset: f32,
    pub(super) loop_span: f32,
    pub(super) wrap_low: f32,
    pub(super) can_loop: bool,
    pub(super) rtl: bool,
}

impl TrackGeometry {
    pub(super) fn view_size(&self) -> f32 {
        (self.view_end - self.view_start).max(0.0)
    }

    pub(super) fn clear(&mut self) {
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

    pub(super) fn band_limit(&self) -> f32 {
        (self.view_size() * 0.35).clamp(48.0, 160.0)
    }

    pub(super) fn has_scroll_range(&self) -> bool {
        self.can_loop || (self.max_offset - self.min_offset) > 0.5
    }

    pub(super) fn apply_rubber_band(&self, raw_pos: f32) -> f32 {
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

    pub(super) fn invert_rubber_band(&self, display_pos: f32) -> f32 {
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
pub(super) struct TrackSpring {
    drag: DragSpring,
    rel: SpringState,
    target: f32,
    resting_pos: f32,
    dragging: bool,
    traveling: bool,
}

impl TrackSpring {
    pub(super) fn new(pos: f32, response: f32) -> Self {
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

    pub(super) fn position(&self) -> f32 {
        if self.dragging {
            self.drag.position()
        } else if self.traveling {
            self.target + self.rel.pos()
        } else {
            self.resting_pos
        }
    }

    pub(super) fn velocity(&self) -> f32 {
        if self.dragging {
            self.drag.velocity()
        } else if self.traveling {
            self.rel.vel()
        } else {
            0.0
        }
    }

    pub(super) fn target(&self) -> f32 {
        if self.dragging {
            self.drag.position()
        } else if self.traveling {
            self.target
        } else {
            self.resting_pos
        }
    }

    pub(super) fn is_settling(&self) -> bool {
        self.traveling
    }

    pub(super) fn snap_to(&mut self, pos: f32, response: f32) {
        *self = Self::new(pos, response);
    }

    pub(super) fn set_response(&mut self, response: f32) {
        if !self.dragging && !self.traveling {
            self.drag = DragSpring::new(self.resting_pos, carousel_spring_config(response));
        }
    }

    pub(super) fn begin_drag_at(&mut self, display_pos: f32, response: f32) {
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

    pub(super) fn reset_drag_velocity_at(&mut self, display_pos: f32, response: f32) {
        let pos = if display_pos.is_finite() {
            display_pos
        } else {
            self.position()
        };
        self.begin_drag_at(pos, response);
    }

    pub(super) fn track(&mut self, display_pos: f32, dt: f32) {
        self.drag.track(display_pos, dt);
        self.resting_pos = self.drag.position();
        self.target = self.resting_pos;
    }

    pub(super) fn start_travel(&mut self, pos: f32, target: f32, vel: f32, response: f32) {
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

    pub(super) fn shift_cycle(&mut self, shift: f32) {
        if !shift.is_finite() || shift == 0.0 {
            return;
        }
        self.target += shift;
        self.resting_pos += shift;
    }

    pub(super) fn advance(
        &mut self,
        dt: f32,
        response: f32,
        clamp_bounds: Option<(f32, f32)>,
    ) -> bool {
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
pub(super) struct TrackState {
    pub(super) geometry: TrackGeometry,
    pub(super) track_channel: Option<SampleChannel>,
    pub(super) loop_leases: SmallVec<[LoopSlideLease; 8]>,
    pub(super) spring: TrackSpring,
    pub(super) initialized: bool,
    pub(super) in_view: SmallVec<[bool; 16]>,
    pub(super) last_synced_page: Option<usize>,
    pub(super) last_effective_loop: Option<bool>,
    pub(super) settling_free_coast: bool,
    pub(super) pending_drag_commit: Option<usize>,
    pub(super) pending_drag_free_commit: Option<usize>,
    pub(super) pending_move_dir: Option<f32>,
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
    pub(super) fn is_settling(&self) -> bool {
        self.spring.is_settling()
    }

    pub(super) fn release_loop_leases(&mut self, tree: &mut UiTree) {
        for entry in self.loop_leases.drain(..) {
            entry.channel.release(tree);
        }
    }

    pub(super) fn release_all_leases(&mut self, tree: &mut UiTree) {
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
pub(super) struct TrackSyncDelta {
    pub(super) geometry_changed: bool,
    pub(super) loop_changed: bool,
    pub(super) channel_changed: bool,
    pub(super) axis_changed: bool,
    pub(super) rtl_changed: bool,
}

impl Carousel {
    pub(super) fn sync_track_geometry(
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

    pub(super) fn recompute_snap_offsets(&mut self) {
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

    pub(super) fn apply_track_presentation(&mut self, tree: &mut UiTree) -> bool {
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
}

pub(super) fn carousel_spring_config(response: f32) -> DragSpringConfig {
    let mut config = DragSpringConfig::default();
    config.response = response.clamp(MIN_SPRING_RESPONSE, MAX_SPRING_RESPONSE);
    config.damping = 1.0;
    config.max_velocity = TRACK_MAX_VELOCITY;
    config.velocity_smoothing = 0.72;
    config
}

pub(super) fn clamp_non_loop_launch_velocity(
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

pub(super) fn aligned_offset(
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

pub(super) fn wrap_loop_delta(pos: f32, wrap_low: f32, loop_span: f32) -> f32 {
    if !pos.is_finite() || !loop_span.is_finite() || loop_span <= 0.0 {
        return 0.0;
    }
    let wrapped = wrap_low + (pos - wrap_low).rem_euclid(loop_span);
    let delta = wrapped - pos;
    if delta.abs() <= 1e-4 { 0.0 } else { delta }
}

pub(super) fn modular_shortcut(from: f32, to: f32, period: f32, preferred_dir: Option<f32>) -> f32 {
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

pub(super) fn slide_loop_shift(
    s0: f32,
    s1: f32,
    view_start: f32,
    view_end: f32,
    loop_span: f32,
) -> f32 {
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

pub(super) fn nearest_snap(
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
