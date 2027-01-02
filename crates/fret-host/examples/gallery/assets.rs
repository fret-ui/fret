use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use fret_data::{DataStore, asset::AssetUri, patch::CompiledModule};
use fret_host::bundle_assets::{EmbeddedImageRegistry, collect_png_paths};
use fret_render::TextureId;

use super::{REGISTRIES, Result, package};

fn catalog() -> &'static Mutex<EmbeddedImageRegistry> {
    static CATALOG: OnceLock<Mutex<EmbeddedImageRegistry>> = OnceLock::new();
    CATALOG.get_or_init(|| Mutex::new(EmbeddedImageRegistry::new()))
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
        let disk_path = resolve_png_on_disk(&root, &path).ok_or_else(|| {
            format!(
                "embedded PNG asset `{path}` not found under {}",
                root.display()
            )
        })?;
        let _ = guard.load_png_file(path, disk_path)?;
    }
    Ok(())
}

pub(super) fn current_revision() -> u64 {
    catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .revision()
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
    guard.upload_all(uploads)
}

/// Scans a compiled module's `.fretb` asset table for embedded `AssetRef<Image>`
/// PNGs, decodes/assigns each a stable `TextureId`, and publishes
/// `TextureResolution::Ready(tex_id)` into `store`.
pub(super) fn resolve_compiled_bundle_pngs(
    compiled: &CompiledModule,
    store: &mut DataStore,
) -> Result<Vec<(AssetUri, TextureId)>> {
    let root = package::registries_dir();
    let mut guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let resolved = guard.resolve_compiled_images_with(compiled, store, |path| {
        let Some(disk_path) = resolve_png_on_disk(&root, path) else {
            return Ok(None);
        };
        Ok(Some(std::fs::read(disk_path)?))
    })?;
    Ok(resolved)
}

/// Ensures any embedded gallery PNG textures referenced by `draw_list` are
/// registered on an offscreen/headless `WgpuUiRenderer`.
#[cfg(feature = "backend-wgpu")]
pub(super) fn ensure_wgpu_textures_for_draw_list(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    draw_list: &fret_render::DrawList,
) -> Result<()> {
    let guard = catalog()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.ensure_wgpu_textures_for_draw_list(device, queue, renderer, draw_list)?;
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
    guard.sync_wgpu_renderer(device, queue, renderer, synced_rev)?;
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
    guard.sync_cpu_renderer(renderer, synced_rev)?;
    Ok(())
}
