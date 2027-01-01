use std::f32::consts::{FRAC_PI_2, PI, TAU};

use fret_render::Rect;

use super::{ParticleBlend, ParticleShape, add, finite, scale, sub};
use crate::{seconds, unit, unit_direction, valid_rect};

/// SplitMix64 generator with explicit seed and no ambient entropy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParticleRng(u64);

impl ParticleRng {
    /// Starts a repeatable particle sequence from the supplied state.
    pub const fn seed(seed: u64) -> Self {
        Self(seed)
    }

    /// Advances the generator and returns the next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    /// Uniform sample in `[0, 1]` from 24 random bits.
    pub fn unit_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / 16_777_215.0
    }

    /// Inclusive range. Endpoints may be given in either order.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        let (min, max) = (finite(min), finite(max));
        if min == max {
            return min;
        }
        lerp(min.min(max), min.max(max), self.unit_f32())
    }

    /// Uniform point on the circumference of the unit circle.
    pub fn unit_circle(&mut self) -> [f32; 2] {
        direction(TAU * self.unit_f32())
    }

    /// Uniform point by area inside the unit disc.
    pub fn unit_disc(&mut self) -> [f32; 2] {
        let radius = self.unit_f32().sqrt();
        scale(self.unit_circle(), radius)
    }

    /// Uniform point by area in an annulus. Radii may be given in either order.
    pub fn ring(&mut self, inner_radius: f32, outer_radius: f32) -> [f32; 2] {
        let inner = f64::from(seconds(inner_radius));
        let outer = f64::from(seconds(outer_radius));
        let t = f64::from(self.unit_f32());
        let [min, max] = [inner.min(outer), inner.max(outer)];
        let radius = ((1.0 - t) * min * min + t * max * max).sqrt() as f32;
        scale(self.unit_circle(), radius)
    }
}

/// Inclusive sampling interval whose endpoints may appear in either order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeF32 {
    /// Nominal lower endpoint in the sampled property's units.
    pub min: f32,
    /// Nominal upper endpoint in the sampled property's units.
    pub max: f32,
}

impl RangeF32 {
    /// Stores both endpoints for inclusive sampling.
    pub const fn new(min: f32, max: f32) -> Self {
        Self { min, max }
    }

    /// Creates a fixed sample by setting both endpoints to the same value.
    pub const fn constant(value: f32) -> Self {
        Self::new(value, value)
    }

    /// Draws uniformly between the endpoints using the supplied particle generator.
    pub fn sample(self, rng: &mut ParticleRng) -> f32 {
        rng.range_f32(self.min, self.max)
    }
}

/// Interpolation weight between adjacent particle keyframes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CurveEase {
    /// Advance proportionally to elapsed segment time.
    #[default]
    Linear,
    /// Accelerate quadratically from rest.
    EaseIn,
    /// Decelerate quadratically toward the next stop.
    EaseOut,
    /// Use a cubic transition with zero slope at both ends.
    SmoothStep,
}

impl CurveEase {
    /// Maps normalized segment time to an interpolation weight in the unit interval.
    pub fn apply(self, t: f32) -> f32 {
        let t = unit(finite(t));
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t,
            Self::EaseOut => t * (2.0 - t),
            Self::SmoothStep => t * t * (3.0 - 2.0 * t),
        }
    }
}

const CURVE_CAPACITY: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Keyframes<T> {
    stops: [(f32, T); CURVE_CAPACITY],
    len: u8,
    ease: CurveEase,
}

impl<T: Copy> Keyframes<T> {
    const fn constant(value: T) -> Self {
        Self {
            stops: [(0.0, value); CURVE_CAPACITY],
            len: 1,
            ease: CurveEase::Linear,
        }
    }

    fn new(stops: &[(f32, T)], ease: CurveEase, fallback: T) -> Self {
        let mut curve = Self {
            stops: [(0.0, fallback); CURVE_CAPACITY],
            len: 0,
            ease,
        };
        for &(time, value) in stops {
            curve.set_stop(time, value);
        }
        if curve.len == 0 {
            curve.len = 1;
        }
        curve
    }

    fn set_stop(&mut self, time: f32, value: T) -> bool {
        if !time.is_finite() {
            return false;
        }
        let time = time.clamp(0.0, 1.0);
        let len = usize::from(self.len);
        let index = self.stops[..len].partition_point(|&(at, _)| at < time);
        if index == len || self.stops[index].0 != time {
            if len == CURVE_CAPACITY {
                return false;
            }
            self.stops.copy_within(index..len, index + 1);
            self.len += 1;
        }
        self.stops[index] = (time, value);
        true
    }

