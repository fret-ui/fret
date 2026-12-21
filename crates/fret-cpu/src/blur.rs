use crate::geometry::PixelRect;
use crate::pixel::{Pixel, unit};

type Sample = [u16; 4];
type Sum = [u64; 4];
const MAX_SAMPLE: f32 = u16::MAX as f32;

/// Scratch for a separable box filter. Integer sums make the result independent of the
/// starting row or column, so banded and partial redraws produce identical pixels.
#[derive(Debug, Default)]
pub(crate) struct Blur {
    horizontal: Vec<Sample>,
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
        let width = output.width();
        let sample = output.expand(radius, canvas);
        let radius = radius as i64;
        let kernel = 2 * radius as u64 + 1;
        self.horizontal.resize(width * sample.height(), [0; 4]);
        let x_range = (canvas.x0, canvas.x1 - 1);
        for (y, row) in (sample.y0..sample.y1).zip(self.horizontal.chunks_exact_mut(width)) {
            let get = |x| {
                pixels[canvas.index(x, y)].map(|value| (unit(value) * MAX_SAMPLE).round() as u16)
            };
            let mut sum = start_sum(output.x0, radius, x_range, get);
            for (x, pixel) in (output.x0..output.x1).zip(row) {
                *pixel = sum.map(|value| ((value + kernel / 2) / kernel) as u16);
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
        let normalization = (kernel as f32 * MAX_SAMPLE).recip();
        for y in output.y0..output.y1 {
            for (column, sum) in self.vertical.iter_mut().enumerate() {
                let x = output.x0 + column as i64;
                let filtered = sum.map(|v| v as f32 * normalization);
                composite(x, y, filtered, &mut pixels[canvas.index(x, y)]);
                step(sum, y, radius, y_range, |y| get(column, y));
            }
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
    silhouette: Vec<Pixel>,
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
            let filtered = gaussian(&mut self.pass, pixels, size, plan, false)?;
            for (index, pixel) in pixels.iter_mut().enumerate() {
                *pixel = filtered.sample_reduced(center(index, size));
            }
        }
        if let Some(shadow) = effect.drop_shadow {
            crate::raster::reserve_vec(&mut self.silhouette, pixels.len())?;
            self.silhouette.resize(pixels.len(), [0.0; 4]);
            if let Some(plan) = fret_render::LayerBlur::new(shadow.blur, scale_factor) {
                let filtered = gaussian(&mut self.pass, pixels, size, plan, true)?;
                for (index, pixel) in self.silhouette.iter_mut().enumerate() {
                    *pixel = filtered.sample_reduced(center(index, size));
                }
            } else {
                self.silhouette.copy_from_slice(pixels);
            }
            let offset = shadow.offset.map(|value| value * scale_factor);
            let tint = crate::pixel::premultiply(shadow.color);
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
                let alpha = bilinear(shifted, |point| load(&self.silhouette, size, point))[3];
                *pixel = crate::pixel::src_over(*pixel, crate::pixel::scale(tint, alpha));
            }
        }
        Ok(())
    }
}

struct Filtered<'a> {
    pixels: &'a [Pixel],
    size: [usize; 2],
    stride: f32,
}

impl Filtered<'_> {
    fn sample_reduced(&self, center: [f32; 2]) -> Pixel {
        let point = std::array::from_fn(|axis| {
            (center[axis] / self.stride).clamp(0.5, self.size[axis] as f32 - 0.5)
        });
        bilinear(point, |point| load(self.pixels, self.size, point))
    }
}

fn center(index: usize, [width, _]: [usize; 2]) -> [f32; 2] {
    [(index % width) as f32 + 0.5, (index / width) as f32 + 0.5]
}

fn load(pixels: &[Pixel], [width, height]: [usize; 2], [x, y]: [isize; 2]) -> Pixel {
    if (x as usize) < width && (y as usize) < height {
        pixels[y as usize * width + x as usize]
    } else {
        [0.0; 4]
    }
}

fn bilinear([x, y]: [f32; 2], sample: impl Fn([isize; 2]) -> Pixel) -> Pixel {
    use crate::pixel::lerp;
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

fn karis([r, g, b, a]: Pixel, alpha_only: bool) -> f32 {
    if alpha_only {
        return 1.0;
    }
    let divisor = a.max(1e-6);
    let luma = (0.2126 * (r / divisor) + 0.7152 * (g / divisor) + 0.0722 * (b / divisor)).max(0.0);
    let t = unit(luma - 1.0);
    1.0 + (1.0 / (1.0 + luma) - 1.0) * (t * t * (3.0 - 2.0 * t))
}

fn filter_pass(
    out: &mut Vec<Pixel>,
    [width, height]: [usize; 2],
    mut sample: impl FnMut([isize; 2]) -> Pixel,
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

fn gaussian<'a>(
    pass: &'a mut [Vec<Pixel>; 2],
    input: &[Pixel],
    mut size: [usize; 2],
    plan: fret_render::LayerBlur,
    alpha_only: bool,
) -> Result<Filtered<'a>, crate::CpuRenderError> {
    use crate::pixel::scale;
    let [mut first, mut second] = pass.each_mut();
    let mut source = input;
    for _ in 0..plan.reductions() {
        let reduced = size.map(|side| side.div_ceil(2));
        filter_pass(first, reduced, |[x, y]| {
            let taps = [
                [2 * x, 2 * y],
                [2 * x + 1, 2 * y],
                [2 * x, 2 * y + 1],
                [2 * x + 1, 2 * y + 1],
            ];
            let mut sum = [0.0; 4];
            let mut weights = 0.0;
            for tap in taps {
                let sample = load(source, size, tap);
                let weight = karis(sample, alpha_only);
                weights += weight;
                for (total, channel) in sum.iter_mut().zip(sample) {
                    *total += channel * weight;
                }
            }
            scale(sum, weights.recip())
        })?;
        (first, second) = (second, first);
        source = second;
        size = reduced;
    }
    let sigma = plan.sigma();
    let radius = (3.0 * sigma).ceil() as isize;
    let kernel = |source: &[Pixel], [x, y]: [isize; 2], [dx, dy]: [isize; 2]| {
        let mut sum = [0.0; 4];
        let mut weights = 0.0;
        for i in -radius..=radius {
            let sample = load(source, size, [x + i * dx, y + i * dy]);
            let n = i as f32 / sigma;
            let weight = (-0.5 * n * n).exp() * karis(sample, alpha_only);
            weights += weight;
            for (total, channel) in sum.iter_mut().zip(sample) {
                *total += channel * weight;
            }
        }
        scale(sum, weights.recip())
    };
    filter_pass(first, size, |point| kernel(source, point, [1, 0]))?;
    filter_pass(second, size, |point| kernel(first, point, [0, 1]))?;
    Ok(Filtered {
        pixels: second,
        size,
        stride: plan.stride() as f32,
    })
}
