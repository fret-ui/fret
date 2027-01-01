//! Retained motion effects and playback.

use crate::{
    UiValue,
    macros::{accessors, data_records},
};
use fret_core::{
    NodeId, UiTree,
    behaviors::{Animation, MotionProperty, TransitionSpec},
    input::CueSpec,
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::sync::Arc;

pub(crate) mod choreography;
pub(crate) mod scrub;

pub(crate) const FINITE_MOTION_SECONDS: u64 = 60;
pub(crate) const FINITE_EXIT_SECONDS: u64 = 10;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AuthoredMarkerEvent {
    Cue(CueSpec),
    Emit(Arc<str>),
}

pub(crate) fn impulse_fired(previous: Option<&UiValue>, next: Option<&UiValue>) -> bool {
    matches!((previous, next), (Some(previous), Some(next)) if *next != UiValue::Null && previous != next)
}

#[derive(Debug, PartialEq)]
struct AnimationTrack {
    name: Option<SmolStr>,
    animation: Arc<Animation>,
    restart: Option<RestartObservation>,
    entering: bool,
    delay_ms: f64,
    delay_limit_ms: f64,
}

#[derive(Debug, PartialEq)]
struct RestartObservation {
    last_observed: Option<UiValue>,
}

data_records! {
    [Default, PartialEq] pub(crate) struct Effects {
        transitions: SmallVec<[(MotionProperty, TransitionSpec); 2]>,
        animations: SmallVec<[AnimationTrack; 4]>, stagger: f64,
        pub(crate) exit: Option<Arc<Animation>>,
        pub(crate) exit_tracks: SmallVec<[(SmolStr, Arc<Animation>); 2]>,
        pub(crate) layout: Option<TransitionSpec>,
    }
}
impl Effects {
    pub(crate) fn clear(&mut self) {
        self.transitions.clear();
        self.animations.clear();
        self.exit_tracks.clear();
        self.stagger = 0.;
        self.exit = None;
        self.layout = None;
    }

    pub(crate) fn exit_animation(&mut self, name: Option<SmolStr>, animation: Arc<Animation>) {
        match name {
            Some(name) => {
                self.exit_tracks.retain(|(existing, _)| existing != &name);
                self.exit_tracks.push((name, animation));
            }
            None => self.exit = Some(animation),
        }
    }

    pub(crate) fn apply_exit_animations(&self, tree: &mut UiTree, id: NodeId, old: &Self) {
        if self.exit == old.exit && self.exit_tracks == old.exit_tracks {
            return;
        }
        tree.clear_exit_animations(id);
        if let Some(exit) = &self.exit {
            tree.set_exit_animation(id, Some(Arc::clone(exit)));
        }
        for (name, animation) in &self.exit_tracks {
            tree.set_named_exit_animation(id, name, Some(Arc::clone(animation)));
        }
    }

    pub(crate) fn transition(&mut self, property: MotionProperty, spec: TransitionSpec) {
        self.transitions.retain(|(current, _)| *current != property);
        self.transitions.push((property, spec));
    }

    pub(crate) fn animation(
        &mut self,
        name: SmolStr,
        animation: Arc<Animation>,
        restart: Option<Option<UiValue>>,
        entering: bool,
    ) {
        self.animations
            .retain(|track| track.name.as_ref() != Some(&name));
        self.animations.push(AnimationTrack {
            name: Some(name),
            delay_ms: f64::from(animation.delay) * 1000.0,
            delay_limit_ms: f64::MAX,
            animation,
            restart: restart.map(|last_observed| RestartObservation { last_observed }),
            entering,
        });
    }

    pub(crate) fn retain_transitions(&mut self, keep: impl Fn(MotionProperty) -> bool) {
        self.transitions.retain(|(property, _)| keep(*property));
    }

    pub(crate) fn finish(&mut self) {
        self.transitions
            .retain(|(prop, spec)| spec.duration() > 0.0 && !animates(&self.animations, *prop));
        self.transitions.sort_unstable_by_key(|(p, _)| *p);
    }
    accessors! {
        pub(crate) fn set_transitions(&self, tree: &mut UiTree, id: NodeId, old: &Self) -> () = {
            if self.transitions != old.transitions { tree.set_transitions(id, &self.transitions); }
        };
    }

    fn track(&self, name: Option<&SmolStr>) -> Option<&AnimationTrack> {
        self.animations
            .iter()
            .find(|track| track.name.as_ref() == name)
    }

    pub(crate) fn remove_replaced_animations(
        &self,
        tree: &mut UiTree,
        id: NodeId,
        old: &Self,
        (source, seat): (fret_core::ChangeSource, fret_core::SeatId),
        preserve_entrances: bool,
    ) {
        for previous in &old.animations {
            if !self.track(previous.name.as_ref()).is_some_and(|next| {
                next.restart.is_some() == previous.restart.is_some()
                    && (next.animation == previous.animation
                        || preserve_entrances && previous.entering && next.entering)
            }) {
                tree.set_animation_track_for_seat(id, previous.name.as_deref(), None, source, seat);
            }
        }
    }

    pub(crate) fn play_animations(
        &self,
        tree: &mut UiTree,
        id: NodeId,
        old: Option<&Self>,
        deferred: bool,
        origin: (fret_core::ChangeSource, fret_core::SeatId),
        preserve_entrances: bool,
    ) {
        let (source, seat) = if origin
            == (
                fret_core::ChangeSource::Programmatic,
                fret_core::SeatId::PRIMARY,
            ) {
            tree.motion_origin()
        } else {
            origin
        };
        for track in &self.animations {
            let previous = old.and_then(|old| old.track(track.name.as_ref()));
            let restart = track.restart.is_some();
            let play = if restart {
                impulse_fired(
                    previous.and_then(AnimationTrack::observed_restart),
                    track.observed_restart(),
                )
            } else if preserve_entrances && track.entering {
                false
            } else {
                previous.is_none_or(|previous| {
                    previous.restart.is_some()
                        || previous.animation != track.animation
                        || previous.delay_ms != track.delay_ms
                }) || old.is_some_and(|old| self.stagger != old.stagger)
            };
            if !play {
                continue;
            }
            let mut animation = (*track.animation).clone();
            let combined = track.delay_ms + self.stagger;
            let delay_ms = if (0.0..=track.delay_limit_ms).contains(&combined) {
                combined
            } else {
                track.delay_ms
            };
            animation.delay = (delay_ms / 1000.0) as f32;
            let track = track.name.as_deref();
            if restart {
                tree.restart_animation_track(id, track, animation, source, seat, deferred);
            } else if deferred {
                tree.defer_animation_track(id, track, animation, source, seat);
            } else {
                tree.set_animation_track_for_seat(id, track, Some(animation), source, seat);
            }
        }
    }
}

impl AnimationTrack {
    fn observed_restart(&self) -> Option<&UiValue> {
        self.restart.as_ref()?.last_observed.as_ref()
    }
}
fn animates(animations: &[AnimationTrack], property: MotionProperty) -> bool {
    animations.iter().any(|track| {
        track
            .animation
            .tracks
            .iter()
            .any(|track| track.property() == property)
    })
}
