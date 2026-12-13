//! Retained RGBA8 uploads shared by a session's renderers.

#![warn(missing_docs)]

use std::{collections::HashMap, fmt};

use fret_render::{DrawCmd, DrawList, TextureId};

#[cfg(feature = "backend-wgpu")]
use fret_render::{AlphaMode, Color, ColorTransfer};
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{ExternalTextureDesc, TextureSamplerDesc, WgpuUiRenderer};
#[cfg(feature = "backend-wgpu")]
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

/// A rejected RGBA8 upload or renderer synchronization.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TextureUploadError {
    /// The pending-texture sentinel cannot be assigned pixel data.
    #[error("texture ID zero is reserved for pending textures")]
    PendingTextureId,
    /// A zero dimension or an extent too large for the byte count.
    #[error("invalid RGBA8 texture extent {width} × {height}")]
    InvalidExtent {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// The slice does not match the tightly packed RGBA8 extent.
    #[error("expected {expected} tightly packed RGBA8 bytes, received {actual}")]
    ByteLength {
        /// Byte count required by the dimensions.
        expected: usize,
        /// Length of the supplied slice.
        actual: usize,
    },
    /// The registry cannot allocate another revision number.
    #[error("texture upload revisions exhausted")]
    RevisionExhausted,
    /// The CPU renderer rejected the retained texture.
    #[cfg(feature = "backend-cpu")]
    #[error(transparent)]
    Cpu(#[from] fret_cpu::CpuRenderError),
    /// The retained texture exceeds the current device's maximum 2D extent.
    #[cfg(feature = "backend-wgpu")]
    #[error(
        "texture {id:?} extent {width} × {height} exceeds the GPU's 2D texture limit of {limit}"
    )]
    GpuExtent {
        /// ID of the retained upload.
        id: TextureId,
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
        /// Maximum dimension in pixels on this device.
        limit: u32,
    },
    /// The GPU renderer rejected the texture registration.
    #[cfg(feature = "backend-wgpu")]
    #[error(transparent)]
    Gpu(#[from] fret_wgpu::RenderError),
}

/// Session-owned pixel data that can be replayed on a new renderer or device.
#[derive(Default)]
pub struct TextureUploads {
    entries: HashMap<TextureId, TextureUpload>,
    revision: u64,
    last_retirement: u64,
    #[cfg(feature = "backend-wgpu")]
    gpu_limit: Option<u32>,
}

struct TextureUpload {
    size: [u32; 2],
    rgba: Vec<u8>,
    revision: u64,
    #[cfg(feature = "backend-wgpu")]
    generation: u64,
}

impl fmt::Debug for TextureUploads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextureUploads")
            .field("textures", &self.entries.len())
            .field("revision", &self.revision)
            .finish()
    }
}

impl TextureUploads {
    #[cfg(feature = "backend-wgpu")]
    pub(super) fn set_gpu_limit(&mut self, limit: Option<u32>) {
        self.gpu_limit = limit;
    }