    fn evaluate(&self, t: f32, interpolate: impl FnOnce(T, T, f32) -> T) -> T {
        let t = unit(finite(t));
        let stops = &self.stops[..usize::from(self.len)];
        let next = stops.partition_point(|&(at, _)| at <= t);
        match next {
            0 => stops[0].1,
            end if end == stops.len() => stops[end - 1].1,
            next => {
                let (start, from) = stops[next - 1];
                let (end, to) = stops[next];
                interpolate(from, to, self.ease.apply((t - start) / (end - start)))
            }
        }
    }
}

/// Up to eight inline scalar keyframes over a normalized lifetime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalarCurve(Keyframes<f32>);

impl ScalarCurve {
    /// Sorts finite stop times and keeps the first eight distinct times admitted.
    /// Later stops at the same time replace their values. Empty curves evaluate to one.
    pub fn new(stops: &[(f32, f32)], ease: CurveEase) -> Self {
        let mut curve = Keyframes::new(stops, ease, 1.0);
        for (_, value) in &mut curve.stops[..usize::from(curve.len)] {
            *value = finite(*value);
        }
        Self(curve)
    }

    /// Holds a single multiplier, substituting zero for nonfinite input.
    pub const fn constant(value: f32) -> Self {
        Self(Keyframes::constant(if value.is_finite() {
            value
        } else {
            0.0
        }))
    }

    /// Insert or replace a stop. Finite times are clamped to `[0, 1]`.
    pub fn set_stop(&mut self, time: f32, value: f32) -> bool {
        self.0.set_stop(time, finite(value))
    }

    /// Interpolates the scalar stops at normalized particle age.
    pub fn evaluate(&self, t: f32) -> f32 {
        self.0.evaluate(t, lerp)
    }
}

impl Default for ScalarCurve {
    fn default() -> Self {
        Self::constant(1.0)
    }
}

/// Up to eight inline keyframes of straight linear RGBA color over a normalized lifetime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorCurve(Keyframes<[f32; 4]>);

impl ColorCurve {
    /// Sorts finite stop times and keeps the first eight distinct times admitted.
    /// Later stops at the same time replace their colors. Empty curves evaluate to white.
    pub fn new(stops: &[(f32, [f32; 4])], ease: CurveEase) -> Self {
        let mut curve = Keyframes::new(stops, ease, [1.0; 4]);
        for (_, color) in &mut curve.stops[..usize::from(curve.len)] {
            *color = color.map(|channel| unit(finite(channel)));
        }
        Self(curve)
    }

    /// Holds one straight RGBA color with channels clamped to the unit interval.
    pub fn constant(color: [f32; 4]) -> Self {
        Self(Keyframes::constant(
            color.map(|channel| unit(finite(channel))),
        ))
    }

    /// Insert or replace a stop. Finite times are clamped to `[0, 1]`.
    pub fn set_stop(&mut self, time: f32, color: [f32; 4]) -> bool {
        self.0
            .set_stop(time, color.map(|channel| unit(finite(channel))))
    }

    /// Interpolates each straight RGBA channel at normalized particle age.
    pub fn evaluate(&self, t: f32) -> [f32; 4] {
        self.0.evaluate(t, |from, to, t| {
            std::array::from_fn(|axis| lerp(from[axis], to[axis], t))
        })
    }
}

impl Default for ColorCurve {
    fn default() -> Self {
        Self::constant([1.0; 4])
    }
}

/// Spawn locations in logical pixels. Circles and rings are sampled uniformly by area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EmitterShape {
    /// Spawn every particle at the supplied logical position.
    Point([f32; 2]),
    /// Distribute particles uniformly over a disc.
    Circle {
        /// Disc center in logical pixels.
        center: [f32; 2],
        /// Disc radius in logical pixels.
        radius: f32,
    },
    /// Distribute particles uniformly by area between two circles.
    Ring {
        /// Shared circle center in logical pixels.
        center: [f32; 2],
        /// Inner sampling distance in logical pixels.
        inner_radius: f32,
        /// Outer sampling distance in logical pixels.
        outer_radius: f32,
    },
    /// Sample along the perimeter of a logical rectangle.
    RectEdge(Rect),
    /// Sample across the interior of a logical rectangle.
    RectArea(Rect),
    /// Sample a position between two endpoints with a uniform interpolation weight.
    Line {
        /// First endpoint in logical pixels.
        start: [f32; 2],
        /// Second endpoint in logical pixels.
        end: [f32; 2],
    },
}

