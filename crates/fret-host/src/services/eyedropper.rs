//! One active system sampling request per service, including across provider swaps.

use fret_render::Color;
use std::{
    cell::RefCell,
    collections::VecDeque,
    fmt::Debug,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_EYEDROPPER_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Opaque identity of one screen sampling request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EyedropperRequestId(u64);

/// A provider sample in linear color space. Preserve positive HDR values.
#[derive(Debug, Clone, PartialEq)]
pub struct EyedropperSample {
    color: Color,
    source: Option<String>,
}

impl EyedropperSample {
    /// Reject nonfinite channels and clamp negative components and out-of-range alpha.
    pub fn new(color: Color) -> Option<Self> {
        [color.r, color.g, color.b, color.a]
            .into_iter()
            .all(f32::is_finite)
            .then(|| Self {
                color: Color {
                    r: color.r.max(0.0),
                    g: color.g.max(0.0),
                    b: color.b.max(0.0),
                    a: color.a.clamp(0.0, 1.0),
                },
                source: None,
            })
    }
    /// Attach a provider-specific source description.
    #[must_use]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }
    /// Sampled linear color with HDR values preserved.
    pub fn color(&self) -> Color {
        self.color
    }
    /// Optional provider source description.
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

/// Terminal status of a screen sampling request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EyedropperOutcome {
    /// A color was selected.
    Sampled(Color),
    /// Sampling ended without a selection.
    Cancelled,
    /// The provider could not return a sample.
    Unavailable,
}

/// Backend for asynchronous screen color selection.
pub trait EyedropperProvider: Debug {
    /// Whether the current session supports sampling.
    fn is_supported(&self) -> bool;
    /// Start sampling and report acceptance.
    fn begin(&mut self, id: EyedropperRequestId) -> bool;
    /// Revoke the specified sampling request.
    fn cancel(&mut self, id: EyedropperRequestId);
    /// Pop one completion, returning None when the queue is empty.
    fn poll(&mut self) -> Option<(EyedropperRequestId, EyedropperOutcome)>;
    /// Poll for a completion belonging to this request.
    fn poll_for(
        &mut self,
        id: EyedropperRequestId,
    ) -> Option<(EyedropperRequestId, EyedropperOutcome)> {
        self.poll().filter(|completion| completion.0 == id)
    }
}

/// Fallback provider that declines every sampling request.
#[derive(Debug, Default)]
pub struct NullEyedropperProvider {
    _private: (),
}

impl EyedropperProvider for NullEyedropperProvider {
    fn is_supported(&self) -> bool {
        false
    }
    fn begin(&mut self, _: EyedropperRequestId) -> bool {
        false
    }
    fn cancel(&mut self, _: EyedropperRequestId) {}
    fn poll(&mut self) -> Option<(EyedropperRequestId, EyedropperOutcome)> {
        None
    }
}

/// Coordinates one active sampling request and rejects stale completions.
#[derive(Debug)]
pub struct EyedropperService {
    provider: Box<dyn EyedropperProvider>,
    active: Option<EyedropperRequestId>,
    unavailable: bool,
}

impl Default for EyedropperService {
    fn default() -> Self {
        Self::new(NullEyedropperProvider::default())
    }
}

impl EyedropperService {
    /// Create an idle service with the given backend.
    pub fn new(provider: impl EyedropperProvider + 'static) -> Self {
        Self {
            provider: Box::new(provider),
            active: None,
            unavailable: false,
        }
    }
    /// Cancel the current request before replacing the backend.
    pub fn set_provider(&mut self, provider: impl EyedropperProvider + 'static) {
        self.cancel();
        self.provider = Box::new(provider);
    }
    /// Check availability on the active provider.
    pub fn is_supported(&self) -> bool {
        self.provider.is_supported()
    }
    /// Identity of the current request, if any.
    pub fn active(&self) -> Option<EyedropperRequestId> {
        self.active
    }

    /// A declined request returns None and delivers Unavailable once on poll.
    pub fn begin(&mut self) -> Option<EyedropperRequestId> {
        self.cancel();
        self.unavailable = true;
        let id = EyedropperRequestId(
            NEXT_EYEDROPPER_REQUEST_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .ok()?,
        );
        if self.is_supported() && self.provider.begin(id) {
            self.active = Some(id);
            self.unavailable = false;
        }
        self.active
    }
    /// Revoke the request and clear any pending refusal.
    pub fn cancel(&mut self) {
        self.unavailable = false;
        if let Some(id) = self.active.take() {
            self.provider.cancel(id);
        }
    }
    /// Take the current request's outcome once it is ready.
    pub fn poll(&mut self) -> Option<EyedropperOutcome> {
        if std::mem::take(&mut self.unavailable) {
            return Some(EyedropperOutcome::Unavailable);
        }
        while let Some((id, outcome)) = self
            .active
            .and_then(|active| self.provider.poll_for(active))
        {
            if Some(id) != self.active {
                continue;
            }
            self.active = None;
            return Some(match outcome {
                EyedropperOutcome::Sampled(color) => EyedropperSample::new(color)
                    .map_or(EyedropperOutcome::Cancelled, |sample| {
                        EyedropperOutcome::Sampled(sample.color())
                    }),
                other => other,
            });
        }
        None
    }
}

impl Drop for EyedropperService {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Debug, Default)]
struct SampleQueue {
    started: Vec<EyedropperRequestId>,
    cancelled: Vec<EyedropperRequestId>,
    completed: VecDeque<(EyedropperRequestId, EyedropperOutcome)>,
}

/// Clones share recorded requests and a FIFO completion queue.
#[derive(Debug, Default, Clone)]
pub struct MockEyedropperProvider(Rc<RefCell<SampleQueue>>);

impl MockEyedropperProvider {
    /// Snapshot requests accepted by the test provider.
    pub fn started(&self) -> Vec<EyedropperRequestId> {
        self.0.borrow().started.clone()
    }
    /// Snapshot requests cancelled by the service.
    pub fn cancelled(&self) -> Vec<EyedropperRequestId> {
        self.0.borrow().cancelled.clone()
    }
    /// Queue an outcome for a simulated request.
    pub fn complete(&self, id: EyedropperRequestId, outcome: EyedropperOutcome) {
        self.0.borrow_mut().completed.push_back((id, outcome));
    }
}

impl EyedropperProvider for MockEyedropperProvider {
    fn is_supported(&self) -> bool {
        true
    }
    fn begin(&mut self, id: EyedropperRequestId) -> bool {
        self.0.borrow_mut().started.push(id);
        true
    }
    fn cancel(&mut self, id: EyedropperRequestId) {
        self.0.borrow_mut().cancelled.push(id);
    }
    fn poll(&mut self) -> Option<(EyedropperRequestId, EyedropperOutcome)> {
        self.0.borrow_mut().completed.pop_front()
    }
    fn poll_for(
        &mut self,
        id: EyedropperRequestId,
    ) -> Option<(EyedropperRequestId, EyedropperOutcome)> {
        let mut queue = self.0.borrow_mut();
        let index = queue
            .completed
            .iter()
            .position(|completion| completion.0 == id)?;
        queue.completed.remove(index)
    }
}
