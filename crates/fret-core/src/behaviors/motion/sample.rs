//! Read and write presented values, including exclusive leases and occupant retirement.

use super::MotionProperty;
use super::state::{MotionOverride, Sample};
use crate::motion_api::MotionSampleLease;
use crate::tree::NodeCapabilities as Caps;
use crate::value::update;
use crate::{DirtyFlags, NodeId, OccupantId, PseudoState, UiTree};
use smallvec::SmallVec;
use std::num::NonZeroU64;

impl UiTree {
    pub(super) fn read_motion(&mut self, id: NodeId, property: MotionProperty) -> Option<Sample> {
        if let MotionProperty::MaterialParam(param) = property {
            return Some(self.read_material_sample(id, param));
        }
        let mut transform = self.transform(id).unwrap_or_default();
        Some(
            property
                .transform(&mut transform)
                .or_else(|| property.retained(&mut self.styles, id))?
                .read(),
        )
    }

    /// Samples the currently composed channel, including ordinary authored motion.
    pub fn motion_sample(&mut self, id: NodeId, property: MotionProperty) -> Option<[f32; 4]> {
        self.kind(id)?;
        self.read_motion(id, property)
    }

    /// Checks for an exclusive writer on any channel covered by this property.
    pub fn motion_sample_leased(&self, id: NodeId, property: MotionProperty) -> bool {
        self.motion
            .nodes
            .get(&id)
            .is_some_and(|node| node.has_lease(property))
    }

    /// Reserves every channel of a caller-sampled property for the current occupant.
    /// Existing transitions, animations and sampled overrides can prevent acquisition.
    pub fn lease_motion_sample(
        &mut self,
        id: NodeId,
        property: MotionProperty,
    ) -> Option<MotionSampleLease> {
        let owner = self.occupant_id(id)?;
        if self.pseudo_state(id).contains(PseudoState::EXITING)
            || matches!(property, MotionProperty::MaterialParam(_))
                && !matches!(self.kind(id), Some(crate::NodeKind::Custom { .. }))
            || self
                .motion
                .nodes
                .get(&id)
                .is_some_and(|node| node.frozen || node.has_writer(property))
        {
            return None;
        }
        let serial = NonZeroU64::new(crate::tree::next_identity())?;
        self.note(id, Caps::MOTION);
        let player = self
            .motion
            .nodes
            .entry(id)
            .or_default()
            .player
            .get_or_insert_with(Box::default);
        property.channels([0.0; 4], |property, _| {
            player.manual.push(MotionOverride {
                property,
                sample: None,
                lease: Some(serial),
            });
        });
        Some(MotionSampleLease {
            owner,
            property,
            serial,
        })
    }

    /// Checks that the occupant and its exclusive sample lease are still current.
    pub fn motion_sample_lease_live(&self, lease: MotionSampleLease) -> bool {
        lease.owner.is_live_in(self)
            && self
                .motion
                .nodes
                .get(&lease.owner.node)
                .and_then(|node| node.player.as_ref())
                .is_some_and(|player| {
                    player
                        .manual
                        .iter()
                        .any(|entry| entry.lease == Some(lease.serial))
                })
    }

    /// Updates the exclusive sample. `None` presents the underlying value while retaining ownership.
    #[must_use]
    pub fn write_leased_motion_sample(
        &mut self,
        lease: MotionSampleLease,
        sample: Option<[f32; 4]>,
    ) -> bool {
        if !self.motion_sample_lease_live(lease)
            || sample.is_some_and(|sample| !sample.into_iter().all(f32::is_finite))
        {
            return false;
        }
        self.write_motion_override(lease.owner.node, lease.property, sample, Some(lease.serial));
        true
    }

    /// Releases the channels and restores their underlying presentation.
    pub fn release_motion_sample(&mut self, lease: MotionSampleLease) -> bool {
        if !self.motion_sample_lease_live(lease) {
            return false;
        }
        self.with_node_motion(lease.owner.node, |tree, node| {
            let Some(player) = node.player.as_mut() else {
                return;
            };
            player
                .manual
                .retain(|entry| entry.lease != Some(lease.serial));
            node.update_player(tree, lease.owner.node);
        });
        true
    }

    /// Writes or releases a caller-sampled override of one canonical motion channel.
    /// Exclusive samples take precedence over legacy overrides on their channels.
    pub fn set_motion_sample(
        &mut self,
        id: NodeId,
        property: MotionProperty,
        sample: Option<[f32; 4]>,
    ) {
        if self.kind(id).is_none()
            || sample.is_some_and(|sample| sample.iter().any(|x| !x.is_finite()))
            || self.motion_sample_leased(id, property)
        {
            return;
        }
        self.write_motion_override(id, property, sample, None);
    }

