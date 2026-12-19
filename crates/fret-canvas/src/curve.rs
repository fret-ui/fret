//! Stable-key 1D curves with strictly ordered abscissas and monotone Bezier time.

use std::{collections::HashMap, ops::RangeInclusive};

use super::{CanvasGesture, EditTransaction, SnapshotEdit};

/// A key's identity within one curve, stable when its index changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CurveKeyId(u64);

impl CurveKeyId {
    /// Stable model-local handle for a Studio event or selection.
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// How the two handles at a curve key are derived or edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TangentMode {
    /// Manual handles share a line through the key and may have different lengths.
    Linked,
    /// Each manual handle can be edited independently.
    Broken,
    /// Derive smooth handles from nearby keys and flatten at local extrema.
    Auto,
    /// Derive each handle from the line to its neighboring key.
    Linear,
}

/// Which side of a key's time coordinate a handle controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TangentSide {
    /// The handle pointing toward the preceding key.
    In,
    /// The handle pointing toward the following key.
    Out,
}

/// The coordinates and authored tangents of one key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveKey {
    /// Identity used to address the key across edits.
    pub id: CurveKeyId,
    /// Single-precision coordinates for existing Canvas callers. Adjacent keys can share the
    /// same rounded horizontal coordinate. Use [`Self::position_f64`] for exact positions.
    pub position: [f32; 2],
    /// Rule used to derive the effective segment handles.
    pub mode: TangentMode,
    /// Authored offset toward the preceding key. See [`BezierCurve::segment`] for its effective value.
    pub in_tangent: [f64; 2],
    /// Authored offset toward the following key. See [`BezierCurve::segment`] for its effective value.
    pub out_tangent: [f64; 2],
    precise_x: f64,
}

impl CurveKey {
    /// The exact horizontal coordinate, including positions that round to the same `f32`.
    pub fn x(&self) -> f64 {
        self.precise_x
    }

    /// Exact time and the stored value widened to `f64`.
    pub fn position_f64(&self) -> [f64; 2] {
        [self.precise_x, f64::from(self.position[1])]
    }

    fn set_position(&mut self, horizontal: f64, value: f32) {
        self.precise_x = horizontal;
        self.position = [
            horizontal.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32,
            value,
        ];
    }
}

/// The curve's ranges and keys captured for undo, replay, or edit validation.
#[derive(Debug, Clone, PartialEq)]
pub struct CurveSnapshot {
    domain: RangeInclusive<f64>,
    values: RangeInclusive<f32>,
    keys: Vec<CurveKey>,
}

/// A proposed edit to a curve's keys or tangents.
pub type CurveTransaction = EditTransaction<CurveSnapshot>;

/// A single-valued Bézier curve with strictly increasing time and bounded values.
#[derive(Debug)]
pub struct BezierCurve {
    edit: SnapshotEdit<CurveSnapshot>,
    indices: HashMap<CurveKeyId, usize>,
    next_id: u64,
    #[cfg(test)]
    reindexed_keys: usize,
}

impl BezierCurve {
    /// Creates an empty curve from finite, nonempty time and value ranges.
    pub fn new(domain: RangeInclusive<f32>, values: RangeInclusive<f32>) -> Option<Self> {
        if domain.is_empty() {
            return None;
        }
        Self::new_f64(
            f64::from(*domain.start())..=f64::from(*domain.end()),
            values,
        )
    }

    /// Creates a curve with an exact horizontal domain and single-precision values.
    pub fn new_f64(domain: RangeInclusive<f64>, values: RangeInclusive<f32>) -> Option<Self> {
        let valid = !domain.is_empty()
            && (domain.end() - domain.start()).is_finite()
            && !values.is_empty()
            && values.start().is_finite()
            && values.end().is_finite();
        valid.then_some(Self {
            edit: SnapshotEdit::new(CurveSnapshot {
                domain,
                values,
                keys: Vec::new(),
            }),
            indices: HashMap::new(),
            next_id: 0,
            #[cfg(test)]
            reindexed_keys: 0,
        })
    }

    /// Inclusive horizontal limits for editing key times.
    pub fn domain(&self) -> RangeInclusive<f64> {
        self.edit.current.domain.clone()
    }

