//! A single outstanding candidate keeps watcher revisions and GPU publication in lockstep.
use super::*;
use fret_data::{LiveOpsBudget, LiveOpsPatchEntry, LiveOpsPatchManifest, LiveOpsResourceClass};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
};

#[derive(Clone)]
pub(super) struct Signal {
    generation: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    request: SyncSender<()>,
}
impl Signal {
    pub fn new() -> (Self, Receiver<()>) {
        let (request, rx) = mpsc::sync_channel(1);
        (
            Self {
                generation: Arc::default(),
                stop: Arc::default(),
                request,
            },
            rx,
        )
    }
    pub fn notify(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        let _ = self.request.try_send(());
    }
}

pub(super) struct Source {
    pub assets: FsAssetProvider,
    pub sources: BlueprintSources,
    pub atlas_bytes: AssetBytes,
    pub pending: Changes,
    pub awaiting_pending: bool,
    pub limit: u32,
}
struct Candidate {
    start: Instant,
    source_time: Duration,
    blueprint: Option<HudBlueprint>,
    shader: Option<String>,
    fonts: Option<fret_core::text::TextLayoutCache>,
    atlas: Option<AtlasCandidate>,
}

struct AtlasCandidate {
    sprite: hud::PanelSprite,
    image: AssetUri,
    bytes: AssetBytes,
    decoded: std::result::Result<gpu::DecodedPage, String>,
}
impl Source {
    fn prepare(&mut self) -> Result<Option<Candidate>> {
        let start = Instant::now();
        let changes = self.assets.poll_changes();
        for error in changes.errors {
            eprintln!("Asset watcher: {error}");
        }

        if changes.changed.is_empty() && !self.awaiting_pending {
            return Ok(None);
        }
        self.awaiting_pending = false;

        for uri in changes.changed {
            let blueprint = self.sources.contains(&uri);
            self.pending.blueprint |= blueprint;
            match uri.as_str() {
                SHADER => self.pending.shader = true,
                name if FONT_FILES.contains(&name) => self.pending.fonts = true,
                name if name.starts_with(RESOURCE_DIR) => self.pending.atlas = true,
                _ => {}
            }
        }

        if !(self.pending.blueprint
            || self.pending.shader
            || self.pending.fonts
            || self.pending.atlas)
        {
            return Ok(None);
        }

        let atlas = if self.pending.atlas {
            let (sprite, page) = hud::atlas(&mut self.assets)?;
            let bytes = hud::read_asset(&mut self.assets, page.image.as_str())?;
            let image = page.image.clone();
            let decoded = Gpu::decode_page(page, bytes.clone(), sprite.frame, self.limit)
                .map_err(|error| error.to_string());
            Some(AtlasCandidate {
                sprite,
                image,
                bytes,
                decoded,
            })
        } else {
            None
        };
        let source_start = Instant::now();
        let blueprint =
            if self.pending.blueprint && atlas.as_ref().is_none_or(|atlas| atlas.decoded.is_ok()) {
                let atlas_bytes = atlas
                    .as_ref()
                    .map_or(&self.atlas_bytes, |atlas| &atlas.bytes);
                let Some(blueprint) = self
                    .sources
                    .load(&mut HudAssets(&mut self.assets), Some(atlas_bytes))?
                else {
                    self.awaiting_pending = true;
                    return Ok(None);
                };
                Some(blueprint)
            } else {
                None
            };
        let source_time = source_start.elapsed();
        let shader = self
            .pending
            .shader
            .then(|| Gpu::shader_source(&mut self.assets))
            .transpose()?;
        let fonts = self
            .pending
            .fonts
            .then(|| hud::fonts(&mut self.assets))
            .transpose()?;

        Ok(Some(Candidate {
            start,
            source_time,
            blueprint,
            shader,
            fonts,
            atlas,
        }))
    }
}

pub(super) fn publish_atlas(
    liveops: &mut LiveOpsOverlay,
    uri: AssetUri,
    bytes: &AssetBytes,
    publish: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let base = liveops.generation();
    let target = base
        .checked_add(1)
        .ok_or("HUD atlas generation exhausted")?;
    let budget = LiveOpsBudget::default()
        .with_max_entries(1)
        .with_allowed_classes([LiveOpsResourceClass::Texture]);
    let entry =
        LiveOpsPatchEntry::from_payload(uri.clone(), LiveOpsResourceClass::Texture, bytes.as_ref());
    let manifest = LiveOpsPatchManifest::new(target, [entry])?.with_expected_base_generation(base);
    let prepared = liveops.prepare(
        manifest,
        |key| (key == &uri).then(|| bytes.clone()),
        &budget,
    )?;

    // The atlas is a single entry. GPU staging drops its candidate on failure,
    // and LiveOps keeps the previous bytes available until publication succeeds.
    let mut publish = Some(publish);
    let receipt = liveops.commit_with(
        prepared,
        |_| {
            let publish = publish.take().ok_or("HUD atlas was staged twice")?;
            publish().map_err(|error| error.to_string().into())
        },
        |_, _, _| Ok(()),
    );
    match receipt.failure() {
        Some(error) => Err(error.clone().into()),
        None => Ok(()),
    }
}

