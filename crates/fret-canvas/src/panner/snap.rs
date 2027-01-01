const MAX_BUCKETS: usize = 8;

/// Streaming nearest-target search with a screen-space tolerance on one data axis.
/// Distances tied within projection roundoff prefer lower priority numbers, then
/// smaller target coordinates. Candidate order never affects the winner, and the
/// search allocates no heap memory.
#[derive(Debug, Clone, Copy)]
pub struct MagneticSnap1D {
    raw: f64,
    zoom: f64,
    tolerance_px: f64,
    epsilon: f64,
    range: Option<[f64; 2]>,
    min_distance: f64,
    buckets: [(u8, f64, f64); MAX_BUCKETS],
    len: usize,
}

impl MagneticSnap1D {
    /// Starts at `raw` data units, with `zoom` logical pixels per data unit.
    /// Nonfinite inputs, nonpositive zoom or tolerance, and unrepresentable
    /// search intervals disable snapping and preserve `raw`.
    pub fn new(raw: f64, zoom: f64, tolerance_px: f64) -> Self {
        // Derive roundoff margin from the data coordinate's ULP projected into
        // pixels plus screen-space rounding, bounded strictly below the tolerance.
        let ulp_px = (raw.abs().next_up() - raw.abs()) * zoom;
        let max_eps = (tolerance_px * 0.125).min(0.25);
        let epsilon = if ulp_px.is_finite() && max_eps.is_finite() && max_eps > 0.0 {
            (4.0 * ulp_px)
                .max(8.0 * f64::EPSILON * tolerance_px.max(1.0))
                .min(max_eps)
        } else {
            0.0
        };
        let radius = (tolerance_px + epsilon) / zoom;
        let start = (raw - radius).next_down();
        let end = (raw + radius).next_up();
        let range = (raw.is_finite()
            && zoom.is_finite()
            && zoom > 0.0
            && tolerance_px.is_finite()
            && tolerance_px > 0.0
            && (end - start).is_finite())
        .then_some([start, end]);
        Self {
            raw,
            zoom,
            tolerance_px,
            epsilon,
            range,
            min_distance: f64::INFINITY,
            buckets: [(0, f64::INFINITY, 0.0); MAX_BUCKETS],
            len: 0,
        }
    }

    /// Inclusive, outward-rounded data bounds for querying a spatial index.
    /// The final distance test still runs in pixels. `None` disables the search.
    pub fn search_range(&self) -> Option<[f64; 2]> {
        self.range
    }

    /// Considers one target in data units. Nonfinite targets are ignored.
    pub fn consider(&mut self, candidate: f64, priority: u8) {
        self.consider_if(candidate, priority, || true);
    }

    /// Checks domain constraints only when the candidate could still win.
    /// A rejected candidate leaves the search unchanged.
    pub fn consider_if(&mut self, candidate: f64, priority: u8, allowed: impl FnOnce() -> bool) {
        let distance = (candidate - self.raw).abs() * self.zoom;
        if self.range.is_none()
            || !distance.is_finite()
            || distance > self.tolerance_px + self.epsilon
            || distance > self.min_distance + self.epsilon
        {
            return;
        }
        let existing = self.buckets[..self.len]
            .iter()
            .position(|&(rank, _, _)| rank == priority);
        if let Some(index) = existing {
            let (_, old_distance, old_target) = self.buckets[index];
            if distance
                .total_cmp(&old_distance)
                .then_with(|| candidate.total_cmp(&old_target))
                != std::cmp::Ordering::Less
            {
                return;
            }
        }
        if !allowed() {
            return;
        }
        if distance < self.min_distance {
            self.min_distance = distance;
        }
        if let Some(index) = existing {
            self.buckets[index] = (priority, distance, candidate);
        } else if self.len < MAX_BUCKETS {
            self.buckets[self.len] = (priority, distance, candidate);
            self.len += 1;
        } else if let Some((worst_index, _)) =
            self.buckets.iter().enumerate().max_by(|(_, a), (_, b)| {
                a.1.total_cmp(&b.1)
                    .then_with(|| a.0.cmp(&b.0))
                    .then_with(|| a.2.total_cmp(&b.2))
            })
        {
            let worst = self.buckets[worst_index];
            if distance
                .total_cmp(&worst.1)
                .then_with(|| priority.cmp(&worst.0))
                .then_with(|| candidate.total_cmp(&worst.2))
                == std::cmp::Ordering::Less
            {
                self.buckets[worst_index] = (priority, distance, candidate);
            }
        }
    }

    /// Returns the winning target, or the original coordinate when none qualified.
    pub fn finish(self) -> f64 {
        let limit = self.min_distance + self.epsilon;
        self.buckets[..self.len]
            .iter()
            .copied()
            .filter(|&(_, distance, _)| distance <= limit)
            .min_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.total_cmp(&b.1))
                    .then_with(|| a.2.total_cmp(&b.2))
            })
            .map_or(self.raw, |(_, _, target)| target)
    }
}
