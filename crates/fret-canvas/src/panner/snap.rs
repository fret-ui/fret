/// Streaming nearest-target search with a screen-space tolerance on one data axis.
/// Distances tied within projection roundoff prefer lower priority numbers, then
/// smaller target coordinates. Candidates require no allocation or sorting.
#[derive(Debug, Clone, Copy)]
pub struct MagneticSnap1D {
    raw: f64,
    zoom: f64,
    tolerance_px: f64,
    epsilon: f64,
    range: Option<[f64; 2]>,
    best: Option<(f64, u8, f64)>,
}

impl MagneticSnap1D {
    /// Starts at `raw` data units, with `zoom` logical pixels per data unit.
    /// Nonfinite inputs, nonpositive zoom or tolerance, and unrepresentable
    /// search intervals disable snapping and preserve `raw`.
    pub fn new(raw: f64, zoom: f64, tolerance_px: f64) -> Self {
        // Allow a few ULPs in projected coordinates, capped well below a pixel.
        let epsilon =
            (8.0 * f64::EPSILON * (raw.abs() * zoom).max(tolerance_px).max(1.0)).min(1e-7);
        let radius = (tolerance_px + epsilon) / zoom;
        let start = (raw - radius).next_down();
        let end = (raw + radius).next_up();
        let range =
            (zoom.is_finite() && zoom > 0.0 && tolerance_px > 0.0 && (end - start).is_finite())
                .then_some([start, end]);
        Self {
            raw,
            zoom,
            tolerance_px,
            epsilon,
            range,
            best: None,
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

    /// Checks domain constraints only when the candidate could replace the current best.
    /// A rejected candidate leaves the search unchanged.
    pub fn consider_if(&mut self, candidate: f64, priority: u8, allowed: impl FnOnce() -> bool) {
        let distance = (candidate - self.raw).abs() * self.zoom;
        if self.range.is_none()
            || !distance.is_finite()
            || distance > self.tolerance_px + self.epsilon
        {
            return;
        }
        if let Some((old, rank, target)) = self.best
            && (distance > old + self.epsilon
                || ((distance - old).abs() <= self.epsilon
                    && (priority, candidate) >= (rank, target)))
        {
            return;
        }
        if allowed() {
            self.best = Some((distance, priority, candidate));
        }
    }

    /// Returns the winning target, or the original coordinate when none qualified.
    pub fn finish(self) -> f64 {
        self.best.map_or(self.raw, |(_, _, target)| target)
    }
}
