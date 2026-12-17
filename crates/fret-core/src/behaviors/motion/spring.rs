/// One damped harmonic oscillator. Velocity is expressed in units per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState {
    /// Current sampled position.
    pub pos: f32,
    /// Current signed velocity in position units per second.
    pub vel: f32,
    /// Equilibrium position used on the next time step.
    pub target: f32,
}

impl SpringState {
    /// Creates an oscillator with zero initial velocity and the supplied equilibrium.
    pub const fn new(pos: f32, target: f32) -> Self {
        Self {
            pos,
            vel: 0.0,
            target,
        }
    }

    /// Evolves the oscillator by `seconds`. `response` is the undamped period in seconds.
    pub fn advance(&mut self, seconds: f32, response: f32, damping: f32) {
        if !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        let Some(spring) = Oscillator::new(response, damping) else {
            *self = Self::new(self.target, self.target);
            return;
        };
        (self.pos, self.vel) = spring.position(self.pos, self.target, self.vel, f64::from(seconds));
    }

    pub(crate) fn settled(self) -> bool {
        (self.pos - self.target).abs() <= Epsilon::VALUE.position as f32
            && self.vel.abs() <= Epsilon::VALUE.velocity as f32
    }

    pub(crate) fn critical_offset(
        frequency: f64,
        offset: f64,
        velocity: f64,
        time: f64,
    ) -> (f64, f64) {
        Self::critical_offset_with_damping(frequency, 1.0, offset, velocity, time)
    }

    pub(crate) fn critical_offset_with_damping(
        frequency: f64,
        damping: f64,
        offset: f64,
        velocity: f64,
        time: f64,
    ) -> (f64, f64) {
        Oscillator { frequency, damping }.offset(offset, velocity, time)
    }
}

const DRAG_DEFAULT_RESPONSE: f32 = 0.25;
const DRAG_DEFAULT_DAMPING: f32 = 1.0;
const DRAG_DEFAULT_MAX_VELOCITY: f32 = 2400.0;
const DRAG_DEFAULT_VELOCITY_SMOOTHING: f32 = 0.72;
const DRAG_DEFAULT_STALL_TIMEOUT: f32 = 0.1;
const DRAG_MAX_SAMPLE_SECONDS: f32 = 0.25;

/// Configuration for a pointer-tracking drag spring.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragSpringConfig {
    /// Undamped spring period in seconds.
    pub response: f32,
    /// Damping ratio relative to critical damping.
    pub damping: f32,
    /// Maximum estimated release velocity in position units per second.
    pub max_velocity: f32,
    /// Exponential smoothing alpha applied to sampled pointer velocity.
    pub velocity_smoothing: f32,
    /// Stationary duration before sampled velocity decays toward zero.
    pub stall_timeout_seconds: f32,
}

impl Default for DragSpringConfig {
    fn default() -> Self {
        Self {
            response: DRAG_DEFAULT_RESPONSE,
            damping: DRAG_DEFAULT_DAMPING,
            max_velocity: DRAG_DEFAULT_MAX_VELOCITY,
            velocity_smoothing: DRAG_DEFAULT_VELOCITY_SMOOTHING,
            stall_timeout_seconds: DRAG_DEFAULT_STALL_TIMEOUT,
        }
    }
}

impl DragSpringConfig {
    /// Replaces invalid values and clamps each parameter to its safe domain.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        Self {
            response: finite_positive_or(self.response, defaults.response),
            damping: finite_positive_or(self.damping, defaults.damping),
            max_velocity: finite_nonnegative_or(self.max_velocity, defaults.max_velocity),
            velocity_smoothing: if self.velocity_smoothing.is_nan() {
                defaults.velocity_smoothing
            } else {
                self.velocity_smoothing.clamp(0.0, 1.0)
            },
            stall_timeout_seconds: finite_nonnegative_or(
                self.stall_timeout_seconds,
                defaults.stall_timeout_seconds,
            ),
        }
    }
}