    /// Inclusive vertical limits for editing keys.
    pub fn values(&self) -> RangeInclusive<f32> {
        self.edit.current.values.clone()
    }

    /// Keys in ascending time order.
    pub fn keys(&self) -> &[CurveKey] {
        &self.edit.current.keys
    }

    /// Inserts a key from single-precision coordinates using [`Self::add_key_f64`].
    pub fn add_key(&mut self, position: [f32; 2]) -> Option<CurveKeyId> {
        self.add_key_f64(position.map(f64::from))
    }

    /// Inserts an automatic key after clamping the coordinates to the curve's ranges.
    /// Returns `None` for nonfinite coordinates or an occupied time.
    pub fn add_key_f64(&mut self, [horizontal, value]: [f64; 2]) -> Option<CurveKeyId> {
        if !horizontal.is_finite() || !value.is_finite() {
            return None;
        }
        let domain = &self.edit.current.domain;
        let horizontal = horizontal.clamp(*domain.start(), *domain.end());
        let index = self.keys().partition_point(|key| key.x() < horizontal);
        if self
            .keys()
            .get(index)
            .is_some_and(|key| key.x() == horizontal)
        {
            return None;
        }
        let id = CurveKeyId(self.next_id);
        self.next_id = self.next_id.checked_add(1)?;
        let mut key = CurveKey {
            id,
            position: [0.0; 2],
            mode: TangentMode::Auto,
            in_tangent: [0.0; 2],
            out_tangent: [0.0; 2],
            precise_x: horizontal,
        };
        key.set_position(horizontal, self.clamp_value(value));
        self.edit.current_mut().keys.insert(index, key);
        self.reindex_from(index);
        Some(id)
    }

    /// Inserts a batch of automatic keys without clamping. Invalid coordinates or occupied
    /// times reject the entire batch. Returned IDs correspond to the input order.
    pub fn insert_keys_f64(
        &mut self,
        positions: impl IntoIterator<Item = [f64; 2]>,
    ) -> Option<Vec<CurveKeyId>> {
        let state = &self.edit.current;
        let values = f64::from(*state.values.start())..=f64::from(*state.values.end());
        let valid =
            |[time, value]: [f64; 2]| state.domain.contains(&time) && values.contains(&value);
        let mut positions = positions.into_iter().peekable();
        let Some(first) = positions.next() else {
            return Some(Vec::new());
        };
        if !valid(first) {
            return None;
        }
        if positions.peek().is_none() {
            return self.add_key_f64(first).map(|id| vec![id]);
        }
        let mut next_id = self.next_id;
        let mut drafts = Vec::new();
        let mut ids = Vec::new();
        for [time, value] in std::iter::once(first).chain(positions) {
            if !valid([time, value]) {
                return None;
            }
            let id = CurveKeyId(next_id);
            next_id = next_id.checked_add(1)?;
            let mut key = CurveKey {
                id,
                position: [0.0; 2],
                mode: TangentMode::Auto,
                in_tangent: [0.0; 2],
                out_tangent: [0.0; 2],
                precise_x: time,
            };
            key.set_position(time, value as f32);
            drafts.push(key);
            ids.push(id);
        }
        drafts.sort_unstable_by(|left, right| left.x().total_cmp(&right.x()));
        if drafts.windows(2).any(|pair| pair[0].x() == pair[1].x()) {
            return None;
        }
        if self.keys().last().is_none_or(|key| key.x() < drafts[0].x()) {
            let old_len = self.keys().len();
            self.edit.current_mut().keys.extend(drafts);
            self.next_id = next_id;
            self.reindex_from(old_len);
            return Some(ids);
        }
        let mut merged = Vec::with_capacity(self.keys().len() + drafts.len());
        let mut existing = self.keys().iter().copied().peekable();
        for draft in drafts {
            while existing.peek().is_some_and(|key| key.x() < draft.x()) {
                merged.extend(existing.next());
            }
            if existing.peek().is_some_and(|key| key.x() == draft.x()) {
                return None;
            }
            merged.push(draft);
        }
        merged.extend(existing);
        self.edit.current_mut().keys = merged;
        self.next_id = next_id;
        self.reindex_from(0);
        Some(ids)
    }

