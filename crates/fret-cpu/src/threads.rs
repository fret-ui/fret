//! The caller owns the target and one band. Workers share only the prepared
//! frame and render into private packed rows. No borrowed memory crosses a
//! thread boundary and the last frame pin is released before signaling done.
use crate::{
    CpuPixelFormat, CpuRenderError,
    geometry::PixelRect,
    raster::{Band, Frame, Scratch, reserve_vec},
};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

const PIXELS_PER_BAND: usize = 65_536;
type Outcome = std::thread::Result<Result<usize, CpuRenderError>>;

#[derive(Default)]
pub(crate) struct BandPool {
    workers: Vec<Worker>,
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
            let mut slot = inbox.slot.lock().unwrap();
            loop {
                slot = inbox
                    .ready
                    .wait_while(slot, |s| s.job.is_none() && !s.stop)
                    .unwrap();
                if slot.stop {
                    return;
                }
                let job = slot.job.take().unwrap();
                let mut pixels = std::mem::take(&mut slot.pixels);
                drop(slot);
                let result =
                    panic::catch_unwind(AssertUnwindSafe(|| job.run(&mut scratch, &mut pixels)));
                drop(job);
                slot = inbox.slot.lock().unwrap();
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
        self.mailbox.slot.lock().unwrap().job = Some(job);
        self.mailbox.ready.notify_one();
    }

    fn finish(&self, band: &mut Band<'_>, rect: PixelRect, dirty: &[PixelRect]) -> Outcome {
        let slot = self.mailbox.slot.lock().unwrap();
        let mut slot = self
            .mailbox
            .ready
            .wait_while(slot, |s| s.done.is_none())
            .unwrap();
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
                    band.pixels[dst..dst + len].copy_from_slice(&slot.pixels[src..src + len]);
                }
            }
        }
        result
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.mailbox.slot.lock().unwrap().stop = true;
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
                pixels,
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
        let count = count
            .min(
                *self
                    .parallelism
                    .get_or_insert_with(|| thread::available_parallelism().map_or(1, usize::from)),
            )
            .min(region.height());
        while self.workers.len() + 1 < count {
            let Ok(worker) = Worker::spawn() else {
                break;
            };
            self.workers.push(worker);
        }
        let count = count.min(self.workers.len() + 1);
        let rows = region.height().div_ceil(count);
        let workers = &self.workers[..region.height().div_ceil(rows) - 1];
        let rect = |index: usize| {
            let y0 = region.y0 + (index * rows) as i64;
            PixelRect {
                y0,
                y1: (y0 + rows as i64).min(region.y1),
                ..region
            }
        };
        for (i, worker) in workers.iter().enumerate() {
            worker.submit(Job {
                frame: Arc::clone(frame),
                rect: rect(i + 1),
                format: band.format,
            });
        }
        // Drain all jobs even if allocation fails or a user material panics.
        let mut outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            frame.render_band(
                scratch,
                Band {
                    pixels: band.pixels,
                    y0: 0,
                    y1: rect(0).y1 as usize,
                    ..band
                },
            )
        }));
        for (i, worker) in workers.iter().enumerate() {
            let result = worker.finish(&mut band, rect(i + 1), dirty);
            outcome = match (outcome, result) {
                (Err(panic), _) | (_, Err(panic)) => Err(panic),
                (Ok(Err(error)), _) | (_, Ok(Err(error))) => Ok(Err(error)),
                (Ok(Ok(total)), Ok(Ok(n))) => Ok(Ok(total + n)),
            };
        }
        outcome.unwrap_or_else(|e| panic::resume_unwind(e))
    }
}

#[cfg(test)]
mod tests;
