//! Implicit transitions, including retargeting when authored style or transform values change.

use super::property::{Channel, finite_color, valid_duration};
use super::state::{AnimationSlot, NodeMotion, Sample, TransitionTrack};
use super::{Curve, CurveTrack, MotionProperty, MotionState, TransitionSpec, finite};
use crate::tree::accessors;
use crate::tree::style::{StyleColumns, has_primary_shadow};
use crate::value::update;
use crate::{DirtyFlags, NodeId, NodeStyle, OccupantId, PseudoState, Transform2d, UiTree, UiValue};
use smallvec::SmallVec;

impl TransitionTrack {
    pub(super) fn retire(
        &mut self,
        occupant: OccupantId,
    ) -> Option<(MotionProperty, Sample, bool)> {
        self.occupant = occupant;
        self.retained_for_reopen = false;
        let remove_shadow = std::mem::take(&mut self.remove_shadow_on_end);
        Some((self.property, self.running.take()?.target(), remove_shadow))
    }

    fn retarget(&mut self, from: Sample, to: Sample, reduced: bool) -> bool {
        if reduced {
            self.running = None;
            return false;
        }
        let to = self.property.clamp(to.map(finite));
        if self.running.is_some_and(|track| track.target() == to) {
            return true;
        }
        let mut previous = self.running;
        if self.temporary
            && std::mem::take(&mut self.retained_for_reopen)
            && !matches!(self.spec.curve, Curve::Spring { .. })
        {
            // An ending-only declaration supplies the timing for a fresh reopen.
            previous = None;
        }
        self.running = CurveTrack::new(self.spec, from, to, previous, self.property.convergence());
        self.running.is_some()
    }

    pub(super) fn tick(&mut self, dt: f32, reduced: bool) -> Option<Sample> {
        let mut track = self.running?;
        if reduced || !track.advance(dt) {
            self.running = None;
            Some(track.target())
        } else {
            self.running = Some(track);
            Some(track.sample().position)
        }
    }
}

impl NodeMotion {
    pub(super) fn exit_opacity_transition(&self) -> Option<CurveTrack> {
        if self.player.as_ref().is_some_and(|player| {
            player.timelines.iter().any(AnimationSlot::has_playback)
                || !player.exits.is_empty()
                || !player.manual.is_empty()
        }) {
            return None;
        }
        let mut running = self
            .transitions
            .iter()
            .filter(|track| track.running.is_some());
        let track = running.next()?;
        if track.property == MotionProperty::Opacity && running.next().is_none() {
            track.running
        } else {
            None
        }
    }
}

impl MotionState {
    pub(super) fn retarget(
        &mut self,
        id: NodeId,
        prop: MotionProperty,
        from: Sample,
        to: Sample,
    ) -> bool {
        let Some(node) = self.nodes.get_mut(&id) else {
            return false;
        };
        let exiting = node.exit_phase.is_some();
        let transition = node
            .transitions
            .iter_mut()
            .find(|track| track.property == prop);
        let snap = self.reduced || node.transitions_suspended;
        let active = transition.is_some_and(|track| {
            let running = track.retarget(from, to, snap);
            track.retained_for_reopen |= running && exiting;
            running
        });
        if active {
            self.active.insert(id);
        }
        active
    }
    pub(crate) fn retarget_style(
        &mut self,
        id: NodeId,
        styles: &mut StyleColumns,
        new: &mut NodeStyle,
        replace: bool,
    ) {
        new.opacity = finite(new.opacity).clamp(0.0, 1.0);
        new.background = finite_color(new.background);
        new.text_color = finite_color(new.text_color);
        new.border_color = finite_color(new.border_color);
        new.tint = finite_color(new.tint);
        if let Some(decoration) = &mut new.decoration {
            for shadow in &mut decoration.shadows {
                shadow.color = finite_color(shadow.color);
            }
        }
        let old_shadows = styles
            .decorations
            .get(id)
            .map(|decoration| decoration.shadows.as_slice())
            .unwrap_or(&[]);
        let new_shadows = new
            .decoration
            .as_ref()
            .map(|decoration| decoration.shadows.as_slice())
            .unwrap_or(&[]);
        let shadows_changed = old_shadows != new_shadows;
        let new_shadow_absent = [
            !has_primary_shadow(new.decoration.as_ref(), false),
            !has_primary_shadow(new.decoration.as_ref(), true),
        ];
        self.retarget_all(
            id,
            |property| Some(property.retained(styles, id)?.read()),
            new,
            MotionProperty::style,
            replace,
            Some((shadows_changed, new_shadow_absent)),
        );
    }