fn finite_positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_nan() {
        fallback
    } else {
        value.clamp(0.0001, f32::MAX)
    }
}

fn finite_nonnegative_or(value: f32, fallback: f32) -> f32 {
    if value.is_nan() {
        fallback
    } else {
        value.clamp(0.0, f32::MAX)
    }
}

fn clamp_velocity(velocity: f32, max_velocity: f32) -> f32 {
    if velocity.is_finite() {
        velocity.clamp(-max_velocity, max_velocity)
    } else {
        0.0
    }
}

fn stationary_decay(elapsed: &mut f32, dt: f32, timeout: f32) -> f32 {
    let previous = *elapsed;
    *elapsed += dt;
    if timeout == 0.0 || *elapsed >= 9.0 * timeout {
        // Discard the residual after eight decay time constants.
        return 0.0;
    }
    let decay_seconds = (*elapsed - previous.max(timeout)).max(0.0);
    (-decay_seconds / timeout).exp()
}

fn clamp_velocity_2d(velocity: [f64; 2], max_velocity: f32) -> [f32; 2] {
    let magnitude = velocity[0].hypot(velocity[1]);
    let limit = f64::from(max_velocity);
    let scale = if magnitude > limit {
        limit / magnitude
    } else {
        1.0
    };
    let rounded = velocity.map(|value| (value * scale) as f32);
    // Rounding both components outward can put the stored vector outside the circle.
    if f64::from(rounded[0]).hypot(f64::from(rounded[1])) > limit {
        return rounded.map(|value| value.abs().next_down().max(0.0).copysign(value));
    }
    rounded
}

/// A scalar spring that follows a pointer directly while dragging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragSpring {
    spring: SpringState,
    config: DragSpringConfig,
    travel: bool,
    pointer: Option<f32>,
    stationary_seconds: f32,
    sampled_velocity: f32,
}

impl Default for DragSpring {
    fn default() -> Self {
        Self::new(0.0, DragSpringConfig::default())
    }
}

impl DragSpring {
    /// Creates a drag spring at the supplied position.
    pub fn new(position: f32, config: DragSpringConfig) -> Self {
        let position = if position.is_finite() { position } else { 0.0 };
        Self {
            spring: SpringState::new(position, position),
            config: config.sanitized(),
            travel: false,
            pointer: Some(position),
            stationary_seconds: 0.0,
            sampled_velocity: 0.0,
        }
    }

    /// Returns the current position.
    pub const fn position(self) -> f32 {
        self.spring.pos
    }

    /// Returns the current velocity.
    pub const fn velocity(self) -> f32 {
        self.spring.vel
    }

    /// Returns the current target.
    pub const fn target(self) -> f32 {
        self.spring.target
    }

    /// Returns whether the spring is traveling toward a released target.
    pub const fn travel(self) -> bool {
        self.travel
    }

    /// Returns the sanitized configuration.
    pub const fn config(self) -> DragSpringConfig {
        self.config
    }

    /// Selects direct pointer tracking or spring travel.
    pub fn with_travel(mut self, travel: bool) -> Self {
        self.set_travel(travel);
        self
    }

    /// Selects direct pointer tracking or spring travel in place.
    pub fn set_travel(&mut self, travel: bool) {
        self.travel = travel;
        if !travel {
            self.spring.target = self.spring.pos;
        }
    }

    /// Interrupts an in-flight spring and begins a drag from the current position.
    pub fn begin_drag(&mut self) {
        self.travel = false;
        self.spring.target = self.spring.pos;
        self.spring.vel = 0.0;
        self.sampled_velocity = 0.0;
        self.pointer = Some(self.spring.pos);
        self.stationary_seconds = 0.0;
    }

    /// Interrupts an in-flight spring and uses the pointer position as its baseline.
    pub fn begin_drag_at(&mut self, position: f32) {
        self.begin_drag();
        if position.is_finite() {
            self.pointer = Some(position);
        }
    }

