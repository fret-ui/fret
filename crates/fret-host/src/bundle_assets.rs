//! Embedded package asset decoding and texture resolution for standalone Fret hosts.
//!
//! Scans compiled `.fretb` [`FretBundle`] and `.fretpak` [`ModArchive`] asset tables for
//! embedded PNG images (`kind == 2`) and font payloads (`kind == 4`), decodes PNGs into
//! straight-alpha RGBA8 pixels, assigns deterministic [`TextureId`] handles cached across
//! reloads, publishes [`TextureResolution::Ready`] into [`DataStore`], and uploads textures
//! into [`crate::TextureUploads`] (covering both WGPU and CPU renderers as well as GPU device
//! recovery).

use std::{collections::BTreeMap, fmt, fs, io::Cursor, path::Path};

use fret_core::{TextureResolution, text::TextLayoutCache};
use fret_data::{
    DataStore,
    asset::{AssetUri, InvalidAssetUri},
    patch::CompiledModule,
    runtime::{BundleError, FretBundle, ModArchive},
};
use fret_render::TextureId;
use thiserror::Error;

/// Default starting [`TextureId`] allocated by [`EmbeddedImageRegistry::new`].
pub const DEFAULT_EMBEDDED_TEXTURE_BASE: TextureId = TextureId(1000);

/// ABI asset kind tag for embedded image assets in a `.fretb` / `.fretpak` table.
pub const IMAGE_ASSET_KIND: u8 = 2;

/// ABI asset kind tag for embedded font assets in a `.fretb` / `.fretpak` table.
pub const FONT_ASSET_KIND: u8 = 4;

/// Failure while locating, decoding, registering, or uploading an embedded bundle asset.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BundleAssetError {
    /// Reading an asset file from disk failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Decoding a PNG payload failed.
    #[error(transparent)]
    Png(#[from] png::DecodingError),
    /// The bundle asset path was not a valid [`AssetUri`].
    #[error("invalid embedded asset URI: {0}")]
    AssetUri(#[from] InvalidAssetUri),
    /// Decoding a `.fretb` bundle failed.
    #[error(transparent)]
    Bundle(#[from] BundleError),
    /// Uploading a decoded texture to the host failed.
    #[error(transparent)]
    Upload(#[from] crate::TextureUploadError),
    /// Uploading a decoded texture to the software renderer failed.
    #[cfg(feature = "backend-cpu")]
    #[error(transparent)]
    CpuRender(#[from] fret_cpu::CpuRenderError),
    /// Registering a decoded texture on the WGPU renderer failed.
    #[cfg(feature = "backend-wgpu")]
    #[error(transparent)]
    WgpuRender(#[from] fret_wgpu::RenderError),
    /// The asset path referenced by the bundle could not be found by the loader.
    #[error("embedded asset `{path}` was not found")]
    NotFound {
        /// Bundle-relative asset path that failed to resolve.
        path: String,
    },
    /// Computing the decoded PNG pixel buffer length overflowed `usize`.
    #[error("decoded PNG output buffer size overflow")]
    OutputSizeOverflow,
    /// PNG decoder returned an indexed frame even after expansion transformations.
    #[error("unexpected unexpanded indexed PNG frame")]
    UnsupportedColorType,
    /// Deterministic [`TextureId`] allocation reached `u32::MAX`.
    #[error("embedded texture ID space exhausted")]
    TextureIdOverflow,
    /// Caller-supplied byte loader returned a custom error message.
    #[error("{0}")]
    Resolver(String),
}

/// Decoded straight-alpha RGBA8 bitmap ready for host upload.
#[derive(Clone, PartialEq, Eq)]
pub struct DecodedRgba8Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl fmt::Debug for DecodedRgba8Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedRgba8Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("byte_len", &self.rgba.len())
            .finish()
    }
}

impl DecodedRgba8Image {
    /// Wraps a straight-alpha RGBA8 buffer after verifying its byte length matches `width * height * 4`.
    #[must_use]
    pub fn from_rgba8(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (rgba.len() == expected).then_some(Self {
            width,
            height,
            rgba,
        })
    }

    /// Image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Borrowed straight-alpha RGBA8 pixel buffer.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Consumes the image and returns the owned straight-alpha RGBA8 pixel buffer.
    #[must_use]
    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }
}

/// Decodes an encoded PNG payload into straight-alpha RGBA8 pixels.
///
/// Supports indexed palettes, grayscale, grayscale+alpha, RGB, RGBA, and 16-bit channels via
/// `EXPAND | ALPHA | STRIP_16`.
pub fn decode_rgba8_png(bytes: &[u8]) -> Result<DecodedRgba8Image, BundleAssetError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16,
    );
    let mut reader = decoder.read_info()?;
    let capacity = reader
        .output_buffer_size()
        .ok_or(BundleAssetError::OutputSizeOverflow)?;
    let mut buf = vec![0u8; capacity];
    let info = reader.next_frame(&mut buf)?;
    let raw = &buf[..info.buffer_size()];
    let pixel_bytes = (info.width as usize)
        .checked_mul(info.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(BundleAssetError::OutputSizeOverflow)?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(pixel_bytes);
            for chunk in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(pixel_bytes);
            for chunk in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(pixel_bytes);
            for &gray in raw {
                out.extend_from_slice(&[gray, gray, gray, 255]);
            }
            out
        }
        png::ColorType::Indexed => return Err(BundleAssetError::UnsupportedColorType),
    };
    Ok(DecodedRgba8Image {
        width: info.width,
        height: info.height,
        rgba,
    })
}

