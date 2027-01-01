//! The caller owns the target and one band. Workers share only the prepared
//! frame and render into private packed rows. No borrowed memory crosses a
//! thread boundary and the last frame pin is released before signaling done.
use crate::{
    CpuPixelFormat, CpuRenderError,
    geometry::PixelRect,
    raster::{Band, Frame, Scratch, peak_canvas_bytes, reserve_vec},
};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

const PIXELS_PER_BAND: usize = 65_536;
const PARALLEL_SCRATCH_LIMIT: u64 = 128 * 1024 * 1024;
type Outcome = std::thread::Result<Result<usize, CpuRenderError>>;

#[derive(Default)]
pub(crate) struct BandPool {
    workers: Vec<Worker>,
    bands: Vec<PixelRect>,
    parallelism: Option<usize>,
}

struct Job {
    frame: Arc<Frame>,
    rect: PixelRect,
    format: CpuPixelFormat,
}

#[derive(Default)]
struct Slot {
    job: Option<Job>,
    done: Option<Outcome>,
    pixels: Vec<u8>,
    stop: bool,
}

#[derive(Default)]
struct Mailbox {
    slot: Mutex<Slot>,
    ready: Condvar,
}

struct Worker {
    mailbox: Arc<Mailbox>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn() -> std::io::Result<Self> {
        let mailbox = Arc::new(Mailbox::default());
        let inbox = Arc::clone(&mailbox);
        let thread = thread::Builder::new().spawn(move || {
            let mut scratch = Scratch::default();
            let mut slot = inbox.slot.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                slot = inbox
                    .ready
                    .wait_while(slot, |s| s.job.is_none() && !s.stop)
                    .unwrap_or_else(|e| e.into_inner());
                if slot.stop {
                    return;
                }
                let job = slot.job.take().unwrap();
                let mut pixels = std::mem::take(&mut slot.pixels);
                drop(slot);
                let result =
                    panic::catch_unwind(AssertUnwindSafe(|| job.run(&mut scratch, &mut pixels)));
                drop(job);
                slot = inbox.slot.lock().unwrap_or_else(|e| e.into_inner());
                slot.pixels = pixels;
                slot.done = Some(result);
                inbox.ready.notify_one();
            }
        })?;
        Ok(Self {
            mailbox,
            thread: Some(thread),
        })
    }

    fn submit(&self, job: Job) {
        self.mailbox
            .slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .job = Some(job);
        self.mailbox.ready.notify_one();
    }

    fn finish(&self, band: &mut Band<'_>, rect: PixelRect, dirty: &[PixelRect]) -> Outcome {
        let slot = self.mailbox.slot.lock().unwrap_or_else(|e| e.into_inner());
        let mut slot = self
            .mailbox
            .ready
            .wait_while(slot, |s| s.done.is_none())
            .unwrap_or_else(|e| e.into_inner());
        let result = slot.done.take().unwrap();
        if matches!(result, Ok(Ok(_))) {
            for region in dirty {
                let area = rect.intersection(*region);
                if area.is_empty() {
                    continue;
                }
                for y in area.y0..area.y1 {
                    let src = rect.index(area.x0, y) * 4;
                    let dst = y as usize * band.stride + area.x0 as usize * 4;
                    let len = area.width() * 4;
                    let source = &slot.pixels[src..src + len];
                    match &mut band.pixels {
                        crate::Pixels::Bytes(p) => p[dst..dst + len].copy_from_slice(source),
                        crate::Pixels::Words(p) => {
                            for (word, &bytes) in
                                p[dst / 4..].iter_mut().zip(source.as_chunks::<4>().0)
                            {
                                *word = u32::from_ne_bytes(bytes);
                            }
                        }
                    }
                }
            }
        }
        result
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.mailbox
            .slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop = true;
        self.mailbox.ready.notify_one();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Job {
    fn run(&self, scratch: &mut Scratch, pixels: &mut Vec<u8>) -> Result<usize, CpuRenderError> {
        let len = self.rect.area() * 4;
        reserve_vec(pixels, len)?;
        pixels.resize(len, 0);
        self.frame.render_band(
            scratch,
            Band {
                pixels: crate::Pixels::Bytes(pixels),
                x0: self.rect.x0 as usize,
                y0: self.rect.y0 as usize,
                y1: self.rect.y1 as usize,
                stride: self.rect.width() * 4,
                format: self.format,
            },
        )
    }
}

impl BandPool {
    pub fn render(
        &mut self,
        frame: &Arc<Frame>,
        scratch: &mut Scratch,
        mut band: Band<'_>,
        requested: usize,
    ) -> Result<usize, CpuRenderError> {
        let dirty = &frame.dirty[..frame.count];
        let area = dirty
            .iter()
            .map(|r| r.area())
            .fold(0usize, usize::saturating_add);
        let count = requested.min(area / PIXELS_PER_BAND);
        if count < 2 {
            return frame.render_band(scratch, band);
        }
        let region = dirty
            .iter()
            .copied()
            .fold(PixelRect::default(), PixelRect::union);
        let mut count = count
            .min(
                *self
                    .parallelism
                    .get_or_insert_with(|| thread::available_parallelism().map_or(1, usize::from)),
            )
            .min(region.height());
        let bands = &mut self.bands;
        let expanded = frame.scene.spatial() || frame.scene.has_backdrops();
        let single = if expanded {
            frame.scene.replay_region(region, frame.extent).area()
        } else {
            0
        };
        loop {
            bands.clear();
            if count < 2 {
                return frame.render_band(scratch, band);
            }
            let rows = region.height().div_ceil(count);
            let mut packed = 0usize;
            for i in 0..region.height().div_ceil(rows) {
                let y0 = region.y0 + (i * rows) as i64;
                let strip = PixelRect {
                    y0,
                    y1: (y0 + rows as i64).min(region.y1),
                    ..region
                };
                let rect = dirty
                    .iter()
                    .map(|r| strip.intersection(*r))
                    .fold(PixelRect::default(), PixelRect::union);
                if !rect.is_empty() {
                    packed = packed.saturating_add(rect.area());
                    bands.push(rect);
                }
            }
            // Avoid allocating mostly empty rows for widely separated columns.
            if bands.len() < 2 || packed > area.saturating_mul(4) {
                return frame.render_band(scratch, band);
            }
            if !expanded {
                break;
            }
            // A narrow inset can still force every worker to reconstruct the
            // same crop. Account for signed offscreen filter inputs as well.
            let mut replayed = 0usize;
            let mut bytes = 0u64;
            for &rect in bands.iter() {
                let replay = frame.scene.replay_region(rect, frame.extent);
                replayed = replayed.saturating_add(replay.area());
                if frame.scene.spatial() {
                    bytes =
                        bytes.saturating_add(peak_canvas_bytes(scratch, &frame.scene, &[replay])?);
                }
            }
            if replayed <= single.saturating_add(single / 2) && bytes <= PARALLEL_SCRATCH_LIMIT {
                break;
            }
            count /= 2;
        }
        while self.workers.len() + 1 < bands.len() {
            let Ok(worker) = Worker::spawn() else {
                return frame.render_band(scratch, band);
            };
            self.workers.push(worker);
        }
        let jobs = self.workers.iter().zip(&bands[1..]);
        for (worker, &rect) in jobs.clone() {
            worker.submit(Job {
                frame: Arc::clone(frame),
                rect,
                format: band.format,
            });
        }
        // Drain all jobs even if allocation fails or a user material panics.
        let mut outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            frame.render_band(
                scratch,
                Band {
                    pixels: match &mut band.pixels {
                        crate::Pixels::Bytes(p) => crate::Pixels::Bytes(p),
                        crate::Pixels::Words(p) => crate::Pixels::Words(p),
                    },
                    y0: 0,
                    y1: bands[0].y1 as usize,
                    ..band
                },
            )
        }));
        let mut secondary = Vec::new();
        for (worker, &rect) in jobs {
            let result = worker.finish(&mut band, rect, dirty);
            outcome = match (outcome, result) {
                (Err(first), Err(other)) => {
                    secondary.push(other);
                    Err(first)
                }
                (Err(panic), _) | (_, Err(panic)) => Err(panic),
                (Ok(Err(error)), _) | (_, Ok(Err(error))) => Ok(Err(error)),
                (Ok(Ok(total)), Ok(Ok(n))) => Ok(Ok(total + n)),
            };
        }
        // Arbitrary panic payloads may themselves panic in Drop. Only run
        // destructors after the last pin is gone and preserve the first panic.
        for payload in secondary {
            if let Err(nested) = panic::catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                // A recursively panicking payload cannot be safely destroyed.
                std::mem::forget(nested);
            }
        }
        outcome.unwrap_or_else(|e| panic::resume_unwind(e))
    }
}

#[cfg(test)]
mod tests;
