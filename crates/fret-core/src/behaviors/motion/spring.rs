const MOTION_MIN_DURATION: f64 = 0.01;
const MOTION_MAX_DURATION: f64 = 10.0;
const MOTION_MIN_DAMPING: f64 = 0.05;
const MOTION_VISUAL_DURATION_FACTOR: f64 = 1.2;
const MOTION_ROOT_ITERATIONS: usize = 40;
const MIN_SPRING_RESPONSE: f32 = 0.0001;
const MIN_SPRING_RESPONSE_F64: f64 = 0.0001;

/// Apple UIScrollView / iOS rubber-band resistance constant (`c = 0.55`).
pub const IOS_RUBBER_BAND_CONSTANT: f32 = 0.55;

/// `@use-gesture` default rubber-band resistance constant (`c = 0.15`).
pub const USE_GESTURE_RUBBER_BAND_CONSTANT: f32 = 0.15;

/// Converts Motion / SwiftUI `bounce` into a damping ratio `zeta`.
/// `bounce == 0.0` is critically damped (`1.0`), `bounce > 0.0` is underdamped (`< 1.0`),
/// and `bounce < 0.0` is overdamped (`> 1.0`).
pub fn bounce_to_damping_ratio(bounce: f64) -> f64 {
    let bounce = if bounce.is_finite() { bounce } else { 0.0 };
    if bounce < 0.0 {
        1.0 / (1.0 + bounce).max(MOTION_MIN_DAMPING)
    } else {
        (1.0 - bounce).max(MOTION_MIN_DAMPING)
    }
}

/// Computes Motion's overdamped frequency scale factor so negative `bounce` changes
/// curve shape without delaying arrival time and stays C^0-continuous across `bounce == 0.0`.
pub fn overdamped_freq_scale(damping_ratio: f64, critical_freq_time: f64) -> f64 {
    if !damping_ratio.is_finite()
        || damping_ratio <= 1.0
        || !critical_freq_time.is_finite()
        || critical_freq_time <= 0.0
    {
        return 1.0;
    }
    let root = (damping_ratio - 1.0).sqrt() * (damping_ratio + 1.0).sqrt();
    let fast = damping_ratio + root;
    let slow = 1.0 / fast;
    if !(root.is_finite() && root > 0.0 && fast.is_finite() && slow.is_finite() && slow > 0.0) {
        return 1.0;
    }
    let c = (-critical_freq_time).exp() * (1.0 + critical_freq_time);
    if !(c.is_finite() && c > 0.0 && c < 1.0) {
        return 1.0;
    }
    let inv_two_root = 0.5 / root;
    let eval = |u: f64| -> (f64, f64) {
        let e_slow = (-slow * u).exp();
        let e_fast = (-fast * u).exp();
        let f = (fast * e_slow - slow * e_fast) * inv_two_root - c;
        let df = (e_fast - e_slow) * inv_two_root;
        (f, df)
    };
    // Exact asymptotic upper bound where the fast-decay term vanishes:
    // fast * e^(-slow * u_hi) = 2 * root * c  =>  h(u_hi) <= 0.
    let coeff = (2.0 * root / fast) * c;
    if !(coeff.is_finite() && coeff > 0.0 && coeff < 1.0) {
        return 1.0;
    }
    let u_hi = -coeff.ln() / slow;
    if !(u_hi.is_finite() && u_hi > 0.0) {
        return 1.0;
    }
    let mut lo = if eval(critical_freq_time).0 > 0.0 {
        critical_freq_time
    } else {
        0.0
    };
    let mut hi = u_hi.max(lo);
    let mut u = hi;
    let tol_f = 1e-12 * c.max(1e-12);
    for _ in 0..MOTION_ROOT_ITERATIONS {
        let (f, df) = eval(u);
        if !f.is_finite() {
            return 1.0;
        }
        if f > 0.0 {
            lo = lo.max(u);
        } else {
            hi = hi.min(u);
        }
        if f.abs() <= tol_f || (hi - lo) <= 1e-12 * hi.max(1.0) {
            break;
        }
        let next = if df.is_finite() && df.abs() > 1e-30 {
            u - f / df
        } else {
            f64::NAN
        };
        u = if next.is_finite() && next > lo && next < hi {
            next
        } else {
            lo.midpoint(hi)
        };
    }
    let (residual, _) = eval(u);
    let scale = u / critical_freq_time;
    if scale.is_finite()
        && scale >= 1.0 - 1e-9
        && (residual.abs() <= 1e-9 * c.max(1e-12) || (hi - lo) <= 1e-9 * hi.max(1.0))
    {
        scale.max(1.0)
    } else {
        1.0
    }
}