/// Deterministic, reload-safe cache of decoded embedded PNG images mapped to [`TextureId`]s.
///
/// Resolved entries retain their assigned [`TextureId`] across reloads and store CPU-side RGBA8
/// pixels so textures can be uploaded into [`crate::TextureUploads`], `CpuUiRenderer`, or
/// `WgpuUiRenderer` (and re-uploaded cleanly after GPU device recovery).
#[derive(Debug, Clone)]
pub struct EmbeddedImageRegistry {
    base_id: TextureId,
    next_id: u32,
    revision: u64,
    entries: BTreeMap<String, TextureId>,
    by_id: BTreeMap<u32, DecodedRgba8Image>,
}

impl Default for EmbeddedImageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl EmbeddedImageRegistry {
    /// Creates an empty registry allocating [`TextureId`]s from [`DEFAULT_EMBEDDED_TEXTURE_BASE`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_base_id(DEFAULT_EMBEDDED_TEXTURE_BASE)
    }

    /// Creates an empty registry allocating [`TextureId`]s starting at `base`.
    ///
    /// A `TextureId(0)` base is promoted to `TextureId(1)` because `0` represents a pending
    /// texture in retained UI draw lists.
    #[must_use]
    pub fn with_base_id(base: TextureId) -> Self {
        let base = TextureId(base.0.max(1));
        Self {
            base_id: base,
            next_id: base.0,
            revision: 0,
            entries: BTreeMap::new(),
            by_id: BTreeMap::new(),
        }
    }

    /// First [`TextureId`] allocated by this registry.
    #[must_use]
    pub const fn base_id(&self) -> TextureId {
        self.base_id
    }

    /// Monotonic counter incremented each time a new decoded image is inserted.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of cached images in this registry.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Returns `true` when no images have been cached yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Looks up the previously assigned [`TextureId`] for `key`.
    #[must_use]
    pub fn texture_id(&self, key: &str) -> Option<TextureId> {
        self.entries.get(key).copied()
    }

    /// Borrows the decoded RGBA8 image registered under `id`.
    #[must_use]
    pub fn image(&self, id: TextureId) -> Option<&DecodedRgba8Image> {
        self.by_id.get(&id.0)
    }

    /// Iterates every cached `(TextureId, &DecodedRgba8Image)` in deterministic ID order.
    pub fn iter(&self) -> impl Iterator<Item = (TextureId, &DecodedRgba8Image)> {
        self.by_id.iter().map(|(&id, image)| (TextureId(id), image))
    }

    /// Inserts a pre-decoded RGBA8 image under `key`, or returns the existing cached [`TextureId`].
    pub fn insert_decoded(
        &mut self,
        key: impl Into<String>,
        image: DecodedRgba8Image,
    ) -> Result<TextureId, BundleAssetError> {
        let key = key.into();
        if let Some(&id) = self.entries.get(&key) {
            return Ok(id);
        }
        let id = TextureId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(BundleAssetError::TextureIdOverflow)?;
        self.revision = self.revision.wrapping_add(1);
        self.by_id.insert(id.0, image);
        self.entries.insert(key, id);
        Ok(id)
    }

    /// Decodes `bytes` as PNG and caches it under `key` if not already present.
    pub fn load_png_bytes(
        &mut self,
        key: impl Into<String>,
        bytes: &[u8],
    ) -> Result<TextureId, BundleAssetError> {
        let key = key.into();
        if let Some(&id) = self.entries.get(&key) {
            return Ok(id);
        }
        let decoded = decode_rgba8_png(bytes)?;
        self.insert_decoded(key, decoded)
    }

    /// Reads and decodes a PNG file from `path` under `key` if not already cached.
    pub fn load_png_file(
        &mut self,
        key: impl Into<String>,
        path: impl AsRef<Path>,
    ) -> Result<TextureId, BundleAssetError> {
        let key = key.into();
        if let Some(&id) = self.entries.get(&key) {
            return Ok(id);
        }
        let bytes = fs::read(path)?;
        let decoded = decode_rgba8_png(&bytes)?;
        self.insert_decoded(key, decoded)
    }

    /// Scans `bundle`'s asset table for embedded PNG images (`kind == 2`, `.png`), resolves each
    /// uncached entry via `load_bytes`, assigns a deterministic [`TextureId`], and publishes
    /// [`TextureResolution::Ready`] into `store`.
    pub fn resolve_bundle_images_with<F>(
        &mut self,
        bundle: &FretBundle,
        store: &mut DataStore,
        mut load_bytes: F,
    ) -> Result<Vec<(AssetUri, TextureId)>, BundleAssetError>
    where
        F: FnMut(&str) -> Result<Option<Vec<u8>>, BundleAssetError>,
    {
        let mut resolved = Vec::new();
        for id in 0..bundle.asset_count() {
            let Some(asset) = bundle
                .asset(id)
                .filter(|asset| asset.kind() == IMAGE_ASSET_KIND)
            else {
                continue;
            };
            let Some(path) = bundle.string(asset.path_id()) else {
                continue;
            };
            if !is_png_path(path) {
                continue;
            }
            let tex_id = if let Some(&cached) = self.entries.get(path) {
                cached
            } else {
                let bytes = load_bytes(path)?.ok_or_else(|| BundleAssetError::NotFound {
                    path: path.to_owned(),
                })?;
                let decoded = decode_rgba8_png(&bytes)?;
                self.insert_decoded(path, decoded)?
            };
            let uri = AssetUri::new(path)?;
            let _ = store.set_texture_resolution(&uri, TextureResolution::Ready(tex_id));
            resolved.push((uri, tex_id));
        }
        Ok(resolved)
    }

    /// Convenience wrapper over [`Self::resolve_bundle_images_with`] that searches `search_roots`
    /// in order for each bundle-relative PNG path.
    pub fn resolve_bundle_images_in_dirs(
        &mut self,
        bundle: &FretBundle,
        store: &mut DataStore,
        search_roots: &[&Path],
    ) -> Result<Vec<(AssetUri, TextureId)>, BundleAssetError> {
        self.resolve_bundle_images_with(bundle, store, |path| {
            for root in search_roots {
                let candidate = root.join(path);
                if candidate.is_file() {
                    return Ok(Some(fs::read(candidate)?));
                }
            }
            Ok(None)
        })
    }

    /// Scans a [`CompiledModule`]'s embedded `.fretb` bytes and resolves its PNG image assets.
    pub fn resolve_compiled_images_with<F>(
        &mut self,
        compiled: &CompiledModule,
        store: &mut DataStore,
        load_bytes: F,
    ) -> Result<Vec<(AssetUri, TextureId)>, BundleAssetError>
    where
        F: FnMut(&str) -> Result<Option<Vec<u8>>, BundleAssetError>,
    {
        let Some(bytes) = compiled.fretb_bytes() else {
            return Ok(Vec::new());
        };
        let bundle = FretBundle::from_fretb(bytes, &Default::default())?;
        self.resolve_bundle_images_with(&bundle, store, load_bytes)
    }

    /// Resolves embedded PNG image assets directly from a verified `.fretpak` [`ModArchive`]
    /// without touching the filesystem.
    pub fn resolve_archive_images(
        &mut self,
        archive: &ModArchive,
        store: &mut DataStore,
    ) -> Result<Vec<(AssetUri, TextureId)>, BundleAssetError> {
        let bundle = archive.bundle();
        let mut resolved = Vec::new();
        for id in 0..bundle.asset_count() {
            let Some(asset) = bundle
                .asset(id)
                .filter(|asset| asset.kind() == IMAGE_ASSET_KIND)
            else {
                continue;
            };
            let Some(path) = bundle.string(asset.path_id()) else {
                continue;
            };
            if !is_png_path(path) {
                continue;
            }
            let tex_id = if let Some(&cached) = self.entries.get(path) {
                cached
            } else {
                let digest = asset.digest();
                let bytes = archive.asset(asset.kind(), &digest).ok_or_else(|| {
                    BundleAssetError::NotFound {
                        path: path.to_owned(),
                    }
                })?;
                let decoded = decode_rgba8_png(bytes)?;
                self.insert_decoded(path, decoded)?
            };
            let uri = AssetUri::new(path)?;
            let _ = store.set_texture_resolution(&uri, TextureResolution::Ready(tex_id));
            resolved.push((uri, tex_id));
        }
        Ok(resolved)
    }

    /// Uploads all cached images into [`crate::TextureUploads`] for [`crate::AppHost::with_textures`].
    ///
    /// Because [`crate::TextureUploads`] retains uploaded RGBA8 buffers on the host session,
    /// textures uploaded here work across both WGPU and CPU renderers and survive GPU device
    /// recovery automatically.
    pub fn upload_all(
        &self,
        uploads: &mut crate::TextureUploads,
    ) -> Result<(), crate::TextureUploadError> {
        for (id, image) in self.iter() {
            uploads.upload_rgba8(id, image.width, image.height, &image.rgba)?;
        }
        Ok(())
    }

    /// Uploads all cached images into a [`fret_cpu::CpuUiRenderer`] whenever `synced_rev` trails
    /// [`Self::revision`].
    #[cfg(feature = "backend-cpu")]
    pub fn sync_cpu_renderer(
        &self,
        renderer: &mut fret_cpu::CpuUiRenderer,
        synced_rev: &mut u64,
    ) -> Result<(), BundleAssetError> {
        if *synced_rev == self.revision {
            return Ok(());
        }
        for (id, image) in self.iter() {
            let texture = fret_cpu::CpuTexture::from_rgba8(image.width, image.height, &image.rgba)?;
            renderer.register_texture(id, texture);
        }
        *synced_rev = self.revision;
        Ok(())
    }

    /// Uploads all cached images into a [`fret_wgpu::WgpuUiRenderer`] whenever `synced_rev`
    /// trails [`Self::revision`].
    #[cfg(feature = "backend-wgpu")]
    pub fn sync_wgpu_renderer(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        synced_rev: &mut u64,
    ) -> Result<(), BundleAssetError> {
        if *synced_rev == self.revision {
            return Ok(());
        }
        for (id, image) in self.iter() {
            register_wgpu_image(device, queue, renderer, id, image)?;
        }
        *synced_rev = self.revision;
        Ok(())
    }

    /// Ensures any cached embedded textures referenced by `draw_list` are registered on an
    /// offscreen or headless [`fret_wgpu::WgpuUiRenderer`].
    #[cfg(feature = "backend-wgpu")]
    pub fn ensure_wgpu_textures_for_draw_list(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        draw_list: &fret_render::DrawList,
    ) -> Result<(), BundleAssetError> {
        let mut needed = Vec::new();
        for cmd in draw_list.commands() {
            let id = match *cmd {
                fret_render::DrawCmd::Sprite { texture, .. }
                | fret_render::DrawCmd::ExternalTexture { texture, .. } => texture,
                _ => continue,
            };
            if id.0 >= self.base_id.0 && !needed.contains(&id) {
                needed.push(id);
            }
        }
        for id in needed {
            if let Some(image) = self.image(id) {
                register_wgpu_image(device, queue, renderer, id, image)?;
            }
        }
        Ok(())
    }
}

