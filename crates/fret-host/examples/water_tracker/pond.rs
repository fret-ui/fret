use std::time::Duration;

pub const SIDE: usize = 104;
pub const DOSES_AT_GOAL: usize = 8;
const PIXELS_BYTES: usize = SIDE * SIDE * 4;
const STEP: f32 = 1.0 / 120.0;
const SPOUT: usize = 59;
const POUR_SECONDS: f32 = 0.80;
const JET_FALL_SECONDS: f32 = 0.26;
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
const WATER: [[u8; 3]; 6] = [
    [38, 116, 120],
    [34, 105, 114],
    [29, 92, 106],
    [24, 80, 99],
    [21, 70, 89],
    [18, 58, 78],
];

// The tail deforms over the first seven columns. The markings stay anchored to the body.
const KOI: [&[u8]; 10] = [
    b"             dd         ",
    b"          dddwwddd      ",
    b" dd     ddrrwwwoowdd    ",
    b"drrd   drroowwwoowwwd   ",
    b"dwoodddrrooowwwooowewd  ",
    b"dwwowwwrrowwwwwoowwwwd  ",
    b" dwwdddwowwwrrorwwwwd   ",
    b"  dd   ddwworoowwddd    ",
    b"          dddwwdd       ",
    b"              dd        ",
];

pub struct Pond {
    pub doses: usize,
    pub pixels: Box<[u8]>,
    pub silhouette: Box<[u8]>,
    height: [f32; SIDE],
    velocity: [f32; SIDE],
    surface: [usize; SIDE],
    fill: f32,
    pour_left: f32,
    time: f32,
    remainder: f32,
}

impl Pond {
    pub fn new() -> Self {
        let mut pond = Self {
            doses: 5,
            pixels: vec![0; PIXELS_BYTES].into_boxed_slice(),
            silhouette: vec![0; PIXELS_BYTES].into_boxed_slice(),
            height: [0.0; SIDE],
            velocity: [0.0; SIDE],
            surface: [0; SIDE],
            fill: 5.0 / DOSES_AT_GOAL as f32,
            pour_left: 0.0,
            time: 0.0,
            remainder: 0.0,
        };
        pond.rasterize();
        pond
    }

    pub fn pour(&mut self) -> bool {
        if self.doses == DOSES_AT_GOAL {
            return false;
        }
        self.doses += 1;
        self.pour_left = POUR_SECONDS;
        self.velocity[SPOUT] += 0.85;
        true
    }

    pub fn undo(&mut self) -> bool {
        if self.doses == 0 {
            return false;
        }
        self.doses -= 1;
        self.pour_left = 0.0;
        self.velocity[SPOUT] -= 1.55;
        true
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
        let age = POUR_SECONDS - self.pour_left;
        if (JET_FALL_SECONDS..0.62).contains(&age) {
            let impulse = 0.13 + 0.15 * (self.time * 42.0).sin().abs();
            for (column, weight) in [(SPOUT - 1, 0.5), (SPOUT, 1.0), (SPOUT + 1, 0.5)] {
                self.velocity[column] += impulse * weight;
            }
        }
        for (x, v) in self.velocity.iter_mut().enumerate() {
            let h = self.height[x];
            let left = self.height[x.saturating_sub(1)];
            let right = self.height[(x + 1).min(SIDE - 1)];
            *v = (*v + 0.24 * (left + right - 2.0 * h) - 0.022 * h) * 0.965;
        }
        for (height, velocity) in self.height.iter_mut().zip(self.velocity) {
            *height += velocity;
        }
        let target_fill = self.doses as f32 / DOSES_AT_GOAL as f32;
        // The stream reaches the water before the level starts rising.
        if age >= JET_FALL_SECONDS {
            self.fill += (target_fill - self.fill) * 0.045;
        }
        self.pour_left = (self.pour_left - STEP).max(0.0);
        self.time = (self.time + STEP) % (600.0 * std::f32::consts::TAU);
    }

    pub fn odometer_motion(&self) -> (f32, f32) {
        let bob = 1.7 * (self.time * 2.4).sin() + self.height[SPOUT] * 0.8;
        let tilt = 0.014 * (self.time * 1.9).sin()
            + (self.height[SPOUT + 3] - self.height[SPOUT - 3]) * 0.008;
        (bob, tilt)
    }

