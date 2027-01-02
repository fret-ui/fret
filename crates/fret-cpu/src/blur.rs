use crate::geometry::PixelRect;
use crate::pixel::{Pixel, Pixel16, pixel16, unit};

type Sample = Pixel16;

const MAX_SAMPLE: f32 = u16::MAX as f32;

/// Scratch for a separable box filter. Integer sums make the result independent of the
/// starting row or column, so banded and partial redraws produce identical pixels.
#[derive(Debug, Default)]
pub(crate) struct Blur {
    #[cfg(test)]
    pub(crate) passes: usize,
    horizontal: Vec<Sample>,
    row_quant: Vec<Sample>,
    vertical: Vec<[u32; 4]>,
    wide: Vec<[u64; 4]>,
}

impl Blur {
    pub fn apply(
        &mut self,
        pixels: &mut [Pixel],
        canvas: PixelRect,
        output: PixelRect,
        radius: usize,
        composite: impl FnMut(i64, i64, Pixel, &mut Pixel),
    ) {
        self.run(pixels, canvas, output, radius, composite);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn apply_u16(
        &mut self,
        pixels: &mut [Pixel16],
        canvas: PixelRect,
        output: PixelRect,
        radius: usize,
        composite: impl FnMut(i64, i64, Pixel16, &mut Pixel16),
    ) {
        self.run(pixels, canvas, output, radius, composite);
    }

    fn run<P: BackdropPixel>(
        &mut self,
        pixels: &mut [P],
        canvas: PixelRect,
        output: PixelRect,
        radius: usize,
        mut composite: impl FnMut(i64, i64, P, &mut P),
    ) {
        #[cfg(test)]
        {
            self.passes += 1;
        }
        let width = output.width();
        let sample = output.expand(radius, canvas);
        let kernel = 2 * radius as u64 + 1;
        let avg = BoxAverage::new(kernel);
        let narrow = kernel <= u64::from(u16::MAX);
        self.horizontal.resize(width * sample.height(), [0; 4]);
        let x0 = (output.x0 - sample.x0) as usize;
        for (y, row) in (sample.y0..sample.y1).zip(self.horizontal.chunks_exact_mut(width)) {
            let start = canvas.index(sample.x0, y);
            let data = P::samples(&pixels[start..start + sample.width()], &mut self.row_quant);
            if avg.short != 0 {
                horizontal::<u32>(row, data, x0, radius, |v| avg.round_short(v));
            } else if narrow {
                horizontal::<u32>(row, data, x0, radius, |v| avg.round(u64::from(v)));
            } else {
                horizontal::<u64>(row, data, x0, radius, |v| avg.round(v));
            }
        }
        let y0 = (output.y0 - sample.y0) as usize;
        let row = |i: usize| &self.horizontal[i * width..(i + 1) * width];
        let last = sample.height() - 1;
        if narrow {
            self.vertical.resize(width, [0; 4]);
            init_vertical(&mut self.vertical, &self.horizontal, y0, radius);
        } else {
            self.wide.resize(width, [0; 4]);
            init_vertical(&mut self.wide, &self.horizontal, y0, radius);
        }
        for y in output.y0..output.y1 {
            let center = (y - sample.y0) as usize;
            let leaving = row(center.saturating_sub(radius));
            let entering = row((center + 1).saturating_add(radius).min(last));
            let start = canvas.index(output.x0, y);
            let dst = &mut pixels[start..start + width];
            for (x, pixel) in dst.iter_mut().enumerate() {
                let filtered = if narrow {
                    P::average(self.vertical[x], &avg)
                } else {
                    P::average(self.wide[x], &avg)
                };
                composite(output.x0 + x as i64, y, filtered, pixel);
            }
            if narrow {
                update_vertical(&mut self.vertical, leaving, entering);
            } else {
                update_vertical(&mut self.wide, leaving, entering);
            }
        }
    }
}

trait BackdropPixel: Sized {
    fn samples<'a>(src: &'a [Self], scratch: &'a mut Vec<Sample>) -> &'a [Sample];
    fn average<T: Lane>(sum: [T; 4], avg: &BoxAverage) -> Self;
}

impl BackdropPixel for Pixel {
    fn samples<'a>(src: &'a [Self], scratch: &'a mut Vec<Sample>) -> &'a [Sample] {
        scratch.resize(src.len(), [0; 4]);
        for (dst, &p) in scratch.iter_mut().zip(src) {
            *dst = pixel16(p);
        }
        scratch
    }
    #[inline]
    fn average<T: Lane>(sum: [T; 4], avg: &BoxAverage) -> Self {
        sum.map(|v| v.into() as f32 * avg.normalization)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl BackdropPixel for Pixel16 {
    fn samples<'a>(src: &'a [Self], _: &'a mut Vec<Sample>) -> &'a [Sample] {
        src
    }
    #[inline]
    fn average<T: Lane>(sum: [T; 4], avg: &BoxAverage) -> Self {
        avg.pixel(sum)
    }
}

// Subtract before adding: even a full white kernel fits in four u32 lanes
// through 65535 taps. Widen only for the final reciprocal multiply.
trait Lane:
    Copy
    + From<u16>
    + From<u32>
    + Into<u64>
    + std::ops::Add<Output = Self>
    + std::ops::AddAssign
    + std::ops::SubAssign
    + std::ops::Mul<Output = Self>
{
}
impl Lane for u32 {}
impl Lane for u64 {}

#[inline]
fn step<T: Lane>(sum: &mut [T; 4], leaving: Sample, entering: Sample) {
    for i in 0..4 {
        sum[i] -= T::from(leaving[i]);
        sum[i] += T::from(entering[i]);
    }
}

fn horizontal<T: Lane>(
    out: &mut [Sample],
    data: &[Sample],
    x0: usize,
    radius: usize,
    normalize: impl Fn(T) -> u16,
) {
    // The sample rect starts at max(canvas.x0, output.x0 - radius).
    let left = radius - x0;
    let last = data.len() - 1;
    let right = radius.saturating_sub(last - x0);
    let end = x0.saturating_add(radius).min(last);
    let mut sum = std::array::from_fn(|i| {
        T::from(data[0][i]) * T::from(left as u32) + T::from(data[last][i]) * T::from(right as u32)
    });
    for pixel in &data[..=end] {
        for i in 0..4 {
            sum[i] += T::from(pixel[i]);
        }
    }

    out[0] = sum.map(&normalize);
    let rest = &mut out[1..];
    let (left_clamp, rest) = rest.split_at_mut(left.min(rest.len()));
    let entering = &data[end + 1..];
    // On tiny canvases both ends can be clamped simultaneously.
    for (pixel, &b) in left_clamp
        .iter_mut()
        .zip(entering.iter().chain(std::iter::repeat(&data[last])))
    {
        step(&mut sum, data[0], b);
        *pixel = sum.map(&normalize);
    }
    let entering = &entering[left.min(entering.len())..];
    let (interior, right_clamp) = rest.split_at_mut(entering.len().min(rest.len()));
    let (leaving, tail) = data.split_at(interior.len());
    for ((pixel, &a), &b) in interior.iter_mut().zip(leaving).zip(entering) {
        step(&mut sum, a, b);
        *pixel = sum.map(&normalize);
    }
    for (pixel, &a) in right_clamp.iter_mut().zip(tail) {
        step(&mut sum, a, data[last]);
        *pixel = sum.map(&normalize);
    }
}

fn init_vertical<T: Lane>(sums: &mut [[T; 4]], src: &[Sample], y0: usize, radius: usize) {
    let width = sums.len();
    let last = src.len() / width - 1;
    let row = |i: usize| &src[i * width..(i + 1) * width];
    let top = T::from((radius - y0) as u32);
    let bottom = T::from(radius.saturating_sub(last - y0) as u32);

    for ((sum, a), b) in sums.iter_mut().zip(row(0)).zip(row(last)) {
        *sum = std::array::from_fn(|i| T::from(a[i]) * top + T::from(b[i]) * bottom);
    }
    for y in 0..=y0.saturating_add(radius).min(last) {
        for (sum, pixel) in sums.iter_mut().zip(row(y)) {
            for i in 0..4 {
                sum[i] += T::from(pixel[i]);
            }
        }
    }
}

fn update_vertical<T: Lane>(sums: &mut [[T; 4]], leaving: &[Sample], entering: &[Sample]) {
    for ((sum, &a), &b) in sums
        .as_flattened_mut()
        .iter_mut()
        .zip(leaving.as_flattened())
        .zip(entering.as_flattened())
    {
        *sum -= T::from(a);
        *sum += T::from(b);
    }
}

// The radius is bounded by a u32 viewport side. Thus d < 2^33 and
// n = sum + d/2 < 2^49. Rounding the reciprocal up adds less than
// n/2^82 < 1/d to n/d, never enough to reach the next integer. The
// entire product fits in 99 bits, even at the largest legal radius.
struct BoxAverage {
    multiplier: u128,
    small: u64,
    short: u32,
    bias: u64,
    normalization: f32,
}
impl BoxAverage {
    fn new(kernel: u64) -> Self {
        Self {
            multiplier: (1u128 << 82).div_ceil(u128::from(kernel)),
            short: if (2..=255).contains(&kernel) {
                (1u64 << 32).div_ceil(kernel) as u32
            } else {
                0
            },
            small: if kernel <= 65535 {
                (1u64 << 48).div_ceil(kernel)
            } else {
                0
            },
            bias: kernel / 2,
            normalization: (kernel as f32 * MAX_SAMPLE).recip(),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[inline]
    fn pixel<T: Lane>(&self, sum: [T; 4]) -> Sample {
        if self.short != 0 {
            sum.map(|v| self.round_short(v.into() as u32))
        } else {
            sum.map(|v| self.round(v.into()))
        }
    }
    // For 1 < d <= 255 the biased numerator is below 2^24. The error
    // from rounding the reciprocal up is less than 1/256 < 1/d.
    #[inline]
    fn round_short(&self, sum: u32) -> u16 {
        let n = sum + self.bias as u32;
        ((u64::from(n) * u64::from(self.short)) >> 32) as u16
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

pub(super) type AxisSample = (usize, usize, f32);

/// Scratch shared by all spatial layer effects in a replay band.
#[derive(Debug, Default)]
pub(crate) struct LayerFilters {
    pass: [Vec<Pixel>; 2],
    alpha: [Vec<f32>; 2],
    silhouette: Vec<f32>,
    x_table: Vec<AxisSample>,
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
            filtered.expand_with_table(pixels, size, &mut self.x_table)?;
        }
        if let Some(shadow) = effect.drop_shadow {
            crate::raster::reserve_vec(&mut self.silhouette, pixels.len())?;
            self.silhouette.clear();
            self.silhouette.extend(pixels.iter().map(|p| p[3]));
            if let Some(plan) = fret_render::LayerBlur::new(shadow.blur, scale_factor) {
                let filtered = gaussian(&mut self.alpha, &self.silhouette, size, plan)?;
                filtered.expand_with_table(&mut self.silhouette, size, &mut self.x_table)?;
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
                    let mask = &self.silhouette[start..start + overlap];
                    if mask.iter().all(|&s| s == 0.0) {
                        continue;
                    }
                    for (p, &s) in row[dst_x..].iter_mut().zip(mask) {
                        if s == 0.0 {
                            continue;
                        }
                        *p = crate::pixel::src_over(*p, crate::pixel::scale(tint, s));
                    }
                }
                return Ok(());
            }
            let [width, height] = size;
            for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
                let sy = y as f32 + 0.5 - offset[1];
                if sy <= -0.5 || sy >= height as f32 + 0.5 {
                    continue;
                }
                let top = (sy - 0.5).floor() as isize;
                let first = top.max(0) as usize;
                let end = ((top + 2) as usize).min(height);
                if self.silhouette[first * width..end * width]
                    .iter()
                    .all(|&s| s == 0.0)
                {
                    continue;
                }
                for (x, pixel) in row.iter_mut().enumerate() {
                    let sx = x as f32 + 0.5 - offset[0];
                    if sx <= -0.5 || sx >= width as f32 + 0.5 {
                        continue;
                    }
                    let alpha = bilinear([sx, sy], |point| load(&self.silhouette, size, point));
                    if alpha == 0.0 {
                        continue;
                    }
                    *pixel = crate::pixel::src_over(*pixel, crate::pixel::scale(tint, alpha));
                }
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
    #[cfg(test)]
    fn expand(&self, out: &mut [T], size: [usize; 2]) {
        self.expand_with_table(out, size, &mut Vec::new()).unwrap();
    }

    fn expand_with_table(
        &self,
        out: &mut [T],
        [width, height]: [usize; 2],
        x_table: &mut Vec<AxisSample>,
    ) -> Result<(), crate::CpuRenderError> {
        let lerp = T::lerp;
        if self.stride == 1.0 && width.max(height) < 1 << 23 {
            out.copy_from_slice(self.pixels);
            return Ok(());
        }
        let [w, h] = self.size;
        let axis = |i: usize, side: usize| {
            let p = ((i as f32 + 0.5) / self.stride).clamp(0.5, side as f32 - 0.5) - 0.5;
            let a = (p as usize).min(side - 1);
            (a, (a + 1).min(side - 1), p - p.floor())
        };
        crate::raster::reserve_vec(x_table, width)?;
        x_table.clear();
        x_table.extend((0..width).map(|x| axis(x, w)));
        for (y, row) in out.chunks_exact_mut(width).enumerate() {
            let (a, b, v) = axis(y, h);
            let top = &self.pixels[a * w..(a + 1) * w];
            let bottom = &self.pixels[b * w..(b + 1) * w];
            for (pixel, &(i, j, u)) in row.iter_mut().zip(x_table.iter()) {
                *pixel = lerp(lerp(top[i], top[j], u), lerp(bottom[i], bottom[j], u), v);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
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
    fn plus(self, other: Self) -> Self;
    fn add(&mut self, sample: Self, weight: f32);
    fn scaled(self, weight: f32) -> Self;
    fn lerp(self, other: Self, t: f32) -> Self;
}
impl Tap for f32 {
    fn simple(_: &[Self]) -> bool {
        true
    }
    fn plus(self, other: Self) -> Self {
        self + other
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
    fn plus(self, other: Self) -> Self {
        std::array::from_fn(|i| self[i] + other[i])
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

// Outside the attachment the shader samples transparent black, so even
// a partial block at the right or bottom still divides by four.
fn reduce<T: Tap>(
    out: &mut Vec<T>,
    src: &[T],
    [w, h]: [usize; 2],
) -> Result<(), crate::CpuRenderError> {
    let width = w.div_ceil(2);
    let area = width * h.div_ceil(2);
    crate::raster::reserve_vec(out, area)?;
    out.resize(area, T::default());
    let mut rows = src.chunks_exact(w);
    for dst in out.chunks_exact_mut(width) {
        let top = rows.next().unwrap();
        let (a, right) = top.as_chunks::<2>();
        if let Some(bottom) = rows.next() {
            let (b, edge) = bottom.as_chunks::<2>();
            for ((pixel, &[p, q]), &[r, s]) in dst.iter_mut().zip(a).zip(b) {
                *pixel = p.plus(q).plus(r).plus(s).scaled(0.25);
            }
            if let [p] = right {
                dst[a.len()] = p.plus(edge[0]).scaled(0.25);
            }
        } else {
            for (pixel, &[p, q]) in dst.iter_mut().zip(a) {
                *pixel = p.plus(q).scaled(0.25);
            }
            if let [p] = right {
                dst[a.len()] = p.scaled(0.25);
            }
        }
    }
    Ok(())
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
        if simple {
            reduce(first, source, size)?;
        } else {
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
                    let weight = sample.weight();
                    weights += weight;
                    sum.add(sample, weight);
                }
                scale(sum, weights.recip())
            })?;
        }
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

#[inline]
fn add_row<T: Tap>(dst: &mut [T], src: &[T], weight: f32) {
    for (sum, &sample) in dst.iter_mut().zip(src) {
        sum.add(sample, weight);
    }
}

#[inline]
fn add_pair<T: Tap>(dst: &mut [T], left: &[T], right: &[T], weight: f32) {
    for ((sum, &a), &b) in dst.iter_mut().zip(left).zip(right) {
        sum.add(a.plus(b), weight);
    }
}

fn convolve<T: Tap>(
    out: &mut Vec<T>,
    src: &[T],
    [width, height]: [usize; 2],
    weights: &[f32],
    norm: f32,
    horizontal: bool,
) -> Result<(), crate::CpuRenderError> {
    crate::raster::reserve_vec(out, src.len())?;
    out.resize(src.len(), T::default());
    let r = weights.len() / 2;
    let row = |y: usize| &src[y * width..(y + 1) * width];
    for (y, dst) in out.chunks_exact_mut(width).enumerate() {
        let center = row(y);
        // Narrow rows have little paired interior. Keep the shader's exact
        // accumulation order and avoid splitting each tap into three spans.
        if width < 32 {
            dst.fill(T::default());
            for (tap, &weight) in weights.iter().enumerate() {
                if horizontal {
                    let k = tap.abs_diff(r);
                    if k < width {
                        add_row(
                            &mut dst[r.saturating_sub(tap)..],
                            &center[tap.saturating_sub(r)..],
                            weight,
                        );
                    }
                } else {
                    let sy = (y + tap).wrapping_sub(r);
                    if sy < height {
                        add_row(dst, row(sy), weight);
                    }
                }
            }
        } else {
            // The center weight is exp(0) == 1. Missing neighbors contribute zero.
            dst.copy_from_slice(center);
            for (k, &weight) in weights[r..].iter().enumerate().skip(1) {
                if horizontal {
                    // r <= 12 and width >= 32, so the two edge strips never overlap.
                    let (left, rest) = dst.split_at_mut(k);
                    let (middle, right) = rest.split_at_mut(width - 2 * k);
                    add_row(left, &center[k..], weight);
                    add_pair(middle, center, &center[2 * k..], weight);
                    add_row(right, &center[width - 2 * k..], weight);
                } else {
                    match (y >= k, y + k < height) {
                        (true, true) => add_pair(dst, row(y - k), row(y + k), weight),
                        (true, false) => add_row(dst, row(y - k), weight),
                        (false, true) => add_row(dst, row(y + k), weight),
                        (false, false) => break,
                    }
                }
            }
        }
        for p in dst {
            *p = p.scaled(norm);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod filter_regressions {
    use super::*;

    #[test]
    fn box_extremes_across_accumulator_and_reciprocal_widths() {
        let canvas = PixelRect::new(2, 2);
        let mut blur = Blur::default();
        for radius in [0, 1, 127, 128, 32767, 32768, u32::MAX as usize] {
            let mut pixels = [[0; 4]; 4];
            for (i, p) in pixels.iter_mut().enumerate() {
                *p = [
                    u16::MAX,
                    if i % 2 == 0 { 0 } else { u16::MAX },
                    if i < 2 { 0 } else { u16::MAX },
                    1,
                ];
            }
            blur.apply_u16(&mut pixels, canvas, canvas, radius, |_, _, src, dst| {
                *dst = src
            });
            let r = radius as u64;
            let low = ((65535 * r + r) / (2 * r + 1)) as u16;
            let pair = [low, u16::MAX - low];
            for (i, p) in pixels.into_iter().enumerate() {
                assert_eq!(p, [u16::MAX, pair[i % 2], pair[i / 2], 1], "radius {r}");
            }
        }
    }

    #[test]
    fn short_reciprocal_is_exact_at_every_rounding_boundary() {
        for radius in 1..=127 {
            let k = 2 * radius + 1;
            let avg = BoxAverage::new(k);
            for code in 0..65535 {
                let end = code * k + radius;
                assert_eq!(avg.round_short(end as u32), code as u16);
                assert_eq!(avg.round_short((end + 1) as u32), code as u16 + 1);
            }
        }
    }

    #[test]
    fn paired_taps_match_zero_extended_scalar_convolution() {
        let weights: Vec<_> = (-12..=12)
            .map(|i| (-0.5 * (i as f32 / 4.0).powi(2)).exp())
            .collect();
        let norm = weights.iter().sum::<f32>().recip();
        for size in [[32, 1], [35, 7], [67, 39]] {
            let [w, h] = size;
            let src: Vec<_> = (0..w * h).map(|i| (i % 17) as f32 / 16.0).collect();
            let rgba: Vec<_> = src.iter().map(|&v| [v; 4]).collect();
            for horizontal in [true, false] {
                let mut alpha = Vec::new();
                let mut color = Vec::new();
                convolve(&mut alpha, &src, size, &weights, norm, horizontal).unwrap();
                convolve(&mut color, &rgba, size, &weights, norm, horizontal).unwrap();
                for i in 0..src.len() {
                    let [x, y] = [(i % w) as isize, (i / w) as isize];
                    let mut expected = 0.0;
                    for (k, &weight) in (-12..=12).zip(&weights) {
                        let point = if horizontal { [x + k, y] } else { [x, y + k] };
                        expected += load(&src, size, point) * weight;
                    }
                    assert!((alpha[i] - expected * norm).abs() < 4.0 * f32::EPSILON);
                    assert_eq!(color[i], [alpha[i]; 4]);
                }
            }
        }
    }
}
