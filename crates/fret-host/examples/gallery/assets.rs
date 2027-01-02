use std::{
    collections::BTreeMap,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use fret_core::TextureResolution;
use fret_data::{DataStore, asset::AssetUri, patch::CompiledModule, runtime::FretBundle};
use fret_render::{AlphaMode, Color, ColorTransfer, DrawCmd, DrawList, TextureId};

use super::{REGISTRIES, Result, package};

const FIRST_EMBEDDED_TEXTURE_ID: u32 = 1000;

#[derive(Clone)]
pub(super) struct DecodedPng {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
struct EmbeddedPngCatalog {
    entries: BTreeMap<(PathBuf, String), TextureId>,
    by_id: BTreeMap<u32, DecodedPng>,
    next_id: u32,
    revision: u64,
}

impl EmbeddedPngCatalog {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            by_id: BTreeMap::new(),
            next_id: FIRST_EMBEDDED_TEXTURE_ID,
            revision: 0,
        }
    }

    fn get_or_load(&mut self, root: &Path, asset_path: &str) -> Result<TextureId> {
        let key = (root.to_path_buf(), asset_path.to_owned());
        if let Some(&id) = self.entries.get(&key) {
            return Ok(id);
        }
        let disk_path = resolve_png_on_disk(root, asset_path).ok_or_else(|| {
            format!(
                "embedded PNG asset `{asset_path}` not found under {}",
                root.display()
            )
        })?;
        let bytes = fs::read(&disk_path)?;
        let decoded = decode_png(&bytes)?;
        let id = TextureId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("embedded gallery texture ID overflow")?;
        self.revision += 1;
        self.by_id.insert(id.0, decoded);
        self.entries.insert(key, id);
        Ok(id)
    }
}

fn catalog() -> &'static Mutex<EmbeddedPngCatalog> {
    static CATALOG: OnceLock<Mutex<EmbeddedPngCatalog>> = OnceLock::new();
    CATALOG.get_or_init(|| Mutex::new(EmbeddedPngCatalog::new()))
}

pub(super) fn decode_png(bytes: &[u8]) -> Result<DecodedPng> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16,
    );
    let mut reader = decoder.read_info()?;
    let capacity = reader
        .output_buffer_size()
        .ok_or("png output size overflow")?;
    let mut buf = vec![0u8; capacity];
    let info = reader.next_frame(&mut buf)?;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &gray in raw {
                out.extend_from_slice(&[gray, gray, gray, 255]);
            }
            out
        }
        png::ColorType::Indexed => return Err("unexpected unexpanded indexed png".into()),
    };
    Ok(DecodedPng {
        width: info.width,
        height: info.height,
        rgba,
    })
}