    /// Retains tightly packed, straight-alpha sRGB RGBA8 pixels in top-to-bottom row order.
    ///
    /// Reserve `id` for this upload registry across the session's renderers. Reusing it
    /// updates the same texture and advances the revision even if the bytes are identical.
    /// Renderer visibility takes effect at the next resource sync before frame preparation.
    pub fn upload_rgba8(
        &mut self,
        id: TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<TextureId, TextureUploadError> {
        if id.0 == 0 {
            return Err(TextureUploadError::PendingTextureId);
        }
        let expected = width
            .checked_mul(4)
            .and_then(|row| (row as usize).checked_mul(height as usize))
            .filter(|&len| len != 0)
            .ok_or(TextureUploadError::InvalidExtent { width, height })?;
        #[cfg(feature = "backend-wgpu")]
        if let Some(limit) = self.gpu_limit {
            check_gpu_extent(id, [width, height], limit)?;
        }
        if rgba.len() != expected {
            return Err(TextureUploadError::ByteLength {
                expected,
                actual: rgba.len(),
            });
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(TextureUploadError::RevisionExhausted)?;
        let entry = self.entries.entry(id).or_insert_with(|| TextureUpload {
            size: [width, height],
            rgba: Vec::new(),
            revision,
            #[cfg(feature = "backend-wgpu")]
            generation: revision,
        });
        entry.rgba.clear();
        entry.rgba.extend_from_slice(rgba);
        entry.size = [width, height];
        entry.revision = revision;
        self.revision = revision;
        Ok(id)
    }

    /// Retires a retained upload. The next sync removes its backing from each renderer.
    /// Returns whether the ID was present. A later upload may reuse the same ID.
    pub fn remove(&mut self, id: TextureId) -> Result<bool, TextureUploadError> {
        if !self.entries.contains_key(&id) {
            return Ok(false);
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(TextureUploadError::RevisionExhausted)?;
        self.entries.remove(&id);
        self.entries
            .shrink_to(self.entries.len().saturating_mul(2).max(16));
        self.revision = revision;
        self.last_retirement = revision;
        Ok(true)
    }

    /// Changes after each accepted upload or retirement. Zero is the initial revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether a referenced upload changed, or an absent ID may have retired since `since`.
    /// Retirement invalidation is conservative for absent IDs to avoid retaining tombstones.
    pub fn has_updates_for(&self, list: &DrawList, since: u64) -> bool {
        self.revision != since
            && list.commands().iter().any(|command| match *command {
                DrawCmd::Sprite { texture, .. } | DrawCmd::ExternalTexture { texture, .. } => self
                    .entries
                    .get(&texture)
                    .map_or(self.last_retirement > since, |upload| {
                        upload.revision > since
                    }),
                _ => false,
            })
    }

    /// Applies changed and retired uploads. Start `applied_revision` at zero for each
    /// renderer and keep the revision paired with that renderer and this upload source.
    #[cfg(feature = "backend-cpu")]
    pub fn sync_cpu(
        &self,
        renderer: &mut fret_cpu::CpuUiRenderer,
        applied_revision: &mut u64,
    ) -> Result<bool, TextureUploadError> {
        if *applied_revision == self.revision {
            return Ok(false);
        }
        let live = (*applied_revision < self.last_retirement)
            .then_some(|id| self.entries.contains_key(&id));
        let changed = self
            .entries
            .iter()
            .filter(|(_, upload)| upload.revision > *applied_revision)
            .map(|(&id, upload)| {
                let [width, height] = upload.size;
                Ok((
                    id,
                    fret_cpu::CpuTexture::from_rgba8(width, height, &upload.rgba)?,
                ))
            });
        renderer.sync_retained_textures(live, changed)?;
        *applied_revision = self.revision;
        Ok(true)
    }
}

/// GPU backing textures for one renderer and one upload registry.
/// Create a fresh cache alongside each new renderer to replay the retained uploads.
#[cfg(feature = "backend-wgpu")]
#[derive(Debug, Default)]
pub(super) struct GpuTextureCache {
    entries: HashMap<TextureId, GpuTexture>,
    applied_revision: u64,
    encoded: Vec<u8>,
    missing: Option<wgpu::Texture>,
}

#[cfg(feature = "backend-wgpu")]
#[derive(Debug)]
struct GpuTexture {
    texture: wgpu::Texture,
    revision: u64,
    generation: u64,
    missing: bool,
}

#[cfg(feature = "backend-wgpu")]
impl GpuTextureCache {
    /// Publishes new views before frame preparation and queues changed content for submission.
    /// The device and queue must belong to the renderer. A dimension change replaces the
    /// registered view with the same sample mode, which also updates prepared draws.
    pub(super) fn sync(
        &mut self,
        uploads: &TextureUploads,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut WgpuUiRenderer,
        report: impl FnMut(TextureUploadError),
    ) -> Result<(), TextureUploadError> {
        let operation = self.sync_async(uploads, device, queue, renderer, report);
        match std::pin::pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(fret_wgpu::RenderError::AsyncTextureValidation.into()),
        }
    }

    pub(super) async fn sync_async(
        &mut self,
        uploads: &TextureUploads,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut WgpuUiRenderer,
        mut report: impl FnMut(TextureUploadError),
    ) -> Result<(), TextureUploadError> {
        if self.applied_revision == uploads.revision {
            return Ok(());
        }
        if self.applied_revision < uploads.last_retirement {
            let before = self.entries.len();
            self.entries.retain(|&id, texture| {
                let live = uploads
                    .entries
                    .get(&id)
                    .is_some_and(|upload| upload.generation == texture.generation);
                if !live {
                    let _ = renderer.unregister_external_texture(id);
                }
                live
            });
            if self.entries.len() < before {
                self.entries
                    .shrink_to(self.entries.len().saturating_mul(2).max(16));
                if self.encoded.capacity() > 4 * 1024 * 1024 {
                    self.encoded = Vec::new();
                }
            }
        }
        let limit = device.limits().max_texture_dimension_2d;
        for (&id, upload) in &uploads.entries {
            if upload.revision <= self.applied_revision
                || self
                    .entries
                    .get(&id)
                    .is_some_and(|entry| entry.revision == upload.revision)
            {
                continue;
            }
            if let Err(error) = check_gpu_extent(id, upload.size, limit) {
                use std::collections::hash_map::Entry;
                match self.entries.entry(id) {
                    Entry::Occupied(mut entry) => entry.get_mut().revision = upload.revision,
                    Entry::Vacant(entry) => {
                        // A shared clear texel represents a registration without valid data.
                        let texture = self.missing.get_or_insert_with(|| {
                            create_texture(device, "Fret missing RGBA8 upload", [1, 1])
                        });
                        register_upload(renderer, id, texture).await?;
                        entry.insert(GpuTexture {
                            texture: texture.clone(),
                            revision: upload.revision,
                            generation: upload.generation,
                            missing: true,
                        });
                    }
                }
                report(error);
                continue;
            }

            let [width, height] = upload.size;
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let texture = match self.entries.get(&id) {
                Some(current) if !current.missing && current.texture.size() == size => {
                    current.texture.clone()
                }
                _ => {
                    let texture = create_texture(device, "Fret RGBA8 upload", upload.size);
                    register_upload(renderer, id, &texture).await?;
                    texture
                }
            };
            encode_premultiplied(&upload.rgba, &mut self.encoded);
            queue.write_texture(
                texture.as_image_copy(),
                &self.encoded,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: None,
                },
                size,
            );
            renderer.mark_texture_updated(id);
            self.entries.insert(
                id,
                GpuTexture {
                    texture,
                    revision: upload.revision,
                    generation: upload.generation,
                    missing: false,
                },
            );
        }
        self.applied_revision = uploads.revision;
        Ok(())
    }
}

#[cfg(feature = "backend-wgpu")]
fn check_gpu_extent(
    id: TextureId,
    [width, height]: [u32; 2],
    limit: u32,
) -> Result<(), TextureUploadError> {
    if width.max(height) > limit {
        return Err(TextureUploadError::GpuExtent {
            id,
            width,
            height,
            limit,
        });
    }
    Ok(())
}

#[cfg(feature = "backend-wgpu")]
fn create_texture(device: &wgpu::Device, label: &str, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

#[cfg(feature = "backend-wgpu")]
async fn register_upload(
    renderer: &mut WgpuUiRenderer,
    id: TextureId,
    texture: &wgpu::Texture,
) -> Result<(), fret_wgpu::RenderError> {
    renderer
        .register_external_texture_async(
            id,
            ExternalTextureDesc::from_texture(
                texture.clone(),
                ColorTransfer::Linear,
                AlphaMode::Premultiplied,
                TextureSamplerDesc::LINEAR,
            ),
        )
        .await
}

/// Matches the CPU and static sprite paths' linear-premultiplied, sRGB-encoded texels.
#[cfg(feature = "backend-wgpu")]
fn encode_premultiplied(rgba: &[u8], encoded: &mut Vec<u8>) {
    use std::sync::OnceLock;

    static DECODE: OnceLock<[f32; 256]> = OnceLock::new();
    let decode =
        DECODE.get_or_init(|| std::array::from_fn(|i| Color::from_srgb8(i as u8, 0, 0, 255).r));
    encoded.clear();
    encoded.extend_from_slice(rgba);
    for pixel in encoded.as_chunks_mut::<4>().0 {
        match pixel[3] {
            0 => pixel[..3].fill(0),
            255 => (),
            alpha => {
                let alpha = f32::from(alpha) / 255.0;
                for channel in &mut pixel[..3] {
                    let linear = decode[usize::from(*channel)] * alpha;
                    let srgb = if linear <= 0.003_130_8 {
                        12.92 * linear
                    } else {
                        1.055 * linear.powf(1.0 / 2.4) - 0.055
                    };
                    *channel = (srgb * 255.0).round() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TILE: TextureId = TextureId(17);

    #[test]
    fn same_size_upload_reuses_bytes_and_advances_revision() {
        let mut uploads = TextureUploads::default();
        assert_eq!(uploads.upload_rgba8(TILE, 2, 1, &[12; 8]).unwrap(), TILE);
        let allocation = uploads.entries[&TILE].rgba.as_ptr();
        assert_eq!(uploads.upload_rgba8(TILE, 2, 1, &[34; 8]).unwrap(), TILE);
        let updated = &uploads.entries[&TILE];
        assert_eq!(updated.rgba.as_ptr(), allocation);
        assert_eq!(updated.rgba, [34; 8]);
        assert_eq!(updated.revision, 2);

        uploads.upload_rgba8(TextureId(18), 1, 1, &[56; 4]).unwrap();
        assert_eq!(uploads.entries[&TILE].revision, 2);
        assert_eq!(uploads.revision(), 3);
        uploads.upload_rgba8(TILE, 1, 1, &[78; 4]).unwrap();
        assert_eq!(uploads.entries[&TILE].size, [1, 1]);
        assert_eq!(uploads.entries[&TILE].rgba, [78; 4]);
        assert_eq!(uploads.entries[&TILE].revision, 4);
    }

    #[test]
    fn invalid_uploads_preserve_the_last_valid_contents() {
        let mut uploads = TextureUploads::default();
        uploads.upload_rgba8(TILE, 1, 1, &[123; 4]).unwrap();
        assert!(matches!(
            uploads.upload_rgba8(TextureId(0), 1, 1, &[0; 4]),
            Err(TextureUploadError::PendingTextureId)
        ));
        for (width, height) in [(0, 1), (1, 0), (u32::MAX, 1)] {
            assert!(matches!(
                uploads.upload_rgba8(TILE, width, height, &[]),
                Err(TextureUploadError::InvalidExtent { .. })
            ));
        }
        assert!(matches!(
            uploads.upload_rgba8(TILE, 2, 1, &[0; 4]),
            Err(TextureUploadError::ByteLength {
                expected: 8,
                actual: 4
            })
        ));
        assert_eq!(uploads.revision(), 1);
        assert_eq!(uploads.entries[&TILE].rgba, [123; 4]);
        assert_eq!(uploads.entries.len(), 1);
    }

    #[cfg(feature = "backend-cpu")]
    #[test]
    fn cpu_sync_updates_retained_draws_and_replays_to_a_new_renderer() {
        use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
        use fret_render::{Color, DamageRegion, DrawList, Rect, UvRect, font_resolver};

        let mut uploads = TextureUploads::default();
        let mut renderer = CpuUiRenderer::new();
        let mut applied = 0;
        let mut list = DrawList::new();
        list.push_external_texture(
            Rect::new(0.0, 0.0, 1.0, 1.0),
            TILE,
            UvRect::FULL,
            Color::WHITE,
            Default::default(),
        );
        let pixel = |renderer: &mut CpuUiRenderer| {
            let mut pixels = [0; 4];
            renderer
                .render(
                    &list,
                    CpuTarget {
                        pixels: &mut pixels,
                        width: 1,
                        height: 1,
                        stride: 4,
                        format: CpuPixelFormat::Rgba8Srgb,
                        scale_factor: 1.0,
                    },
                    DamageRegion::FULL,
                    &font_resolver(|_| None),
                )
                .unwrap();
            pixels
        };
        for rgba in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            uploads.upload_rgba8(TILE, 1, 1, &rgba).unwrap();
            assert!(uploads.sync_cpu(&mut renderer, &mut applied).unwrap());
            assert!(!uploads.sync_cpu(&mut renderer, &mut applied).unwrap());
            assert_eq!(pixel(&mut renderer), rgba);
        }
        let mut replacement = CpuUiRenderer::new();
        let mut replayed = 0;
        assert!(uploads.sync_cpu(&mut replacement, &mut replayed).unwrap());
        assert_eq!(pixel(&mut replacement), [0, 255, 0, 255]);
        assert_eq!(applied, replayed);
        let direct = TextureId(99);
        renderer.register_texture(
            direct,
            fret_cpu::CpuTexture::from_rgba8(1, 1, &[0; 4]).unwrap(),
        );
        assert!(uploads.remove(TILE).unwrap());
        assert!(uploads.has_updates_for(&list, applied));
        assert!(!uploads.remove(TILE).unwrap());
        assert!(uploads.sync_cpu(&mut renderer, &mut applied).unwrap());
        assert!(!uploads.has_updates_for(&list, applied));
        assert!(renderer.unregister_texture(TILE).is_none());
        assert!(renderer.unregister_texture(direct).is_some());
    }

    #[cfg(feature = "backend-wgpu")]
    #[test]
    fn premultiplies_in_linear_light_and_reuses_staging_bytes() {
        let mut encoded = Vec::new();
        let rgba = [255, 0, 0, 128, 255, 11, 9, 0, 33, 64, 129, 255];
        encode_premultiplied(&rgba, &mut encoded);
        let allocation = encoded.as_ptr();
        assert_eq!(encoded, [188, 0, 0, 128, 0, 0, 0, 0, 33, 64, 129, 255]);
        encode_premultiplied(&[255, 255, 255, 128], &mut encoded);
        assert_eq!(encoded.as_ptr(), allocation);
        assert_eq!(encoded, [188, 188, 188, 128]);
    }

    #[cfg(all(feature = "backend-wgpu", not(target_arch = "wasm32")))]
    #[test]
    fn gpu_sync_reuses_backing_and_replays_on_a_new_device() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = || pollster::block_on(instance.request_adapter(&Default::default()));
        let Ok(first) = adapter() else {
            eprintln!("Skipping texture cache test because no headless GPU adapter is available");
            return;
        };
        let make_renderer = |adapter: &wgpu::Adapter| {
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).unwrap();
            let renderer = WgpuUiRenderer::new(&device, adapter).unwrap();
            (device, queue, renderer)
        };
        let (device, queue, mut renderer) = make_renderer(&first);
        let mut uploads = TextureUploads::default();
        let mut cache = GpuTextureCache::default();

        uploads.upload_rgba8(TILE, 1, 1, &[16; 4]).unwrap();
        cache
            .sync(&uploads, &device, &queue, &mut renderer, |error| {
                panic!("{error}")
            })
            .unwrap();
        let original = cache.entries[&TILE].texture.clone();
        uploads.upload_rgba8(TILE, 1, 1, &[32; 4]).unwrap();
        cache
            .sync(&uploads, &device, &queue, &mut renderer, |error| {
                panic!("{error}")
            })
            .unwrap();
        assert_eq!(cache.entries[&TILE].texture, original);
        assert_eq!(cache.entries[&TILE].revision, uploads.revision());

        uploads.upload_rgba8(TILE, 2, 1, &[64; 8]).unwrap();
        cache
            .sync(&uploads, &device, &queue, &mut renderer, |error| {
                panic!("{error}")
            })
            .unwrap();
        assert_ne!(cache.entries[&TILE].texture, original);
        assert_eq!(cache.entries[&TILE].texture.width(), 2);
        assert_eq!(renderer.external_texture_count(), 1);
        queue.submit([]);

        let (device, queue, mut renderer) = make_renderer(&adapter().unwrap());
        let mut replacement = GpuTextureCache::default();
        replacement
            .sync(&uploads, &device, &queue, &mut renderer, |error| {
                panic!("{error}")
            })
            .unwrap();
        assert_eq!(renderer.external_texture_count(), 1);
        let new = &replacement.entries[&TILE];
        assert_eq!(new.texture.width(), 2);
        assert_eq!(new.revision, uploads.revision());
        assert_ne!(new.texture, cache.entries[&TILE].texture);
        queue.submit([]);

        let width = device.limits().max_texture_dimension_2d + 1;
        uploads
            .upload_rgba8(TILE, width, 1, &vec![0; width as usize * 4])
            .unwrap();
        let valid = replacement.entries[&TILE].texture.clone();
        let mut errors = Vec::new();
        replacement
            .sync(&uploads, &device, &queue, &mut renderer, |error| {
                errors.push(error)
            })
            .unwrap();
        assert!(matches!(
            errors.as_slice(),
            [TextureUploadError::GpuExtent { id: TILE, .. }]
        ));
        assert_eq!(replacement.entries[&TILE].texture, valid);
        let generation = replacement.entries[&TILE].generation;
        assert_eq!(uploads.entries[&TILE].generation, generation);

        assert!(uploads.remove(TILE).unwrap());
        uploads
            .upload_rgba8(TILE, width, 1, &vec![255; width as usize * 4])
            .unwrap();
        errors.clear();
        replacement
            .sync(&uploads, &device, &queue, &mut renderer, |error| {
                errors.push(error)
            })
            .unwrap();
        assert!(matches!(
            errors.as_slice(),
            [TextureUploadError::GpuExtent { id: TILE, .. }]
        ));
        let re_registered = &replacement.entries[&TILE];
        assert_ne!(re_registered.generation, generation);
        assert_eq!(re_registered.generation, uploads.entries[&TILE].generation);
        assert!(re_registered.missing);
        assert_ne!(re_registered.texture, valid);
        assert_eq!(
            &re_registered.texture,
            replacement.missing.as_ref().unwrap()
        );
        assert_eq!(renderer.external_texture_count(), 1);

        assert!(uploads.remove(TILE).unwrap());
        pollster::block_on(replacement.sync_async(
            &uploads,
            &device,
            &queue,
            &mut renderer,
            |error| panic!("{error}"),
        ))
        .unwrap();
        assert!(replacement.entries.is_empty());
        assert_eq!(renderer.external_texture_count(), 0);
        assert_eq!(replacement.applied_revision, uploads.revision());
    }
}