impl EmitterShape {
    fn origin(self) -> Option<[f32; 2]> {
        match self {
            Self::Point(center) | Self::Circle { center, .. } | Self::Ring { center, .. } => {
                Some(center)
            }
            Self::RectEdge(rect) | Self::RectArea(rect) => {
                valid_rect(rect).then_some([rect.x + rect.width * 0.5, rect.y + rect.height * 0.5])
            }
            Self::Line { start, end } => Some(std::array::from_fn(|axis| {
                lerp(start[axis], end[axis], 0.5)
            })),
        }
    }

    fn sample(self, rng: &mut ParticleRng) -> [f32; 2] {
        match self {
            Self::Point(point) => point,
            Self::Circle { center, radius } => add(center, scale(rng.unit_disc(), seconds(radius))),
            Self::Ring {
                center,
                inner_radius,
                outer_radius,
            } => add(center, rng.ring(inner_radius, outer_radius)),
            Self::RectEdge(rect) => rect_edge(rect, rng.unit_f32()),
            Self::RectArea(rect) => [
                rect.x + rect.width * rng.unit_f32(),
                rect.y + rect.height * rng.unit_f32(),
            ],
            Self::Line { start, end } => {
                let t = rng.unit_f32();
                std::array::from_fn(|axis| lerp(start[axis], end[axis], t))
            }
        }
    }
}

/// Declarative spawn configuration. Speed is in logical pixels per second and angles
/// are clockwise radians in Y-down coordinates. Size is width and aspect ratio is width / height.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EmitterConfig {
    /// Distribution of initial positions in surface-local coordinates.
    pub shape: EmitterShape,
    /// Range of lifetimes in seconds.
    pub lifetime: RangeF32,
    /// Initial speed range in logical pixels per second before radial motion.
    pub speed: RangeF32,
    /// Launch direction range in radians from the positive X axis.
    pub angle_rad: RangeF32,
    /// Additional outward speed relative to the emitter origin.
    pub radial_velocity: RangeF32,
    /// Base width range in logical pixels before lifetime scaling.
    pub size: RangeF32,
    /// Projected width divided by height.
    pub aspect_ratio: f32,
    /// Initial orientation range in radians.
    pub rotation_rad: RangeF32,
    /// Spin rate range in radians per second.
    pub angular_velocity_rad: RangeF32,
    /// Width multiplier sampled over normalized age.
    pub size_curve: ScalarCurve,
    /// Straight linear RGBA sampled over normalized age.
    pub color_curve: ColorCurve,
    /// Projected silhouette or atlas sequence for emitted particles.
    pub particle_shape: ParticleShape,
    /// Material compositing rule for emitted particles.
    pub blend: ParticleBlend,
    /// Rotate particles by their direction of travel in addition to their spin.
    pub align_to_velocity: bool,
    /// Host tag copied into each particle and its arrival event.
    pub user_data: u32,
}

impl Default for EmitterConfig {
    fn default() -> Self {
        Self {
            shape: EmitterShape::Point([0.0; 2]),
            lifetime: RangeF32::constant(0.5),
            speed: RangeF32::constant(0.0),
            angle_rad: RangeF32::new(0.0, TAU),
            radial_velocity: RangeF32::constant(0.0),
            size: RangeF32::constant(6.0),
            aspect_ratio: 1.0,
            rotation_rad: RangeF32::constant(0.0),
            angular_velocity_rad: RangeF32::constant(0.0),
            size_curve: ScalarCurve::default(),
            color_curve: ColorCurve::default(),
            particle_shape: ParticleShape::default(),
            blend: ParticleBlend::default(),
            align_to_velocity: false,
            user_data: 0,
        }
    }
}

impl EmitterConfig {
    /// Creates short-lived additive sparks aligned with their launch direction.
    pub fn spark_burst(origin: [f32; 2]) -> Self {
        Self {
            shape: EmitterShape::Point(origin),
            lifetime: RangeF32::new(0.22, 0.58),
            speed: RangeF32::new(75.0, 180.0),
            size: RangeF32::new(4.0, 10.0),
            aspect_ratio: 2.0,
            size_curve: ScalarCurve::new(&[(0.0, 1.0), (1.0, 0.2)], CurveEase::EaseIn),
            color_curve: ColorCurve::new(
                &[(0.0, [1.0, 0.82, 0.36, 1.0]), (1.0, [1.0, 0.22, 0.04, 0.0])],
                CurveEase::EaseIn,
            ),
            particle_shape: ParticleShape::Diamond,
            blend: ParticleBlend::Additive,
            align_to_velocity: true,
            ..Self::default()
        }
    }

