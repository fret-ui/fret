use std::sync::Arc;

use super::{InputEvent, PointerButton, PointerId, PointerPhase};
use crate::SurfaceMapping;

pub(super) const PEN_TAP_SLOP: f32 = 4.0;

/// Device-reported stylus dynamics. Unsupported analog channels can be omitted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PenDynamics {
    /// Normalized contact pressure in `0..=1`.
    pub pressure: Option<f32>,
    /// Tilt from upright along the surface X axis, in degrees.
    pub tilt_x: Option<f32>,
    /// Tilt from upright along the surface Y axis, in degrees.
    pub tilt_y: Option<f32>,
    /// Barrel rotation in degrees in `0..360`.
    pub twist: Option<f32>,
    /// The active tip is the eraser.
    pub eraser: bool,
}

/// Timestamped position and analog channels from one stylus sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenSample {
    pub(super) point: [f32; 2],
    pub(super) time_ns: u64,
    pub(super) dynamics: PenDynamics,
}

impl PenSample {
    /// Records the pen position and analog channels at the supplied timestamp.
    pub const fn new(point: [f32; 2], time_ns: u64, dynamics: PenDynamics) -> Self {
        Self {
            point,
            time_ns,
            dynamics,
        }
    }

    /// Position in surface-local logical pixels.
    pub const fn point(&self) -> [f32; 2] {
        self.point
    }

    /// Caller-supplied monotonic stroke timestamp in nanoseconds.
    pub const fn time_ns(&self) -> u64 {
        self.time_ns
    }

    /// Analog channels supplied with this sample.
    pub const fn dynamics(&self) -> PenDynamics {
        self.dynamics
    }
}

/// Phase of a stylus event delivered to the pointer router.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PenPhase {
    /// Starts a tip or button press.
    Down(PointerButton),
    /// Delta in surface-local logical pixels since the last dispatched event.
    Move([f32; 2]),
    /// Ends the matching tip or button press.
    Up(PointerButton),
}

impl From<PenPhase> for PointerPhase {
    fn from(phase: PenPhase) -> Self {
        match phase {
            PenPhase::Down(button) => Self::Down(button),
            PenPhase::Move(delta) => Self::Move(delta),
            PenPhase::Up(button) => Self::Up(button),
        }
    }
}

/// One routed stylus event with its latest sample and optional stroke history.
#[derive(Debug, Clone, PartialEq)]
pub struct PenInput {
    pub(super) id: u64,
    pub(super) phase: PenPhase,
    pub(super) sample: PenSample,
    pub(super) coalesced: Arc<[PenSample]>,
}

impl PenInput {
    /// Takes a stylus packet and its shared history, excluding the latest sample.
    pub const fn new(
        id: u64,
        phase: PenPhase,
        sample: PenSample,
        coalesced: Arc<[PenSample]>,
    ) -> Self {
        Self {
            id,
            phase,
            sample,
            coalesced,
        }
    }

    /// The contact identity used by [`PointerId::Pen`].
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Pointer phase for the current sample.
    pub const fn phase(&self) -> PenPhase {
        self.phase
    }

    /// Latest position, timestamp, and dynamics in the packet.
    pub const fn sample(&self) -> PenSample {
        self.sample
    }

    /// Samples since the previous dispatch in chronological order, excluding `sample`.
    /// They travel with the routed event and count toward tap excursion.
    pub fn coalesced(&self) -> &[PenSample] {
        &self.coalesced
    }

    /// Stable pointer identity for this stylus contact, including OS cancellation.
    pub fn pointer_id(&self) -> PointerId {
        PointerId::Pen(self.id)
    }

    /// Projects this packet onto the ordinary pointer event shape for modality-neutral clients.
    pub fn pointer_event(&self) -> InputEvent {
        PointerPhase::from(self.phase).at(self.pointer_id(), self.sample.point)
    }

    pub(super) fn map_surface(&mut self, mapping: SurfaceMapping, point: [f32; 2]) {
        self.sample.point = point;
        if !self.coalesced.is_empty() {
            for sample in Arc::make_mut(&mut self.coalesced) {
                sample.point = mapping.logical_point(sample.point);
            }
        }
        if let PenPhase::Move(delta) = &mut self.phase {
            *delta = delta.map(|step| step / mapping.scale());
        }
    }
}