    fn retarget_all<T>(
        &mut self,
        id: NodeId,
        mut old: impl FnMut(MotionProperty) -> Option<Sample>,
        new: &mut T,
        get: for<'a> fn(MotionProperty, &'a mut T) -> Option<Channel<'a>>,
        replace: bool,
        shadow_info: Option<(bool, [bool; 2])>,
    ) {
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        let shadows_changed = shadow_info.is_some_and(|(changed, _)| changed);
        if let Some(player) = &mut node.player {
            for channel in &mut player.animation.tracks {
                let property = channel.property;
                if let (Some(previous), Some(next)) = (old(property), get(property, new)) {
                    let target = next.read();
                    let force_shadow = shadows_changed && property.shadow().is_some();
                    if replace || force_shadow || target != previous {
                        channel.base = target;
                    }
                    if let (Some(shadow), Some((_, absent))) = (property.shadow(), shadow_info)
                        && (replace || shadows_changed)
                    {
                        player.base_shadow_absent[usize::from(shadow.inset)] =
                            absent[usize::from(shadow.inset)];
                    }
                    next.write(previous);
                }
            }
        }
        let snap = self.reduced || node.transitions_suspended;
        for transition in &mut node.transitions {
            let prop = transition.property;
            if node.player.as_ref().is_some_and(|player| player.owns(prop)) {
                continue;
            }
            if let (Some(previous), Some(next)) = (old(prop), get(prop, new)) {
                // Partial edits carry the current sample for untouched channels.
                let target = next.read();
                let force_shadow = shadows_changed && prop.shadow().is_some();
                if (replace || force_shadow || target != previous)
                    && transition.retarget(previous, target, snap)
                {
                    transition.retained_for_reopen |= node.exit_phase.is_some();
                    transition.remove_shadow_on_end = prop
                        .shadow()
                        .zip(shadow_info)
                        .is_some_and(|(shadow, (_, absent))| absent[usize::from(shadow.inset)]);
                    next.write(previous);
                } else if let (Some(shadow), Some((_, absent))) = (prop.shadow(), shadow_info)
                    && !absent[usize::from(shadow.inset)]
                {
                    transition.remove_shadow_on_end = false;
                }
            }
        }
        self.prune_idle(id);
    }
    accessors! {
        pub(crate) fn has_node(&self, id: NodeId) -> bool = self.nodes.contains_key(&id);
        pub(crate) fn retarget_transform(&mut self, id: NodeId, mut old: Transform2d, new: &mut Transform2d) -> () =
            self.retarget_all(id, |property| Some(property.transform(&mut old)?.read()), new, MotionProperty::transform, false, None);
        pub(crate) fn remove(&mut self, id: NodeId) -> () = {
            self.nodes.remove(&id); self.active.remove(&id); self.starting.remove(&id); self.flips.remove(id);
            self.glide_starts.remove(&id);
        };
    }
}

impl UiTree {
    pub(crate) fn update_animation_base(
        &mut self,
        id: NodeId,
        prop: MotionProperty,
        value: &UiValue,
    ) -> bool {
        let Some(value) = prop.value(value).map(|value| prop.clamp(value)) else {
            return false;
        };
        let Some(player) = self
            .motion
            .nodes
            .get_mut(&id)
            .and_then(|node| node.player.as_mut())
        else {
            return false;
        };
        let mut unowned = SmallVec::<[_; 2]>::new();
        let mut owned = false;
        prop.channels(value, |channel, sample| {
            if player.record_base(channel, sample) {
                owned = true;
            } else {
                unowned.push((channel, sample));
            }
        });
        if owned {
            for (channel, sample) in unowned {
                if let Some(from) = self.read_motion(id, channel)
                    && !self.motion.retarget(id, channel, from, sample)
                {
                    self.apply_motion(id, channel, sample, false);
                }
            }
        }
        owned
    }

