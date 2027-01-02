use std::sync::Arc;

use fret_cpu::CpuFrameStats;
use fret_render::Color;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::cpu::PresentFrame;
use crate::{CpuPresentError, CpuPresenter};

use super::SurfacePaintIdentity;

pub use crate::surface::SharedCpuContext;

pub(super) struct WindowCpu {
    presenter: CpuPresenter,
    presented: Option<(
        Option<SurfacePaintIdentity>,
        u64,
        bool,
        fret_render::TextRenderMode,
    )>,
}

impl WindowCpu {
    pub(super) fn new(
        display: &Arc<softbuffer::Context<OwnedDisplayHandle>>,
        window: Arc<dyn Window>,
    ) -> Result<Self, CpuPresentError> {
        Ok(Self {
            presenter: CpuPresenter::with_display(display, window)?,
            presented: None,
        })
    }

    pub(super) fn invalidate(&mut self) {
        self.presenter.invalidate();
        self.presented = None;
    }

    #[cfg(target_os = "macos")]
    pub(super) fn mark_idle_purgeable(&mut self, now: std::time::Instant) -> bool {
        self.presenter.mark_idle_purgeable(now)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn next_idle_purge_deadline(&self) -> Option<std::time::Instant> {
        self.presenter.next_idle_purge_deadline()
    }

    pub(super) fn has_pending_present(&self) -> bool {
        self.presenter.has_pending_present()
    }

    pub(super) fn mark_occluded(&mut self) {
        self.presenter.mark_occluded_purgeable();
        self.presented = None;
    }

    pub(super) fn present(
        &mut self,
        cpu: &mut SharedCpuContext,
        identity: Option<SurfacePaintIdentity>,
        clear_color: Color,
        frame: PresentFrame<'_>,
        can_present: impl FnOnce() -> bool,
    ) -> Result<Option<CpuFrameStats>, CpuPresentError> {
        let stamp = (
            identity,
            cpu.generation,
            cpu.renderer.crisp_edges(),
            cpu.renderer.glyph_cache_mut().text_render_mode(),
        );
        if self.presented != Some(stamp) {
            self.invalidate();
        }
        cpu.renderer.set_clear_color(clear_color);
        let stats = self
            .presenter
            .present_if(&mut cpu.renderer, frame, can_present)?;
        if stats.is_some() {
            self.presented = Some(stamp);
        }
        Ok(stats)
    }
}
