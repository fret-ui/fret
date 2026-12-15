//! A single outstanding candidate keeps watcher revisions and GPU publication in lockstep.
use super::*;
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
    pub limit: u32,
}
struct Candidate {
    start: Instant,
    source_time: Duration,
    blueprint: Option<HudBlueprint>,
    shader: Option<String>,
    fonts: Option<fret_core::text::TextLayoutCache>,
    atlas: Option<(hud::PanelSprite, gpu::DecodedPage, AssetBytes)>,
}
impl Source {
    fn prepare(&mut self) -> Result<Option<Candidate>> {
        let start = Instant::now();
        let changes = self.assets.poll_changes();
        for error in changes.errors {
            eprintln!("Asset watcher: {error}");
        }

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
            let view = Gpu::decode_page(page, bytes.clone(), sprite.frame, self.limit)?;
            Some((sprite, view, bytes))
        } else {
            None
        };
        let source_start = Instant::now();
        let blueprint = if self.pending.blueprint {
            let atlas_bytes = atlas
                .as_ref()
                .map_or(&self.atlas_bytes, |(_, _, bytes)| bytes);
            let Some(blueprint) = self
                .sources
                .load(&mut HudAssets(&mut self.assets), Some(atlas_bytes))?
            else {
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
    pub fn publish(&self, hud: &mut Hud, gpu: &mut Gpu) -> Result<Option<Reload>> {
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
            let shader = shader
                .map(|source| gpu.prepare_shader_source(source))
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
            let atlas = if let Some((sprite, page, bytes)) = atlas {
                let view = gpu.upload_page(page)?;
                gpu.patch_page(sprite.texture, view, patch)?;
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