/// Scans `bundle`'s asset table for embedded font assets (`kind == 4`), fetches each font's bytes
/// via `load_bytes`, and registers them into `text`. Returns the number of registered font blobs.
pub fn register_bundle_fonts_with<F>(
    bundle: &FretBundle,
    text: &mut TextLayoutCache,
    mut load_bytes: F,
) -> Result<usize, BundleAssetError>
where
    F: FnMut(&str) -> Result<Option<Vec<u8>>, BundleAssetError>,
{
    let mut registered = 0;
    for id in 0..bundle.asset_count() {
        let Some(asset) = bundle
            .asset(id)
            .filter(|asset| asset.kind() == FONT_ASSET_KIND)
        else {
            continue;
        };
        let Some(path) = bundle.string(asset.path_id()) else {
            continue;
        };
        let bytes = load_bytes(path)?.ok_or_else(|| BundleAssetError::NotFound {
            path: path.to_owned(),
        })?;
        text.register_font_bytes(&bytes);
        registered += 1;
    }
    Ok(registered)
}

/// Recursively collects normalized `/`-separated relative `.png` paths under `dir`, relative to `base`.
pub fn collect_png_paths(
    base: &Path,
    dir: &Path,
    out: &mut Vec<String>,
) -> Result<(), BundleAssetError> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_png_paths(base, &path, out)?;
        } else if kind.is_file()
            && is_png_path(&path)
            && let Ok(rel) = path.strip_prefix(base)
        {
            let normalized = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push(normalized);
        }
    }
    Ok(())
}