/// Perceptual or physics-derived spring parameters `(response, damping)` for Fret's oscillator.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSpec {
    /// Undamped period in seconds (`2 * pi / omega_0`).
    pub response: f32,
    /// Damping ratio relative to critical damping (`1.0` = critically damped).
    pub damping: f32,
}

impl Default for SpringSpec {
    fn default() -> Self {
        Self {
            response: 0.3,
            damping: 1.0,
        }
    }
}

impl SpringSpec {
    /// Creates a spring specification from undamped period `response` and damping ratio `damping`.
    pub const fn new(response: f32, damping: f32) -> Self {
        Self { response, damping }
    }

    /// Converts Motion / SwiftUI `(visual_duration, bounce)` into Fret `(response, damping)`.
    pub fn from_visual_duration_bounce(visual_duration: f32, bounce: f32) -> Self {
        let d_vis = if visual_duration.is_finite() {
            f64::from(visual_duration).clamp(MOTION_MIN_DURATION, MOTION_MAX_DURATION)
        } else {
            0.3
        };
        let damping = bounce_to_damping_ratio(f64::from(bounce));
        let critical_freq_time = std::f64::consts::TAU / MOTION_VISUAL_DURATION_FACTOR;
        let scale = overdamped_freq_scale(damping, critical_freq_time);
        let response = (d_vis * MOTION_VISUAL_DURATION_FACTOR) / scale;
        Self {
            response: (response as f32).clamp(MIN_SPRING_RESPONSE, f32::MAX),
            damping: (damping as f32).clamp(MOTION_MIN_DAMPING as f32, f32::MAX),
        }
    }

    /// Converts classic `(stiffness, damping, mass)` physics into Fret `(response, damping)`.
    /// Returns `None` when the implied undamped period falls outside the oscillator's
    /// representable range (`>= 0.0001s`) or any parameter is non-positive / non-finite.
    pub fn from_stiffness_damping_mass(stiffness: f32, damping: f32, mass: f32) -> Option<Self> {
        if !(stiffness.is_finite()
            && stiffness > 0.0
            && mass.is_finite()
            && mass > 0.0
            && damping.is_finite()
            && damping > 0.0)
        {
            return None;
        }
        let k = f64::from(stiffness);
        let c = f64::from(damping);
        let m = f64::from(mass);
        let omega0 = (k / m).sqrt();
        let response_f64 = std::f64::consts::TAU / omega0;
        let response = response_f64 as f32;
        let ratio = (c / (2.0 * (k * m).sqrt())) as f32;
        (response_f64.is_finite()
            && response_f64 >= MIN_SPRING_RESPONSE_F64
            && response.is_finite()
            && response >= MIN_SPRING_RESPONSE
            && ratio.is_finite()
            && ratio > 0.0)
            .then_some(Self {
                response,
                damping: ratio,
            })
    }

    /// Converts this spring specification into a [`super::Curve::Spring`].
    pub const fn to_curve(self) -> super::Curve {
        super::Curve::Spring {
            response: self.response,
            damping: self.damping,
        }
    }

    /// Converts this spring specification into a [`super::TransitionSpec`] with fallback duration.
    pub const fn to_transition(self, duration: f32) -> super::TransitionSpec {
        super::TransitionSpec {
            duration,
            curve: self.to_curve(),
        }
    }
}

/// One damped harmonic oscillator. Velocity is expressed in units per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState {
    pub(crate) pos: f32,
    pub(crate) vel: f32,
    pub(crate) target: f32,
}

impl SpringState {
    /// Current sampled position.
    pub const fn pos(&self) -> f32 {
        self.pos
    }

    /// Current signed velocity in position units per second.
    pub const fn vel(&self) -> f32 {
        self.vel
    }

    /// Equilibrium position used on the next time step.
    pub const fn target(&self) -> f32 {
        self.target
    }

    /// Sets the current position without changing velocity or target.
    #[must_use]
    pub const fn with_pos(mut self, pos: f32) -> Self {
        self.pos = pos;
        self
    }

    /// Sets the current velocity without changing position or target.
    #[must_use]
    pub const fn with_vel(mut self, vel: f32) -> Self {
        self.vel = vel;
        self
    }