    /// Removes a key by ID, returning `true` if it was present.
    pub fn delete_key(&mut self, id: CurveKeyId) -> bool {
        let Some(index) = self.indices.remove(&id) else {
            return false;
        };
        self.edit.current_mut().keys.remove(index);
        self.reindex_from(index);
        true
    }

    /// Removes every key matching `should_delete` in a single linear pass, returning the count
    /// of removed keys.
    pub fn delete_keys_where(
        &mut self,
        mut should_delete: impl FnMut(CurveKeyId) -> bool,
    ) -> usize {
        let Some(first_removed) = self
            .edit
            .current
            .keys
            .iter()
            .position(|key| should_delete(key.id))
        else {
            return 0;
        };
        let keys = &mut self.edit.current_mut().keys;
        let before = keys.len();
        self.indices.remove(&keys[first_removed].id);
        let mut write = first_removed;
        for read in (first_removed + 1)..before {
            let id = keys[read].id;
            if should_delete(id) {
                self.indices.remove(&id);
            } else {
                if write != read {
                    keys.swap(write, read);
                }
                write += 1;
            }
        }
        keys.truncate(write);
        self.reindex_from(first_removed);
        before - write
    }

    /// Clamps a single-precision edit to the domain and to representable positions between
    /// neighbors. Editing only the value preserves the key's exact abscissa.
    pub fn set_key_position(&mut self, id: CurveKeyId, [horizontal, value]: [f32; 2]) -> bool {
        let Some(index) = self.key_index(id) else {
            return false;
        };
        if !horizontal.is_finite() || !value.is_finite() {
            return false;
        }
        let key = &self.keys()[index];
        if horizontal == key.position[0] {
            return self.set_key_positions(&[(index, [key.x(), f64::from(value)])]);
        }
        let min = index
            .checked_sub(1)
            .map_or(*self.edit.current.domain.start(), |previous| {
                self.keys()[previous].x().next_up()
            });
        let max = self
            .keys()
            .get(index + 1)
            .map_or(*self.edit.current.domain.end(), |next| next.x().next_down());
        let (mut lower, mut upper) = (min as f32, max as f32);
        if f64::from(lower) < min {
            lower = lower.next_up();
        }
        if f64::from(upper) > max {
            upper = upper.next_down();
        }
        lower <= upper
            && self.set_key_positions(&[(
                index,
                [f64::from(horizontal.clamp(lower, upper)), f64::from(value)],
            )])
    }

    /// Checks a batch of replacements in ascending, unique key-index order. Adjacent selected
    /// keys are checked at their proposed times. Times must remain in the domain and values clamp.
    pub fn can_set_key_positions(&self, positions: &[(usize, [f64; 2])]) -> bool {
        let keys = self.keys();
        let mut previous = None;
        for (offset, &(index, [horizontal, value])) in positions.iter().enumerate() {
            if index >= keys.len()
                || !self.edit.current.domain.contains(&horizontal)
                || !value.is_finite()
                || previous.is_some_and(|prior| prior >= index)
            {
                return false;
            }
            let left = index.checked_sub(1).map(|left| {
                if previous == Some(left) {
                    positions[offset - 1].1[0]
                } else {
                    keys[left].x()
                }
            });
            let right_is_replaced = positions
                .get(offset + 1)
                .is_some_and(|next| next.0 == index + 1);
            if left.is_some_and(|left| left >= horizontal)
                || (!right_is_replaced
                    && keys
                        .get(index + 1)
                        .is_some_and(|right| right.x() <= horizontal))
            {
                return false;
            }
            previous = Some(index);
        }
        true
    }

    /// Validates and applies a batch atomically. A failed batch leaves every key unchanged.
    pub fn set_key_positions(&mut self, positions: &[(usize, [f64; 2])]) -> bool {
        if !self.can_set_key_positions(positions) {
            return false;
        }
        if !positions.is_empty() {
            let min = f64::from(*self.edit.current.values.start());
            let max = f64::from(*self.edit.current.values.end());
            let keys = &mut self.edit.current_mut().keys;
            for &(index, [horizontal, value]) in positions {
                keys[index].set_position(horizontal, value.clamp(min, max) as f32);
            }
        }
        true
    }

    /// Applies a drag using the clamping rules of [`Self::set_key_position`].
    pub fn drag_key(&mut self, id: CurveKeyId, position: [f32; 2]) -> bool {
        self.set_key_position(id, position)
    }