    /// Tracks a pointer sample without trailing lag while dragging.
    pub fn track(&mut self, position: f32, dt: f32) {
        if !position.is_finite() {
            return;
        }
        if let Some(previous) = self.pointer
            && dt.is_finite()
            && dt > 0.0
        {
            let delta = position - previous;
            if delta == 0.0 {
                self.sampled_velocity *= stationary_decay(
                    &mut self.stationary_seconds,
                    dt,
                    self.config.stall_timeout_seconds,
                );
            } else {
                self.stationary_seconds = 0.0;
                if dt <= DRAG_MAX_SAMPLE_SECONDS && delta.is_finite() {
                    let raw = clamp_velocity(delta / dt, self.config.max_velocity);
                    let alpha = self.config.velocity_smoothing;
                    self.sampled_velocity = clamp_velocity(
                        self.sampled_velocity + (raw - self.sampled_velocity) * alpha,
                        self.config.max_velocity,
                    );
                }
            }
        }
        self.pointer = Some(position);
        if !self.travel {
            self.spring.pos = position;
            self.spring.target = position;
            self.spring.vel = self.sampled_velocity;
        }
    }

    /// Releases the pointer toward a target while preserving sampled velocity.
    pub fn release(&mut self, target: f32) {
        self.spring.target = if target.is_finite() {
            target
        } else {
            self.spring.pos
        };
        self.spring.vel = self.sampled_velocity;
        self.travel = true;
    }

    /// Advances the released spring and returns whether it has settled.
    pub fn advance(&mut self, dt: f32) -> bool {
        if self.travel {
            self.spring
                .advance(dt, self.config.response, self.config.damping);
            if self.spring.settled() {
                self.spring = SpringState::new(self.spring.target, self.spring.target);
            }
        }
        self.settled()
    }

    /// Reports whether the current spring is within its position and velocity tolerances.
    pub fn settled(self) -> bool {
        self.spring.settled()
    }
}

/// A two-dimensional pointer-tracking drag spring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragSpring2D {
    springs: [SpringState; 2],
    config: DragSpringConfig,
    travel: bool,
    pointer: Option<[f32; 2]>,
    stationary_seconds: f32,
    sampled_velocity: [f32; 2],
}

impl Default for DragSpring2D {
    fn default() -> Self {
        Self::new([0.0; 2], DragSpringConfig::default())
    }
}

impl DragSpring2D {
    /// Creates a two-dimensional drag spring at the supplied position.
    pub fn new(position: [f32; 2], config: DragSpringConfig) -> Self {
        let position = position.map(|value| if value.is_finite() { value } else { 0.0 });
        Self {
            springs: position.map(|value| SpringState::new(value, value)),
            config: config.sanitized(),
            travel: false,
            pointer: Some(position),
            stationary_seconds: 0.0,
            sampled_velocity: [0.0; 2],
        }
    }

    /// Returns the current position.
    pub const fn position(self) -> [f32; 2] {
        [self.springs[0].pos, self.springs[1].pos]
    }

    /// Returns the current velocity.
    pub const fn velocity(self) -> [f32; 2] {
        [self.springs[0].vel, self.springs[1].vel]
    }

    /// Returns the current target.
    pub const fn target(self) -> [f32; 2] {
        [self.springs[0].target, self.springs[1].target]
    }

    /// Returns whether the spring is traveling toward a released target.
    pub const fn travel(self) -> bool {
        self.travel
    }

    /// Selects direct pointer tracking or spring travel.
    pub fn with_travel(mut self, travel: bool) -> Self {
        self.set_travel(travel);
        self
    }

    /// Selects direct pointer tracking or spring travel in place.
    pub fn set_travel(&mut self, travel: bool) {
        self.travel = travel;
        if !travel {
            let position = self.position();
            for (spring, value) in self.springs.iter_mut().zip(position) {
                spring.target = value;
            }
        }
    }