    /// Sets the target.
    #[must_use]
    pub const fn with_target(mut self, target: f32) -> Self {
        self.target = target;
        self
    }

    /// Creates an oscillator with zero initial velocity and the supplied equilibrium.
    pub const fn new(pos: f32, target: f32) -> Self {
        Self {
            pos,
            vel: 0.0,
            target,
        }
    }

    /// Converts Motion / SwiftUI `(visual_duration, bounce)` into Fret `(response, damping)`.
    pub fn from_visual_duration(visual_duration: f32, bounce: f32) -> (f32, f32) {
        let spec = SpringSpec::from_visual_duration_bounce(visual_duration, bounce);
        (spec.response, spec.damping)
    }

    /// Converts classic `(stiffness, damping, mass)` physics into Fret `(response, damping)`.
    pub fn from_stiffness_damping_mass(
        stiffness: f32,
        damping: f32,
        mass: f32,
    ) -> Option<(f32, f32)> {
        SpringSpec::from_stiffness_damping_mass(stiffness, damping, mass)
            .map(|spec| (spec.response, spec.damping))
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
    /// Builds a drag spring config from perceptual `(visual_duration, bounce)`.
    pub fn from_visual_duration(visual_duration: f32, bounce: f32) -> Self {
        let spec = SpringSpec::from_visual_duration_bounce(visual_duration, bounce);
        Self {
            response: spec.response,
            damping: spec.damping,
            ..Self::default()
        }
        .sanitized()
    }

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
        value.clamp(MIN_SPRING_RESPONSE, f32::MAX)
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

    /// Starts an in-flight spring directly from an existing `(position, velocity)` state
    /// toward `target`, preserving finite analytical C^1 velocity verbatim without
    /// applying the external pointer `max_velocity` clamp.
    pub fn from_motion(
        position: f32,
        velocity: f32,
        target: f32,
        config: DragSpringConfig,
    ) -> Self {
        let config = config.sanitized();
        let pos = if position.is_finite() { position } else { 0.0 };
        let target = if target.is_finite() { target } else { pos };
        let vel = if velocity.is_finite() { velocity } else { 0.0 };
        Self {
            spring: SpringState { pos, vel, target },
            config,
            travel: true,
            pointer: None,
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

    /// Tracks a raw pointer sample clamped with rubber-band resistance outside `[min, max]`.
    pub fn track_bounded(&mut self, raw_position: f32, min: f32, max: f32, constant: f32, dt: f32) {
        let displayed = rubber_band_if_out_of_bounds(raw_position, min, max, constant);
        self.track(displayed, dt);
    }

    /// Aims the spring at a new `target` while preserving live position and velocity (C^1).
    /// When already traveling, preserves finite analytical velocity verbatim; when dragging,
    /// hands off the `max_velocity`-clamped pointer velocity estimate.
    pub fn retarget(&mut self, target: f32) {
        if !target.is_finite() {
            return;
        }
        if !self.travel {
            self.spring.vel = self.sampled_velocity;
            self.travel = true;
        } else if !self.spring.vel.is_finite() {
            self.spring.vel = 0.0;
        }
        self.spring.target = target;
    }

    /// Releases the pointer toward a target while preserving live analytical or sampled velocity.
    pub fn release(&mut self, target: f32) {
        self.spring.target = if target.is_finite() {
            target
        } else {
            self.spring.pos
        };
        if self.travel {
            if !self.spring.vel.is_finite() {
                self.spring.vel = 0.0;
            }
        } else {
            self.spring.vel = self.sampled_velocity;
            self.travel = true;
        }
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

    /// Starts an in-flight 2D spring directly from an existing `(position, velocity)` state
    /// toward `target`, preserving finite analytical C^1 velocity verbatim without
    /// applying the external pointer `max_velocity` clamp.
    pub fn from_motion(
        position: [f32; 2],
        velocity: [f32; 2],
        target: [f32; 2],
        config: DragSpringConfig,
    ) -> Self {
        let config = config.sanitized();
        let pos = position.map(|value| if value.is_finite() { value } else { 0.0 });
        let target: [f32; 2] = std::array::from_fn(|axis| {
            if target[axis].is_finite() {
                target[axis]
            } else {
                pos[axis]
            }
        });
        let vel = velocity.map(|value| if value.is_finite() { value } else { 0.0 });
        Self {
            springs: std::array::from_fn(|axis| SpringState {
                pos: pos[axis],
                vel: vel[axis],
                target: target[axis],
            }),
            config,
            travel: true,
            pointer: None,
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

    /// Tracks a raw 2D pointer sample clamped with rubber-band resistance outside `bounds`.
    pub fn track_bounded(
        &mut self,
        raw_position: [f32; 2],
        bounds: [[f32; 2]; 2],
        constants: [f32; 2],
        dt: f32,
    ) {
        let displayed = rubber_band_2d(bounds, raw_position, constants);
        self.track(displayed, dt);
    }

    /// Aims the 2D spring at a new `target` while preserving live position and velocity (C^1).
    pub fn retarget(&mut self, target: [f32; 2]) {
        let position = self.position();
        let target: [f32; 2] = std::array::from_fn(|axis| {
            if target[axis].is_finite() {
                target[axis]
            } else {
                position[axis]
            }
        });
        if !self.travel {
            for (spring, velocity) in self.springs.iter_mut().zip(self.sampled_velocity) {
                spring.vel = velocity;
            }
            self.travel = true;
        } else {
            for spring in &mut self.springs {
                if !spring.vel.is_finite() {
                    spring.vel = 0.0;
                }
            }
        }
        for (spring, value) in self.springs.iter_mut().zip(target) {
            spring.target = value;
        }
    }

    /// Releases the pointer toward a target while preserving live analytical or sampled velocity.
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
        if self.travel {
            for spring in &mut self.springs {
                if !spring.vel.is_finite() {
                    spring.vel = 0.0;
                }
            }
        } else {
            for (spring, velocity) in self.springs.iter_mut().zip(self.sampled_velocity) {
                spring.vel = velocity;
            }
            self.travel = true;
        }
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

/// Exact analytic inverse of [`rubber_band`], recovering raw over-drag distance from a
/// displayed overscroll offset so mid-stretch re-grabs and resizes never jump.
/// Out-of-domain inputs (`|display_offset| >= limit`) clamp cleanly to the largest
/// representable output of [`rubber_band`].
pub fn rubber_band_inverse(display_offset: f32, limit: f32, stiffness: f32) -> f32 {
    if display_offset == 0.0
        || !display_offset.is_finite()
        || !limit.is_finite()
        || limit <= 0.0
        || !stiffness.is_finite()
        || stiffness <= 0.0
    {
        return 0.0;
    }
    let bound = f32::from_bits(limit.to_bits().saturating_sub(1));
    if bound <= 0.0 {
        return 0.0;
    }
    let limit_f64 = f64::from(limit);
    let abs_y = f64::from(display_offset.abs().min(bound));
    let raw = abs_y / (f64::from(stiffness) * (limit_f64 - abs_y));
    (raw.min(f64::from(f32::MAX)) as f32).copysign(display_offset)
}

/// Applies `@use-gesture`-parity rubber-band resistance outside `[min, max]`.
/// When `constant <= 0.0`, hard-clamps to `[min, max]`.
/// When `max - min` is zero or non-finite, falls back to `distance.powf(constant * 5.0)`.
pub fn rubber_band_if_out_of_bounds(position: f32, min: f32, max: f32, constant: f32) -> f32 {
    if !position.is_finite() || min.is_nan() || max.is_nan() || min > max {
        return position;
    }
    if !constant.is_finite() || constant <= 0.0 {
        return position.clamp(min, max);
    }
    let apply = |dist: f32, dim: f32| -> f32 {
        if dim == 0.0 || !dim.is_finite() {
            f64::from(dist).powf(f64::from(constant) * 5.0) as f32
        } else {
            rubber_band(dist, dim, constant / dim)
        }
    };
    let dim = max - min;
    if position < min {
        min - apply(min - position, dim)
    } else if position > max {
        max + apply(position - max, dim)
    } else {
        position
    }
}

/// Two-dimensional `@use-gesture` `computeRubberband` parity helper.
pub fn rubber_band_2d(bounds: [[f32; 2]; 2], position: [f32; 2], constants: [f32; 2]) -> [f32; 2] {
    [
        rubber_band_if_out_of_bounds(position[0], bounds[0][0], bounds[0][1], constants[0]),
        rubber_band_if_out_of_bounds(position[1], bounds[1][0], bounds[1][1], constants[1]),
    ]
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
        (response.is_finite()
            && response >= MIN_SPRING_RESPONSE
            && damping.is_finite()
            && damping > 0.0)
            .then(|| Self {
                frequency: std::f64::consts::TAU / f64::from(response),
                damping: f64::from(damping),
            })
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
