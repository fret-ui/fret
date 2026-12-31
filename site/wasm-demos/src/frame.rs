//! Borrowed paint publication shared by the two canvases and both presenters.
#![forbid(unsafe_code)]
use fret_core::{layout::ViewportMetrics, text::TextLayoutCache};
use fret_cpu::{CpuPixelFormat, CpuRenderError, CpuTarget, CpuUiRenderer};
#[cfg(target_arch = "wasm32")]
use fret_render::UiSurface;
use fret_render::{DamageRegion, DrawList};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn next_frame_source_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Size {
    pub(crate) pixels: [u32; 2],
    pub(crate) scale: f32,
}

impl Size {
    pub(crate) fn with_max_edge(width: f32, height: f32, dpr: f32, max_edge: u32) -> Self {
        let width = width.max(1.0);
        let height = height.max(1.0);
        let edge = max_edge as f32;
        let scale = dpr.clamp(0.5, 4.0).min(edge / width.max(height));
        Self {
            pixels: [width, height].map(|side| (side * scale).round().clamp(1.0, edge) as u32),
            scale,
        }
    }

    pub(crate) fn viewport(self) -> ViewportMetrics {
        ViewportMetrics::new(self.pixels.map(|side| side as f32 / self.scale))
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn surface(self) -> UiSurface {
        let [width, height] = self.viewport().size;
        UiSurface::ScreenOverlay {
            width,
            height,
            scale_factor: self.scale,
        }
    }
}

pub(crate) struct PresentableFrame<'a> {
    pub source: u64,
    pub size: Size,
    pub painted: u64,
    pub list: &'a DrawList,
    pub text: &'a TextLayoutCache,
    pub damage: DamageRegion,
}

#[derive(Default)]
pub(crate) struct CpuFrame {
    renderer: CpuUiRenderer,
    pub pixels: Vec<u8>,
    pub last: Option<(u64, Size, u64)>,
}

impl CpuFrame {
    // Only texture-backed demos need this hook.
    #[allow(dead_code)]
    pub(crate) fn register_texture(
        &mut self,
        id: fret_render::TextureId,
        texture: fret_cpu::CpuTexture,
    ) {
        self.renderer.register_texture(id, texture);
        self.last = None;
    }

    // Damage is relative to the immediately preceding paint of this source.
    pub fn render(
        &mut self,
        frame: &mut PresentableFrame<'_>,
    ) -> Result<Option<usize>, CpuRenderError> {
        let size = frame.size;
        let current = (frame.source, size, frame.painted);
        if frame.painted == 0 || self.last == Some(current) {
            return Ok(None);
        }
        if self.last.take() != Some((frame.source, size, frame.painted - 1)) {
            frame.damage = DamageRegion::FULL;
        }
        if frame.damage.is_empty() {
            self.last = Some(current);
            return Ok(None);
        }
        let [width, height] = size.pixels;
        let stride = width as usize * 4;
        let len = stride * height as usize;
        self.pixels
            .try_reserve(len.saturating_sub(self.pixels.len()))
            .map_err(|_| CpuRenderError::AllocationLimit)?;
        self.pixels.resize(len, 0);
        let stats = self.renderer.render(
            frame.list,
            CpuTarget {
                pixels: &mut self.pixels,
                width,
                height,
                stride,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: size.scale,
            },
            frame.damage,
            frame.text,
        )?;
        self.last = Some(current);
        Ok(Some(stats.commands_drawn))
    }
}
