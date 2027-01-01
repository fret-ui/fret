//! A single outstanding candidate keeps watcher revisions and GPU publication in lockstep.
use super::*;
use fret_data::{
    LiveOpsBudget, LiveOpsPatchEntry, LiveOpsPatchManifest, LiveOpsReceipt, LiveOpsStagedEntry,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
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
        self.wake_worker();
    }
    fn wake_worker(&self) {
        let _ = self.request.try_send(());
    }
}

pub(super) struct Source {
    pub assets: FsAssetProvider,
    pub sources: BlueprintSources,
    pub atlas_bytes: AssetBytes,
    pub pending: Changes,
    pub awaiting_pending: bool,
    pub retry_pending: bool,
    pub limit: u32,
}
struct Candidate {
    start: Instant,
    source_time: Duration,
    blueprint: Option<std::result::Result<HudBlueprint, String>>,
    theme: Option<ThemeCandidate>,
    shader: Option<String>,
    fonts: Option<FontCandidate>,
    atlas: Option<AtlasCandidate>,
}

struct ThemeCandidate {
    uri: AssetUri,
    bytes: AssetBytes,
}

struct FontCandidate {
    files: Vec<(AssetUri, AssetBytes)>,
    errors: BTreeMap<AssetUri, String>,
    cache: Option<fret_core::text::TextLayoutCache>,
}

struct AtlasCandidate {
    sprite: hud::PanelSprite,
    image: AssetUri,
    bytes: AssetBytes,
    decoded: std::result::Result<gpu::DecodedPage, String>,
}
impl Source {
    fn mark_stale_retry(&mut self) {
        self.retry_pending = true;
    }

    fn apply_ack(&mut self, ack: Ack) -> bool {
        match ack {
            Ack::Committed(commit) => {
                if commit.blueprint {
                    self.sources.commit(&mut self.assets);
                }
                if let Some(bytes) = commit.atlas {
                    self.atlas_bytes = bytes;
                }
                self.pending = Changes::default();
                self.retry_pending = false;
                false
            }
            Ack::Stale => {
                self.retry_pending = true;
                true
            }
            Ack::Rejected => {
                self.retry_pending = false;
                false
            }
        }
    }