    /// Interrupts an in-flight spring and begins a drag from the current position.
    pub fn begin_drag(&mut self) {
        self.travel = false;
        let position = self.position();
        for (spring, value) in self.springs.iter_mut().zip(position) {
            spring.target = value;
            spring.vel = 0.0;
        }
        self.sampled_velocity = [0.0; 2];
        self.pointer = Some(position);
        self.stationary_seconds = 0.0;
    }

    /// Interrupts an in-flight spring and uses the pointer position as its baseline.
    pub fn begin_drag_at(&mut self, position: [f32; 2]) {
        self.begin_drag();
        if position.into_iter().all(f32::is_finite) {
            self.pointer = Some(position);
        }
    }

    /// Tracks a pointer sample without trailing lag while dragging.
    pub fn track(&mut self, position: [f32; 2], dt: f32) {
        if !position.into_iter().all(f32::is_finite) {
            return;
        }
        if let Some(previous) = self.pointer
            && dt.is_finite()
            && dt > 0.0
        {
            if position == previous {
                let decay = stationary_decay(
                    &mut self.stationary_seconds,
                    dt,
                    self.config.stall_timeout_seconds,
                );
                self.sampled_velocity = self.sampled_velocity.map(|velocity| velocity * decay);
            } else {
                self.stationary_seconds = 0.0;
                if dt <= DRAG_MAX_SAMPLE_SECONDS {
                    let alpha = f64::from(self.config.velocity_smoothing);
                    let velocity = std::array::from_fn(|axis| {
                        let delta = f64::from(position[axis]) - f64::from(previous[axis]);
                        let raw = delta / f64::from(dt);
                        let sampled = f64::from(self.sampled_velocity[axis]);
                        sampled * (1.0 - alpha) + raw * alpha
                    });
                    self.sampled_velocity = clamp_velocity_2d(velocity, self.config.max_velocity);
                }
            }
        }
        self.pointer = Some(position);
        if !self.travel {
            for (spring, value) in self.springs.iter_mut().zip(position) {
                spring.pos = value;
                spring.target = value;
            }
            for (spring, velocity) in self.springs.iter_mut().zip(self.sampled_velocity) {
                spring.vel = velocity;
            }
        }
    }

    /// Releases the pointer toward a target while preserving sampled velocity.
    pub fn release(&mut self, target: [f32; 2]) {
        let position = self.position();
        let target = [
            if target[0].is_finite() {
                target[0]
            } else {
                position[0]
            },
            if target[1].is_finite() {
                target[1]
            } else {
                position[1]
            },
        ];
        for (spring, value) in self.springs.iter_mut().zip(target) {
            spring.target = value;
        }
        for (spring, velocity) in self.springs.iter_mut().zip(self.sampled_velocity) {
            spring.vel = velocity;
        }
        self.travel = true;
    }

    /// Advances the released spring and returns whether it has settled.
    pub fn advance(&mut self, dt: f32) -> bool {
        if self.travel {
            for spring in &mut self.springs {
                spring.advance(dt, self.config.response, self.config.damping);
            }
            if self.settled() {
                let target = self.target();
                for (spring, value) in self.springs.iter_mut().zip(target) {
                    *spring = SpringState::new(value, value);
                }
            }
        }
        self.settled()
    }

    /// Reports whether both axes are within their position and velocity tolerances.
    pub fn settled(self) -> bool {
        self.springs.into_iter().all(SpringState::settled)
    }
}

/// Applies a bounded, odd-symmetric resistance curve to an overscroll offset.
pub fn rubber_band(offset: f32, limit: f32, stiffness: f32) -> f32 {
    if offset == 0.0 {
        return 0.0;
    }
    if offset.is_nan()
        || !limit.is_finite()
        || limit <= 0.0
        || stiffness.is_nan()
        || stiffness <= 0.0
    {
        return 0.0;
    }
    let magnitude = if offset.is_infinite() || stiffness.is_infinite() {
        f64::INFINITY
    } else {
        f64::from(offset.abs()) * f64::from(stiffness)
    };
    let ratio = if magnitude.is_finite() {
        magnitude / (1.0 + magnitude)
    } else {
        1.0
    };
    let bound = f32::from_bits(limit.to_bits().saturating_sub(1));
    (f64::from(limit) * ratio).min(f64::from(bound)) as f32 * offset.signum()
}