    /// Changes the handle rule. Switching from derived to manual tangents starts from
    /// the current handles and aligns them when entering linked mode.
    pub fn set_tangent_mode(&mut self, id: CurveKeyId, mode: TangentMode) -> bool {
        let Some(index) = self.key_index(id) else {
            return false;
        };
        let mut key = self.keys()[index];
        if key.mode == mode {
            return true;
        }
        if matches!(mode, TangentMode::Linked | TangentMode::Broken) {
            if matches!(key.mode, TangentMode::Auto | TangentMode::Linear) {
                key.in_tangent = index
                    .checked_sub(1)
                    .map_or([0.0; 2], |previous| self.handle(index, previous));
                key.out_tangent = self
                    .keys()
                    .get(index + 1)
                    .map_or([0.0; 2], |_| self.handle(index, index + 1));
            }
            if mode == TangentMode::Linked {
                if key.out_tangent == [0.0; 2] {
                    key.out_tangent = mirrored(key.in_tangent, key.out_tangent);
                } else {
                    key.in_tangent = mirrored(key.out_tangent, key.in_tangent);
                }
            }
        }
        key.mode = mode;
        self.edit.current_mut().keys[index] = key;
        true
    }

    /// Edits the authored offset of a manual handle. Linking preserves the opposite handle's
    /// length when possible. Auto and Linear handles are derived from adjacent keys.
    pub fn drag_tangent(&mut self, id: CurveKeyId, side: TangentSide, offset: [f64; 2]) -> bool {
        let Some(index) = self.key_index(id) else {
            return false;
        };
        if !offset.into_iter().all(f64::is_finite)
            || !matches!(
                self.keys()[index].mode,
                TangentMode::Linked | TangentMode::Broken
            )
        {
            return false;
        }
        let limit = 2.0 * f64::from(f32::MAX);
        self.apply_tangent(index, side, offset.map(|coord| coord.clamp(-limit, limit)));
        true
    }

    fn apply_tangent(&mut self, index: usize, side: TangentSide, mut offset: [f64; 2]) {
        let key = &mut self.edit.current_mut().keys[index];
        let (handle, opposite) = match side {
            TangentSide::In => {
                offset[0] = offset[0].min(0.0);
                (&mut key.in_tangent, &mut key.out_tangent)
            }
            TangentSide::Out => {
                offset[0] = offset[0].max(0.0);
                (&mut key.out_tangent, &mut key.in_tangent)
            }
        };
        *handle = offset;
        if key.mode == TangentMode::Linked {
            *opposite = mirrored(offset, *opposite);
        }
    }

    /// Effective control points of the segment starting at the supplied key.
    pub fn segment(&self, left: CurveKeyId) -> Option<[[f64; 2]; 4]> {
        self.segment_at(self.key_index(left)?)
    }

    /// Effective control points of the segment starting at this index in [`Self::keys`].
    pub fn segment_at(&self, left: usize) -> Option<[[f64; 2]; 4]> {
        self.keys().get(left.checked_add(1)?)?;
        Some(self.segment_points(left))
    }

    /// Evaluates the curve at a single-precision time.
    pub fn sample(&self, x: f32) -> f32 {
        self.sample_f64(f64::from(x))
    }

    /// Evaluates the curve at an exact time. Outside the key range, uses the nearest endpoint.
    /// An empty curve returns zero clamped to the allowed values.
    pub fn sample_f64(&self, horizontal: f64) -> f32 {
        let Some(first) = self.keys().first() else {
            return self.clamp_value(0.0);
        };
        if horizontal.is_nan() || horizontal <= first.x() {
            return first.position[1];
        }
        let right = self.keys().partition_point(|key| key.x() < horizontal);
        let Some(key) = self.keys().get(right) else {
            return self.keys()[right - 1].position[1];
        };
        if key.x() == horizontal {
            return key.position[1];
        }
        let mut segment = self.segment_points(right - 1);
        if horizontal > segment[0][0].midpoint(segment[3][0]) {
            segment.reverse();
        }
        let start = segment[0][0];
        let span = segment[3][0] - start;
        let controls = segment.map(|point| (point[0] - start) / span);
        let target = (horizontal - start) / span;
        let parameter = solve_time(controls, target);
        self.clamp_value(cubic(segment.map(|point| point[1]), parameter))
    }