fn resolve_png_on_disk(registries_root: &Path, asset_path: &str) -> Option<PathBuf> {
    let rel = asset_path
        .strip_prefix("@fret_ui/stories/")
        .unwrap_or(asset_path);
    let story_candidate = registries_root.join("stories").join(rel);
    if story_candidate.is_file() {
        return Some(story_candidate);
    }
    for &(_, dir) in REGISTRIES {
        let candidate = registries_root.join(dir).join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn collect_png_paths(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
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
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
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

/// Discovers and decodes all embedded story PNG assets so they can be uploaded
/// once to the host's `TextureUploads` registry before frame 0.
pub(super) fn prepopulate_story_pngs() -> Result<()> {
    let root = package::registries_dir();
    let stories_base = root.join("stories");
    let mut paths = Vec::new();
    collect_png_paths(&stories_base, &stories_base.join("assets"), &mut paths)?;
    paths.sort();
    let mut guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for path in paths {
        let _ = guard.get_or_load(&root, &path)?;
    }
    Ok(())
}

pub(super) fn current_revision() -> u64 {
    catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .revision
}

/// Uploads all currently decoded embedded PNG assets to `AppHost`'s session-owned
/// `TextureUploads`, covering both WGPU and CPU renderers and device recovery.
pub(super) fn upload_all_to_host(
    uploads: &mut fret_host::TextureUploads,
) -> std::result::Result<(), fret_host::TextureUploadError> {
    let _ = prepopulate_story_pngs();
    let guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (&id, decoded) in &guard.by_id {
        uploads.upload_rgba8(TextureId(id), decoded.width, decoded.height, &decoded.rgba)?;
    }
    Ok(())
}

/// Scans a compiled module's `.fretb` asset table for embedded `AssetRef<Image>`
/// PNGs, decodes/assigns each a stable `TextureId`, and publishes
/// `TextureResolution::Ready(tex_id)` into `store`.
pub(super) fn resolve_compiled_bundle_pngs(
    compiled: &CompiledModule,
    store: &mut DataStore,
) -> Result<Vec<(AssetUri, TextureId)>> {
    let Some(bytes) = compiled.fretb_bytes() else {
        return Ok(Vec::new());
    };
    let bundle = FretBundle::from_fretb(bytes, &Default::default())?;
    let root = package::registries_dir();
    let mut resolved = Vec::new();
    let mut guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for id in 0..bundle.asset_count() {
        let Some(asset) = bundle.asset(id).filter(|asset| asset.kind() == 2) else {
            continue;
        };
        let Some(path) = bundle.string(asset.path_id()) else {
            continue;
        };
        if !path.ends_with(".png") {
            continue;
        }
        let tex_id = guard.get_or_load(&root, path)?;
        let uri = AssetUri::new(path)?;
        let _ = store.set_texture_resolution(&uri, TextureResolution::Ready(tex_id));
        resolved.push((uri, tex_id));
    }
    Ok(resolved)
}

#[cfg(feature = "backend-wgpu")]
fn encode_premultiplied(rgba: &[u8]) -> Vec<u8> {
    static DECODE: OnceLock<[f32; 256]> = OnceLock::new();
    let decode =
        DECODE.get_or_init(|| std::array::from_fn(|i| Color::from_srgb8(i as u8, 0, 0, 255).r));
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
fn register_wgpu_entry(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    id: TextureId,
    decoded: &DecodedPng,
) -> Result<()> {
    let size = wgpu::Extent3d {
        width: decoded.width,
        height: decoded.height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gallery embedded png"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let premul = encode_premultiplied(&decoded.rgba);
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
            ColorTransfer::Linear,
            AlphaMode::Premultiplied,
            fret_wgpu::TextureSamplerDesc::LINEAR,
        ),
    )?;
    Ok(())
}

/// Ensures any embedded gallery PNG textures referenced by `draw_list` are
/// registered on an offscreen/headless `WgpuUiRenderer`.
#[cfg(feature = "backend-wgpu")]
pub(super) fn ensure_wgpu_textures_for_draw_list(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    draw_list: &DrawList,
) -> Result<()> {
    let mut needed = Vec::new();
    for cmd in draw_list.commands() {
        let id = match *cmd {
            DrawCmd::Sprite { texture, .. } | DrawCmd::ExternalTexture { texture, .. } => texture,
            _ => continue,
        };
        if id.0 >= FIRST_EMBEDDED_TEXTURE_ID && !needed.contains(&id) {
            needed.push(id);
        }
    }
    if needed.is_empty() {
        return Ok(());
    }
    let guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for id in needed {
        if let Some(decoded) = guard.by_id.get(&id.0) {
            register_wgpu_entry(device, queue, renderer, id, decoded)?;
        }
    }
    Ok(())
}

/// Syncs any newly discovered embedded PNGs (e.g. via hot reload) into a live
/// `WgpuUiRenderer`.
#[cfg(feature = "backend-wgpu")]
pub(super) fn sync_new_wgpu_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    synced_rev: &mut u64,
) -> Result<()> {
    let guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *synced_rev == guard.revision {
        return Ok(());
    }
    for (&id, decoded) in &guard.by_id {
        register_wgpu_entry(device, queue, renderer, TextureId(id), decoded)?;
    }
    *synced_rev = guard.revision;
    Ok(())
}

/// Syncs any newly discovered embedded PNGs into a live or headless
/// `CpuUiRenderer`.
#[cfg(feature = "backend-cpu")]
pub(super) fn sync_new_cpu_textures(
    renderer: &mut fret_cpu::CpuUiRenderer,
    synced_rev: &mut u64,
) -> Result<()> {
    let guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *synced_rev == guard.revision {
        return Ok(());
    }
    for (&id, decoded) in &guard.by_id {
        let texture =
            fret_cpu::CpuTexture::from_rgba8(decoded.width, decoded.height, &decoded.rgba)?;
        renderer.register_texture(TextureId(id), texture);
    }
    *synced_rev = guard.revision;
    Ok(())
}
