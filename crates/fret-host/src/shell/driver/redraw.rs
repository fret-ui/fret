//! Frame processing, presentation, GPU recovery and idle scheduling.

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
mod composition;
mod dock;
mod frame;
mod pacing;
#[cfg(feature = "backend-cpu")]
mod present_cpu;
#[cfg(feature = "backend-wgpu")]
mod present_wgpu;
mod presentation;
#[cfg(feature = "backend-wgpu")]
mod recovery;

use std::time::{Duration, Instant};

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::docking::SolvedWindow;
#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use fret_core::FrameClockSample;
use fret_core::text::TextLayoutCache;
use fret_core::{InputResponse, WakeDemand};
#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_data::frame::SurfaceFrameResult;
#[cfg(feature = "backend-cpu")]
use fret_render::DamageRegion;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_render::DrawList;
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::FrameStats;
use winit::event_loop::ActiveEventLoop;

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use super::super::HostCommand;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::RedrawPolicy;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::docking::DockContainer;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::window::NativeWindow;
use super::super::window::live_window;
#[cfg(feature = "backend-wgpu")]
use super::super::{DeviceErrorState, gpu::gpu_error};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::{FrameRequests, SurfacePaintIdentity, Surfaces};
use super::super::{HostApp, HostError, HostSession, HostedSurface};
use super::Driver;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::dock_paint::{Painter, compose_pane, compose_surface};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::drag::MOUSE_CANCEL;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::input::apply_input_lock;
#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use super::{ActionDelivery, ActionServices, deliver_host_effects, publish_host_effects};
#[cfg(feature = "backend-cpu")]
use crate::cpu::PresentFrame;
#[cfg(feature = "backend-wgpu")]
use crate::surface::{GpuErrorScopes, WindowSubmissions};
use crate::{HostWindowId, SurfaceId};

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
enum PresentedFrame {
    #[cfg(feature = "backend-wgpu")]
    Wgpu(Box<FrameStats>),
    #[cfg(feature = "backend-cpu")]
    Cpu(Option<fret_cpu::CpuFrameStats>),
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[derive(Clone, Copy, Default)]
struct PresentedStats {
    #[cfg(feature = "backend-wgpu")]
    wgpu: Option<FrameStats>,
    #[cfg(feature = "backend-cpu")]
    cpu: Option<Option<fret_cpu::CpuFrameStats>>,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl PresentedStats {
    #[cfg(feature = "backend-wgpu")]
    fn wgpu(stats: FrameStats) -> Self {
        Self {
            wgpu: Some(stats),
            #[cfg(feature = "backend-cpu")]
            cpu: None,
        }
    }

    #[cfg(feature = "backend-cpu")]
    fn cpu(stats: Option<fret_cpu::CpuFrameStats>) -> Self {
        Self {
            #[cfg(feature = "backend-wgpu")]
            wgpu: None,
            cpu: Some(stats),
        }
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl PresentedFrame {
    // Keep the enum small and reuse the allocation across successive presentations.
    #[cfg(feature = "backend-wgpu")]
    fn wgpu(host: &mut HostSession, stats: FrameStats) -> Self {
        let mut slot = host.spare_frame_stats.take().unwrap_or_default();
        *slot = stats;
        Self::Wgpu(slot)
    }

    // Recycle any boxed stats immediately before fallible or early-return settlement paths.
    fn into_stats(self, host: &mut HostSession) -> PresentedStats {
        match self {
            #[cfg(feature = "backend-wgpu")]
            Self::Wgpu(stats) => {
                let value = *stats;
                host.spare_frame_stats = Some(stats);
                PresentedStats::wgpu(value)
            }
            #[cfg(feature = "backend-cpu")]
            Self::Cpu(stats) => {
                let _ = host;
                PresentedStats::cpu(stats)
            }
        }
    }
}

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use fret_render::{ProfileGuard, ProfileSpan, ProfilerSink};

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use super::super::profile_sink;

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
pub(in crate::session) struct RedrawActions<'a> {
    pub(in crate::session) profiler: &'a mut Option<Box<dyn ProfilerSink>>,
    pub(in crate::session) services: ActionServices<'a>,
    pub(in crate::session) commands: &'a mut Vec<HostCommand>,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
struct AdmittedWindowFrame {
    surface: SurfaceId,
    input: SurfaceFrameInput,
    clock: FrameClockSample,
}

#[cfg(all(
    feature = "devtools",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
#[derive(Clone, Copy)]
struct FrameLatency {
    started: Instant,
    budget: Duration,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) use composition::ComposedDock;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use composition::{compose_dock, retain_undelivered_siblings};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use frame::redraw_after_frame;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use frame::{finish_surface_frame, layout_for_redraw, sample_frame_clock, step_window_frame};
pub(super) use pacing::window_control_timer;
#[cfg(feature = "backend-cpu")]
use present_cpu::cpu_frame_damage;

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn finish_presentation<H>(
    host: &mut H,
    settle: impl FnOnce(&mut H) -> bool,
    take_lock: impl FnOnce(&mut H) -> Option<bool>,
    apply_lock: impl FnOnce(&mut H, InputResponse),
) -> bool {
    if !settle(host) {
        return false;
    }
    if let Some(lock) = take_lock(host) {
        apply_lock(
            host,
            InputResponse::default().with(|response| response.pointer_lock = Some(lock)),
        );
    }
    true
}

#[cfg(all(
    test,
    feature = "devtools",
    any(feature = "backend-wgpu", feature = "backend-cpu")
))]
use composition::PaneFrame;
#[cfg(all(test, feature = "backend-cpu"))]
use frame::step_surface_frame;
#[cfg(all(test, not(any(feature = "backend-cpu", feature = "backend-wgpu"))))]
use frame::{finish_surface_frame, sample_frame_clock};
#[cfg(test)]
use pacing::{control_timer_redraw, flush_surface_semantics};
#[cfg(all(test, feature = "backend-wgpu"))]
use present_wgpu::{recorded_frame, validate_scopes, validate_submission};

#[cfg(all(test, feature = "backend-wgpu"))]
#[path = "test_support/native_gpu_submission.rs"]
mod native_gpu_submission;

#[cfg(test)]
#[path = "test_support/native_frame.rs"]
mod native_frame;

#[cfg(all(
    test,
    feature = "devtools",
    any(feature = "backend-wgpu", feature = "backend-cpu")
))]
#[path = "test_support/pane_scheduling.rs"]
mod pane_scheduling;

#[cfg(test)]
mod tests;
