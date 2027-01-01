use crate::geometry::PixelRect;
use crate::pixel::{Pixel, Pixel16, pixel16, unit};

type Sample = Pixel16;
type Sum = [u64; 4];
const MAX_SAMPLE: f32 = u16::MAX as f32;

/// Scratch for a separable box filter. Integer sums make the result independent of the
/// starting row or column, so banded and partial redraws produce identical pixels.
#[derive(Debug, Default)]
pub(crate) struct Blur {
    #[cfg(test)]
    pub(crate) passes: usize,
    horizontal: Vec<Sample>,
    row_quant: Vec<Sample>,
    vertical: Vec<Sum>,
}

impl Blur {
    pub fn apply(
        &mut self,
        pixels: &mut [Pixel],
        canvas: PixelRect,
        output: PixelRect,
        radius: usize,
        mut composite: impl FnMut(i64, i64, Pixel, &mut Pixel),
    ) {
        self.run(
            pixels,
            canvas,
            output,
            radius,
            |src, scratch| {
                scratch.resize(src.len(), [0; 4]);
                for (dst, &p) in scratch.iter_mut().zip(src) {
                    *dst = pixel16(p);
                }
                scratch
            },
            |x, y, sum, avg, dst| {
                composite(x, y, sum.map(|v| v as f32 * avg.normalization), dst);
            },
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn apply_u16(
        &mut self,
        pixels: &mut [Pixel16],
        canvas: PixelRect,
        output: PixelRect,
        radius: usize,
        mut composite: impl FnMut(i64, i64, Pixel16, &mut Pixel16),
    ) {
        self.run(
            pixels,
            canvas,
            output,
            radius,
            |src, _| src,
            |x, y, sum, avg, dst| {
                composite(x, y, sum.map(|v| avg.round(v)), dst);
            },
        );
    }

    fn run<P>(
        &mut self,
        pixels: &mut [P],
        canvas: PixelRect,
        output: PixelRect,
        radius: usize,
        mut samples: impl for<'a> FnMut(&'a [P], &'a mut Vec<Sample>) -> &'a [Sample],
        mut composite: impl FnMut(i64, i64, Sum, &BoxAverage, &mut P),
    ) {
        #[cfg(test)]
        {
            self.passes += 1;
        }
        let width = output.width();
        let sample = output.expand(radius, canvas);
        let radius = radius as i64;
        let kernel = 2 * radius as u64 + 1;
        self.horizontal.resize(width * sample.height(), [0; 4]);
        let x_range = (sample.x0, sample.x1 - 1);
        let reciprocal = BoxAverage::new(kernel);
        for (y, row) in (sample.y0..sample.y1).zip(self.horizontal.chunks_exact_mut(width)) {
            let start = canvas.index(sample.x0, y);
            let data = samples(&pixels[start..start + sample.width()], &mut self.row_quant);
            let get = |x| data[(x - sample.x0) as usize];
            let mut sum = start_sum(output.x0, radius, x_range, get);
            for (x, pixel) in (output.x0..output.x1).zip(row) {
                *pixel = sum.map(|value| reciprocal.round(value));
                step(&mut sum, x, radius, x_range, get);
            }
        }
        self.vertical.resize(width, [0; 4]);
        let y_range = (sample.y0, sample.y1 - 1);
        let horizontal = &self.horizontal;
        let get = |x, y| horizontal[(y - sample.y0) as usize * width + x];
        for (x, sum) in self.vertical.iter_mut().enumerate() {
            *sum = start_sum(output.y0, radius, y_range, |y| get(x, y));
        }
        for y in output.y0..output.y1 {
            for (column, sum) in self.vertical.iter_mut().enumerate() {
                let x = output.x0 + column as i64;
                composite(x, y, *sum, &reciprocal, &mut pixels[canvas.index(x, y)]);
                step(sum, y, radius, y_range, |y| get(column, y));
            }
        }
    }
}

// The radius is bounded by a u32 viewport side. Thus d < 2^33 and
// n = sum + d/2 < 2^49. Rounding the reciprocal up adds less than
// n/2^82 < 1/d to n/d, never enough to reach the next integer. The
// entire product fits in 99 bits, even at the largest legal radius.
struct BoxAverage {
    multiplier: u128,
    small: u64,
    bias: u64,
    normalization: f32,
}
impl BoxAverage {
    fn new(kernel: u64) -> Self {
        Self {
            multiplier: (1u128 << 82).div_ceil(u128::from(kernel)),
            small: if kernel <= 65535 {
                (1u64 << 48).div_ceil(kernel)
            } else {
                0
            },
            bias: kernel / 2,
            normalization: (kernel as f32 * MAX_SAMPLE).recip(),
        }
    }
    #[inline]
    fn round(&self, sum: u64) -> u16 {
        // For d <= 65535, n < 2^32 so 48 reciprocal bits suffice and
        // the product is below (65536 * 2^48) even after the rounding bias.
        let n = sum + self.bias;
        if self.small != 0 {
            ((n * self.small) >> 48) as u16
        } else {
            ((u128::from(n) * self.multiplier) >> 82) as u16
        }
    }
}

fn start_sum(center: i64, radius: i64, (lo, hi): (i64, i64), get: impl Fn(i64) -> Sample) -> Sum {
    let left = (radius - (center - lo)).max(0) as u64;
    let right = (radius - (hi - center)).max(0) as u64;
    let low = get(lo);
    let high = get(hi);
    let mut sum = std::array::from_fn(|i| left * u64::from(low[i]) + right * u64::from(high[i]));
    for index in center.saturating_sub(radius).max(lo)..=center.saturating_add(radius).min(hi) {
        let pixel = get(index);
        for i in 0..4 {
            sum[i] += u64::from(pixel[i]);
        }
    }
    sum
}

fn step(
    sum: &mut Sum,
    center: i64,
    radius: i64,
    (lo, hi): (i64, i64),
    get: impl Fn(i64) -> Sample,
) {
    let leaving = get(center.saturating_sub(radius).max(lo));
    let entering = get(center.saturating_add(radius).saturating_add(1).min(hi));
    for i in 0..4 {
        sum[i] = sum[i] - u64::from(leaving[i]) + u64::from(entering[i]);
    }
}

/// Scratch shared by all spatial layer effects in a replay band.
#[derive(Debug, Default)]
pub(crate) struct LayerFilters {
    pass: [Vec<Pixel>; 2],
    alpha: [Vec<f32>; 2],
    silhouette: Vec<f32>,
}

impl LayerFilters {
    pub fn apply(
        &mut self,
        pixels: &mut [Pixel],
        size: [usize; 2],
        effect: fret_render::LayerEffect,
        scale_factor: f32,
    ) -> Result<(), crate::CpuRenderError> {
        if let Some(plan) = fret_render::LayerBlur::new(effect.blur, scale_factor) {
            let filtered = gaussian(&mut self.pass, pixels, size, plan)?;
            filtered.expand(pixels, size);
        }
        if let Some(shadow) = effect.drop_shadow {
            crate::raster::reserve_vec(&mut self.silhouette, pixels.len())?;
            self.silhouette.clear();
            self.silhouette.extend(pixels.iter().map(|p| p[3]));
            if let Some(plan) = fret_render::LayerBlur::new(shadow.blur, scale_factor) {
                let filtered = gaussian(&mut self.alpha, &self.silhouette, size, plan)?;
                filtered.expand(&mut self.silhouette, size);
            }
            let offset = shadow.offset.map(|value| value * scale_factor);
            let tint = crate::pixel::premultiply(shadow.color);
            // An integral translation samples just one alpha per pixel.
            if size.into_iter().all(|v| v < 1 << 23)
                && offset
                    .into_iter()
                    .all(|v| v.fract() == 0.0 && v.abs() < (1 << 23) as f32)
            {
                let [dx, dy] = offset.map(|v| v as isize);
                let [width, height] = size;
                let overlap = width.saturating_sub(dx.unsigned_abs());
                if overlap == 0 {
                    return Ok(());
                }
                let src_x = (-dx).max(0) as usize;
                let dst_x = dx.max(0) as usize;
                for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
                    let sy = (y as isize - dy) as usize;
                    if sy >= height {
                        continue;
                    }
                    let start = sy * width + src_x;
                    for (p, s) in row[dst_x..]
                        .iter_mut()
                        .zip(&self.silhouette[start..start + overlap])
                    {
                        *p = crate::pixel::src_over(*p, crate::pixel::scale(tint, *s));
                    }
                }
                return Ok(());
            }
            for (index, pixel) in pixels.iter_mut().enumerate() {
                let center = center(index, size);
                let shifted = std::array::from_fn(|axis| center[axis] - offset[axis]);
                if shifted
                    .into_iter()
                    .zip(size)
                    .any(|(position, size)| position <= -0.5 || position >= size as f32 + 0.5)
                {
                    continue;
                }
                let alpha = bilinear(shifted, |point| load(&self.silhouette, size, point));
                *pixel = crate::pixel::src_over(*pixel, crate::pixel::scale(tint, alpha));
            }
        }
        Ok(())
    }
}

struct Filtered<'a, T> {
    pixels: &'a [T],
    size: [usize; 2],
    stride: f32,
}