    /// Warm coin burst for use with an attractor at the destination counter.
    pub fn coin_attract(origin: [f32; 2]) -> Self {
        Self {
            shape: EmitterShape::Circle {
                center: origin,
                radius: 4.0,
            },
            lifetime: RangeF32::new(0.9, 1.5),
            speed: RangeF32::new(18.0, 48.0),
            size: RangeF32::new(6.0, 11.0),
            color_curve: ColorCurve::new(
                &[
                    (0.0, [1.0, 0.85, 0.3, 1.0]),
                    (0.8, [1.0, 0.62, 0.13, 1.0]),
                    (1.0, [1.0, 0.62, 0.13, 0.0]),
                ],
                CurveEase::Linear,
            ),
            particle_shape: ParticleShape::HardDisc,
            ..Self::default()
        }
    }

    /// Creates spinning, upward-launched confetti quads that fade over time.
    pub fn soft_confetti(origin: [f32; 2]) -> Self {
        Self {
            shape: EmitterShape::Point(origin),
            lifetime: RangeF32::new(0.65, 1.35),
            speed: RangeF32::new(35.0, 105.0),
            angle_rad: RangeF32::new(-PI, 0.0),
            size: RangeF32::new(4.0, 8.0),
            aspect_ratio: 0.6,
            rotation_rad: RangeF32::new(-FRAC_PI_2, FRAC_PI_2),
            angular_velocity_rad: RangeF32::new(-5.0, 5.0),
            color_curve: ColorCurve::new(
                &[(0.0, [0.66, 0.84, 1.0, 1.0]), (1.0, [0.9, 0.57, 0.72, 0.0])],
                CurveEase::EaseIn,
            ),
            particle_shape: ParticleShape::Quad,
            ..Self::default()
        }
    }

    /// Creates an expanding additive glow with outward motion from a small disc.
    pub fn radial_glow(origin: [f32; 2]) -> Self {
        Self {
            shape: EmitterShape::Circle {
                center: origin,
                radius: 8.0,
            },
            lifetime: RangeF32::new(0.35, 0.7),
            radial_velocity: RangeF32::new(8.0, 26.0),
            size: RangeF32::new(15.0, 32.0),
            size_curve: ScalarCurve::new(&[(0.0, 0.6), (1.0, 1.4)], CurveEase::EaseOut),
            color_curve: ColorCurve::new(
                &[(0.0, [0.28, 0.64, 1.0, 0.8]), (1.0, [0.19, 0.32, 1.0, 0.0])],
                CurveEase::EaseOut,
            ),
            particle_shape: ParticleShape::Glow,
            blend: ParticleBlend::Additive,
            ..Self::default()
        }
    }

    pub(super) fn sample(&self, rng: &mut ParticleRng, flash: bool) -> Option<ParticleInit> {
        let Self {
            shape,
            lifetime,
            speed,
            angle_rad,
            radial_velocity,
            size,
            aspect_ratio,
            rotation_rad,
            angular_velocity_rad,
            size_curve,
            color_curve,
            particle_shape,
            blend,
            align_to_velocity,
            user_data,
        } = *self;
        let origin = shape.origin()?;
        let position = if flash { origin } else { shape.sample(rng) };
        let heading = direction(angle_rad.sample(rng));
        let outward = unit_direction(sub(position, origin)).unwrap_or(heading);
        let velocity = add(
            scale(heading, speed.sample(rng)),
            scale(outward, radial_velocity.sample(rng)),
        );
        Some(ParticleInit {
            position,
            velocity,
            lifetime: lifetime.sample(rng),
            size: size.sample(rng),
            aspect_ratio,
            rotation_rad: rotation_rad.sample(rng),
            angular_velocity_rad: angular_velocity_rad.sample(rng),
            size_curve,
            color_curve,
            particle_shape,
            blend,
            align_to_velocity,
            user_data,
        })
    }
}

/// Initial conditions returned by a custom spawn hook.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ParticleInit {
    /// Initial particle center in surface-local logical pixels.
    pub position: [f32; 2],
    /// Initial motion in logical pixels per second.
    pub velocity: [f32; 2],
    /// Requested duration in seconds before expiry.
    pub lifetime: f32,
    /// Initial base width in logical pixels before curve scaling.
    pub size: f32,
    /// Ratio of projected width to height.
    pub aspect_ratio: f32,
    /// Initial orientation offset in radians.
    pub rotation_rad: f32,
    /// Initial spin in radians per second.
    pub angular_velocity_rad: f32,
    /// Scale applied to the base width over normalized lifetime.
    pub size_curve: ScalarCurve,
    /// Straight linear RGBA evaluated over normalized lifetime.
    pub color_curve: ColorCurve,
    /// Silhouette or flipbook assigned at spawn.
    pub particle_shape: ParticleShape,
    /// Compositing rule assigned at spawn.
    pub blend: ParticleBlend,
    /// Include the velocity heading when projecting rotation.
    pub align_to_velocity: bool,
    /// Host-defined identifier returned on attraction field arrival.
    pub user_data: u32,
}