    fn rasterize(&mut self) {
        let waterline = SIDE as f32 * (0.94 - 0.72 * self.fill);
        for (x, row) in self.surface.iter_mut().enumerate() {
            let xf = x as f32;
            let swell = 1.45 * (xf * 0.10 - self.time * 2.8).sin()
                + 0.72 * (xf * 0.20 + self.time * 2.1).sin();
            *row = if self.fill < 0.002 {
                SIDE
            } else {
                (waterline + swell + self.height[x])
                    .round()
                    .clamp(4.0, SIDE as f32) as usize
            };
        }

        // The same quantized edge drives the opaque art and the binary mask in both ink layers.
        let (art, _) = self.pixels.as_chunks_mut::<4>();
        let (mask, _) = self.silhouette.as_chunks_mut::<4>();
        for (idx, (art, mask)) in art.iter_mut().zip(mask).enumerate() {
            let x = idx % SIDE;
            let y = idx / SIDE;
            let edge = self.surface[x];
            let wet = y >= edge;
            *mask = if wet { [255; 4] } else { [0; 4] };
            let color = if wet {
                let depth = y - edge;
                match depth {
                    0 => [126, 191, 178, 255],
                    1 if BAYER[edge % 4][x % 4] < 10 => [68, 151, 147, 255],
                    _ => water_color(x, y, depth, edge),
                }
            } else {
                [0; 4]
            };
            *art = color;
        }
        self.draw_koi();
        self.draw_jet();
    }

    fn draw_koi(&mut self) {
        let phase = self.time * 0.8 + 0.25;
        let backwards = phase.cos() < 0.0;
        let x = (34.0 + phase.sin() * 18.0).round() as usize;
        let y = (76.0 + (self.time * 1.9).sin() * 3.5).round() as usize;
        let tail = (2.0 * (self.time * 8.0).sin()).round() as isize;

        for (row, line) in KOI.iter().enumerate() {
            for (col, tone) in line.iter().enumerate() {
                let rgba = match tone {
                    b'd' => [159, 91, 79, 255],
                    b'o' => [240, 148, 73, 255],
                    b'r' => [211, 93, 64, 255],
                    b'w' => [252, 227, 177, 255],
                    b'e' => [39, 42, 44, 255],
                    _ => continue,
                };
                let swing = tail * (7 - col as isize).max(0) / 7;
                let xx = x + if backwards { line.len() - 1 - col } else { col };
                let yy = (y + row).saturating_add_signed(swing);
                if yy >= self.surface[xx] + 2 {
                    put_pixel(&mut self.pixels, xx, yy, rgba);
                }
            }
        }
        for (index, x) in [19, 31, 69, 76].into_iter().enumerate() {
            let y = 52 + (36 + index * 9 - (self.time * 5.0) as usize % 36) % 36;
            if y > self.surface[x] + 3 {
                put_pixel(&mut self.pixels, x, y, [77, 151, 153, 255]);
                put_pixel(&mut self.pixels, x + 1, y + 1, [49, 123, 134, 255]);
            }
        }
    }

    fn draw_jet(&mut self) {
        if self.pour_left <= 0.0 {
            return;
        }
        let age = POUR_SECONDS - self.pour_left;
        let edge = self.surface[SPOUT];
        let head = (edge as f32 * (age / JET_FALL_SECONDS).clamp(0.0, 1.0).powi(2)) as usize;
        let tail = (edge as f32 * ((age - 0.49) / 0.28).clamp(0.0, 1.0).powi(2)) as usize;
        for y in tail..head {
            let sway = (1.5 * (y as f32 * 0.24 - age * 26.0).sin()).round() as isize;
            let x = SPOUT.saturating_add_signed(sway);
            put_pixel(&mut self.pixels, x - 1, y, [75, 153, 151, 255]);
            put_pixel(&mut self.pixels, x, y, [119, 189, 179, 255]);
            put_pixel(&mut self.pixels, x + 1, y, [192, 224, 200, 255]);
        }
        if (JET_FALL_SECONDS..0.70).contains(&age) {
            let phase = ((age - JET_FALL_SECONDS) * 28.0) % 6.0;
            for (offset, lift) in [(-13, 7.0), (-7, 11.0), (5, 8.0), (10, 5.0)] {
                let x = SPOUT.saturating_add_signed(offset);
                let y = self.surface[x].saturating_sub((lift - phase).max(2.0) as usize);
                put_pixel(&mut self.pixels, x, y, [83, 161, 152, 255]);
            }
        }
    }

    #[cfg(test)]
    pub fn wave_energy(&self) -> f32 {
        self.velocity.iter().map(|v| v * v).sum()
    }
}

fn water_color(x: usize, y: usize, depth: usize, edge: usize) -> [u8; 4] {
    let shade = 5.0 * depth as f32 / (SIDE - edge) as f32;
    let step = shade as usize;
    let threshold = (f32::from(BAYER[y % 4][x % 4]) + 0.5) / 16.0;
    let band = step + usize::from(shade.fract() > threshold);
    let [r, g, b] = WATER[band];
    [r, g, b, 255]
}

fn put_pixel(image: &mut [u8], x: usize, y: usize, color: [u8; 4]) {
    let offset = (y * SIDE + x) * 4;
    image[offset..offset + 4].copy_from_slice(&color);
}