    fn write_motion_override(
        &mut self,
        id: NodeId,
        property: MotionProperty,
        sample: Option<Sample>,
        lease: Option<NonZeroU64>,
    ) {
        self.with_node_motion(id, |tree, node| {
            let mut changed = false;
            if sample.is_some() || lease.is_some() {
                let player = node.player.get_or_insert_with(Box::default);
                property.channels(sample.unwrap_or_default(), |property, value| {
                    let sample = sample.map(|_| value);
                    if let Some(previous) = player
                        .manual
                        .iter_mut()
                        .find(|entry| entry.property == property)
                    {
                        changed |= update(&mut previous.sample, sample);
                    } else {
                        player.manual.push(MotionOverride {
                            property,
                            sample,
                            lease,
                        });
                        changed = true;
                    }
                });
            } else if let Some(player) = &mut node.player {
                let channels = property.writer_channels();
                let before = player.manual.len();
                player
                    .manual
                    .retain(|entry| !channels.contains(&entry.property));
                changed = before != player.manual.len();
            }
            if changed {
                node.update_player(tree, id);
            }
        });
    }

    /// Leaves the current native animation samples in place for a visually retiring node.
    pub fn freeze_motion_samples(&mut self, id: NodeId) {
        self.with_node_motion(id, |_, node| {
            node.frozen = true;
            if let Some(player) = &mut node.player {
                player.anchor_delays(None);
            }
        });
    }

    /// Resumes native animation sampling when a retained exit reopens.
    pub fn resume_motion_samples(&mut self, id: NodeId) {
        self.with_node_motion(id, |tree, node| {
            node.frozen = false;
            if let Some(player) = &mut node.player {
                player.anchor_delays(Some(tree.frame_monotonic_ns()));
            }
            node.update_player(tree, id);
        });
    }

    /// Drops recycled motion samples and completion routes. Presence keeps its own exit state.
    pub(crate) fn retire_motion_occupant(&mut self, occupant: OccupantId) {
        let id = occupant.node;
        if self.motion.starting.remove(&id) {
            self.set_pseudo_state(id, PseudoState::STARTING, false);
        }
        if !self.motion.nodes.contains_key(&id) {
            return;
        }
        let mut targets = SmallVec::<[_; 2]>::new();
        self.with_node_motion(id, |tree, node| {
            if node.exit_phase.is_none() {
                for track in &mut node.transitions {
                    targets.extend(track.retire(occupant));
                }
                node.transitions.retain(|track| !track.temporary);
            }
            if let Some(player) = &mut node.player {
                player.timelines.clear();
                player.manual.clear();
                player.marker_next = 0;
            }
            if node.frozen {
                targets.clear();
            } else {
                node.update_player(tree, id);
            }
        });
        for (property, target, remove) in targets {
            self.write_transition_target(id, property, target, remove);
        }
    }

    pub(super) fn apply_motion(
        &mut self,
        id: NodeId,
        prop: MotionProperty,
        value: Sample,
        retarget: bool,
    ) -> bool {
        if let MotionProperty::MaterialParam(param) = prop {
            return self.write_material_sample(id, param, value);
        }
        let target = match prop {
            MotionProperty::TranslateX => [Some(value[0]), None],
            MotionProperty::TranslateY => [None, Some(value[0])],
            _ => [None; 2],
        };
        let glide_before =
            (retarget && target != [None; 2]).then(|| self.translation_glide_state(id));
        if retarget && target != [None; 2] {
            let moving = self.translation_motion_endpoints(id).is_some();
            if self.interrupts_translation(id, target) {
                self.retain_glide_start(id);
            } else if !moving && !self.motion.flips.contains(id) {
                self.motion.glide_starts.remove(&id);
            }
        }
        let snap_mode = if retarget {
            self.transition_snap_for(id)
        } else {
            super::TransitionSnap::None
        };
        let starting = self.pseudo_state(id).contains(PseudoState::STARTING);
        // Outer shadows and compositing scopes stay exceptional while present.
        // Only entering or leaving that set changes the spatial proof.
        let scope = (prop.shadow().is_some() || prop == MotionProperty::Opacity)
            .then(|| self.emits_paint_scope(id));
        let mut transform = self.transform(id).unwrap_or_default();
        let channel = prop
            .transform(&mut transform)
            .or_else(|| prop.retained(&mut self.styles, id));
        let Some(channel) = channel else { return false };
        if retarget
            && self
                .motion
                .retarget(id, prop, channel.read(), value, snap_mode, starting)
        {
            if glide_before.is_some_and(|before| self.translation_glide_state(id) != before) {
                self.mark_dirty(id, DirtyFlags::PAINT);
            }
            return true;
        }
        if retarget && !prop.spatial() || !channel.write(prop.clamp(value)) {
            if glide_before.is_some_and(|before| self.translation_glide_state(id) != before) {
                self.mark_dirty(id, DirtyFlags::PAINT);
            }
            return false;
        }
        if scope.is_some_and(|old| old != self.emits_paint_scope(id)) {
            self.ink_extent_changed(id);
        }
        if prop.spatial() {
            return self.write_transform(id, transform);
        }
        if prop == MotionProperty::TextColor {
            self.invalidate_projected_foreground(id);
        }
        self.mark_dirty(id, DirtyFlags::PAINT);
        true
    }
}
