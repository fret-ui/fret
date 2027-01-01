//! Generalized hostless real-time presentation fast channel.
//!
//! One real-time producer writes finite float values into bounded, caller-configured lanes
//! using wait-free atomic seqlock slots. The UI thread consumes the latest coherent sample
//! per dirty lane and mutates retained presentation properties directly without layout or
//! full-tree rebuilds.
//!
//! Component-count contract:
//! - Producer writes accept `1..=4` finite floats per lane.
//! - Each bound target requires at least its arity (`1` for rotation/opacity, `2` for
//!   translation/scale, `4` for colors and custom `vec4` material parameters). Samples
//!   supplying more components than the bound target's arity ignore trailing values; samples
//!   with fewer components than the bound target's arity are deterministically ignored.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use fret_core::{NodeKind, OccupantId, Transform2d, UiTree, UiValue};
use fret_render::Color;

use crate::abi::*;

pub const FRET_FAST_CHANNEL_DEFAULT_LANES: u32 = 16;
pub const FRET_FAST_CHANNEL_MAX_LANES: u32 = 64;

pub const FRET_FAST_TARGET_TRANSLATION: u32 = 1;
pub const FRET_FAST_TARGET_SCALE: u32 = 2;
pub const FRET_FAST_TARGET_ROTATION: u32 = 3;
pub const FRET_FAST_TARGET_OPACITY: u32 = 4;
pub const FRET_FAST_TARGET_BACKGROUND_COLOR: u32 = 5;
pub const FRET_FAST_TARGET_TEXT_COLOR: u32 = 6;
pub const FRET_FAST_TARGET_BORDER_COLOR: u32 = 7;
pub const FRET_FAST_TARGET_TINT: u32 = 8;
pub const FRET_FAST_TARGET_MATERIAL_VEC4: u32 = 9;

/// Configures a session's generalized real-time fast channel.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretFastChannelDesc {
    pub next_in_chain: *const FretChainedStruct,
    /// Number of active lanes. Zero selects [`FRET_FAST_CHANNEL_DEFAULT_LANES`].
    /// Maximum is [`FRET_FAST_CHANNEL_MAX_LANES`].
    pub lane_count: u32,
    pub reserved: u32,
}

/// Binds one fast-channel lane to a single retained presentation target on a live node.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretFastChannelBindDesc {
    pub next_in_chain: *const FretChainedStruct,
    pub lane: u32,
    pub target: u32,
    pub node: FretNodeHandle,
    /// Non-negative finite Euclidean change threshold; `0.0` applies every distinct sample.
    pub deadzone: f32,
    pub reserved: u32,
}

/// One lane write entry in [`fret_fast_channel_write_batch`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretFastChannelWrite {
    pub lane: u32,
    /// Number of active float components in `values` (`1..=4`).
    pub count: u32,
    pub values: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FastTarget {
    Translation,
    Scale,
    Rotation,
    Opacity,
    BackgroundColor,
    TextColor,
    BorderColor,
    Tint,
    MaterialVec4,
}

impl FastTarget {
    pub(crate) fn from_code(code: u32) -> FretResult<Self> {
        match code {
            FRET_FAST_TARGET_TRANSLATION => Ok(Self::Translation),
            FRET_FAST_TARGET_SCALE => Ok(Self::Scale),
            FRET_FAST_TARGET_ROTATION => Ok(Self::Rotation),
            FRET_FAST_TARGET_OPACITY => Ok(Self::Opacity),
            FRET_FAST_TARGET_BACKGROUND_COLOR => Ok(Self::BackgroundColor),
            FRET_FAST_TARGET_TEXT_COLOR => Ok(Self::TextColor),
            FRET_FAST_TARGET_BORDER_COLOR => Ok(Self::BorderColor),
            FRET_FAST_TARGET_TINT => Ok(Self::Tint),
            FRET_FAST_TARGET_MATERIAL_VEC4 => Ok(Self::MaterialVec4),
            _ => Err(FRET_ERR_INVALID_ARGUMENT),
        }
    }