impl ParticleInit {
    /// Sets the initial center in surface-local logical pixels.
    #[must_use]
    pub const fn with_position(mut self, position: [f32; 2]) -> Self {
        self.position = position;
        self
    }

    /// Sets the initial velocity in logical pixels per second.
    #[must_use]
    pub const fn with_velocity(mut self, velocity: [f32; 2]) -> Self {
        self.velocity = velocity;
        self
    }

    /// Sets the requested lifetime in seconds.
    #[must_use]
    pub const fn with_lifetime(mut self, lifetime: f32) -> Self {
        self.lifetime = lifetime;
        self
    }

    /// Sets the width before lifetime scaling, in logical pixels.
    #[must_use]
    pub const fn with_size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    /// Sets the ratio of width to height.
    #[must_use]
    pub const fn with_aspect_ratio(mut self, aspect_ratio: f32) -> Self {
        self.aspect_ratio = aspect_ratio;
        self
    }

    /// Sets the initial orientation in radians.
    #[must_use]
    pub const fn with_rotation_rad(mut self, rotation_rad: f32) -> Self {
        self.rotation_rad = rotation_rad;
        self
    }

    /// Sets the spin rate in radians per second.
    #[must_use]
    pub const fn with_angular_velocity_rad(mut self, angular_velocity_rad: f32) -> Self {
        self.angular_velocity_rad = angular_velocity_rad;
        self
    }

    /// Scales the base width over the normalized lifetime.
    #[must_use]
    pub const fn with_size_curve(mut self, size_curve: ScalarCurve) -> Self {
        self.size_curve = size_curve;
        self
    }

    /// Specifies straight linear RGBA over the normalized lifetime.
    #[must_use]
    pub const fn with_color_curve(mut self, color_curve: ColorCurve) -> Self {
        self.color_curve = color_curve;
        self
    }

    /// Selects a silhouette or flipbook for this spawn.
    #[must_use]
    pub const fn with_particle_shape(mut self, particle_shape: ParticleShape) -> Self {
        self.particle_shape = particle_shape;
        self
    }

    /// Selects the compositing rule for this spawn.
    #[must_use]
    pub const fn with_blend(mut self, blend: ParticleBlend) -> Self {
        self.blend = blend;
        self
    }

    /// Controls whether the projected rotation follows the velocity heading.
    #[must_use]
    pub const fn with_align_to_velocity(mut self, align_to_velocity: bool) -> Self {
        self.align_to_velocity = align_to_velocity;
        self
    }

    /// Attaches a tag to return on arrival at an attraction field.
    #[must_use]
    pub const fn with_user_data(mut self, user_data: u32) -> Self {
        self.user_data = user_data;
        self
    }
}

impl Default for ParticleInit {
    fn default() -> Self {
        let config = EmitterConfig::default();
        Self {
            position: [0.0; 2],
            velocity: [0.0; 2],
            lifetime: config.lifetime.min,
            size: config.size.min,
            aspect_ratio: config.aspect_ratio,
            rotation_rad: 0.0,
            angular_velocity_rad: 0.0,
            size_curve: config.size_curve,
            color_curve: config.color_curve,
            particle_shape: config.particle_shape,
            blend: config.blend,
            align_to_velocity: false,
            user_data: 0,
        }
    }
}

fn rect_edge(rect: Rect, t: f32) -> [f32; 2] {
    let [width, height] = [rect.width, rect.height].map(f64::from);
    let distance = f64::from(t) * (2.0 * (width + height));
    let [x, y] = if distance <= width {
        [distance, 0.0]
    } else if distance <= width + height {
        [width, distance - width]
    } else if distance <= 2.0 * width + height {
        [2.0 * width + height - distance, height]
    } else {
        [0.0, 2.0 * (width + height) - distance]
    };
    [rect.x + x as f32, rect.y + y as f32]
}

fn direction(angle: f32) -> [f32; 2] {
    let (sin, cos) = angle.sin_cos();
    [cos, sin]
}

pub(super) fn lerp(from: f32, to: f32, t: f32) -> f32 {
    let t = f64::from(t);
    ((1.0 - t) * f64::from(from) + t * f64::from(to)) as f32
}