/// Position and velocity envelopes in the units of the property being animated.
#[derive(Debug, Clone, Copy)]
pub(super) struct Epsilon {
    position: f64,
    velocity: f64,
}

impl Epsilon {
    pub(super) fn position_only(position: f64) -> Self {
        Self {
            position,
            velocity: f64::INFINITY,
        }
    }

    pub(super) const PIXELS: Self = Self {
        position: 1.0 / 256.0,
        velocity: 0.04,
    };
    pub(super) const COLOR: Self = Self {
        position: 1.0 / 4096.0,
        velocity: 0.0025,
    };
    pub(super) const TRANSFORM: Self = Self {
        position: 0.00001,
        velocity: 0.0001,
    };
    pub(super) const VALUE: Self = Self {
        position: 0.0001,
        velocity: 0.001,
    };
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Oscillator {
    frequency: f64,
    damping: f64,
}

impl Oscillator {
    pub(super) fn new(response: f32, damping: f32) -> Option<Self> {
        (response.is_finite() && response > 0.0 && damping.is_finite() && damping > 0.0).then(
            || Self {
                frequency: std::f64::consts::TAU / f64::from(response).max(0.0001),
                damping: f64::from(damping),
            },
        )
    }

    pub(super) fn position(
        self,
        from: f32,
        target: f32,
        velocity: f32,
        elapsed: f64,
    ) -> (f32, f32) {
        let (offset, velocity) = self.offset(
            f64::from(from) - f64::from(target),
            f64::from(velocity),
            elapsed,
        );
        let position = (f64::from(target) + offset) as f32;
        let velocity = velocity as f32;
        if position.is_finite() && velocity.is_finite() {
            (position, velocity)
        } else {
            (target, 0.0)
        }
    }

    fn offset(self, offset: f64, velocity: f64, elapsed: f64) -> (f64, f64) {
        if elapsed == 0.0 {
            return (offset, velocity);
        }
        let time = elapsed * self.frequency;
        let v = velocity / self.frequency;
        let z = self.damping;
        let (offset, v) = if z < 1.0 {
            let rate = (1.0 - z * z).sqrt();
            let (sin, cos) = (rate * time).sin_cos();
            let decay = (-z * time).exp();
            (
                (offset * cos + (v + z * offset) * sin / rate) * decay,
                (v * cos - (offset + z * v) * sin / rate) * decay,
            )
        } else if z == 1.0 {
            let slope = v + offset;
            let decay = (-time).exp();
            ((offset + slope * time) * decay, (v - slope * time) * decay)
        } else {
            let (slow, fast, a, b) = self.roots(offset, v);
            let a = a * (slow * time).exp();
            let b = b * (fast * time).exp();
            (a + b, slow * a + fast * b)
        };
        (offset, v * self.frequency)
    }

    fn roots(self, x: f64, v: f64) -> (f64, f64, f64, f64) {
        let z = self.damping;
        let fast = -(z + (z * z - 1.0).sqrt());
        let slow = fast.recip();
        let a = (v - fast * x) / (slow - fast);
        (slow, fast, a, x - a)
    }