    /// Copies the current keys and ranges, including any live draft.
    pub fn snapshot(&self) -> CurveSnapshot {
        self.edit.current.clone()
    }

    /// Checks whether the current curve has the same keys and ranges as a captured snapshot.
    pub fn matches_snapshot(&self, snapshot: &CurveSnapshot) -> bool {
        &self.edit.current == snapshot
    }

    /// Replays a snapshot from this editor and retires any in-flight gesture.
    pub fn restore(&mut self, snapshot: &CurveSnapshot) {
        self.next_id = snapshot
            .keys
            .iter()
            .fold(self.next_id, |next, key| next.max(key.id.0 + 1));
        self.edit.restore(snapshot);
        self.indices.clear();
        self.reindex_from(0);
    }

    /// Captures the current curve as the baseline if no gesture is already open.
    pub fn begin_gesture(&mut self) -> bool {
        self.edit.begin()
    }

    /// The current instance and gesture identity, if an edit is open.
    pub fn active_gesture(&self) -> Option<CanvasGesture> {
        self.edit.active_gesture()
    }

    /// Whether the draft differs from the Begin snapshot, without cloning either.
    pub fn gesture_changed(&self) -> bool {
        self.edit.gesture_changed()
    }

    /// The immutable Begin snapshot of the active gesture.
    pub fn session_baseline(&self) -> Option<&CurveSnapshot> {
        self.edit.baseline()
    }

    /// Clones a changed proposal while keeping the baseline and draft available.
    pub fn pending_transaction(&self) -> Option<CurveTransaction> {
        self.edit.pending_transaction()
    }

    /// Retires the active gesture after the caller accepts its current draft.
    /// Returns `true` if a gesture ended, including an unchanged gesture.
    pub fn finalize_gesture(&mut self) -> bool {
        self.edit.finish().is_some()
    }

    /// Commits locally and transfers one changed transaction to the caller.
    pub fn commit_gesture(&mut self) -> Option<CurveTransaction> {
        self.edit.commit()
    }

    /// Restores the Begin snapshot and retires the gesture after rejection.
    pub fn rollback_gesture(&mut self) -> bool {
        if !self.edit.rollback() {
            return false;
        }
        self.indices.clear();
        self.reindex_from(0);
        true
    }

    /// Use on Escape or pointer-capture loss.
    pub fn cancel_gesture(&mut self) -> bool {
        self.rollback_gesture()
    }

    /// Applies the result to a matching baseline. An already-applied result also succeeds.
    /// Returns `false` on an active gesture or a snapshot conflict.
    pub fn replay_transaction(&mut self, edit: &CurveTransaction) -> bool {
        if !self.edit.can_replay(edit) {
            return false;
        }
        self.restore(&edit.after);
        true
    }

    /// Resolves a stable ID to its current index in [`Self::keys`].
    pub fn key_index(&self, id: CurveKeyId) -> Option<usize> {
        self.indices.get(&id).copied()
    }

    fn reindex_from(&mut self, start: usize) {
        #[cfg(test)]
        {
            self.reindexed_keys += self.edit.current.keys.len() - start;
        }
        self.indices.extend(
            self.edit.current.keys[start..]
                .iter()
                .enumerate()
                .map(|(offset, key)| (key.id, start + offset)),
        );
    }

    fn clamp_value(&self, value: f64) -> f32 {
        value.clamp(
            f64::from(*self.edit.current.values.start()),
            f64::from(*self.edit.current.values.end()),
        ) as f32
    }

    fn segment_handles(&self, left: usize) -> ([f64; 2], [f64; 2], f64) {
        let right = left + 1;
        let out = self.handle(left, right);
        let incoming = self.handle(right, left);
        let span = self.keys()[right].x() - self.keys()[left].x();
        let reach = out[0] - incoming[0];
        let scale = if reach > span { span / reach } else { 1.0 };
        (out, incoming, scale)
    }

