use fret_cpu::CpuUiRenderer;

/// Software renderer and resource cache shared by the session's windows.
#[derive(Debug)]
pub struct SharedCpuContext {
    /// Shared rasterizer holding the session's software texture cache.
    pub renderer: CpuUiRenderer,
    /// Wrapping invalidation counter for retained window pixels.
    pub generation: u64,
    upload_revision: u64,
}

impl SharedCpuContext {
    /// Starts with an empty renderer and upload revision zero.
    pub fn new() -> Self {
        Self {
            renderer: CpuUiRenderer::new(),
            generation: 0,
            upload_revision: 0,
        }
    }

    /// Replays retained uploads and advances the generation if renderer resources changed.
    pub fn sync_uploads(
        &mut self,
        uploads: &super::TextureUploads,
    ) -> Result<(), super::TextureUploadError> {
        if uploads.sync_cpu(&mut self.renderer, &mut self.upload_revision)? {
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    /// Configures the renderer or updates shared resources such as sprite textures.
    /// The next presentation in each window repaints its retained pixels.
    pub fn renderer_mut(&mut self) -> &mut CpuUiRenderer {
        self.generation = self.generation.wrapping_add(1);
        &mut self.renderer
    }
}

impl Default for SharedCpuContext {
    fn default() -> Self {
        Self::new()
    }
}