    const fn arity(self) -> usize {
        match self {
            Self::Rotation | Self::Opacity => 1,
            Self::Translation | Self::Scale => 2,
            Self::BackgroundColor
            | Self::TextColor
            | Self::BorderColor
            | Self::Tint
            | Self::MaterialVec4 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Changed,
    Unchanged,
    Failed,
}

#[repr(align(64))]
struct CacheLine<T>(T);

#[repr(C)]
struct AtomicLane {
    /// Monotonic seqlock word: `0` means never written; odd means writer in progress;
    /// non-zero even (`2, 4, ..., u64::MAX - 1`, wrapping back to `2`) means stable sample.
    seq: AtomicU64,
    count: AtomicU32,
    _pad: u32,
    values: [AtomicU32; 4],
}

impl Default for AtomicLane {
    fn default() -> Self {
        Self {
            seq: AtomicU64::new(0),
            count: AtomicU32::new(0),
            _pad: 0,
            values: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

enum LaneSample {
    Empty,
    Contended,
    Ready {
        seq: u64,
        count: u32,
        words: [u32; 4],
    },
}

/// Opaque shared borrow from a live session for one real-time producer.
///
/// The producer writes lanes wait-free using atomic seqlock slots and publishes a 64-bit
/// dirty mask. All payload loads and stores are atomic so concurrent speculative reads
/// remain race-free without requiring `unsafe impl Sync`.
pub struct FretFastChannelIngress {
    lane_count: u32,
    dirty_mask: CacheLine<AtomicU64>,
    lanes: CacheLine<[AtomicLane; FRET_FAST_CHANNEL_MAX_LANES as usize]>,
}

const _: fn() = || {
    fn assert_sync<T: Sync>() {}
    assert_sync::<FretFastChannelIngress>();
};

impl FretFastChannelIngress {
    pub(crate) fn new(lane_count: u32) -> Self {
        debug_assert!((1..=FRET_FAST_CHANNEL_MAX_LANES).contains(&lane_count));
        Self {
            lane_count,
            dirty_mask: CacheLine(AtomicU64::new(0)),
            lanes: CacheLine(std::array::from_fn(|_| AtomicLane::default())),
        }
    }

    pub(crate) fn lane_count(&self) -> u32 {
        self.lane_count
    }

    /// Returns the lane's current sequence baseline at binding time (`0` if unwritten).
    /// If a writer is mid-update, snapshots the next completed sequence so only writes
    /// strictly after binding are considered fresh.
    pub(crate) fn lane_seq(&self, lane: u32) -> u64 {
        let Some(slot) = self.lanes.0.get(lane as usize) else {
            return 0;
        };
        let seq = slot.seq.load(Ordering::Acquire);
        if (seq & 1) == 0 {
            seq
        } else {
            match seq.wrapping_add(1) {
                0 => 2,
                even => even,
            }
        }
    }

    fn write_lane_unchecked(&self, index: usize, count: u32, words: [u32; 4]) {
        let Some(lane) = self.lanes.0.get(index) else {
            return;
        };
        // Single designated producer: Relaxed load of `seq` is exact.
        // Skip `0` on even wraparound (`u64::MAX - 1 -> 2`) so `0` stays strictly reserved
        // for lanes that have never been written.
        let s0 = lane.seq.load(Ordering::Relaxed);
        let s_odd = s0.wrapping_add(1);
        let s_done = match s0.wrapping_add(2) {
            0 => 2,
            next => next,
        };
        lane.seq.store(s_odd, Ordering::Relaxed);
        fence(Ordering::Release);
        lane.count.store(count, Ordering::Relaxed);
        for (slot, word) in lane.values.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        lane.seq.store(s_done, Ordering::Release);
    }

    fn write_one(&self, lane: u32, values: &[f32]) -> FretResult<()> {
        if lane >= self.lane_count || values.is_empty() || values.len() > 4 {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let mut words = [0u32; 4];
        for (dst, &value) in words.iter_mut().zip(values) {
            if !value.is_finite() {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            *dst = value.to_bits();
        }
        self.write_lane_unchecked(lane as usize, values.len() as u32, words);
        self.dirty_mask.0.fetch_or(1u64 << lane, Ordering::Release);
        Ok(())
    }

    fn write_batch(&self, writes: &[FretFastChannelWrite]) -> FretResult<()> {
        // Pre-validate every entry atomically before touching any lane.
        for write in writes {
            if write.lane >= self.lane_count || write.count == 0 || write.count > 4 {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let active = &write.values[..write.count as usize];
            if !active.iter().all(|v| v.is_finite()) {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        let mut mask = 0u64;
        for write in writes {
            let mut words = [0u32; 4];
            for (dst, &value) in words.iter_mut().zip(&write.values[..write.count as usize]) {
                *dst = value.to_bits();
            }
            self.write_lane_unchecked(write.lane as usize, write.count, words);
            mask |= 1u64 << write.lane;
        }
        self.dirty_mask.0.fetch_or(mask, Ordering::Release);
        Ok(())
    }

    fn take_dirty(&self) -> u64 {
        if self.dirty_mask.0.load(Ordering::Relaxed) == 0 {
            return 0;
        }
        self.dirty_mask.0.swap(0, Ordering::Acquire)
    }

    fn read_lane(&self, index: usize) -> LaneSample {
        let Some(lane) = self.lanes.0.get(index) else {
            return LaneSample::Empty;
        };
        for _ in 0..8 {
            let s1 = lane.seq.load(Ordering::Acquire);
            if s1 == 0 {
                return LaneSample::Empty;
            }
            if (s1 & 1) != 0 {
                std::hint::spin_loop();
                continue;
            }
            let count = lane.count.load(Ordering::Relaxed);
            let words = [
                lane.values[0].load(Ordering::Relaxed),
                lane.values[1].load(Ordering::Relaxed),
                lane.values[2].load(Ordering::Relaxed),
                lane.values[3].load(Ordering::Relaxed),
            ];
            fence(Ordering::Acquire);
            let s2 = lane.seq.load(Ordering::Relaxed);
            if s1 == s2 {
                return LaneSample::Ready {
                    seq: s1,
                    count,
                    words,
                };
            }
            std::hint::spin_loop();
        }
        LaneSample::Contended
    }
}

/// Returns the configured lane count for a live fast-channel ingress, or `0` if `ingress` is null
/// or misaligned.
///
/// # Safety
/// If non-null, `ingress` must be a live borrow obtained from `fret_session_fast_channel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_fast_channel_lane_count(
    ingress: *const FretFastChannelIngress,
) -> u32 {
    if checked_ptr(ingress).is_err() {
        return 0;
    }
    // SAFETY: The caller holds a live shared borrow of the session's fast-channel ingress.
    unsafe { (*ingress).lane_count() }
}

/// Writes `count` (`1..=4`) finite float values to `lane` without blocking or allocating.
///
/// Rejects out-of-range lanes, invalid counts, or non-finite values with
/// `FRET_ERR_INVALID_ARGUMENT` without modifying the lane. On tick, targets consume their
/// leading arity components and deterministically ignore samples with `count < arity`.
///
/// # Safety
/// `ingress` must be a live borrow from `fret_session_fast_channel` and only the session's
/// designated real-time producer may write concurrently. `values` must be readable for `count`
/// `f32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_fast_channel_write(
    ingress: *const FretFastChannelIngress,
    lane: u32,
    values: *const f32,
    count: u32,
) -> FretStatus {
    let result = (|| {
        checked_ptr(ingress)?;
        if count == 0 || count > 4 {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        // SAFETY: `values` is checked non-null and aligned for `count` finite floats.
        let slice = unsafe { read_slice(values, count as usize)? };
        // SAFETY: The designated producer holds a live shared borrow of `ingress`.
        unsafe { (*ingress).write_one(lane, slice) }
    })();
    result.err().unwrap_or(FRET_OK)
}

/// Atomically validates and writes a batch of fast-channel lane updates without blocking or
/// allocating.
///
/// Validation is all-or-nothing: if any entry has an invalid lane, count, or non-finite value,
/// no lane is modified and `FRET_ERR_INVALID_ARGUMENT` is returned. Publication is tear-free
/// and latest-wins per lane, not cross-lane snapshot atomic: a concurrent consumer tick may
/// observe updates on some lanes in the batch before others finish publishing.
///
/// # Safety
/// `ingress` must be a live borrow from `fret_session_fast_channel` and only the session's
/// designated real-time producer may write concurrently. When `count > 0`, `writes` must point
/// to `count` readable `FretFastChannelWrite` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_fast_channel_write_batch(
    ingress: *const FretFastChannelIngress,
    writes: *const FretFastChannelWrite,
    count: usize,
) -> FretStatus {
    let result = (|| {
        checked_ptr(ingress)?;
        // SAFETY: `writes` is readable for `count` elements when `count > 0`.
        let slice = unsafe { read_slice(writes, count)? };
        // SAFETY: The designated producer holds a live shared borrow of `ingress`.
        unsafe { (*ingress).write_batch(slice) }
    })();
    result.err().unwrap_or(FRET_OK)
}

#[derive(Clone, Copy)]
struct FastBinding {
    occupant: OccupantId,
    target: FastTarget,
    deadzone: f32,
    applied: [f32; 4],
    last_words: [u32; 4],
    applied_epoch: u64,
    bind_seq: u64,
    seen_post_bind: bool,
    has_applied: bool,
    needs_sample: bool,
}

pub(crate) struct FastChannelBindings {
    bindings: [Option<FastBinding>; FRET_FAST_CHANNEL_MAX_LANES as usize],
    refresh: bool,
}

impl Default for FastChannelBindings {
    fn default() -> Self {
        Self {
            bindings: [None; FRET_FAST_CHANNEL_MAX_LANES as usize],
            refresh: false,
        }
    }
}

impl FastChannelBindings {
    pub(crate) fn clear(&mut self) {
        self.bindings = [None; FRET_FAST_CHANNEL_MAX_LANES as usize];
        self.refresh = false;
    }

    pub(crate) fn owns_translation(&self, tree: &UiTree, target: OccupantId) -> bool {
        self.bindings.iter().flatten().any(|binding| {
            binding.occupant == target
                && binding.target == FastTarget::Translation
                && binding.occupant.is_live_in(tree)
                && !tree.is_exiting_snapshot(binding.occupant.node())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind(
        &mut self,
        tree: &UiTree,
        ingress: &FretFastChannelIngress,
        lane: u32,
        target: FastTarget,
        occupant: OccupantId,
        deadzone: f32,
        projection_epoch: u64,
    ) -> FretResult<()> {
        let lane_count = ingress.lane_count();
        if lane >= lane_count || !deadzone.is_finite() || deadzone < 0.0 {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        if target == FastTarget::MaterialVec4
            && !matches!(tree.kind(occupant.node()), Some(NodeKind::Custom { .. }))
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let index = lane as usize;
        // Reclaim dead bindings before checking conflicts so retired nodes never block reuse.
        for slot in &mut self.bindings[..lane_count as usize] {
            if let Some(existing) = slot
                && (!existing.occupant.is_live_in(tree)
                    || tree.is_exiting_snapshot(existing.occupant.node()))
            {
                *slot = None;
            }
        }
        if let Some(existing) = &mut self.bindings[index]
            && existing.occupant == occupant
            && existing.target == target
        {
            existing.deadzone = deadzone;
            existing.needs_sample = true;
            self.refresh = true;
            return Ok(());
        }
        // Prevent two lanes from fighting over the same presentation property on one node,
        // while allowing disjoint targets (e.g. translation + opacity + scale) on the same node.
        if self.bindings[..lane_count as usize]
            .iter()
            .enumerate()
            .any(|(i, slot)| {
                i != index
                    && slot.is_some_and(|existing| {
                        existing.occupant == occupant && existing.target == target
                    })
            })
        {
            return Err(FRET_ERR_BUSY);
        }
        let (mut applied, has_applied) = initial_value(tree, occupant.node(), target);
        normalize_target_values(target, &mut applied);
        let last_words = applied.map(f32::to_bits);
        // Snapshot the lane's current sequence so pre-bind samples written for a previous
        // occupant or target are never replayed onto this new binding.
        let bind_seq = ingress.lane_seq(lane);
        self.bindings[index] = Some(FastBinding {
            occupant,
            target,
            deadzone,
            applied,
            last_words,
            applied_epoch: projection_epoch,
            bind_seq,
            seen_post_bind: false,
            has_applied,
            needs_sample: false,
        });
        Ok(())
    }

    pub(crate) fn unbind(&mut self, lane_count: u32, lane: u32) -> FretResult<()> {
        if lane >= lane_count {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        self.bindings[lane as usize] = None;
        Ok(())
    }

    pub(crate) fn apply(
        &mut self,
        tree: &mut UiTree,
        ingress: &FretFastChannelIngress,
        projection_epoch: u64,
    ) -> (u64, u32) {
        let dirty = ingress.take_dirty();
        if dirty == 0 && !self.refresh {
            return (0, 0);
        }
        let lane_count = ingress.lane_count() as usize;
        self.refresh = false;
        let mut changed_mask = 0u64;
        let mut changed_count = 0u32;

        for (index, slot) in self.bindings[..lane_count].iter_mut().enumerate() {
            let bit = 1u64 << index;
            let Some(binding) = slot else {
                continue;
            };
            if !binding.occupant.is_live_in(tree)
                || tree.is_exiting_snapshot(binding.occupant.node())
            {
                *slot = None;
                continue;
            }
            if (dirty & bit) == 0 && !binding.needs_sample {
                continue;
            }
            let (seq, count, raw_words) = match ingress.read_lane(index) {
                LaneSample::Empty => {
                    binding.needs_sample = false;
                    continue;
                }
                LaneSample::Contended => {
                    binding.needs_sample = true;
                    self.refresh = true;
                    continue;
                }
                LaneSample::Ready { seq, count, words } => (seq, count, words),
            };
            binding.needs_sample = false;
            if !binding.seen_post_bind {
                if seq == binding.bind_seq {
                    continue;
                }
                binding.seen_post_bind = true;
            }
            let arity = binding.target.arity();
            if (count as usize) < arity {
                continue;
            }
            let mut next = [0.0f32; 4];
            let mut finite = true;
            for k in 0..arity {
                let value = f32::from_bits(raw_words[k]);
                if !value.is_finite() {
                    finite = false;
                    break;
                }
                next[k] = value;
            }
            if !finite {
                continue;
            }
            normalize_target_values(binding.target, &mut next);
            // If a declarative projection, patch, or style recomputation ran since this lane
            // last applied, refresh the baseline from the live node so re-submitting a value
            // overwritten by projection is never skipped and deadzone measures true delta.
            if binding.applied_epoch != projection_epoch {
                let (mut live, has_live) =
                    initial_value(tree, binding.occupant.node(), binding.target);
                normalize_target_values(binding.target, &mut live);
                binding.applied = live;
                binding.last_words = live.map(f32::to_bits);
                binding.has_applied = has_live;
                binding.applied_epoch = projection_epoch;
            }
            let norm_words = next.map(f32::to_bits);
            if binding.has_applied && norm_words[..arity] == binding.last_words[..arity] {
                continue;
            }
            if binding.has_applied && binding.deadzone > 0.0 {
                let mut dist_sq = 0.0f64;
                for k in 0..arity {
                    let delta = f64::from(next[k]) - f64::from(binding.applied[k]);
                    dist_sq += delta * delta;
                }
                let threshold = f64::from(binding.deadzone);
                if dist_sq < threshold * threshold {
                    continue;
                }
            }
            match apply_target(tree, binding.occupant.node(), binding.target, next) {
                ApplyOutcome::Changed => {
                    binding.applied = next;
                    binding.last_words = norm_words;
                    binding.has_applied = true;
                    binding.applied_epoch = projection_epoch;
                    changed_mask |= bit;
                    changed_count += 1;
                }
                ApplyOutcome::Unchanged => {
                    binding.applied = next;
                    binding.last_words = norm_words;
                    binding.has_applied = true;
                    binding.applied_epoch = projection_epoch;
                }
                ApplyOutcome::Failed => {}
            }
        }
        (changed_mask, changed_count)
    }
}

fn initial_value(tree: &UiTree, id: fret_core::NodeId, target: FastTarget) -> ([f32; 4], bool) {
    match target {
        FastTarget::Translation => {
            let t = tree.transform(id).unwrap_or_default().translate;
            ([t[0], t[1], 0.0, 0.0], true)
        }
        FastTarget::Scale => {
            let s = tree.transform(id).unwrap_or_default().scale;
            ([s[0], s[1], 0.0, 0.0], true)
        }
        FastTarget::Rotation => {
            let r = tree.transform(id).unwrap_or_default().rotation;
            ([r, 0.0, 0.0, 0.0], true)
        }
        FastTarget::Opacity => {
            let opacity = tree.style(id).map_or(1.0, |style| style.opacity);
            ([opacity, 0.0, 0.0, 0.0], true)
        }
        FastTarget::BackgroundColor => {
            let color = tree
                .style(id)
                .map_or(Color::TRANSPARENT, |style| style.background);
            (color.to_array(), true)
        }
        FastTarget::TextColor => {
            let color = tree
                .style(id)
                .map_or(Color::BLACK, |style| style.text_color);
            (color.to_array(), true)
        }
        FastTarget::BorderColor => {
            let color = tree
                .style(id)
                .map_or(Color::TRANSPARENT, |style| style.border_color);
            (color.to_array(), true)
        }
        FastTarget::Tint => {
            let color = tree.style(id).map_or(Color::WHITE, |style| style.tint);
            (color.to_array(), true)
        }
        FastTarget::MaterialVec4 => ([0.0; 4], false),
    }
}

fn normalize_target_values(target: FastTarget, values: &mut [f32; 4]) {
    for value in values.iter_mut() {
        if *value == 0.0 {
            *value = 0.0;
        }
    }
    match target {
        FastTarget::Opacity => {
            values[0] = values[0].clamp(0.0, 1.0);
        }
        FastTarget::BackgroundColor
        | FastTarget::TextColor
        | FastTarget::BorderColor
        | FastTarget::Tint => {
            values[3] = values[3].clamp(0.0, 1.0);
        }
        FastTarget::Translation
        | FastTarget::Scale
        | FastTarget::Rotation
        | FastTarget::MaterialVec4 => {}
    }
}

fn apply_target(
    tree: &mut UiTree,
    id: fret_core::NodeId,
    target: FastTarget,
    values: [f32; 4],
) -> ApplyOutcome {
    match target {
        FastTarget::Translation => {
            let mut transform: Transform2d = tree.transform(id).unwrap_or_default();
            transform.translate = [values[0], values[1]];
            match tree
                .node_mut(id)
                .and_then(|mut node| node.set_transform(transform))
            {
                Ok(true) => ApplyOutcome::Changed,
                Ok(false) => ApplyOutcome::Unchanged,
                Err(_) => ApplyOutcome::Failed,
            }
        }
        FastTarget::Scale => {
            let mut transform: Transform2d = tree.transform(id).unwrap_or_default();
            transform.scale = [values[0], values[1]];
            match tree
                .node_mut(id)
                .and_then(|mut node| node.set_transform(transform))
            {
                Ok(true) => ApplyOutcome::Changed,
                Ok(false) => ApplyOutcome::Unchanged,
                Err(_) => ApplyOutcome::Failed,
            }
        }
        FastTarget::Rotation => {
            let mut transform: Transform2d = tree.transform(id).unwrap_or_default();
            transform.rotation = values[0];
            match tree
                .node_mut(id)
                .and_then(|mut node| node.set_transform(transform))
            {
                Ok(true) => ApplyOutcome::Changed,
                Ok(false) => ApplyOutcome::Unchanged,
                Err(_) => ApplyOutcome::Failed,
            }
        }
        FastTarget::Opacity => match tree
            .node_mut(id)
            .and_then(|mut node| node.set_opacity(values[0]))
        {
            Ok(()) => ApplyOutcome::Changed,
            Err(_) => ApplyOutcome::Failed,
        },
        FastTarget::BackgroundColor => match tree.node_mut(id).and_then(|mut node| {
            node.set_background(Color::from_linear(
                values[0], values[1], values[2], values[3],
            ))
        }) {
            Ok(()) => ApplyOutcome::Changed,
            Err(_) => ApplyOutcome::Failed,
        },
        FastTarget::TextColor => match tree.node_mut(id).and_then(|mut node| {
            node.set_text_color(Color::from_linear(
                values[0], values[1], values[2], values[3],
            ))
        }) {
            Ok(()) => ApplyOutcome::Changed,
            Err(_) => ApplyOutcome::Failed,
        },
        FastTarget::BorderColor => match tree.node_mut(id) {
            Ok(mut node) => {
                if node.apply_property(
                    "border-color",
                    &UiValue::Color(Color::from_linear(
                        values[0], values[1], values[2], values[3],
                    )),
                ) {
                    ApplyOutcome::Changed
                } else {
                    ApplyOutcome::Unchanged
                }
            }
            Err(_) => ApplyOutcome::Failed,
        },
        FastTarget::Tint => match tree.node_mut(id) {
            Ok(mut node) => {
                if node.apply_property(
                    "tint",
                    &UiValue::Color(Color::from_linear(
                        values[0], values[1], values[2], values[3],
                    )),
                ) {
                    ApplyOutcome::Changed
                } else {
                    ApplyOutcome::Unchanged
                }
            }
            Err(_) => ApplyOutcome::Failed,
        },
        FastTarget::MaterialVec4 => {
            let mut bytes = [0u8; 16];
            for (chunk, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(values) {
                chunk.copy_from_slice(&value.to_le_bytes());
            }
            match tree
                .node_mut(id)
                .and_then(|mut node| node.set_material_parameters(Some(&bytes)))
            {
                Ok(()) => ApplyOutcome::Changed,
                Err(_) => ApplyOutcome::Failed,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle};

    #[test]
    fn sequence_wraparound_skips_zero_and_delivers_sample() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let occupant = tree.occupant_id(node).unwrap();
        let ingress = FretFastChannelIngress::new(4);
        let mut bindings = FastChannelBindings::default();

        // Prime lane 0 at the last even value before u64 wraparound (`u64::MAX - 1`).
        ingress.lanes.0[0]
            .seq
            .store(u64::MAX - 1, Ordering::Relaxed);
        bindings
            .bind(
                &tree,
                &ingress,
                0,
                FastTarget::Translation,
                occupant,
                0.0,
                0,
            )
            .unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));

        // Next write wraps from `u64::MAX - 1` -> `u64::MAX` (odd) -> `2` (never `0`).
        ingress.write_one(0, &[17.0, -9.0]).unwrap();
        assert_eq!(ingress.lanes.0[0].seq.load(Ordering::Acquire), 2);
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1, 1));
        assert_eq!(tree.transform(node).unwrap().translate, [17.0, -9.0]);
    }

    #[test]
    fn f64_deadzone_handles_subnormal_underflow_large_magnitude_and_exact_threshold() {
        let mut tree = UiTree::new();
        let small_node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let large_node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let diag_node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ingress = FretFastChannelIngress::new(4);
        let mut bindings = FastChannelBindings::default();

        // Tiny deadzone (`1e-23`) where `f32` squaring underflows to 0.0.
        bindings
            .bind(
                &tree,
                &ingress,
                0,
                FastTarget::Translation,
                tree.occupant_id(small_node).unwrap(),
                1e-23,
                0,
            )
            .unwrap();
        ingress.write_one(0, &[0.5e-23, 0.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));
        ingress.write_one(0, &[1e-23, 0.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1 << 0, 1));

        // Huge deadzone (`3e19`) where `f32` squaring overflows to +inf.
        bindings
            .bind(
                &tree,
                &ingress,
                1,
                FastTarget::Translation,
                tree.occupant_id(large_node).unwrap(),
                3e19,
                0,
            )
            .unwrap();
        ingress.write_one(1, &[2e19, 0.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));
        ingress.write_one(1, &[3.5e19, 0.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1 << 1, 1));

        // Multi-component Euclidean distance: `[3, 4]` has exact length `5.0`.
        bindings
            .bind(
                &tree,
                &ingress,
                2,
                FastTarget::Translation,
                tree.occupant_id(diag_node).unwrap(),
                5.0,
                0,
            )
            .unwrap();
        ingress.write_one(2, &[3.0, 3.9]).unwrap(); // sqrt(9 + 15.21) < 5.0
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));
        ingress.write_one(2, &[3.0, 4.0]).unwrap(); // exact threshold 5.0 applies
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1 << 2, 1));
    }

    #[test]
    fn rebind_isolates_stale_samples_and_enforces_component_arity() {
        let mut tree = UiTree::new();
        let node_a = tree.spawn(NodeKind::Box, NodeStyle::default());
        let node_b = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ingress = FretFastChannelIngress::new(4);
        let mut bindings = FastChannelBindings::default();

        bindings
            .bind(
                &tree,
                &ingress,
                0,
                FastTarget::Translation,
                tree.occupant_id(node_a).unwrap(),
                0.0,
                0,
            )
            .unwrap();
        ingress.write_one(0, &[42.0, 84.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1, 1));
        assert_eq!(tree.transform(node_a).unwrap().translate, [42.0, 84.0]);

        // Unbind and rebind lane 0 to node_b: node_a's prior sample must NOT replay onto node_b.
        bindings.unbind(4, 0).unwrap();
        bindings
            .bind(
                &tree,
                &ingress,
                0,
                FastTarget::Translation,
                tree.occupant_id(node_b).unwrap(),
                0.0,
                0,
            )
            .unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));
        assert_eq!(tree.transform(node_b), None);

        // Insufficient component count (1 < 2 for Translation) is deterministically ignored.
        ingress.write_one(0, &[99.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));
        assert_eq!(tree.transform(node_b), None);

        // Extra trailing components (4 >= 2) apply leading 2 components cleanly.
        ingress.write_one(0, &[11.0, 22.0, 33.0, 44.0]).unwrap();
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1, 1));
        assert_eq!(tree.transform(node_b).unwrap().translate, [11.0, 22.0]);
    }

    #[test]
    fn contended_lane_recovers_on_subsequent_tick() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ingress = FretFastChannelIngress::new(4);
        let mut bindings = FastChannelBindings::default();

        bindings
            .bind(
                &tree,
                &ingress,
                0,
                FastTarget::Translation,
                tree.occupant_id(node).unwrap(),
                0.0,
                0,
            )
            .unwrap();
        // Simulate an in-progress writer (odd seq) with dirty bit set.
        ingress.lanes.0[0].seq.store(1, Ordering::Relaxed);
        ingress.dirty_mask.0.fetch_or(1, Ordering::Release);
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (0, 0));
        assert_eq!(tree.transform(node), None);

        // Writer finishes writing sample (even seq = 2) WITHOUT setting dirty_mask again:
        // consumer's `needs_sample` + `refresh` retry flag still picks up the completed sample.
        ingress.lanes.0[0].count.store(2, Ordering::Relaxed);
        ingress.lanes.0[0].values[0].store(7.0f32.to_bits(), Ordering::Relaxed);
        ingress.lanes.0[0].values[1].store(14.0f32.to_bits(), Ordering::Relaxed);
        ingress.lanes.0[0].seq.store(2, Ordering::Release);
        assert_eq!(bindings.apply(&mut tree, &ingress, 0), (1, 1));
        assert_eq!(tree.transform(node).unwrap().translate, [7.0, 14.0]);
    }
}