    fn prepare(&mut self) -> Result<Option<Candidate>> {
        let start = Instant::now();
        let changes = self.assets.poll_changes();
        for error in changes.errors {
            eprintln!("Asset watcher: {error}");
        }

        if changes.changed.is_empty() && !self.awaiting_pending && !self.retry_pending {
            return Ok(None);
        }
        self.awaiting_pending = false;
        self.retry_pending = false;

        for uri in changes.changed {
            let blueprint = self.sources.contains(&uri);
            self.pending.blueprint |= blueprint;
            match uri.as_str() {
                THEME => self.pending.theme = true,
                SHADER => self.pending.shader = true,
                name if FONT_FILES.contains(&name) => self.pending.fonts = true,
                name if name.starts_with(RESOURCE_DIR) => self.pending.atlas = true,
                _ => {}
            }
        }

        if !self.pending.any() {
            return Ok(None);
        }

        let atlas = if self.pending.atlas {
            let (sprite, page) = hud::atlas(&mut self.assets)?;
            let bytes = hud::read_asset(&mut self.assets, page.image().as_str())?;
            let image = page.image().clone();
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
        let theme = if self.pending.theme {
            let bytes = hud::read_asset(&mut self.assets, THEME)?;
            Some(ThemeCandidate {
                uri: AssetUri::new(THEME)?,
                bytes,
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
                match self
                    .sources
                    .load(&mut HudAssets(&mut self.assets), Some(atlas_bytes))
                {
                    Ok(Some(blueprint)) => Some(Ok(blueprint)),
                    Ok(None) => {
                        self.awaiting_pending = true;
                        return Ok(None);
                    }
                    Err(error) => {
                        if theme.is_some() || atlas.is_some() || self.pending.fonts {
                            Some(Err(error.to_string()))
                        } else {
                            return Err(error);
                        }
                    }
                }
            } else {
                None
            };
        let source_time = source_start.elapsed();
        let shader = self
            .pending
            .shader
            .then(|| Gpu::shader_source(&mut self.assets))
            .transpose()?;
        let fonts = if self.pending.fonts {
            let files = hud::read_fonts(&mut self.assets)?;
            let (errors, cache) = hud::validate_fonts(&files);
            Some(FontCandidate {
                files,
                errors,
                cache,
            })
        } else {
            None
        };

        Ok(Some(Candidate {
            start,
            source_time,
            blueprint,
            theme,
            shader,
            fonts,
            atlas,
        }))
    }
}

pub(super) struct LiveOpsEntryPayload {
    pub uri: AssetUri,
    pub class: LiveOpsResourceClass,
    pub bytes: AssetBytes,
}

pub(super) fn publish_liveops_batch<C>(
    liveops: &mut LiveOpsOverlay,
    entries: Vec<LiveOpsEntryPayload>,
    ctx: &mut C,
    mut apply: impl FnMut(&mut C, &LiveOpsStagedEntry) -> Result<()>,
    mut revert: impl FnMut(&mut C, &AssetUri, LiveOpsResourceClass, Option<&AssetBytes>) -> Result<()>,
) -> Result<LiveOpsReceipt> {
    let base = liveops.generation();
    let target = base
        .checked_add(1)
        .ok_or("HUD LiveOps generation exhausted")?;
    let budget = LiveOpsBudget::default().with_allowed_classes(LiveOpsResourceClass::ALL);
    let manifest_entries: Vec<LiveOpsPatchEntry> = entries
        .iter()
        .map(|item| {
            LiveOpsPatchEntry::from_payload(item.uri.clone(), item.class, item.bytes.as_ref())
        })
        .collect();
    let manifest =
        LiveOpsPatchManifest::new(target, manifest_entries)?.with_expected_base_generation(base);
    let prepared = liveops.prepare(
        manifest,
        |key| {
            entries
                .iter()
                .find(|item| &item.uri == key)
                .map(|item| item.bytes.clone())
        },
        &budget,
    )?;

    let ctx = RefCell::new(ctx);
    let receipt = liveops.commit_with(
        prepared,
        |staged| {
            let mut guard = ctx
                .try_borrow_mut()
                .map_err(|_| "HUD LiveOps apply context was borrowed reentrantly")?;
            apply(&mut **guard, staged).map_err(|error| error.to_string().into())
        },
        |uri, class, prior| {
            let mut guard = ctx
                .try_borrow_mut()
                .map_err(|_| "HUD LiveOps revert context was borrowed reentrantly")?;
            revert(&mut **guard, uri, class, prior).map_err(|error| error.to_string().into())
        },
    );
    match receipt.failure() {
        Some(error) => Err(error.clone().into()),
        None => Ok(receipt),
    }
}

struct Commit {
    blueprint: bool,
    atlas: Option<AssetBytes>,
}

enum Ack {
    Committed(Commit),
    Stale,
    Rejected,
}

pub(super) struct Worker {
    signal: Signal,
    ready: Receiver<(u64, std::result::Result<Candidate, String>)>,
    ack: Option<SyncSender<Ack>>,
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
        let (ack, applied) = mpsc::sync_channel::<Ack>(1);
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
                        source.mark_stale_retry();
                        worker.wake_worker();
                        continue;
                    }
                    if tx.send((generation, candidate)).is_err() {
                        break;
                    }
                    wake();
                    let Ok(ack) = applied.recv() else { break };
                    if source.apply_ack(ack) {
                        worker.wake_worker();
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

    fn publish_candidate(
        &self,
        apply: impl FnOnce(Candidate) -> Result<(Commit, Reload)>,
    ) -> Result<Option<Reload>> {
        let (generation, candidate) = match self.ready.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => return Err("reload worker stopped".into()),
        };
        let mut ack_message = Ack::Rejected;
        let result = (|| -> Result<Option<Reload>> {
            if generation != self.signal.generation.load(Ordering::Acquire) {
                ack_message = Ack::Stale;
                return Ok(None);
            }
            let (commit, reload) = apply(candidate?)?;
            ack_message = Ack::Committed(commit);
            Ok(Some(reload))
        })();
        if let Some(ack) = &self.ack {
            ack.try_send(ack_message)?;
        }
        result
    }

    pub fn publish(
        &self,
        hud: &mut hud::HudUpdate<'_>,
        gpu: &mut gpu::GpuFrame<'_>,
        liveops: &mut LiveOpsOverlay,
    ) -> Result<Option<Reload>> {
        self.publish_candidate(|candidate| {
            let Candidate {
                start,
                source_time,
                blueprint,
                theme,
                shader,
                fonts,
                atlas,
            } = candidate;
            let defer_shader =
                blueprint.is_some() || atlas.is_some() || theme.is_some() || fonts.is_some();
            let shader = shader
                .map(|source| gpu.prepare_shader_source(source, defer_shader))
                .transpose()?;
            let mount_start = Instant::now();

            let mut entries = Vec::new();
            if let Some(atlas) = &atlas {
                entries.push(LiveOpsEntryPayload {
                    uri: atlas.image.clone(),
                    class: LiveOpsResourceClass::Texture,
                    bytes: atlas.bytes.clone(),
                });
            }
            if let Some(theme) = &theme {
                entries.push(LiveOpsEntryPayload {
                    uri: theme.uri.clone(),
                    class: LiveOpsResourceClass::Theme,
                    bytes: theme.bytes.clone(),
                });
            }
            if let Some(fonts) = &fonts {
                for (uri, bytes) in &fonts.files {
                    entries.push(LiveOpsEntryPayload {
                        uri: uri.clone(),
                        class: LiveOpsResourceClass::Font,
                        bytes: bytes.clone(),
                    });
                }
            }

            let mut changed_blueprint = false;
            let mut committed_atlas = None;

            if entries.is_empty() {
                if let Some(blueprint) = blueprint {
                    hud.patch(blueprint?, mount_start)?;
                    changed_blueprint = true;
                }
                if let Some(fonts) = fonts
                    && let Some(cache) = fonts.cache
                {
                    hud.set_fonts(cache);
                }
            } else {
                struct PublishCtx<'a, 'b, 'ui> {
                    hud: &'a mut hud::HudUpdate<'ui>,
                    page_tx: &'a mut gpu::PageTransaction<'b>,
                    applied_count: usize,
                    pending_atlas: Option<AtlasCandidate>,
                    staged_sprite: Option<(hud::PanelSprite, AssetBytes)>,
                    pending_blueprint: Option<std::result::Result<HudBlueprint, String>>,
                    changed_blueprint: bool,
                    staged_fonts: Option<fret_core::text::TextLayoutCache>,
                }

                let total_entries = entries.len();
                let font_errors = fonts
                    .as_ref()
                    .map(|fonts| fonts.errors.clone())
                    .unwrap_or_default();
                let staged_fonts = fonts.and_then(|fonts| fonts.cache);

                gpu.with_page_transaction(|page_tx| {
                    let mut ctx = PublishCtx {
                        hud: &mut *hud,
                        page_tx,
                        applied_count: 0,
                        pending_atlas: atlas,
                        staged_sprite: None,
                        pending_blueprint: blueprint,
                        changed_blueprint: false,
                        staged_fonts,
                    };
                    let receipt = publish_liveops_batch(
                        &mut *liveops,
                        entries,
                        &mut ctx,
                        |ctx, staged| {
                            match staged.entry().class() {
                                LiveOpsResourceClass::Texture => {
                                    let AtlasCandidate {
                                        sprite,
                                        bytes,
                                        decoded,
                                        ..
                                    } = ctx
                                        .pending_atlas
                                        .take()
                                        .ok_or("HUD atlas was staged twice")?;
                                    ctx.page_tx.stage(sprite.texture, decoded?)?;
                                    ctx.staged_sprite = Some((sprite, bytes));
                                }
                                LiveOpsResourceClass::Font => {
                                    if let Some(error) = font_errors.get(staged.entry().uri()) {
                                        return Err(error.clone().into());
                                    }
                                }
                                LiveOpsResourceClass::Theme | LiveOpsResourceClass::Translation => {
                                }
                            }
                            ctx.applied_count += 1;
                            if ctx.applied_count == total_entries
                                && let Some(blueprint) = ctx.pending_blueprint.take()
                            {
                                let patch_result = (|| -> Result<()> {
                                    let blueprint = blueprint?;
                                    ctx.hud.patch(blueprint, mount_start)
                                })();
                                if let Err(error) = patch_result {
                                    if staged.entry().class() == LiveOpsResourceClass::Texture {
                                        ctx.page_tx.rollback();
                                        ctx.staged_sprite = None;
                                    }
                                    return Err(error);
                                }
                                ctx.changed_blueprint = true;
                            }
                            Ok(())
                        },
                        |ctx, _uri, class, _prior| {
                            match class {
                                LiveOpsResourceClass::Texture => {
                                    ctx.page_tx.rollback();
                                    ctx.staged_sprite = None;
                                }
                                LiveOpsResourceClass::Font => {
                                    ctx.staged_fonts = None;
                                }
                                LiveOpsResourceClass::Theme | LiveOpsResourceClass::Translation => {
                                }
                            }
                            Ok(())
                        },
                    )?;

                    let plan = MountedBundle::liveops_reload_plan(&receipt);
                    if plan.refresh_textures() {
                        ctx.page_tx.commit()?;
                        if let Some((sprite, bytes)) = ctx.staged_sprite.take() {
                            ctx.hud.set_sprite(sprite);
                            committed_atlas = Some(bytes);
                        }
                    }
                    if plan.invalidate_font_metrics()
                        && let Some(fonts) = ctx.staged_fonts.take()
                    {
                        ctx.hud.set_fonts(fonts);
                    }
                    let theme_reloaded = plan.reload_theme();
                    changed_blueprint = ctx.changed_blueprint;
                    if theme_reloaded && !changed_blueprint {
                        return Err("theme LiveOps commit did not patch the HUD blueprint".into());
                    }
                    Ok(())
                })?;
            }

            let mount_time = mount_start.elapsed();
            let shader = shader.map(|shader| {
                let change = shader.change();
                let (material, glow) = gpu.resources.install_shader(shader);
                hud.state.set_material(material, glow);
                change
            });
            Ok((
                Commit {
                    blueprint: changed_blueprint,
                    atlas: committed_atlas,
                },
                Reload {
                    elapsed: start.elapsed(),
                    source_time,
                    mount_time,
                    shader,
                },
            ))
        })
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

#[test]
fn stale_generation_discard_retries_pending_and_rejected_edit_stops_on_empty_wakes() -> Result<()> {
    use std::io::Write;

    let scratch = tempfile::tempdir()?;
    let root = scratch.path();
    let hud_path = root.join("hud.fret");
    std::fs::write(
        &hud_path,
        "@fret(1)\nexport component PlayerHud() { text(\"v1\") }\n",
    )?;

    let (signal, requests) = Signal::new();
    let notifier = signal.clone();
    let mut assets = FsAssetProvider::with_atomic_save_wakeup(root, move || notifier.notify())?;
    let mut sources = BlueprintSources::new(AssetUri::new("hud.fret")?);
    assert!(sources.load(&mut HudAssets(&mut assets), None)?.is_some());
    sources.commit(&mut assets);

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()?
            .write_image_data(&[255, 255, 255, 255])?;
    }
    let test_atlas = AssetBytes::Shared(png_bytes.into());

    let (wake_tx, wake_rx) = mpsc::channel();
    let source = Source {
        assets,
        sources,
        atlas_bytes: test_atlas.clone(),
        pending: Changes::default(),
        awaiting_pending: false,
        retry_pending: false,
        limit: 2048,
    };
    let worker = Worker::spawn(source, signal.clone(), requests, move || {
        let _ = wake_tx.send(());
    })?;

    let save = |path: &Path, bytes: &[u8]| -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new()?;
        temp.write_all(bytes)?;
        temp.persist(path)?;
        Ok(())
    };

    // (a) A stale-generation discard in publish() must retry `pending` without another file edit.
    save(
        &hud_path,
        b"@fret(1)\nexport component PlayerHud() { text(\"v2\") }\n",
    )?;
    wake_rx.recv_timeout(Duration::from_secs(5))?;
    // Simulate a duplicate no-op watcher wakeup bumping generation before publish().
    signal.notify();
    let stale = worker
        .publish_candidate(|_| panic!("stale candidate must be discarded before applying"))?;
    assert!(stale.is_none());

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut committed = false;
    while Instant::now() < deadline {
        match worker.publish_candidate(|candidate| {
            assert!(candidate.blueprint.is_some());
            Ok((
                Commit {
                    blueprint: true,
                    atlas: None,
                },
                Reload {
                    elapsed: candidate.start.elapsed(),
                    source_time: candidate.source_time,
                    mount_time: Duration::ZERO,
                    shader: None,
                },
            ))
        })? {
            Some(_) => {
                committed = true;
                break;
            }
            None => wake_rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?,
        }
    }
    assert!(
        committed,
        "stale-generation discard stranded a valid pending edit"
    );

    // (b) An actually rejected edit must keep `pending` without looping duplicate errors on
    // subsequent empty `changes.changed` wakeups.
    save(&hud_path, b"@fret(1)\nexport component Broken() {\n")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut rejected = false;
    while Instant::now() < deadline {
        match worker
            .publish_candidate(|_| panic!("invalid syntax candidate must fail before applying"))
        {
            Err(_) => {
                rejected = true;
                break;
            }
            Ok(Some(_)) => panic!("invalid syntax candidate must not commit"),
            Ok(None) => wake_rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?,
        }
    }
    assert!(rejected, "broken edit must produce a rejection");

    // Drain any trailing OS watcher event from the broken save, then issue pure no-op wakeups.
    while wake_rx.recv_timeout(Duration::from_millis(80)).is_ok() {
        let _ = worker.publish_candidate(|_| {
            Ok((
                Commit {
                    blueprint: false,
                    atlas: None,
                },
                Reload {
                    elapsed: Duration::ZERO,
                    source_time: Duration::ZERO,
                    mount_time: Duration::ZERO,
                    shader: None,
                },
            ))
        });
    }
    signal.notify();
    assert!(
        wake_rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "rejected edit must not loop duplicate errors on empty wakeups"
    );

    // Verify worker-side stale retry (worker loop line 220 path) with guaranteed empty changes.
    let direct_dir = tempfile::tempdir()?;
    std::fs::write(
        direct_dir.path().join("hud.fret"),
        "@fret(1)\nexport component PlayerHud() { text(\"v3\") }\n",
    )?;
    let mut direct_assets = FsAssetProvider::new(direct_dir.path())?;
    let mut direct_sources = BlueprintSources::new(AssetUri::new("hud.fret")?);
    assert!(
        direct_sources
            .load(&mut HudAssets(&mut direct_assets), None)?
            .is_some()
    );
    direct_sources.commit(&mut direct_assets);
    let _ = direct_assets.poll_changes();
    let mut direct = Source {
        assets: direct_assets,
        sources: direct_sources,
        atlas_bytes: test_atlas,
        pending: Changes {
            blueprint: true,
            ..Changes::default()
        },
        awaiting_pending: false,
        retry_pending: false,
        limit: 2048,
    };
    assert!(direct.prepare()?.is_none());
    direct.mark_stale_retry();
    assert!(direct.prepare()?.is_some());
    assert!(!direct.apply_ack(Ack::Rejected));
    assert!(direct.pending.blueprint);
    assert!(direct.prepare()?.is_none());
    Ok(())
}

#[test]
fn multi_class_liveops_batch_rolls_back_atomically_and_maps_reload_plan() -> Result<()> {
    use fret_data::{LiveOpsError, LiveOpsReloadPlan};

    let mut liveops = LiveOpsOverlay::default();
    let font_uri = AssetUri::new(FONT_FILES[0])?;
    let atlas_uri = AssetUri::new("hud_assets/hud_atlas.png")?;
    let theme_uri = AssetUri::new(THEME)?;

    let mut unit = ();
    let receipt = publish_liveops_batch(
        &mut liveops,
        vec![
            LiveOpsEntryPayload {
                uri: font_uri.clone(),
                class: LiveOpsResourceClass::Font,
                bytes: AssetBytes::Static(b"font-v1"),
            },
            LiveOpsEntryPayload {
                uri: atlas_uri.clone(),
                class: LiveOpsResourceClass::Texture,
                bytes: AssetBytes::Static(b"png-v1"),
            },
            LiveOpsEntryPayload {
                uri: theme_uri.clone(),
                class: LiveOpsResourceClass::Theme,
                bytes: AssetBytes::Static(b"theme-v1"),
            },
        ],
        &mut unit,
        |_, _| Ok(()),
        |_, _, _, _| Ok(()),
    )?;
    let plan = MountedBundle::liveops_reload_plan(&receipt);
    assert_eq!(liveops.generation(), 1);
    assert!(plan.refresh_textures());
    assert!(plan.invalidate_font_metrics());
    assert!(plan.reload_theme());
    assert!(!plan.refresh_translations());

    // Stage a valid Font + invalid Texture + valid Theme in one transaction.
    let mut log = (Vec::new(), Vec::new());
    let failed = publish_liveops_batch(
        &mut liveops,
        vec![
            LiveOpsEntryPayload {
                uri: font_uri.clone(),
                class: LiveOpsResourceClass::Font,
                bytes: AssetBytes::Static(b"font-v2"),
            },
            LiveOpsEntryPayload {
                uri: atlas_uri.clone(),
                class: LiveOpsResourceClass::Texture,
                bytes: AssetBytes::Static(b"corrupt-png"),
            },
            LiveOpsEntryPayload {
                uri: theme_uri.clone(),
                class: LiveOpsResourceClass::Theme,
                bytes: AssetBytes::Static(b"theme-v2"),
            },
        ],
        &mut log,
        |(applied, _), staged| {
            applied.push((staged.entry().uri().clone(), staged.entry().class()));
            if staged.entry().class() == LiveOpsResourceClass::Texture {
                return Err("corrupt PNG header".into());
            }
            Ok(())
        },
        |(_, reverted), uri, class, prior| {
            reverted.push((
                uri.clone(),
                class,
                prior.map(|bytes| bytes.as_ref().to_vec()),
            ));
            Ok(())
        },
    );
    let (applied, reverted) = log;
    assert!(failed.is_err());
    assert_eq!(
        applied,
        [
            (font_uri.clone(), LiveOpsResourceClass::Font),
            (atlas_uri.clone(), LiveOpsResourceClass::Texture),
        ]
    );
    assert_eq!(
        reverted,
        [(
            font_uri.clone(),
            LiveOpsResourceClass::Font,
            Some(b"font-v1".to_vec()),
        )]
    );
    let receipt = liveops.last_receipt().ok_or("missing rollback receipt")?;
    assert!(receipt.rolled_back());
    assert_eq!(receipt.committed_generation(), 1);
    assert_eq!(
        MountedBundle::liveops_reload_plan(receipt),
        LiveOpsReloadPlan::default()
    );
    assert!(matches!(
        receipt.failure(),
        Some(LiveOpsError::ApplyFailed {
            uri,
            class: LiveOpsResourceClass::Texture,
            ..
        }) if uri == &atlas_uri
    ));
    assert_eq!(liveops.generation(), 1);
    assert_eq!(
        liveops.get(&font_uri).map(AsRef::as_ref),
        Some(b"font-v1".as_slice())
    );
    assert_eq!(
        liveops.get(&atlas_uri).map(AsRef::as_ref),
        Some(b"png-v1".as_slice())
    );
    assert_eq!(
        liveops.get(&theme_uri).map(AsRef::as_ref),
        Some(b"theme-v1".as_slice())
    );
    Ok(())
}