impl<T: Tap> Filtered<'_, T> {
    fn expand(&self, out: &mut [T], [width, height]: [usize; 2]) {
        let lerp = T::lerp;
        if self.stride == 1.0 && width.max(height) < 1 << 23 {
            out.copy_from_slice(self.pixels);
            return;
        }
        let [w, h] = self.size;
        let axis = |i: usize, side: usize| {
            let p = ((i as f32 + 0.5) / self.stride).clamp(0.5, side as f32 - 0.5) - 0.5;
            let a = (p as usize).min(side - 1);
            (a, (a + 1).min(side - 1), p - p.floor())
        };
        for (y, row) in out.chunks_exact_mut(width).enumerate() {
            let (a, b, v) = axis(y, h);
            let top = &self.pixels[a * w..(a + 1) * w];
            let bottom = &self.pixels[b * w..(b + 1) * w];
            for (x, pixel) in row.iter_mut().enumerate() {
                let (i, j, u) = axis(x, w);
                *pixel = lerp(lerp(top[i], top[j], u), lerp(bottom[i], bottom[j], u), v);
            }
        }
    }
}

fn center(index: usize, [width, _]: [usize; 2]) -> [f32; 2] {
    [(index % width) as f32 + 0.5, (index / width) as f32 + 0.5]
}

