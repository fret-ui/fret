use fret_core::{
    MotionSampleLease, NodeId, UiTree,
    behaviors::{KeyframeTrack, TransitionSpec},
};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use thiserror::Error;

use crate::{DataStore, PathId, PathPrivacy, UiValue, ValueKind, store::StoreId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
/// A scrub track could not acquire or refresh its motion sample.
pub enum ScrubTrackError {
    /// The input has no live, public numeric sample.
    #[error("scrub input must be a live, public and finite number")]
    InvalidInput,
    /// The keyframes or timing are invalid.
    #[error("invalid scrub keyframe values or timing")]
    InvalidTrack,
    /// Another writer or a missing target prevents the track from acquiring its channel.
    #[error("the target is unavailable or its motion channel already has a writer")]
    WriterConflict,
    /// The track's input belongs to another data store.
    #[error("scrub track belongs to a different DataStore")]
    WrongStore,
    /// The track lost its lease on the target.
    #[error("scrub track no longer owns its target in this tree")]
    RetiredTarget,
}

/// A DataStore path bound to an exclusive, caller-sampled paint track.
#[derive(Debug)]
#[must_use = "retain the binding to refresh and detach it"]
pub struct ScrubTrack {
    store: StoreId,
    input: PathId,
    lease: MotionSampleLease,
    track: KeyframeTrack,
    timing: TransitionSpec,
    stamp: InputStamp,
    dependencies: ScrubDependencies,
    faulted: bool,
    sample: Result<[f32; 4], ScrubTrackError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InputStamp {
    path_revision: Option<u64>,
    privacy_generation: u64,
    store_revision: u64,
}

impl InputStamp {
    fn read(store: &DataStore, path: PathId) -> Self {
        Self {
            path_revision: store.revision(path),
            privacy_generation: store.privacy_generation(),
            store_revision: store.value_revision(),
        }
    }
}

#[derive(Debug, Default)]
struct ScrubDependencies {
    pending: SmallVec<[PathId; 8]>,
    visited: FxHashSet<PathId>,
}

impl ScrubDependencies {
    fn public(&mut self, store: &DataStore, path: PathId) -> bool {
        self.pending.clear();
        self.visited.clear();
        self.pending.push(path);
        while let Some(path) = self.pending.pop() {
            if store.privacy(path) != Some(PathPrivacy::Public) {
                return false;
            }
            let mut dependencies = store.diagnostic_dependencies(path).peekable();
            if dependencies.peek().is_some() && self.visited.insert(path) {
                self.pending.extend(dependencies);
            }
        }
        true
    }
}

impl DataStore {
    /// Binds a public numeric path as normalized progress, clamped to `0..=1`.
    /// Applies the initial sample and reserves all of the track's writer channels.
    pub fn bind_scrubbed_keyframes(
        &self,
        tree: &mut UiTree,
        node: NodeId,
        input: PathId,
        track: KeyframeTrack,
        timing: TransitionSpec,
    ) -> Result<ScrubTrack, ScrubTrackError> {
        if !timing.duration().is_finite()
            || timing.duration() < 0.0
            || !timing.curve().is_valid()
            || track.frames().iter().any(|(_, value)| {
                track
                    .property()
                    .encode_sample(value)
                    .is_none_or(|sample| !sample.into_iter().all(f32::is_finite))
            })
        {
            return Err(ScrubTrackError::InvalidTrack);
        }
        let mut dependencies = ScrubDependencies::default();
        let progress = read_progress(
            self,
            input,
            self.path_fault(input).is_some(),
            &mut dependencies,
        )?;
        let sample = sample_track(&track, timing, progress)?;
        let lease = tree
            .lease_motion_sample(node, track.property())
            .ok_or(ScrubTrackError::WriterConflict)?;
        if !tree.write_leased_motion_sample(lease, Some(sample)) {
            tree.release_motion_sample(lease);
            return Err(ScrubTrackError::RetiredTarget);
        }
        Ok(ScrubTrack {
            store: self.id(),
            input,
            lease,
            track,
            timing,
            stamp: InputStamp::read(self, input),
            dependencies,
            faulted: false,
            sample: Ok(sample),
        })
    }
}

impl ScrubTrack {
    /// Refreshes from the published store after a binding flush. Unchanged inputs skip sampling.
    /// An invalid or private input restores the underlying value until a valid revision arrives.
    pub fn refresh(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<bool, ScrubTrackError> {
        if store.id() != self.store {
            return Err(ScrubTrackError::WrongStore);
        }
        if !tree.motion_sample_lease_live(self.lease) {
            return Err(ScrubTrackError::RetiredTarget);
        }
        let stamp = InputStamp::read(store, self.input);
        if stamp == self.stamp {
            return self.sample.map(|_| false);
        }
        let faulted = store.path_fault(self.input).is_some();
        let input_changed = stamp.path_revision != self.stamp.path_revision
            || stamp.privacy_generation != self.stamp.privacy_generation
            || faulted != self.faulted;
        self.stamp = stamp;
        self.faulted = faulted;
        if !input_changed {
            return self.sample.map(|_| false);
        }
        let sample = read_progress(store, self.input, faulted, &mut self.dependencies)
            .and_then(|progress| sample_track(&self.track, self.timing, progress));
        let changed = self.sample.ok() != sample.ok();
        if changed && !tree.write_leased_motion_sample(self.lease, sample.ok()) {
            return Err(ScrubTrackError::RetiredTarget);
        }
        self.sample = sample;
        sample.map(|_| changed)
    }

    /// Releases the channels and restores the underlying presentation on the owning tree.
    pub fn detach(&self, tree: &mut UiTree) -> bool {
        tree.release_motion_sample(self.lease)
    }
}

fn read_progress(
    store: &DataStore,
    path: PathId,
    faulted: bool,
    dependencies: &mut ScrubDependencies,
) -> Result<f32, ScrubTrackError> {
    if faulted
        || !matches!(
            store.path_kind(path),
            Some(ValueKind::I64 | ValueKind::U64 | ValueKind::F64)
        )
        || !dependencies.public(store, path)
    {
        return Err(ScrubTrackError::InvalidInput);
    }
    let value = match store.public_value(path) {
        Some(UiValue::I64(value)) => *value as f64,
        Some(UiValue::U64(value)) => *value as f64,
        Some(UiValue::F64(value)) if value.is_finite() => *value,
        _ => return Err(ScrubTrackError::InvalidInput),
    };
    Ok(value.clamp(0.0, 1.0) as f32)
}

fn sample_track(
    track: &KeyframeTrack,
    timing: TransitionSpec,
    progress: f32,
) -> Result<[f32; 4], ScrubTrackError> {
    track
        .sample_at(progress, timing)
        .filter(|sample| sample.iter().copied().all(f32::is_finite))
        .ok_or(ScrubTrackError::InvalidTrack)
}
