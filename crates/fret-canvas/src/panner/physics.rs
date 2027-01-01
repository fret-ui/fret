/// Physics tuning for inertial trackpad panning, glided discrete-wheel zoom, and pinch rubber-banding.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportPhysicsConfig {
    /// Log-zoom gain per logical pixel of discrete wheel travel (default `0.01`).
    pub wheel_zoom_sensitivity: f64,
    /// Log-zoom multiplier applied to trackpad pinch deltas (default `1.0`).
    pub pinch_sensitivity: f64,
    /// Critically damped spring frequency (rad/s) for discrete wheel zoom glide (default `24.0`).
    pub wheel_glide_response: f64,
    /// Critically damped spring frequency (rad/s) for out-of-bounds pinch zoom rebound (default `22.0`).
    pub zoom_rebound_response: f64,
    /// Exponential velocity decay rate (1/s) for inertial trackpad pan coasting (default `7.5`).
    pub pan_decay: f64,
    /// Stop threshold in logical pixels per second below which inertial pan parks (default `8.0`).
    pub pan_stop_speed: f64,
    /// Maximum rubber-band overshoot in log-zoom space past `[min_zoom, max_zoom]` (default `0.35`).
    /// Set to `0.0` for hard clamping during pinch gestures.
    pub zoom_rubber_band: f64,
    /// When `true`, animated wheel glides, zoom rebounds, and inertial coasting settle immediately.
    pub reduced_motion: bool,
}

impl Default for ViewportPhysicsConfig {
    fn default() -> Self {
        Self {
            wheel_zoom_sensitivity: 0.01,
            pinch_sensitivity: 1.0,
            wheel_glide_response: 24.0,
            zoom_rebound_response: 22.0,
            pan_decay: 7.5,
            pan_stop_speed: 8.0,
            zoom_rubber_band: 0.35,
            reduced_motion: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct VelocitySample {
    delta: [f64; 2],
    time_ns: u64,
}

/// Zero-allocation inline 8-sample ring buffer for extracting inertial pan velocity.
#[derive(Debug, Clone, Copy, Default)]
pub struct VelocityTracker {
    samples: [VelocitySample; 8],
    head: usize,
    len: usize,
}

impl VelocityTracker {
    const WINDOW_NS: u64 = 100_000_000;
    const MAX_SPEED: f64 = 4800.0;

    /// Records a logical-pixel displacement sample at monotonic `time_ns`.
    /// Duplicate timestamps coalesce into the latest slot; out-of-order timestamps reset the window.
    pub fn record(&mut self, delta: [f64; 2], time_ns: u64) {
        if !delta[0].is_finite() || !delta[1].is_finite() {
            return;
        }
        if self.len > 0 {
            let last_idx = (self.head + self.samples.len() - 1) % self.samples.len();
            let last = &mut self.samples[last_idx];
            if time_ns < last.time_ns {
                self.reset();
            } else if time_ns == last.time_ns {
                last.delta[0] += delta[0];
                last.delta[1] += delta[1];
                return;
            }
        }
        self.samples[self.head] = VelocitySample { delta, time_ns };
        self.head = (self.head + 1) % self.samples.len();
        self.len = (self.len + 1).min(self.samples.len());
    }

    /// Estimates logical-pixel velocity (px/s) over recent displacement intervals whose endpoints
    /// both fall inside the 100 ms window ending at `now_ns`.
    pub fn velocity(&self, now_ns: u64) -> [f64; 2] {
        if self.len < 2 {
            return [0.0; 2];
        }
        let newest_idx = (self.head + self.samples.len() - 1) % self.samples.len();
        let newest = self.samples[newest_idx];
        if now_ns < newest.time_ns || now_ns - newest.time_ns > Self::WINDOW_NS {
            return [0.0; 2];
        }
        let mut in_window = 0usize;
        let mut oldest_ns = newest.time_ns;
        for offset in 0..self.len {
            let idx = (self.head + self.samples.len() - 1 - offset) % self.samples.len();
            let sample = self.samples[idx];
            if now_ns - sample.time_ns > Self::WINDOW_NS {
                break;
            }
            oldest_ns = sample.time_ns;
            in_window += 1;
        }
        let span_ns = newest.time_ns.saturating_sub(oldest_ns);
        if in_window < 2 || span_ns < 100_000 {
            return [0.0; 2];
        }
        // Accumulate only intervals `[t_{i-1}, t_i]` whose both endpoints lie inside the window
        // (excluding the oldest in-window sample's delta, which occurred before `oldest_ns`).
        let mut total = [0.0_f64; 2];
        for offset in 0..(in_window - 1) {
            let idx = (self.head + self.samples.len() - 1 - offset) % self.samples.len();
            let sample = self.samples[idx];
            total[0] += sample.delta[0];
            total[1] += sample.delta[1];
        }
        let span_s = span_ns as f64 / 1e9;
        [
            (total[0] / span_s).clamp(-Self::MAX_SPEED, Self::MAX_SPEED),
            (total[1] / span_s).clamp(-Self::MAX_SPEED, Self::MAX_SPEED),
        ]
    }

    pub(super) fn has_samples(&self) -> bool {
        self.len != 0
    }

    /// Clears all recorded samples.
    pub fn reset(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

pub(super) fn critical_spring_step(omega: f64, x0: f64, v0: f64, dt: f64) -> (f64, f64) {
    let decay = (-omega * dt).exp();
    let c1 = x0;
    let c2 = v0 + omega * x0;
    let x = (c1 + c2 * dt) * decay;
    let v = (c2 - omega * (c1 + c2 * dt)) * decay;
    (x, v)
}