struct Commit {
    blueprint: bool,
    atlas: Option<AssetBytes>,
}
pub(super) struct Worker {
    signal: Signal,
    ready: Receiver<(u64, std::result::Result<Candidate, String>)>,
    ack: Option<SyncSender<Option<Commit>>>,
    handle: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn spawn(
        mut source: Source,
        signal: Signal,
        requests: Receiver<()>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let (tx, ready) = mpsc::sync_channel(1);
        let (ack, applied) = mpsc::sync_channel::<Option<Commit>>(1);
        let worker = signal.clone();
        let handle = thread::Builder::new()
            .name("hud-reload".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                while requests.recv().is_ok() {
                    if worker.stop.load(Ordering::Acquire) {
                        break;
                    }
                    let generation = worker.generation.load(Ordering::Acquire);
                    let candidate = match source.prepare() {
                        Ok(Some(c)) => Ok(c),
                        Ok(None) => continue,
                        Err(e) => Err(e.to_string()),
                    };
                    if worker.generation.load(Ordering::Acquire) != generation {
                        continue;
                    }
                    if tx.send((generation, candidate)).is_err() {
                        break;
                    }
                    wake();
                    let Ok(commit) = applied.recv() else { break };
                    if let Some(commit) = commit {
                        if commit.blueprint {
                            source.sources.commit(&mut source.assets);
                        }
                        if let Some(bytes) = commit.atlas {
                            source.atlas_bytes = bytes;
                        }
                        source.pending = Changes::default();
                    }
                }
            })?;
        Ok(Self {
            signal,
            ready,
            ack: Some(ack),
            handle: Some(handle),
        })
    }
    pub fn publish(
        &self,
        hud: &mut Hud,
        gpu: &mut Gpu,
        liveops: &mut LiveOpsOverlay,
    ) -> Result<Option<Reload>> {
        let (generation, candidate) = match self.ready.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => return Err("reload worker stopped".into()),
        };
        let mut commit = None;
        let result = (|| -> Result<Option<Reload>> {
            if generation != self.signal.generation.load(Ordering::Acquire) {
                return Ok(None);
            }
            let Candidate {
                start,
                source_time,
                blueprint,
                shader,
                fonts,
                atlas,
            } = candidate?;
            let defer_shader = blueprint.is_some() || atlas.is_some();
            let shader = shader
                .map(|source| gpu.prepare_shader_source(source, defer_shader))
                .transpose()?;
            let mount_start = Instant::now();
            let changed = blueprint.is_some();
            let patch = || {
                if let Some(blueprint) = blueprint {
                    hud.patch(blueprint, mount_start)
                } else {
                    Ok(())
                }
            };
            let atlas = if let Some(AtlasCandidate {
                sprite,
                image,
                bytes,
                decoded,
            }) = atlas
            {
                publish_atlas(liveops, image, &bytes, || {
                    let view = gpu.upload_page(decoded?)?;
                    gpu.patch_page(sprite.texture, view, patch)
                })?;
                hud.set_sprite(sprite);
                Some(bytes)
            } else {
                patch()?;
                None
            };
            let mount_time = mount_start.elapsed();
            let shader = shader.map(|shader| {
                let change = shader.change();
                let (material, glow) = gpu.install_shader(shader);
                hud.set_material(material, glow);
                change
            });
            if let Some(fonts) = fonts {
                hud.set_fonts(fonts);
            }
            commit = Some(Commit {
                blueprint: changed,
                atlas,
            });
            Ok(Some(Reload {
                elapsed: start.elapsed(),
                source_time,
                mount_time,
                shader,
            }))
        })();
        if let Some(ack) = &self.ack {
            ack.try_send(commit)?;
        }
        result
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.signal.stop.store(true, Ordering::Release);
        self.signal.notify();
        self.ack.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn rapid_saves_keep_one_wake_and_the_latest_generation() {
    let (signal, requests) = Signal::new();
    for _ in 0..512 {
        signal.notify();
    }
    assert_eq!(signal.generation.load(Ordering::Acquire), 512);
    assert_eq!(requests.try_iter().count(), 1);
}