    pub(crate) fn move_vertical(&mut self, index: usize, side: TangentSide, y: f64) -> bool {
        let left = match side {
            TangentSide::In if index > 0 => index - 1,
            TangentSide::Out if index + 1 < self.keys().len() => index,
            _ => return false,
        };
        let (out, incoming, scale) = self.segment_handles(left);
        let raw = match side {
            TangentSide::In => incoming,
            TangentSide::Out => out,
        };
        let key = self.keys()[index];
        let dy = (y - key.position_f64()[1]) / scale;
        if !dy.is_finite() {
            return false;
        }
        if matches!(key.mode, TangentMode::Auto | TangentMode::Linear) {
            self.set_tangent_mode(key.id, TangentMode::Broken);
        }
        if raw[1] != dy {
            // A derived horizontal reach can exceed the f32 drag input range.
            self.apply_tangent(index, side, [raw[0], dy]);
        }
        true
    }

    fn segment_points(&self, left: usize) -> [[f64; 2]; 4] {
        let start = self.keys()[left].position_f64();
        let end = self.keys()[left + 1].position_f64();
        let (out, incoming, scale) = self.segment_handles(left);
        let mut first = std::array::from_fn(|axis| start[axis] + out[axis] * scale);
        let mut second = std::array::from_fn(|axis| end[axis] + incoming[axis] * scale);
        first[0] = first[0].clamp(start[0], end[0]);
        second[0] = second[0].clamp(first[0], end[0]);
        [start, first, second, end]
    }

    fn handle(&self, index: usize, neighbor: usize) -> [f64; 2] {
        let key = self.keys()[index];
        let other = self.keys()[neighbor];
        let dx = (other.x() - key.x()) / 3.0;
        let dy = (f64::from(other.position[1]) - f64::from(key.position[1])) / 3.0;
        match key.mode {
            TangentMode::Auto => [dx, self.auto_handle_y(index, neighbor, dy)],
            TangentMode::Linear => [dx, dy],
            TangentMode::Linked | TangentMode::Broken if neighbor < index => key.in_tangent,
            TangentMode::Linked | TangentMode::Broken => key.out_tangent,
        }
    }

    /// Computes the weighted harmonic tangent with normalized widths so very short segments
    /// need no intermediate slope that would overflow.
    fn auto_handle_y(&self, index: usize, neighbor: usize, endpoint: f64) -> f64 {
        let Some((left, right)) = index
            .checked_sub(1)
            .map(|previous| &self.keys()[previous])
            .zip(self.keys().get(index + 1))
        else {
            return endpoint;
        };
        let [horizontal, value] = self.keys()[index].position_f64();
        let left_rise = value - f64::from(left.position[1]);
        let right_rise = f64::from(right.position[1]) - value;
        if left_rise * right_rise <= 0.0 {
            return 0.0;
        }
        let left_width = horizontal - left.x();
        let right_width = right.x() - horizontal;
        let width = left_width.max(right_width);
        let left_width = left_width / width;
        let right_width = right_width / width;
        let left_weight = 2.0 * right_width + left_width;
        let right_weight = right_width + 2.0 * left_width;
        let reach = if neighbor < index {
            -left_width
        } else {
            right_width
        };
        reach * (left_weight + right_weight)
            / (left_weight * left_width / left_rise + right_weight * right_width / right_rise)
            / 3.0
    }
}

fn mirrored(offset: [f64; 2], opposite: [f64; 2]) -> [f64; 2] {
    let length = offset[0].hypot(offset[1]);
    let opposite_length = opposite[0].hypot(opposite[1]);
    if length == 0.0 {
        return [0.0; 2];
    }
    let length_to_keep = if opposite_length == 0.0 {
        length
    } else {
        opposite_length
    };
    offset.map(|coord| -(coord / length) * length_to_keep)
}

fn solve_time(controls: [f64; 4], target: f64) -> f64 {
    let mut low = 0.0;
    let mut high = 1.0_f64;
    loop {
        let parameter = high.midpoint(low);
        let value = cubic(controls, parameter);
        if value == target || parameter == low || parameter == high {
            return parameter;
        }
        if value < target {
            low = parameter;
        } else {
            high = parameter;
        }
    }
}

