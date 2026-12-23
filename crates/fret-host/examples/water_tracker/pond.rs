use std::{
    f32::consts::PI,
    time::{Duration, Instant},
};

pub const SIDE: usize = 80;
pub const DOSES_AT_GOAL: usize = 8;
const BYTES: usize = SIDE * SIDE * 4;
const STEP: f32 = 1.0 / 120.0;
// The pill spans x = 244..392 and ends at y = 78 on the 420 px card.
const SPOUT: usize = 60;
const NOZZLE: usize = 14;
const FALL: f32 = 0.25;
const DRAIN: f32 = 0.65;
const LAUNCH: f32 = 0.85;
const FLIGHT: f32 = 0.9;
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

type Pixel = [u8; 4];
const WHITE: Pixel = [255; 4];
const ICE: Pixel = [184, 240, 255, 255];
const CYAN: Pixel = [122, 219, 248, 255];
const BLUE: Pixel = [21, 91, 212, 255];
const COBALT: Pixel = [18, 75, 184, 255];
const NAVY: Pixel = [8, 30, 90, 255];
const DEEP: Pixel = [6, 22, 69, 255];

#[derive(Clone, Copy)]
enum Action {
    Idle,
    Pour,
    Drain,
}

#[derive(Default)]
pub(super) struct WindowInertia {
    previous: Option<([f32; 2], f32, Instant)>,
    velocity: [f32; 2],
}

impl WindowInertia {
    // Return acceleration integrated over this sample (logical px/s). Applying
    // delta-v once avoids multiplying the force by the native event rate.
    pub(super) fn sample(
        &mut self,
        position: [i32; 2],
        scale: f32,
        now: Instant,
    ) -> Option<[f32; 2]> {
        if !scale.is_finite() || scale <= 0.0 {
            *self = Self::default();
            return None;
        }
        let point = position.map(|v| v as f32 / scale);
        let (last, dpi, at) = self.previous.replace((point, scale, now))?;
        let elapsed = now.saturating_duration_since(at);
        let delta = [point[0] - last[0], point[1] - last[1]];
        if scale != dpi
            || elapsed > Duration::from_millis(120)
            || delta.iter().any(|v| !v.is_finite() || v.abs() > 300.0)
        {
            self.velocity = [0.0; 2];
            return None;
        }
        let dt = elapsed.as_secs_f32().clamp(1.0 / 240.0, 0.05);
        let blend = dt / (0.028 + dt);
        Some(std::array::from_fn(|axis| {
            let velocity = &mut self.velocity[axis];
            let change = ((delta[axis] / dt).clamp(-2800.0, 2800.0) - *velocity) * blend;
            *velocity += change;
            change
        }))
    }
}

pub struct Pond {
    pub doses: usize,
    pub pixels: Box<[u8]>,
    pub silhouette: Box<[u8]>,
    pub foreground: Box<[u8]>,
    height: [f32; SIDE],
    velocity: [f32; SIDE],
    surface: [usize; SIDE],
    fill: f32,
    action: Action,
    age: f32,
    time: f32,
    remainder: f32,
    wake: [f32; 3],
    wall_foam: [f32; 2],
}

impl Pond {
    pub fn new() -> Self {
        Self::at_doses(5)
    }

    pub fn at_doses(doses: usize) -> Self {
        Self {
            doses,
            pixels: vec![0; BYTES].into_boxed_slice(),
            silhouette: vec![0; BYTES].into_boxed_slice(),
            foreground: vec![0; BYTES].into_boxed_slice(),
            height: [0.0; SIDE],
            velocity: [0.0; SIDE],
            surface: [SIDE; SIDE],
            fill: doses as f32 / DOSES_AT_GOAL as f32,
            action: Action::Idle,
            age: 0.0,
            time: 0.0,
            remainder: 0.0,
            wake: [0.0; 3],
            wall_foam: [0.0; 2],
        }
    }

    pub fn pour(&mut self) -> bool {
        if self.doses == DOSES_AT_GOAL {
            return false;
        }
        self.doses += 1;
        self.action = Action::Pour;
        self.age = 0.0;
        true
    }

    pub fn undo(&mut self) -> bool {
        if self.doses == 0 {
            return false;
        }
        self.doses -= 1;
        self.action = Action::Drain;
        self.slosh(-0.39);
        self.age = 0.0;
        true
    }