    // Find the first time both monotone envelopes stay within tolerance. A crossing
    // of the target by an underdamped spring is insufficient to retire it.
    pub(super) fn end_time(self, from: f32, to: f32, velocity: f32, eps: Epsilon) -> f64 {
        if ![from, to, velocity].into_iter().all(f32::is_finite) {
            return f64::INFINITY;
        }
        let x = f64::from(from) - f64::from(to);
        let v = f64::from(velocity) / self.frequency;
        let speed = eps.velocity / self.frequency;
        let z = self.damping;
        let end = if z < 1.0 {
            let rate = (1.0 - z * z).sqrt();
            let position = x.hypot((v + z * x) / rate);
            let velocity = v.hypot((x + z * v) / rate);
            let ratio = (position / eps.position).max(velocity / speed);
            if ratio <= 1.0 { 0.0 } else { ratio.ln() / z }
        } else if z == 1.0 {
            let slope = (v + x).abs();
            settle_time(|t| {
                let decay = (-t).exp();
                let tail = t.max(1.0);
                let linear = slope * tail * (-tail).exp();
                x.abs() * decay + linear <= eps.position && v.abs() * decay + linear <= speed
            })
        } else {
            let (slow, fast, a, b) = self.roots(x, v);
            settle_time(|t| {
                let a = a.abs() * (slow * t).exp();
                let b = b.abs() * (fast * t).exp();
                a + b <= eps.position && -slow * a - fast * b <= speed
            })
        };
        end / self.frequency
    }
}

fn settle_time(within: impl Fn(f64) -> bool) -> f64 {
    if within(0.0) {
        return 0.0;
    }
    let (mut lower, mut upper) = (0.0_f64, 1.0_f64);
    // Even the slow root for f32::MAX damping fits in this range. If no
    // envelope can be proved, callers must not use this as a settled time.
    for _ in 0..144 {
        if within(upper) {
            for _ in 0..24 {
                let middle = lower.midpoint(upper);
                if within(middle) {
                    upper = middle;
                } else {
                    lower = middle;
                }
            }
            return upper;
        }
        lower = upper;
        upper *= 2.0;
    }
    f64::INFINITY
}

#[cfg(test)]
mod tests {
    fn config() -> super::DragSpringConfig {
        super::DragSpringConfig {
            velocity_smoothing: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn drag_tracking_has_zero_lag_and_hands_off_velocity() {
        let mut spring = super::DragSpring::new(0.0, config());
        spring.track(10.0, 0.1);
        assert_eq!(spring.position(), 10.0);
        assert_eq!(spring.target(), 10.0);
        assert_eq!(spring.velocity(), 100.0);
        spring.release(20.0);
        assert_eq!(spring.velocity(), 100.0);
        let _ = spring.advance(0.01);
        assert!(spring.position() > 10.0);
    }

    #[test]
    fn regrabbing_interrupts_without_teleporting() {
        let mut spring = super::DragSpring::new(0.0, config());
        spring.release(100.0);
        spring.advance(0.02);
        let before = spring.position();
        spring.begin_drag_at(500.0);
        assert_eq!(spring.position(), before);
        spring.track(501.0, 0.01);
        assert_eq!(spring.position(), 501.0);
    }

    #[test]
    fn stationary_pointer_decays_release_velocity() {
        let mut spring = super::DragSpring::new(0.0, config());
        spring.track(10.0, 0.1);
        let moving = spring.velocity();
        for _ in 0..8 {
            spring.track(10.0, 0.02);
        }
        assert!(spring.velocity().abs() < moving.abs());
    }

    #[test]
    fn stationary_decay_counts_only_time_past_timeout_and_accepts_long_stalls() {
        let sample = |steps: &[f32]| {
            let mut scalar = super::DragSpring::new(0.0, config());
            let mut planar = super::DragSpring2D::new([0.0; 2], config());
            scalar.track(10.0, 0.1);
            planar.track([10.0, -20.0], 0.1);
            for &dt in steps {
                scalar.track(10.0, dt);
                planar.track([10.0, -20.0], dt);
            }
            scalar.release(0.0);
            planar.release([0.0; 2]);
            let [x, y] = planar.velocity();
            [scalar.velocity(), x, y]
        };
        assert_eq!(sample(&[0.09]), [100.0, 100.0, -200.0]);
        for (once, split) in sample(&[0.2]).into_iter().zip(sample(&[0.09, 0.11])) {
            assert!((once - split).abs() < 0.0001);
            assert!(once.abs() > 0.0 && once.abs() < 100.0);
        }
        assert_eq!(sample(&[1.0]), [0.0; 3]);
        assert_eq!(sample(&[0.2; 5]), [0.0; 3]);
    }

    #[test]
    fn invalid_samples_and_time_do_not_poison_state() {
        let mut spring = super::DragSpring::new(0.0, config());
        spring.track(f32::NAN, 0.1);
        spring.track(10.0, 0.0);
        spring.track(20.0, f32::INFINITY);
        spring.track(30.0, 1.0);
        assert!(spring.position().is_finite());
        assert!(spring.velocity().is_finite());
        spring.release(f32::INFINITY);
        spring.advance(0.01);
        assert!(spring.position().is_finite());
    }

    #[test]
    fn two_dimensional_velocity_is_radially_clamped() {
        for (point, ratio) in [
            ([1000.0, 1000.0], 1.0),
            ([1000.0, -250.0], -0.25),
            ([f32::MAX, f32::MAX / 2.0], 0.5),
        ] {
            let mut spring = super::DragSpring2D::new([0.0; 2], config());
            spring.track(point, 0.001);
            spring.release([0.0; 2]);
            let [x, y] = spring.velocity();
            let speed = x.hypot(y);
            assert!(speed <= config().max_velocity);
            assert!(config().max_velocity - speed < 0.001);
            assert!((y / x - ratio).abs() < 0.000001);
        }
    }

    #[test]
    fn rubber_band_is_bounded_symmetric_and_monotonic() {
        let values: Vec<_> = [0.0, 1.0, 2.0, 10.0, 1000.0]
            .into_iter()
            .map(|offset| super::rubber_band(offset, 20.0, 0.5))
            .collect();
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(values.iter().all(|value| value.abs() < 20.0));
        assert_eq!(super::rubber_band(0.0, 20.0, 0.5), 0.0);
        for offset in [1.0, 2.0, 10.0] {
            assert_eq!(
                super::rubber_band(-offset, 20.0, 0.5),
                -super::rubber_band(offset, 20.0, 0.5)
            );
        }
        assert!(super::rubber_band(10.0, 20.0, 1.0) > super::rubber_band(10.0, 20.0, 0.5));
    }

    #[test]
    fn drag_config_sanitization_is_safe_and_monotonic() {
        let invalid = super::DragSpringConfig {
            response: -1.0,
            damping: f32::NAN,
            max_velocity: -1.0,
            velocity_smoothing: 2.0,
            stall_timeout_seconds: f32::INFINITY,
        }
        .sanitized();
        assert!(invalid.response > 0.0 && invalid.damping > 0.0);
        assert!(invalid.max_velocity >= 0.0 && invalid.velocity_smoothing <= 1.0);
        let low = super::DragSpringConfig {
            max_velocity: 10.0,
            ..Default::default()
        }
        .sanitized();
        let high = super::DragSpringConfig {
            max_velocity: 20.0,
            ..Default::default()
        }
        .sanitized();
        assert!(high.max_velocity >= low.max_velocity);
    }

    #[test]
    fn nonpositive_damping_settles_a_direct_oscillator() {
        for damping in [0.0, -0.0, -0.2] {
            assert!(super::Oscillator::new(0.5, damping).is_none());
            let mut spring = super::SpringState::new(10.0, 20.0);
            spring.vel = 100.0;
            spring.advance(0.016, 0.5, damping);
            assert_eq!(spring, super::SpringState::new(20.0, 20.0));
            assert!(spring.settled());
        }
    }

    #[test]
    fn an_unprovable_envelope_has_a_bounded_search() {
        let probes = std::cell::Cell::new(0);
        let time = super::settle_time(|_| {
            probes.set(probes.get() + 1);
            false
        });
        assert_eq!(time, f64::INFINITY);
        assert_eq!(probes.get(), 145);
    }
}