    /// Marks a participating node's initial style until the next animation tick.
    pub fn mark_starting(&mut self, id: NodeId) {
        if self.kind(id).is_some() && !self.pseudo_state(id).contains(PseudoState::EXITING) {
            self.motion.starting.insert(id);
            self.set_pseudo_state(id, PseudoState::STARTING, true);
        }
    }
    /// Replaces implicit transitions on a live node, ignoring invalid durations and leased channels.
    pub fn set_transitions(&mut self, id: NodeId, specs: &[(MotionProperty, TransitionSpec)]) {
        let Some(occupant) = self.occupant_id(id) else {
            return;
        };
        if specs.is_empty() && !self.motion.nodes.contains_key(&id) {
            return;
        }
        let node = self.motion.nodes.entry(id).or_default();
        let mut old = std::mem::take(&mut node.transitions);
        for &(property, spec) in specs.iter() {
            if !valid_duration(spec.duration) || node.has_lease(property) {
                continue;
            }
            let index = old.iter().position(|t| t.property == property);
            let mut track = index
                .map(|i| old.swap_remove(i))
                .unwrap_or(TransitionTrack {
                    occupant,
                    property,
                    spec,
                    running: None,
                    remove_shadow_on_end: false,
                    retained_for_reopen: false,
                    temporary: false,
                });
            track.spec = spec;
            track.temporary = false;
            node.transitions.push(track);
        }
        let mut targets = SmallVec::<[_; 2]>::new();
        for mut track in old {
            if track.retained_for_reopen && node.exit_phase.is_none() {
                track.temporary = true;
                node.transitions.push(track);
            } else if let Some(running) = track.running {
                targets.push((track.property, running.target(), track.remove_shadow_on_end));
            }
        }
        for (property, target, remove) in targets {
            self.write_transition_target(id, property, target, remove);
        }
        self.motion.prune_idle(id);
    }

    /// Settles style transitions and applies subsequent targets immediately while suspended.
    /// A widget can use this while its retained part is invisible.
    pub fn set_transitions_suspended(&mut self, id: NodeId, suspended: bool) {
        if self.kind(id).is_none() || !suspended && !self.motion.nodes.contains_key(&id) {
            return;
        }
        let node = self.motion.nodes.entry(id).or_default();
        if !update(&mut node.transitions_suspended, suspended) {
            return;
        }
        let targets: SmallVec<[_; 2]> = node
            .transitions
            .iter_mut()
            .filter_map(|track| {
                track.retained_for_reopen = false;
                let remove = std::mem::take(&mut track.remove_shadow_on_end);
                Some((track.property, track.running.take()?.target(), remove))
            })
            .collect();
        node.transitions.retain(|track| !track.temporary);
        for (property, target, remove) in targets {
            self.write_transition_target(id, property, target, remove);
        }
        self.motion.prune_idle(id);
    }

    pub(super) fn write_transition_target(
        &mut self,
        id: NodeId,
        property: MotionProperty,
        target: Sample,
        remove_shadow_on_end: bool,
    ) {
        if let MotionProperty::MaterialParam(param) = property {
            self.write_underlying_material_sample(id, param, target);
        } else {
            let mut player = self
                .motion
                .nodes
                .get_mut(&id)
                .and_then(|node| node.player.take());
            if let Some(player) = &mut player {
                player.apply_underlying(self, id, property, target);
            } else {
                self.apply_motion(id, property, target, false);
            }
            if remove_shadow_on_end
                && let Some(shadow) = property.shadow()
                && player
                    .as_ref()
                    .is_none_or(|player| !player.owns_shadow(shadow.inset))
            {
                self.remove_shadow_entry(id, shadow.inset);
            }
            if let Some(node) = self.motion.nodes.get_mut(&id) {
                node.player = player;
            }
        }
    }

    pub(super) fn remove_shadow_entry(&mut self, id: NodeId, inset: bool) -> bool {
        let removed = self.styles.remove_primary_shadow(id, inset);
        if removed {
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        removed
    }
}