fn is_png_path(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

#[cfg(feature = "backend-wgpu")]
fn encode_premultiplied_srgb(rgba: &[u8]) -> Vec<u8> {
    use std::sync::OnceLock;
    static DECODE: OnceLock<[f32; 256]> = OnceLock::new();
    let decode = DECODE.get_or_init(|| {
        std::array::from_fn(|i| fret_render::Color::from_srgb8(i as u8, 0, 0, 255).r)
    });
    let mut encoded = rgba.to_vec();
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
                    *channel = (srgb.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
    }
    encoded
}

#[cfg(feature = "backend-wgpu")]
fn register_wgpu_image(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    id: TextureId,
    decoded: &DecodedRgba8Image,
) -> Result<(), BundleAssetError> {
    let size = wgpu::Extent3d {
        width: decoded.width,
        height: decoded.height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("fret.host.embedded_png"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let premul = encode_premultiplied_srgb(&decoded.rgba);
    queue.write_texture(
        texture.as_image_copy(),
        &premul,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(decoded.width * 4),
            rows_per_image: Some(decoded.height),
        },
        size,
    );
    renderer.register_external_texture(
        id,
        fret_wgpu::ExternalTextureDesc::from_texture(
            texture,
            fret_render::ColorTransfer::Linear,
            fret_render::AlphaMode::Premultiplied,
            fret_wgpu::TextureSamplerDesc::LINEAR,
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_png(
        width: u32,
        height: u32,
        color_type: png::ColorType,
        bit_depth: png::BitDepth,
        palette: Option<&[u8]>,
        data: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(color_type);
            encoder.set_depth(bit_depth);
            if let Some(palette) = palette {
                encoder.set_palette(palette);
            }
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(data).expect("png data");
        }
        out
    }

    #[test]
    fn decode_rgba8_png_normalizes_all_supported_color_types() {
        let rgba = encode_png(
            1,
            1,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            None,
            &[12, 34, 56, 78],
        );
        let decoded = decode_rgba8_png(&rgba).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1, 1));
        assert_eq!(decoded.rgba(), &[12, 34, 56, 78]);

        let rgb = encode_png(
            1,
            1,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            None,
            &[10, 20, 30],
        );
        assert_eq!(decode_rgba8_png(&rgb).unwrap().rgba(), &[10, 20, 30, 255]);

        let gray = encode_png(
            1,
            1,
            png::ColorType::Grayscale,
            png::BitDepth::Eight,
            None,
            &[128],
        );
        assert_eq!(
            decode_rgba8_png(&gray).unwrap().rgba(),
            &[128, 128, 128, 255]
        );

        let gray_alpha = encode_png(
            1,
            1,
            png::ColorType::GrayscaleAlpha,
            png::BitDepth::Eight,
            None,
            &[90, 200],
        );
        assert_eq!(
            decode_rgba8_png(&gray_alpha).unwrap().rgba(),
            &[90, 90, 90, 200]
        );

        let indexed = encode_png(
            1,
            1,
            png::ColorType::Indexed,
            png::BitDepth::Eight,
            Some(&[200, 100, 50]),
            &[0],
        );
        assert_eq!(
            decode_rgba8_png(&indexed).unwrap().rgba(),
            &[200, 100, 50, 255]
        );

        let rgba16 = encode_png(
            1,
            1,
            png::ColorType::Rgba,
            png::BitDepth::Sixteen,
            None,
            &[0x12, 0x00, 0x34, 0x00, 0x56, 0x00, 0xff, 0x00],
        );
        assert_eq!(
            decode_rgba8_png(&rgba16).unwrap().rgba(),
            &[0x12, 0x34, 0x56, 0xff]
        );
    }

    #[test]
    fn registry_assigns_deterministic_ids_caches_across_reloads_and_uploads() {
        let mut registry = EmbeddedImageRegistry::with_base_id(TextureId(2000));
        let png_a = encode_png(
            2,
            2,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            None,
            &[255, 0, 0, 255].repeat(4),
        );
        let png_b = encode_png(
            1,
            2,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            None,
            &[0, 255, 0].repeat(2),
        );

        let id_a = registry.load_png_bytes("assets/a.png", &png_a).unwrap();
        let id_b = registry.load_png_bytes("assets/b.png", &png_b).unwrap();
        assert_eq!(id_a, TextureId(2000));
        assert_eq!(id_b, TextureId(2001));
        assert_eq!(registry.revision(), 2);

        // Reloading the same key reuses the TextureId without bumping revision.
        let id_a_again = registry.load_png_bytes("assets/a.png", b"ignored").unwrap();
        assert_eq!(id_a_again, id_a);
        assert_eq!(registry.revision(), 2);
        assert_eq!(registry.len(), 2);

        let mut uploads = crate::TextureUploads::default();
        registry.upload_all(&mut uploads).unwrap();
        assert!(uploads.revision() > 0);
    }

    #[test]
    fn resolve_bundle_images_publishes_texture_resolutions_into_store() {
        let png_bytes = encode_png(
            2,
            1,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            None,
            &[10, 20, 30, 255, 40, 50, 60, 255],
        );
        let mut pkg_fs = fret_compiler::MemoryPackageFs::new();
        pkg_fs.insert_bytes("assets/hero.png", png_bytes.clone());
        pkg_fs.insert_text(
            "fret.toml",
            r#"[package]
name = "demo"
version = "0.1.0"
role = "app"
fret = "1"
entry = "src/main.fret"
"#,
        );
        pkg_fs.insert_text(
            "src/main.fret",
            r#"@fret(1)
const hero: AssetRef<Image> = asset("assets/hero.png")
export component App() {
    image(src: hero, w: 2px, h: 1px)
}
"#,
        );

        let output = fret_compiler::compile_package(
            &pkg_fs,
            "",
            None,
            &fret_compiler::CompileOptions::default(),
        );
        let fretb = output
            .fretb
            .unwrap_or_else(|| panic!("expected compiled fretb: {:?}", output.diagnostics));
        let bundle = FretBundle::from_fretb(&fretb, &Default::default()).unwrap();
        let mut store = DataStore::new();
        let mut registry = EmbeddedImageRegistry::new();
        let mut loader_calls = 0usize;

        let resolved = registry
            .resolve_bundle_images_with(&bundle, &mut store, |path| {
                loader_calls += 1;
                assert_eq!(path, "assets/hero.png");
                Ok(Some(png_bytes.clone()))
            })
            .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].1, DEFAULT_EMBEDDED_TEXTURE_BASE);
        assert_eq!(loader_calls, 1);

        let uri = AssetUri::new("assets/hero.png").unwrap();
        let asset_path =
            store.path_with_origin(&format!("$asset::{uri}"), fret_data::PathOrigin::Asset);
        assert_eq!(
            store.get(asset_path),
            Some(&fret_data::UiValue::Texture(DEFAULT_EMBEDDED_TEXTURE_BASE))
        );

        // Second resolution hits cache without invoking the byte loader again.
        let resolved_again = registry
            .resolve_bundle_images_with(&bundle, &mut store, |_| {
                loader_calls += 1;
                Ok(None)
            })
            .unwrap();
        assert_eq!(resolved_again, resolved);
        assert_eq!(loader_calls, 1);
    }
}