    pub fn stir(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
            return;
        }
        let x = x * SIDE as f32;
        let y = y * SIDE as f32;
        if y < self.surface[x as usize] as f32 || (dx == 0.0 && dy == 0.0) {
            return;
        }
        let push = (dx * 4.5).clamp(-0.5, 0.5);
        let lift = (dy * 6.0).clamp(-0.6, 0.6);
        self.wake = [x, y, ((push.abs() + lift.abs()) * 5.0).clamp(0.25, 1.0)];
        self.slosh(push);
        // A shorter reflected wave breaks up the long swell around the wake.
        for (column, h) in self.height.iter_mut().enumerate() {
            let phase = (column as f32 - x) * (6.0 * PI / SIDE as f32);
            *h = (*h + 5.0 * push * phase.cos()).clamp(-9.0, 9.0);
        }
        self.impulse((x as usize + 8).min(SIDE - 1), -push);
        self.impulse(x as usize, lift);
    }

    pub(super) fn apply_window_impulse(&mut self, dvx: f32, dvy: f32) {
        if self.fill < 0.002 {
            return;
        }
        // Screen y grows down. Rightward acceleration lifts the left wall,
        // where the first mode is positive. Vertical motion affects both walls.
        let lateral = (dvx / 1100.0).clamp(-1.0, 1.0);
        let vertical = (dvy / 1100.0).clamp(-1.0, 1.0);
        if lateral != 0.0 {
            self.slosh(-0.61 * lateral);
        }
        if vertical != 0.0 {
            let damping = 1.0 + 0.32 * vertical.min(0.0);
            for v in &mut self.velocity {
                *v = (*v * damping - 0.13 * vertical).clamp(-0.8, 0.8);
            }
        }
        for (foam, push) in self.wall_foam.iter_mut().zip([lateral, -lateral]) {
            let strength = (push.max(0.0) + 0.6 * vertical.max(0.0) - 0.18) * 1.8;
            *foam = foam.max(strength.min(1.0));
        }
    }

    // Excite the first standing mode without changing the mean water level.
    fn slosh(&mut self, strength: f32) {
        for (x, v) in self.velocity.iter_mut().enumerate() {
            let phase = PI * (x as f32 + 0.5) / SIDE as f32;
            *v = (*v + strength * phase.cos()).clamp(-0.65, 0.65);
        }
    }

    fn impulse(&mut self, center: usize, force: f32) {
        for (x, v) in self.velocity.iter_mut().enumerate() {
            let weight = (1.0 - center.abs_diff(x) as f32 / 5.0).max(0.0);
            *v = (*v + force * weight).clamp(-1.2, 1.2);
        }
    }

    // Publish the final waterline immediately and clear any in-flight impulses.
    pub fn settle(&mut self) {
        self.fill = self.doses as f32 / DOSES_AT_GOAL as f32;
        self.action = Action::Idle;
        self.height.fill(0.0);
        self.velocity.fill(0.0);
        self.wall_foam.fill(0.0);
        self.wake.fill(0.0);
        self.remainder = 0.0;
        self.rasterize();
    }

    pub fn advance(&mut self, dt: Duration) {
        self.remainder += dt.as_secs_f32().min(0.05);
        while self.remainder >= STEP {
            self.step();
            self.remainder -= STEP;
        }
        self.rasterize();
    }

    fn step(&mut self) {
        let previous = self.age;
        self.age += STEP;
        let age = self.age;
        let crossed = |t| previous < t && age >= t;
        match self.action {
            Action::Pour => {
                if crossed(FALL) {
                    self.slosh(-0.45);
                    self.impulse(SPOUT, 0.85);
                }
                if self.doses == DOSES_AT_GOAL {
                    if crossed(LAUNCH) {
                        self.impulse(38, -0.8);
                    }
                    if crossed(LAUNCH + FLIGHT) {
                        self.slosh(-0.28);
                        self.impulse(69, 1.0);
                    }
                }
                if self.age > LAUNCH + FLIGHT + 0.65 {
                    self.action = Action::Idle;
                }
            }
            Action::Drain if crossed(DRAIN) => {
                self.impulse(SPOUT, -1.05);
                self.slosh(0.25);
                self.action = Action::Idle;
            }
            _ => {}
        }
        // Hold the new glass's volume until the falling stream actually hits the surface.
        let target = if matches!(self.action, Action::Pour) && self.age < FALL {
            self.doses.saturating_sub(1) as f32 / DOSES_AT_GOAL as f32
        } else {
            self.doses as f32 / DOSES_AT_GOAL as f32
        };
        let rate = if matches!(self.action, Action::Pour) {
            0.075
        } else {
            0.048
        };
        self.fill += (target - self.fill) * rate;
        if (target - self.fill).abs() < 0.0001 {
            self.fill = target;
        }
        // Reflect at both walls. Restore toward level and damp the velocity each step.
        for (x, v) in self.velocity.iter_mut().enumerate() {
            let h = self.height[x];
            let left = self.height[x.saturating_sub(1)];
            let right = self.height[(x + 1).min(SIDE - 1)];
            *v = (*v + 0.42 * (left + right - 2.0 * h) - 0.002 * h) * 0.977;
        }
        // Shallow water has less room to move. Limit displacement before fitting the readout.
        let limit = (self.fill * 22.0).min(9.0);
        for (h, v) in self.height.iter_mut().zip(self.velocity) {
            *h = (*h + v).clamp(-limit, limit);
        }
        self.wake[2] = (self.wake[2] - STEP * 2.6).max(0.0);
        for foam in &mut self.wall_foam {
            *foam = (*foam - STEP * 1.8).max(0.0);
        }
        self.time = (self.time + STEP) % (200.0 * PI);
    }

    fn level(&self) -> f32 {
        SIDE as f32 - 52.0 * self.fill
    }

    // Least-squares tangent through the glyph span, before snapping to the texture grid.
    pub fn odometer_motion(&self) -> (f32, f32) {
        let mut sum = 0.0;
        let mut moment = 0.0;
        for (x, height) in self.height[7..=47].iter().enumerate() {
            let h = *height;
            sum += h;
            moment += (x as f32 - 20.0) * h;
        }
        // Keep the last glass and the empty readout clear of the lower rounded corners.
        let line = (self.level() + sum / 41.0).clamp(22.0, 71.0);
        // Sum of the squared offsets -20..=20 in grid units.
        const VARIANCE_SUM: f32 = 5740.0;
        (
            line / SIDE as f32,
            (moment / VARIANCE_SUM).atan().clamp(-0.24, 0.24),
        )
    }

    fn rasterize(&mut self) {
        let level = self.level();
        let drain = if matches!(self.action, Action::Drain) {
            (PI * self.age / DRAIN).sin().powi(2)
        } else {
            0.0
        };
        let pouring = matches!(self.action, Action::Pour);
        let impact = if pouring { self.age - FALL } else { -1.0 };
        let leap = if pouring && self.doses == DOSES_AT_GOAL {
            self.age - LAUNCH
        } else {
            -1.0
        };
        for (x, row) in self.surface.iter_mut().enumerate() {
            let distance = x.abs_diff(SPOUT) as f32;
            let funnel = drain * (1.0 - distance / 8.0).max(0.0).powi(3);
            let wave = if self.height[x].abs() < 0.01 {
                0.0
            } else {
                self.height[x]
            };
            let edge = (level + wave).clamp(20.0, SIDE as f32);
            *row = if self.fill < 0.002 {
                SIDE
            } else {
                (edge + (SIDE as f32 - edge) * 0.82 * funnel).round() as usize
            };
        }
        self.water();
        self.foreground.fill(0);
        for (center, power) in [4, SIDE - 5].into_iter().zip(self.wall_foam) {
            if power > 0.0 && self.fill >= 0.002 {
                self.foam(center, power, 10);
                if power > 0.35 {
                    self.splash(center, (1.0 - power) * 0.55);
                }
            }
        }
        if drain > 0.0 {
            self.foam(SPOUT, drain, 7);
            self.funnel_edges();
        }
        if (0.0..0.88).contains(&impact) {
            let power = (impact * 12.0).min(1.0).min((0.88 - impact) * 2.6);
            self.foam(SPOUT, power, 17);
            self.splash(SPOUT, impact);
        }
        if pouring && self.age < 0.73 {
            self.jet();
        }
        if (0.0..FLIGHT).contains(&leap) {
            self.koi(leap / FLIGHT);
        }
        if (FLIGHT..FLIGHT + 0.6).contains(&leap) {
            self.foam(69, 1.0 - (leap - FLIGHT) / 0.6, 13);
            self.splash(69, leap - FLIGHT);
        }
        if self.wake[2] > 0.0 {
            self.ripple();
        }
    }

    fn water(&mut self) {
        // Separable travelling waves keep trig out of the inner pixel loop.
        let swell: [f32; SIDE * 2] =
            std::array::from_fn(|i| (i as f32 * 0.22 + self.time * 1.8).sin());
        let chop: [f32; SIDE] = std::array::from_fn(|i| (i as f32 * 0.49 - self.time * 2.7).cos());
        let (art, _) = self.pixels.as_chunks_mut::<4>();
        let (mask, _) = self.silhouette.as_chunks_mut::<4>();
        let (rows, _) = art.as_chunks_mut::<SIDE>();
        let (alphas, _) = mask.as_chunks_mut::<SIDE>();
        let first = self.surface.iter().copied().min().unwrap_or(SIDE);
        rows[..first].fill([[0; 4]; SIDE]);
        alphas[..first].fill([[0; 4]; SIDE]);
        for (y, (row, alpha)) in rows.iter_mut().zip(alphas).enumerate().skip(first) {
            let drift = 2.5 * chop[y];
            for (x, (pixel, coverage)) in row.iter_mut().zip(alpha).enumerate() {
                let edge = self.surface[x];
                if y < edge {
                    *coverage = [0; 4];
                    *pixel = [0; 4];
                    continue;
                }
                let depth = y - edge;
                // Keep dry ink on white foam so ticks remain legible at exact glass levels.
                *coverage = if depth == 0 { [0; 4] } else { WHITE };
                let cloud = 4.1 * swell[x + y / 3] + drift * chop[x] + 1.8 * swell[y];
                let threshold = f32::from(BAYER[y % 4][x % 4]);
                let shade = depth as f32 + cloud + threshold * 1.52;
                let air = (12.0 - x.abs_diff(SPOUT + 4) as f32 * 0.7).max(0.0);
                *pixel = if depth == 0 {
                    WHITE
                } else if depth as f32 + threshold * 1.5 < 7.0 + air - cloud * 0.68 {
                    CYAN
                } else if shade < 31.0 {
                    BLUE
                } else if shade < 32.5 {
                    COBALT
                } else if shade < 49.0 {
                    NAVY
                } else {
                    DEEP
                };
            }
        }
    }

    fn funnel_edges(&mut self) {
        for x in SPOUT - 7..=SPOUT + 7 {
            if x == SPOUT {
                continue;
            }
            let inner = if x < SPOUT { x + 1 } else { x - 1 };
            let outer = if x < SPOUT { x - 1 } else { x + 1 };
            for y in self.surface[x]..self.surface[inner] {
                put(&mut self.pixels, x, y, WHITE);
                if y > self.surface[outer] && BAYER[y % 4][x % 4] < 10 {
                    put(&mut self.pixels, outer, y, CYAN);
                }
            }
        }
    }

    fn jet(&mut self) {
        let edge = self.surface[SPOUT];
        let travel = |t: f32| {
            NOZZLE + ((edge - NOZZLE) as f32 * (t / FALL).clamp(0.0, 1.0).powi(2)).round() as usize
        };
        for y in travel(self.age - 0.48)..travel(self.age) {
            let phase = y as f32 * 0.32 - self.age * 24.0;
            let x = SPOUT.saturating_add_signed((0.65 * phase.sin()).round() as isize);
            put(&mut self.pixels, x - 1, y, WHITE);
            put(
                &mut self.pixels,
                x,
                y,
                if phase.cos() > 0.8 { ICE } else { CYAN },
            );
            put(&mut self.pixels, x + 1, y, BLUE);
            if y < NOZZLE + 4 || phase.sin() > 0.85 {
                put(&mut self.pixels, x - 2, y, ICE);
            }
        }
    }

    fn foam(&mut self, center: usize, power: f32, depth: usize) {
        for dy in 1..=depth {
            let t = dy as f32 / depth as f32;
            let drift = 1.8 * (dy as f32 * 0.56 - self.time * 13.0).sin();
            for x in center.saturating_sub(12)..=(center + 12).min(SIDE - 1) {
                let y = self.surface[x] + dy;
                if y >= SIDE {
                    continue;
                }
                let dx = (x as f32 - center as f32 - drift).abs();
                let density = power * (1.8 - t * 1.18 - dx * 0.112);
                let value = density - f32::from(BAYER[y % 4][x % 4]) / 17.0;
                let color = if value > 0.94 || (dy == 1 && dx < 3.0 && power > 0.6) {
                    WHITE
                } else if value > 0.63 {
                    ICE
                } else if value > 0.0 {
                    CYAN
                } else {
                    continue;
                };
                put(&mut self.pixels, x, y, color);
            }
        }
    }

    fn splash(&mut self, center: usize, age: f32) {
        for i in 0..14 {
            let t = (age - i as f32 * 0.028) / 0.42;
            if !(0.0..1.0).contains(&t) {
                continue;
            }
            let reach = 6.0 + (i * 7 % 9) as f32;
            let lift = (4.0 + (i * 5 % 7) as f32) * 4.0 * t * (1.0 - t);
            let sign = if i % 2 == 0 { -1.0 } else { 1.0 };
            let x = (center as f32 + sign * reach * t).round() as usize;
            if x >= SIDE {
                continue;
            }
            let y = self.surface[x].saturating_sub(1 + lift.round() as usize);
            put(&mut self.pixels, x, y, [WHITE, CYAN, BLUE][i % 3]);
            if i % 3 == 0 && y > 0 {
                put(&mut self.pixels, x, y - 1, CYAN);
            }
        }
    }

    fn ripple(&mut self) {
        let [cx, cy, power] = self.wake;
        for i in 0..12 {
            let (sin, cos) = (i as f32 * PI / 6.0).sin_cos();
            let x = (cx + cos * (9.0 - 6.0 * power)).round();
            let y = (cy + sin * (4.0 - 3.0 * power)).round();
            if (0.0..SIDE as f32).contains(&x)
                && (0.0..SIDE as f32).contains(&y)
                && y > self.surface[x as usize] as f32
                && ((i * 7 % 12) as f32) < power * 12.0
            {
                put(
                    &mut self.pixels,
                    x as usize,
                    y as usize,
                    if i % 4 == 0 { ICE } else { CYAN },
                );
            }
        }
    }

    fn koi(&mut self, t: f32) {
        const FISH: [&[u8; 19]; 10] = [
            b"r        rr        ",
            b"rr      rrrr       ",
            b" or   rrrroorr     ",
            b" oor rooooooorrr   ",
            b"  orroooooooorwer  ",
            b" oorrwooorooooweroo",
            b"oor  wwoorrwooowwoo",
            b"rr    wwworwwwwwww ",
            b"        wwwwwwww   ",
            b"           ww      ",
        ];
        let cx = 38.0 + 31.0 * t;
        let cy = 34.0 - 84.0 * t * (1.0 - t);
        let (sin, cos) = ((t - 0.5) * 2.7).sin_cos();
        let wag = 2.0 * (t * 26.0).sin();
        for i in 1..=7 {
            let x = (cx - 9.0 - i as f32 * 1.4 + (i as f32 * 2.4).cos()).round() as usize;
            let y = (cy + (i * i) as f32 * 0.35 + wag + (i as f32 * 4.0).sin()).round() as usize;
            if y < self.surface[x] {
                put(
                    &mut self.foreground,
                    x,
                    y,
                    if i % 3 == 0 { WHITE } else { CYAN },
                );
            }
        }
        // Inverse sample the rotated sprite so the belly stays solid at steep angles.
        for x in (cx as usize - 12)..=(cx as usize + 12).min(SIDE - 1) {
            for y in (cy as usize - 12)..(cy as usize + 13).min(self.surface[x]) {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let u = dx * cos + dy * sin + 9.0;
                let v = dy * cos - dx * sin + 4.5 - wag * (1.0 - u / 6.0).max(0.0);
                let Some(tone) = FISH
                    .get(v.round() as isize as usize)
                    .and_then(|row| row.get(u.round() as isize as usize))
                else {
                    continue;
                };
                let color = match tone {
                    b'r' => [210, 48, 12, 255],
                    b'o' => [255, 95, 43, 255],
                    b'w' => WHITE,
                    b'e' => DEEP,
                    _ => continue,
                };
                put(&mut self.foreground, x, y, color);
            }
        }
    }

    #[cfg(test)]
    pub fn wave_energy(&self) -> f32 {
        self.velocity.iter().map(|v| v * v).sum()
    }
}

fn put(image: &mut [u8], x: usize, y: usize, color: Pixel) {
    let offset = (y * SIDE + x) * 4;
    image[offset..offset + 4].copy_from_slice(&color);
}