fn cubic([start, first, second, end]: [f64; 4], parameter: f64) -> f64 {
    let mix = |from, to| from * (1.0 - parameter) + to * parameter;
    let left = mix(start, first);
    let middle = mix(first, second);
    let right = mix(second, end);
    mix(mix(left, middle), mix(middle, right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn singleton_and_batch_tail_insert_validate_f64_and_only_index_new_keys() {
        let mut curve = BezierCurve::new(0.0..=1024.0, 0.0..=1.0).unwrap();
        let first = curve.insert_keys_f64([[1.0, 0.1_f64]]).unwrap()[0];
        assert_eq!(curve.keys()[0].position_f64(), [1.0, f64::from(0.1_f32)]);
        curve
            .insert_keys_f64((2..512).map(|x| [f64::from(x), 0.1]))
            .unwrap();
        let before = curve.reindexed_keys;
        let one = curve.insert_keys_f64([[512.0, 0.1]]).unwrap()[0];
        assert_eq!(curve.reindexed_keys - before, 1);
        assert_eq!(curve.key_index(one), Some(511));
        let batch = curve
            .insert_keys_f64([[515.0, 0.1], [513.0, 0.1], [514.0, 0.1]])
            .unwrap();
        assert_eq!(curve.reindexed_keys - before, 4);
        assert_eq!(curve.key_index(first), Some(0));
        assert_eq!(
            batch
                .iter()
                .map(|&id| curve.key_index(id))
                .collect::<Vec<_>>(),
            [Some(514), Some(512), Some(513)]
        );
        let baseline = curve.snapshot();
        assert!(
            curve
                .insert_keys_f64([[516.0, 1.0_f64.next_up()]])
                .is_none()
        );
        assert!(
            curve
                .insert_keys_f64([[1024.0_f64.next_up(), 0.1]])
                .is_none()
        );
        assert!(curve.matches_snapshot(&baseline));
    }

    #[test]
    fn large_front_insert_keeps_input_ids_and_rejects_collisions_atomically() {
        for count in [64, 1024] {
            let mut curve = BezierCurve::new_f64(0.0..=4096.0, 0.0..=1.0).unwrap();
            let existing = curve
                .insert_keys_f64((count..2 * count).map(|time| [f64::from(time), 1.0]))
                .unwrap();
            let before = curve.reindexed_keys;
            let added = curve
                .insert_keys_f64((0..count).rev().map(|time| [f64::from(time), 0.5]))
                .unwrap();
            assert_eq!(curve.keys().len(), (count * 2) as usize);
            assert_eq!(curve.reindexed_keys - before, curve.keys().len());
            for (index, id) in added.into_iter().rev().chain(existing).enumerate() {
                assert_eq!(curve.key_index(id), Some(index));
                assert_eq!(curve.keys()[index].x(), index as f64);
            }
            let baseline = curve.snapshot();
            assert!(curve.insert_keys_f64([[4096.0, 0.0], [0.0, 1.0]]).is_none());
            assert!(curve.matches_snapshot(&baseline));
        }
    }

    #[test]
    fn key_lookup_tracks_insert_delete_rollback_and_restore() {
        let mut curve = BezierCurve::new(0.0..=8.0, 0.0..=1.0).unwrap();
        let right = curve.add_key([8.0, 1.0]).unwrap();
        let left = curve.add_key([2.0, 0.0]).unwrap();
        let middle = curve.add_key([4.0, 0.5]).unwrap();
        assert_eq!(curve.key_index(right), Some(2));
        assert_eq!(curve.segment(left).unwrap()[3], [4.0, 0.5]);

        assert!(curve.begin_gesture());
        assert!(curve.delete_key(middle));
        assert_eq!(curve.key_index(right), Some(1));
        assert!(curve.segment(middle).is_none());
        let inserted = curve.add_key([1.0, 0.0]).unwrap();
        assert_eq!(curve.key_index(left), Some(1));
        assert_eq!(curve.segment(inserted).unwrap()[3], [2.0, 0.0]);
        let draft = curve.snapshot();

        assert!(curve.rollback_gesture());
        assert_eq!(curve.key_index(inserted), None);
        assert_eq!(curve.key_index(middle), Some(1));
        assert_eq!(curve.segment(middle).unwrap()[3], [8.0, 1.0]);
        curve.restore(&draft);
        assert_eq!(curve.key_index(inserted), Some(0));
        assert_eq!(curve.key_index(middle), None);
        assert_eq!(curve.segment(left).unwrap()[3], [8.0, 1.0]);
    }

    #[test]
    fn precise_neighbors_move_and_sample_as_one_batch() {
        let start = 10_000.0;
        let step = 1.0 / 4096.0;
        let mut curve = BezierCurve::new_f64(start..=start + 1.0, 0.0..=1.0).unwrap();
        let left = curve.add_key_f64([start, 0.0]).unwrap();
        let right = curve.add_key_f64([start + step, 1.0]).unwrap();
        curve.add_key_f64([start + 8.0 * step, 0.5]).unwrap();
        assert_eq!(curve.keys()[0].position[0], curve.keys()[1].position[0]);
        assert!(curve.set_tangent_mode(left, TangentMode::Linear));
        assert!(curve.set_tangent_mode(right, TangentMode::Linear));
        assert!((curve.sample_f64(start + 0.5 * step) - 0.5).abs() < 1e-6);

        assert!(curve.set_key_positions(&[
            (0, [start + 2.0 * step, 0.0]),
            (1, [start + 3.0 * step, 1.0])
        ]));
        assert_eq!(curve.keys()[0].x(), start + 2.0 * step);
        assert_eq!(curve.keys()[1].x(), start + 3.0 * step);
        assert_eq!(curve.segment_at(0), curve.segment(left));
        let live = curve.snapshot();
        for invalid in [
            [(0, [start, 0.0]), (1, [start + 9.0 * step, 1.0])],
            [(0, [start, 0.0]), (1, [start, 1.0])],
            [(0, [start, 0.0]), (0, [start + step, 1.0])],
        ] {
            assert!(!curve.set_key_positions(&invalid));
            assert!(curve.matches_snapshot(&live));
        }
        let rounded = curve.keys()[1].position[0];
        assert!(curve.set_key_position(right, [rounded, 0.75]));
        assert_eq!(curve.sample_f64(start + 3.0 * step), 0.75);
    }

    #[test]
    fn delete_keys_where_removes_front_half_and_interleaved_keys_in_one_pass() {
        const TOTAL: usize = 4_000;
        let mut curve = BezierCurve::new_f64(0.0..=TOTAL as f64, 0.0..=1.0).unwrap();
        let ids: Vec<_> = (0..TOTAL)
            .map(|i| curve.add_key_f64([i as f64, (i % 7) as f64 / 7.0]).unwrap())
            .collect();

        // Removing no keys leaves the curve untouched and visits each key once.
        let mut visits = 0usize;
        assert_eq!(
            curve.delete_keys_where(|_| {
                visits += 1;
                false
            }),
            0
        );
        assert_eq!(visits, TOTAL);

        // Delete the entire front half (worst case for repeated Vec::remove).
        let cutoff = ids[TOTAL / 2].0;
        let mut front_visits = 0usize;
        assert_eq!(
            curve.delete_keys_where(|id| {
                front_visits += 1;
                id.0 < cutoff
            }),
            TOTAL / 2
        );
        assert_eq!(front_visits, TOTAL);
        assert_eq!(curve.keys().len(), TOTAL / 2);
        for (expected_idx, &id) in ids[TOTAL / 2..].iter().enumerate() {
            assert_eq!(curve.key_index(id), Some(expected_idx));
        }
        for &id in &ids[..TOTAL / 2] {
            assert_eq!(curve.key_index(id), None);
        }

        // Delete every even surviving key (interleaved pattern) inside a gesture with rollback.
        assert!(curve.begin_gesture());
        let mut interleaved_visits = 0usize;
        assert_eq!(
            curve.delete_keys_where(|id| {
                interleaved_visits += 1;
                id.0 % 2 == 0
            }),
            TOTAL / 4
        );
        assert_eq!(interleaved_visits, TOTAL / 2);
        assert_eq!(curve.keys().len(), TOTAL / 4);
        let mut expected_idx = 0usize;
        for &id in &ids[TOTAL / 2..] {
            if id.0 % 2 == 0 {
                assert_eq!(curve.key_index(id), None);
            } else {
                assert_eq!(curve.key_index(id), Some(expected_idx));
                assert_eq!(curve.keys()[expected_idx].id, id);
                expected_idx += 1;
            }
        }
        assert!(curve.rollback_gesture());
        assert_eq!(curve.keys().len(), TOTAL / 2);
        assert_eq!(curve.key_index(ids[TOTAL / 2]), Some(0));
    }
}