fn load<T: Tap>(pixels: &[T], [width, height]: [usize; 2], [x, y]: [isize; 2]) -> T {
    if (x as usize) < width && (y as usize) < height {
        pixels[y as usize * width + x as usize]
    } else {
        T::default()
    }
}

fn bilinear<T: Tap>([x, y]: [f32; 2], sample: impl Fn([isize; 2]) -> T) -> T {
    let lerp = T::lerp;
    let [x, y] = [x - 0.5, y - 0.5];
    let [left, top] = [x.floor() as isize, y.floor() as isize];
    let [u, v] = [x - x.floor(), y - y.floor()];
    lerp(
        lerp(
            sample([left, top]),
            sample([left.saturating_add(1), top]),
            u,
        ),
        lerp(
            sample([left, top.saturating_add(1)]),
            sample([left.saturating_add(1), top.saturating_add(1)]),
            u,
        ),
        v,
    )
}

fn karis([r, g, b, a]: Pixel) -> f32 {
    let divisor = a.max(1e-6);
    let luma = (0.2126 * (r / divisor) + 0.7152 * (g / divisor) + 0.0722 * (b / divisor)).max(0.0);
    let t = unit(luma - 1.0);
    1.0 + (1.0 / (1.0 + luma) - 1.0) * (t * t * (3.0 - 2.0 * t))
}

fn filter_pass<T>(
    out: &mut Vec<T>,
    [width, height]: [usize; 2],
    mut sample: impl FnMut([isize; 2]) -> T,
) -> Result<(), crate::CpuRenderError> {
    let area = width * height;
    crate::raster::reserve_vec(out, area)?;
    out.clear();
    for y in 0..height {
        for x in 0..width {
            out.push(sample([x as isize, y as isize]));
        }
    }
    Ok(())
}

// Keep the same tap order and interpolation for RGBA and shadow alpha.
trait Tap: Copy + Default {
    fn simple(input: &[Self]) -> bool;
    fn weight(self) -> f32;
    fn add(&mut self, sample: Self, weight: f32);
    fn scaled(self, weight: f32) -> Self;
    fn lerp(self, other: Self, t: f32) -> Self;
}
impl Tap for f32 {
    fn simple(_: &[Self]) -> bool {
        true
    }
    fn weight(self) -> f32 {
        1.0
    }
    fn add(&mut self, sample: Self, weight: f32) {
        *self += sample * weight;
    }
    fn scaled(self, weight: f32) -> Self {
        self * weight
    }
    fn lerp(self, other: Self, t: f32) -> Self {
        self + (other - self) * t
    }
}
impl Tap for Pixel {
    fn simple(input: &[Self]) -> bool {
        input.iter().all(|&[r, g, b, a]| r <= a && g <= a && b <= a)
    }
    fn weight(self) -> f32 {
        karis(self)
    }
    fn add(&mut self, sample: Self, weight: f32) {
        for (total, channel) in self.iter_mut().zip(sample) {
            *total += channel * weight;
        }
    }
    fn scaled(self, weight: f32) -> Self {
        crate::pixel::scale(self, weight)
    }
    fn lerp(self, other: Self, t: f32) -> Self {
        crate::pixel::lerp(self, other, t)
    }
}

