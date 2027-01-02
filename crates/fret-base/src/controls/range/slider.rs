use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Domain {
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) step: f64,
}

impl Domain {
    pub(super) fn numeric(self, value: f64) -> SemanticsNumeric {
        SemanticsNumeric::new(
            value.clamp(self.min, self.max),
            self.min,
            self.max,
            self.step,
        )
    }

    pub(super) fn at(self, fraction: f64) -> f64 {
        self.min + (self.max - self.min) * fraction.clamp(0.0, 1.0)
    }

    pub(super) fn fraction(self, value: f64) -> f64 {
        if self.min < self.max {
            ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub(super) fn snap(self, value: f64, decimal_scale: Option<f64>) -> f64 {
        if value <= self.min || value >= self.max {
            return value.clamp(self.min, self.max);
        }
        let snapped = decimal_scale
            .and_then(|scale| {
                let min = (self.min * scale).round();
                let step = (self.step * scale).round();
                let ticks = ((value * scale - min) / step).round();
                let point = ticks.mul_add(step, min);
                (ticks <= EXACT_F64_INTEGER && point.abs() <= EXACT_F64_INTEGER)
                    .then_some(point / scale)
            })
            .unwrap_or_else(|| self.min + ((value - self.min) / self.step).round() * self.step);
        if snapped.is_finite() {
            snapped.clamp(self.min, self.max)
        } else {
            value
        }
    }

    pub(super) fn decimal_scale(self) -> Option<f64> {
        let mut scale = 1.0;
        for _ in 0..=MAX_EXACT_DECIMAL_POWER {
            let min = (self.min * scale).round();
            let step = (self.step * scale).round();
            if min.abs() > EXACT_F64_INTEGER || step > EXACT_F64_INTEGER {
                break;
            }
            if step > 0.0 && min / scale == self.min && step / scale == self.step {
                return Some(scale);
            }
            scale *= 10.0;
        }
        None
    }
}

// Only operate on scaled integers if both operands round-trip exactly. In
// particular, never snap an off-grid peer to the active thumb's step.
pub(super) fn decimal_add(a: f64, b: f64) -> f64 {
    if b == 0.0 {
        return a;
    }
    if let Some(scale) = (Domain {
        min: a,
        max: a,
        step: b.abs(),
    })
    .decimal_scale()
    {
        let sum = (a * scale).round() + (b * scale).round();
        if sum.abs() < EXACT_F64_INTEGER {
            return sum / scale;
        }
    }
    // Once the absolute decimal lattice exceeds f64 integer precision,
    // check the representable distance from the origin of this step.
    let sum = a + b;
    if b > 0.0 && sum - a < b {
        sum.next_up()
    } else if b < 0.0 && sum - a > b {
        sum.next_down()
    } else {
        sum
    }
}
pub(super) fn decimal_sub(a: f64, b: f64) -> f64 {
    decimal_add(a, -b)
}
pub(super) fn decimal_mul_steps(step: f64, count: f64) -> f64 {
    if count == 0.0 || step == 0.0 {
        return 0.0;
    }
    if let Some(scale) = (Domain {
        min: 0.0,
        max: step,
        step,
    })
    .decimal_scale()
    {
        let product = (step * scale).round() * count;
        if product.abs() < EXACT_F64_INTEGER {
            return product / scale;
        }
    }
    step * count
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Collision {
    #[default]
    None,
    Push,
    Swap,
}

#[derive(Clone, Copy)]
pub(super) enum SliderEdit {
    Discrete(f64),
    Pointer { value: f64, previous: Option<f64> },
    Revalidate,
}

pub(super) type Values = SmallVec<[f64; 4]>;

#[derive(Debug)]
pub(super) struct Slider {
    pub(super) domain: Domain,
    pub(super) decimal_scale: Option<f64>,
    pub(super) collision: Collision,
    pub(super) gap_steps: f64,
    pub(super) large_step: f64,
    pub(super) thumbs: SmallVec<[NodeId; 4]>,
    pub(super) pending_focus: Option<SwapFocus>,
}

#[derive(Debug)]
pub(super) struct SwapFocus {
    pub(super) key: EditKey,
    pub(super) surface: NodeId,
    pub(super) original: OccupantId,
    pub(super) focus_revision: u64,
    pub(super) proposed: NodeId,
    pub(super) proposal: UiValue,
}

pub(super) fn thumb_editable(
    tree: &UiTree,
    root: NodeId,
    seat: SeatId,
) -> impl Fn(NodeId) -> bool + '_ {
    let surface = tree.interaction_root(root);
    move |thumb| ControlAdmission::Routed(surface, seat).allows(tree, thumb, Interaction::Edit)
}

impl Slider {
    pub(super) fn changes_allowed(
        &self,
        before: &[f64],
        after: &[f64],
        editable: impl Fn(NodeId) -> bool,
    ) -> bool {
        self.thumbs
            .iter()
            .enumerate()
            .all(|(i, &thumb)| before[i] == after[i] || editable(thumb))
    }

    pub(super) fn canonical_thumb(&self, focus: &SwapFocus, accepted: &UiValue) -> Option<NodeId> {
        let proposed = self
            .thumbs
            .iter()
            .position(|&thumb| thumb == focus.proposed)?;
        let canonical = self.values(accepted);
        let mut peers = self.values(&focus.proposal);
        peers.remove(proposed);
        let distance = |skip| {
            canonical
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != skip)
                .zip(&peers)
                .map(|((_, actual), expected)| (actual - expected).abs())
                .sum::<f64>()
        };
        let index = (0..canonical.len()).min_by(|&left, &right| {
            distance(left)
                .total_cmp(&distance(right))
                .then_with(|| left.abs_diff(proposed).cmp(&right.abs_diff(proposed)))
        })?;
        self.thumbs.get(index).copied()
    }

    pub(super) fn gap(&self) -> f64 {
        let slots = self.thumbs.len().saturating_sub(1);
        if slots == 0 {
            return 0.0;
        }
        let gap = decimal_mul_steps(self.domain.step, self.gap_steps);
        let span = decimal_sub(self.domain.max, self.domain.min);
        if decimal_mul_steps(gap, slots as f64) <= span {
            gap
        } else {
            span / slots as f64
        }
    }

    pub(super) fn values(&self, value: &UiValue) -> Values {
        let count = self.thumbs.len().max(1);
        let mut values = Values::new();
        values.extend(
            crate::controls::props::list_or_single(value)
                .iter()
                .take(count)
                .filter_map(scalar),
        );
        if values.len() != count {
            values.clear();
            let span = count.saturating_sub(1).max(1) as f64;
            values.extend((0..count).map(|index| self.domain.at(index as f64 / span)));
        }
        values.sort_unstable_by(f64::total_cmp);
        let gap = self.gap();
        let mut lower = self.domain.min;
        for (index, value) in values.iter_mut().enumerate() {
            let upper = (decimal_sub(
                self.domain.max,
                decimal_mul_steps(gap, (count - 1 - index) as f64),
            ))
            .max(lower);
            *value = value.clamp(lower, upper).min(self.domain.max);
            lower = (decimal_add(*value, gap)).min(self.domain.max);
        }
        values
    }

    pub(super) fn numeric(
        &self,
        values: &[f64],
        index: usize,
        editable: impl Fn(NodeId) -> bool,
    ) -> SemanticsNumeric {
        let mut domain = self.domain;
        match self.collision {
            Collision::None => domain = self.neighbor_domain(values, index),
            Collision::Push => {
                let gap = self.gap();
                // Each protected peer acts as a fixed endpoint for the push chain.
                let lower = (0..index).rev().find(|&i| !editable(self.thumbs[i]));
                let upper = (index + 1..values.len()).find(|&i| !editable(self.thumbs[i]));
                domain.min = decimal_add(
                    lower.map_or(domain.min, |i| values[i]),
                    decimal_mul_steps(gap, (index - lower.unwrap_or(0)) as f64),
                )
                .min(values[index]);
                domain.max = decimal_sub(
                    upper.map_or(domain.max, |i| values[i]),
                    decimal_mul_steps(gap, (upper.unwrap_or(values.len() - 1) - index) as f64),
                )
                .max(values[index]);
            }
            Collision::Swap => {}
        }
        domain.numeric(values[index])
    }

    pub(super) fn neighbor_domain(&self, values: &[f64], index: usize) -> Domain {
        let mut domain = self.domain;
        let gap = self.gap();
        if let Some(previous) = index.checked_sub(1) {
            domain.min = (decimal_add(values[previous], gap)).min(values[index]);
        }
        if let Some(next) = values.get(index + 1) {
            domain.max = (decimal_sub(*next, gap)).max(values[index]);
        }
        domain
    }

    pub(super) fn encode(&self, values: Values, previous: &UiValue) -> UiValue {
        if values.len() == 1 && previous.as_list().is_none() {
            UiValue::F64(values[0])
        } else {
            UiValue::List(values.into_iter().map(UiValue::F64).collect())
        }
    }

    pub(super) fn adjust(
        &self,
        previous: &UiValue,
        index: usize,
        edit: SliderEdit,
        editable: impl Fn(NodeId) -> bool,
    ) -> Option<(UiValue, usize)> {
        let mut values = self.values(previous);
        let old_value = *values.get(index)?;
        let original = (self.collision != Collision::None).then(|| values.clone());
        let raw = match edit {
            SliderEdit::Discrete(value) | SliderEdit::Pointer { value, .. } => value,
            SliderEdit::Revalidate => old_value,
        };
        if raw.is_nan() {
            return None;
        }
        let value = self.domain.snap(raw, self.decimal_scale);
        let gap = self.gap();
        let mut active = index;
        if matches!(self.collision, Collision::Push) {
            let limits = self.numeric(&values, index, &editable);
            values[index] = value.clamp(limits.min(), limits.max());
            for peer in (0..index).rev() {
                values[peer] = values[peer]
                    .min(decimal_sub(values[peer + 1], gap))
                    .max(self.domain.min);
            }
            for peer in index + 1..values.len() {
                values[peer] = values[peer]
                    .max(decimal_add(values[peer - 1], gap))
                    .min(self.domain.max);
            }
        } else {
            if self.collision == Collision::Swap {
                let (direction, pointer) = match edit {
                    SliderEdit::Discrete(_) => (value.partial_cmp(&old_value)?, None),
                    SliderEdit::Pointer { previous, .. } => {
                        let previous = previous.map_or(old_value, |sample| {
                            self.domain.snap(sample, self.decimal_scale)
                        });
                        (value.partial_cmp(&previous)?, Some(raw))
                    }
                    SliderEdit::Revalidate => (Ordering::Equal, None),
                };
                values.remove(index);
                // The spacing clamp may place the thumb beyond the sampled value. Use
                // sample motion to cross peers, holding ownership throughout the same tick.
                active = match direction {
                    Ordering::Greater => index.max(values.partition_point(|peer| {
                        *peer < value || *peer == value && pointer.is_none_or(|raw| raw > *peer)
                    })),
                    Ordering::Less => index.min(values.partition_point(|peer| {
                        *peer < value || *peer == value && pointer.is_some_and(|raw| raw >= *peer)
                    })),
                    Ordering::Equal => index,
                };
                values.insert(active, old_value);
            }
            let lower = active
                .checked_sub(1)
                .map_or(self.domain.min, |peer| decimal_add(values[peer], gap));
            let upper = values
                .get(active + 1)
                .map_or(self.domain.max, |peer| decimal_sub(*peer, gap));
            if lower > upper && matches!(self.collision, Collision::Swap) {
                let mut values = self.values(previous);
                let lower = index
                    .checked_sub(1)
                    .map_or(self.domain.min, |peer| decimal_add(values[peer], gap));
                let upper = values
                    .get(index + 1)
                    .map_or(self.domain.max, |peer| decimal_sub(*peer, gap));
                values[index] = value.clamp(lower.min(old_value), upper.max(old_value));
                return Some((self.encode(values, previous), index));
            }
            values[active] = value.clamp(lower.min(upper), upper);
        }
        if let Some(original) = original
            && !self.changes_allowed(&original, &values, editable)
        {
            return None;
        }
        Some((self.encode(values, previous), active))
    }

    pub(super) fn edge(
        &self,
        previous: &UiValue,
        node: NodeId,
        end: bool,
        editable: impl Fn(NodeId) -> bool,
    ) -> Option<(NodeId, UiValue)> {
        let index = self.thumbs.iter().position(|&thumb| thumb == node)?;
        if !matches!(self.collision, Collision::None) {
            let boundary = if end {
                self.domain.max
            } else {
                self.domain.min
            };
            let (next, active) =
                self.adjust(previous, index, SliderEdit::Discrete(boundary), editable)?;
            return Some((self.thumbs[active], next));
        }
        let mut values = self.values(previous);
        let domain = self.neighbor_domain(&values, index);
        values[index] = if end { domain.max } else { domain.min };
        Some((node, self.encode(values, previous)))
    }
}

#[test]
pub(super) fn decimal_lattice_round_trips_without_drift() {
    for step in [0.01, 0.1] {
        let mut value = -0.3;
        for _ in 0..10_000 {
            value = decimal_add(value, decimal_mul_steps(step, 3.0));
            value = decimal_sub(value, decimal_mul_steps(step, 3.0));
            assert_eq!(value, -0.3);
        }
    }
}