fn gaussian<'a, T: Tap>(
    pass: &'a mut [Vec<T>; 2],
    input: &[T],
    mut size: [usize; 2],
    plan: fret_render::LayerBlur,
) -> Result<Filtered<'a, T>, crate::CpuRenderError> {
    let scale = T::scaled;
    let [mut first, mut second] = pass.each_mut();
    let mut source = input;
    let simple = T::simple(input);
    for _ in 0..plan.reductions() {
        let reduced = size.map(|side| side.div_ceil(2));
        filter_pass(first, reduced, |[x, y]| {
            let taps = [
                [2 * x, 2 * y],
                [2 * x + 1, 2 * y],
                [2 * x, 2 * y + 1],
                [2 * x + 1, 2 * y + 1],
            ];
            let mut sum = T::default();
            let mut weights = 0.0;
            for tap in taps {
                let sample = load(source, size, tap);
                let weight = if simple { 1.0 } else { sample.weight() };
                weights += weight;
                sum.add(sample, weight);
            }
            scale(sum, weights.recip())
        })?;
        (first, second) = (second, first);
        source = second;
        size = reduced;
    }
    let sigma = plan.sigma();
    let radius = (3.0 * sigma).ceil() as isize;
    // LayerBlur halves sigma until it is at most 4, so each side needs at most 12 taps.
    const MAX_TAPS: usize = 2 * 3 * 4 + 1;
    let mut taps = [0.0; MAX_TAPS];
    let weights = &mut taps[..(2 * radius + 1) as usize];
    for (weight, i) in weights.iter_mut().zip(-radius..=radius) {
        let n = i as f32 / sigma;
        *weight = (-0.5 * n * n).exp();
    }
    if simple {
        // Factor out normalization to preserve the shader's rounding order.
        let norm = weights.iter().copied().sum::<f32>().recip();
        convolve(first, source, size, weights, norm, true)?;
        convolve(second, first, size, weights, norm, false)?;
    } else {
        let kernel = |source: &[T], [x, y]: [isize; 2], [dx, dy]: [isize; 2]| {
            let mut sum = T::default();
            let mut total = 0.0;
            for (i, &base) in (-radius..=radius).zip(weights.iter()) {
                let sample = load(source, size, [x + i * dx, y + i * dy]);
                let weight = base * sample.weight();
                total += weight;
                sum.add(sample, weight);
            }
            scale(sum, total.recip())
        };
        filter_pass(first, size, |point| kernel(source, point, [1, 0]))?;
        filter_pass(second, size, |point| kernel(first, point, [0, 1]))?;
    }
    Ok(Filtered {
        pixels: second,
        size,
        stride: plan.stride() as f32,
    })
}

// Traverse one tap at a time within a row. Clip each shifted slice once,
// leaving the zero extension outside the slice and no bounds tests per tap.
fn convolve<T: Tap>(
    out: &mut Vec<T>,
    src: &[T],
    [width, height]: [usize; 2],
    weights: &[f32],
    norm: f32,
    horizontal: bool,
) -> Result<(), crate::CpuRenderError> {
    crate::raster::reserve_vec(out, src.len())?;
    out.clear();
    out.resize(src.len(), T::default());
    let r = weights.len() / 2;
    for (y, row) in out.chunks_exact_mut(width).enumerate() {
        for (tap, &weight) in weights.iter().enumerate() {
            let (from, to) = if horizontal {
                let offset = tap.abs_diff(r);
                if offset >= width {
                    continue;
                }
                // Positive offset samples to the right of the destination.
                let start = y * width + tap.saturating_sub(r);
                (
                    &src[start..start + width - offset],
                    &mut row[r.saturating_sub(tap)..],
                )
            } else {
                let sy = (y + tap).wrapping_sub(r);
                if sy >= height {
                    continue;
                }
                (&src[sy * width..(sy + 1) * width], &mut row[..])
            };
            let (groups, tail) = from.as_chunks::<4>();
            let (sums, rest) = to[..from.len()].as_chunks_mut::<4>();
            for (samples, sums) in groups.iter().zip(sums) {
                for i in 0..4 {
                    sums[i].add(samples[i], weight);
                }
            }
            for (&sample, sum) in tail.iter().zip(rest) {
                sum.add(sample, weight);
            }
        }
        for p in row {
            *p = p.scaled(norm);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
