use super::StartupTrace;
use fret_core::text::TextLayoutCache;
use std::{sync::Arc, time::Instant};

/// Selects the initial font supply for a native host.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FontPolicy {
    /// Prefer system faces when enabled, with bundled faces available as a fallback.
    #[default]
    SystemFallback,
    /// Skip system discovery and start with bundled faces when enabled.
    BundledOnly,
}

/// Use the primary window's density on first access. Headless sessions and
/// callers that configure fonts before opening a window start at standard DPI.
pub(super) struct SessionFonts {
    cache: std::cell::OnceCell<FontCache>,
    #[cfg(feature = "system-fonts")]
    scale: f32,
    #[cfg(feature = "system-fonts")]
    warmup: std::cell::Cell<Option<Warmup>>,
    #[cfg(feature = "system-fonts")]
    sync_trace: std::cell::Cell<Option<Arc<StartupTrace>>>,
}

#[cfg(feature = "system-fonts")]
struct Warmup {
    cancel: fonttide::CancellationToken,
    trace: Option<Arc<StartupTrace>>,
    density: Option<std::sync::mpsc::Sender<f32>>,
    worker: std::thread::JoinHandle<()>,
    ready: std::sync::mpsc::Receiver<(FontCache, f32)>,
}

#[cfg(feature = "system-fonts")]
impl Warmup {
    fn start(trace: Option<&Arc<StartupTrace>>) -> Option<Self> {
        Self::spawn(trace, |cancel, density| system::discover(cancel, density))
    }

    fn spawn(
        trace: Option<&Arc<StartupTrace>>,
        discover: impl FnOnce(
            &fonttide::CancellationToken,
            &mut dyn FnMut() -> Option<f32>,
        ) -> Option<(FontCache, f32)>
        + Send
        + 'static,
    ) -> Option<Self> {
        let cancel = fonttide::CancellationToken::new();
        let control = cancel.clone();
        let observer = trace.cloned();
        let (density, receiver) = std::sync::mpsc::channel();
        let (result_tx, ready) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("fret-fonts".into())
            .spawn(move || {
                let start = observer.as_ref().map(|_| Instant::now());
                let mut idle = std::time::Duration::ZERO;
                let result = discover(&control, &mut || {
                    let wait = observer.as_ref().map(|_| Instant::now());
                    let scale = receiver.recv().ok();
                    if let Some(wait) = wait {
                        idle = wait.elapsed();
                    }
                    scale
                });
                if let (Some(trace), Some(start)) = (observer, start) {
                    trace.phases().fonts = start.elapsed().saturating_sub(idle);
                }
                if let Some(cache) = result {
                    let _ = result_tx.send(cache);
                }
            })
            .ok()?;
        Some(Self {
            cancel,
            trace: trace.cloned(),
            density: Some(density),
            ready,
            worker,
        })
    }

    fn select(&mut self, scale: f32) {
        if let Some(sender) = self.density.take() {
            let _ = sender.send(scale);
        }
    }
}

#[cfg(feature = "system-fonts")]
impl Drop for SessionFonts {
    fn drop(&mut self) {
        if let Some(warmup) = self.warmup.take() {
            // A session may close without ever opening a window or requesting text.
            warmup.cancel.cancel();
            drop(warmup.density);
            crate::worker::join_worker(warmup.worker);
        }
    }
}

struct FontCache {
    text: TextLayoutCache,
    #[cfg(feature = "system-fonts")]
    platform: system::PlatformFonts,
}

impl FontCache {
    fn explicit(supplied: Option<Box<TextLayoutCache>>) -> Self {
        #[cfg(feature = "bundled-fonts")]
        let fallback = TextLayoutCache::with_bundled_fonts;
        #[cfg(not(feature = "bundled-fonts"))]
        let fallback = TextLayoutCache::new;
        Self {
            text: supplied.map_or_else(fallback, |text| *text),
            #[cfg(feature = "system-fonts")]
            platform: system::PlatformFonts::Disabled,
        }
    }
}

impl SessionFonts {
    #[cfg(test)]
    pub(super) fn new(policy: FontPolicy, supplied: Option<Box<TextLayoutCache>>) -> Self {
        Self::with_trace(policy, supplied, None)
    }

    pub(super) fn with_trace(
        policy: FontPolicy,
        supplied: Option<Box<TextLayoutCache>>,
        trace: Option<&Arc<StartupTrace>>,
    ) -> Self {
        #[cfg(feature = "system-fonts")]
        if supplied.is_none() && policy == FontPolicy::SystemFallback {
            return Self::system(trace, Warmup::start);
        }
        #[cfg(not(feature = "system-fonts"))]
        let _ = policy;
        let start = trace.map(|_| Instant::now());
        let cache = std::cell::OnceCell::from(FontCache::explicit(supplied));
        if let (Some(trace), Some(start)) = (trace, start) {
            trace.phases().fonts = start.elapsed();
        }
        Self {
            cache,
            #[cfg(feature = "system-fonts")]
            warmup: Default::default(),
            #[cfg(feature = "system-fonts")]
            sync_trace: Default::default(),
            #[cfg(feature = "system-fonts")]
            scale: 1.0,
        }
    }

    #[cfg(feature = "system-fonts")]
    fn system(
        trace: Option<&Arc<StartupTrace>>,
        spawn: impl FnOnce(Option<&Arc<StartupTrace>>) -> Option<Warmup>,
    ) -> Self {
        let warmup = spawn(trace);
        Self {
            cache: Default::default(),
            sync_trace: std::cell::Cell::new(trace.filter(|_| warmup.is_none()).cloned()),
            warmup: std::cell::Cell::new(warmup),
            scale: 1.0,
        }
    }

    #[cfg(feature = "system-fonts")]
    pub(super) fn apply_display_scale(&mut self, scale: f32) -> bool {
        // Coalesce initial scale notifications until a consumer needs fonts.
        self.scale = scale;
        self.cache
            .get_mut()
            .is_some_and(|cache| system::apply_display_scale(cache, scale))
    }

    #[cfg(feature = "system-fonts")]
    pub(super) fn select_initial_density(&self, scale: f32) {
        if let Some(mut warmup) = self.warmup.take() {
            warmup.select(scale);
            self.warmup.set(Some(warmup));
        }
    }

    fn get(&self) -> &FontCache {
        #[cfg(feature = "system-fonts")]
        return self.cache.get_or_init(|| {
            if let Some(mut warmup) = self.warmup.take() {
                warmup.select(self.scale);
                let start = warmup.trace.as_ref().map(|_| Instant::now());
                let result = warmup.worker.join();
                if let (Some(trace), Some(start)) = (warmup.trace, start) {
                    trace.phases().font_wait = start.elapsed();
                }
                // A failed native backend must never be retried on the UI thread.
                let (Ok(()), Ok((mut cache, initial))) = (result, warmup.ready.try_recv()) else {
                    return FontCache::explicit(None);
                };
                if initial != self.scale {
                    system::apply_display_scale(&mut cache, self.scale);
                }
                return cache;
            }
            // Only a failed spawn reaches synchronous system discovery.
            let trace = self.sync_trace.take();
            let start = trace.as_ref().map(|_| Instant::now());
            let cache = std::panic::catch_unwind({
                let scale = self.scale;
                move || system::text_cache(scale)
            })
            .unwrap_or_else(|_| FontCache::explicit(None));
            if let (Some(trace), Some(start)) = (trace, start) {
                let elapsed = start.elapsed();
                let mut phases = trace.phases();
                phases.fonts = elapsed;
                phases.font_wait = elapsed;
            }
            cache
        });
        #[cfg(not(feature = "system-fonts"))]
        self.cache
            .get()
            .expect("non-system cache initialized at construction")
    }
}

impl std::ops::Deref for SessionFonts {
    type Target = TextLayoutCache;

    fn deref(&self) -> &Self::Target {
        &self.get().text
    }
}

impl std::ops::DerefMut for SessionFonts {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.get();
        &mut self.cache.get_mut().expect("initialized above").text
    }
}

impl fret_render::FontResolver for SessionFonts {
    fn resolve_font(&self, id: u32) -> Option<fret_render::FontSource<'_>> {
        self.get().text.resolve_font(id)
    }

    fn resolve_font_key(&self, id: u32) -> Option<fret_render::FontInstanceKey> {
        self.get().text.resolve_font_key(id)
    }
}

#[cfg(feature = "system-fonts")]
mod system {
    use super::FontCache;
    use std::collections::HashMap;

    use fontique::{Collection, FallbackKey, FamilyId, Script, SourceKind};
    use fonttide::{
        Catalog, CjkFallbackPreset, CjkScript, ClusterQuery, ContentDigest, FontLimits, FontQuery,
        FontRegistry, GenericFamily as NativeGeneric, LocatedFace, NoopCheckpoint, PlatformCatalog,
        ResidentEvictionPolicy, ResolvedFace,
    };
    use fret_core::text::{Blob, CjkLocale, GenericFamily, TextLayoutCache};

    const HAN: Script = Script::from_bytes(*b"Hani");

    pub(super) enum PlatformFonts {
        Disabled,
        Retryable {
            font_namespace: u64,
        },
        Ready {
            font_namespace: u64,
            catalog: PlatformCatalog,
            sources: Sources,
        },
    }

    fn pending_cache(text: TextLayoutCache) -> FontCache {
        let platform = PlatformFonts::Retryable {
            font_namespace: text.font_namespace(),
        };
        FontCache { text, platform }
    }

    pub(super) fn text_cache(scale: f32) -> FontCache {
        discover(&fonttide::CancellationToken::new(), || Some(scale))
            .expect("synchronous density")
            .0
    }

    pub(super) fn discover(
        control: &fonttide::CancellationToken,
        density: impl FnOnce() -> Option<f32>,
    ) -> Option<(FontCache, f32)> {
        if control.is_cancelled() {
            return None;
        }
        // Preserve installed family names and the platform's broader script fallbacks.
        let mut cache = pending_cache(TextLayoutCache::with_system_fonts());
        #[cfg(feature = "bundled-fonts")]
        cache
            .text
            .register_font_blob(Blob::new(std::sync::Arc::new(ttf_noto_sans::REGULAR)));
        // Platform selection complements Fontique's path-backed family lookup. Open
        // both before waiting for the primary DPI, then register only at that density.
        if control.is_cancelled() {
            return None;
        }
        let platform = PlatformCatalog::open(control);
        if control.is_cancelled() {
            return None;
        }
        let scale = density()?;
        if control.is_cancelled() {
            return None;
        }
        if let Ok(platform) = platform {
            let preset = CjkFallbackPreset::for_current_platform_scale(scale);
            let _ = install_catalog(&mut cache, platform, preset, control, |platform| {
                build_registry(platform, control)
            });
        }
        (!control.is_cancelled()).then_some((cache, scale))
    }

    fn install_catalog(
        cache: &mut FontCache,
        catalog: PlatformCatalog,
        preset: CjkFallbackPreset,
        control: &dyn fonttide::Checkpoint,
        build: impl FnOnce(&PlatformCatalog) -> Result<FontRegistry, fonttide::Error>,
    ) -> Result<(), fonttide::Error> {
        let catalog = catalog.with_display_density(preset.density());
        let registry = build(&catalog)?;
        control.check(fonttide::Stage::Admission)?;
        let sources = install_platform_faces(&mut cache.text, &registry, preset, control);
        cache.platform = PlatformFonts::Ready {
            font_namespace: cache.text.font_namespace(),
            catalog,
            sources,
        };
        Ok(())
    }

    fn platform_registry(platform: &PlatformCatalog) -> Result<FontRegistry, fonttide::Error> {
        build_registry(platform, &NoopCheckpoint)
    }

    fn build_registry(
        platform: &PlatformCatalog,
        control: &dyn fonttide::Checkpoint,
    ) -> Result<FontRegistry, fonttide::Error> {
        // Large installed collections can serve through Fontique's existing path-backed sources.
        let limits = FontLimits {
            max_bytes: 32 * 1024 * 1024,
            ..FontLimits::default()
        };
        let catalog = Catalog::builder()
            .with_limits(limits)
            .with_platform(platform.clone())
            .build(control)?;
        Ok(FontRegistry::new(catalog)
            .with_resident_eviction_policy(ResidentEvictionPolicy::EvictLru))
    }

    fn generic_query(generic: NativeGeneric, language: Option<&str>) -> FontQuery {
        let mut query = FontQuery::new([generic]);
        query.language = language.map(str::to_owned);
        query
    }

    fn install_platform_faces(
        text: &mut TextLayoutCache,
        registry: &FontRegistry,
        preset: CjkFallbackPreset,
        control: &dyn fonttide::Checkpoint,
    ) -> Sources {
        let fonts = text.font_collection_mut();
        // Every window shares these generic families regardless of its locale.
        let mut sources = Sources::new();
        let mut primary = |generic| {
            let query = generic_query(generic, None);
            lazy_family(fonts, registry, &query, None, control).or_else(|| {
                let resolved = registry.resolve(&query, control).ok().flatten()?;
                family_for_face(fonts, &mut sources, &resolved.face)
            })
        };
        let ui = primary(NativeGeneric::SystemUi);
        let sans = primary(NativeGeneric::SansSerif);
        if let Some(id) = ui.or(sans) {
            prefer_generic(fonts, GenericFamily::SystemUi, id);
            prefer_generic(fonts, GenericFamily::UiSansSerif, id);
        }
        if let Some(id) = sans.or(ui) {
            prefer_generic(fonts, GenericFamily::SansSerif, id);
        }
        let han = FallbackKey::from(HAN);
        let neutral = fonts.fallback_families(han).next();
        let emoji = fonts.generic_families(GenericFamily::Emoji).next();
        let mut neutral_fallback = |id: Option<FamilyId>, sample| {
            let query = id
                .and_then(|id| fonts.family_name(id))
                .map(|name| FontQuery::new([name]));
            fallback_family(
                fonts,
                registry,
                &mut sources,
                query.as_ref(),
                sample,
                control,
            )
        };
        let han_id = neutral_fallback(neutral, "一");
        let emoji_id = neutral_fallback(emoji, "👩‍💻").or_else(|| neutral_fallback(emoji, "😀"));
        if let Some(id) = han_id
            && !fonts.fallback_families(han).any(|family| family == id)
        {
            fonts.append_fallbacks(han, std::iter::once(id));
        }
        if let Some(id) = emoji_id {
            prefer_generic(fonts, GenericFamily::Emoji, id);
        }
        install_regional(text, registry, &mut sources, preset, control);
        sources
    }

    type Sources = HashMap<ContentDigest, Vec<(u32, FamilyId)>>;

    fn paths_match(left: &std::path::Path, right: &std::path::Path) -> bool {
        #[cfg(windows)]
        {
            fn normalize_windows_path(path: &std::path::Path) -> String {
                let raw = path.to_string_lossy();
                let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                    format!(r"\\{unc}")
                } else if let Some(local) = raw.strip_prefix(r"\\?\") {
                    local.to_owned()
                } else {
                    raw.into_owned()
                };
                stripped.replace('/', r"\").to_lowercase()
            }
            left == right || normalize_windows_path(left) == normalize_windows_path(right)
        }
        #[cfg(not(windows))]
        {
            left == right
        }
    }

    fn lazy_family(
        fonts: &mut Collection,
        registry: &FontRegistry,
        query: &FontQuery,
        sample: Option<&str>,
        control: &dyn fonttide::Checkpoint,
    ) -> Option<FamilyId> {
        let face: LocatedFace = registry.locate(query, control).ok().flatten()?;
        let path = face.provenance().path()?;
        let family = face
            .metadata()
            .families
            .iter()
            .filter_map(|family| fonts.family_by_name(&family.name))
            .find(|family| {
                family.fonts().iter().any(|font| {
                    matches!(font.source().kind(), SourceKind::Path(source) if paths_match(source.as_ref(), path))
                        && font.index() == face.face_index()
                })
            })?;
        if let Some(sample) = sample
            && !face.covers_cluster(sample, control).ok()?
        {
            return None;
        }
        Some(family.id())
    }

    fn fallback_family(
        fonts: &mut Collection,
        registry: &FontRegistry,
        sources: &mut Sources,
        font: Option<&FontQuery>,
        sample: &str,
        control: &dyn fonttide::Checkpoint,
    ) -> Option<FamilyId> {
        if let Some(id) =
            font.and_then(|query| lazy_family(fonts, registry, query, Some(sample), control))
        {
            return Some(id);
        }
        let query = ClusterQuery {
            font,
            ..ClusterQuery::new(sample)
        };
        let resolved = registry.resolve_fallback(&query, control).ok().flatten()?;
        family_for_face(fonts, sources, &resolved.face)
    }

    const REGIONS: [(CjkLocale, &str, CjkScript); 4] = [
        (CjkLocale::ZhHans, "zh-CN", CjkScript::SimplifiedChinese),
        (
            CjkLocale::ZhHant,
            "zh-Hant-TW",
            CjkScript::TraditionalChinese,
        ),
        (CjkLocale::Ja, "ja-JP", CjkScript::Japanese),
        (CjkLocale::Ko, "ko-KR", CjkScript::Korean),
    ];

    fn regional_query(language: &str, script: CjkScript, preset: CjkFallbackPreset) -> FontQuery {
        let mut query =
            FontQuery::default().with_cjk_fallback(script, NativeGeneric::SansSerif, preset);
        query.language = Some(language.to_owned());
        query.family_fallback = Some(NativeGeneric::SansSerif);
        query
    }

    pub(super) fn apply_display_scale(cache: &mut FontCache, scale: f32) -> bool {
        update_platform(cache, scale, &NoopCheckpoint, platform_registry).unwrap_or(false)
    }

    fn update_platform(
        cache: &mut FontCache,
        scale: f32,
        control: &dyn fonttide::Checkpoint,
        build: impl FnOnce(&PlatformCatalog) -> Result<FontRegistry, fonttide::Error>,
    ) -> Result<bool, fonttide::Error> {
        let preset = CjkFallbackPreset::for_current_platform_scale(scale);
        match &mut cache.platform {
            PlatformFonts::Disabled => return Ok(false),
            PlatformFonts::Retryable { font_namespace }
            | PlatformFonts::Ready { font_namespace, .. }
                if *font_namespace != cache.text.font_namespace() =>
            {
                // Replacing the cache opts out, even if the first discovery failed.
                cache.platform = PlatformFonts::Disabled;
                return Ok(false);
            }
            PlatformFonts::Retryable { .. } => {
                install_catalog(
                    cache,
                    PlatformCatalog::open(control)?,
                    preset,
                    control,
                    build,
                )?;
            }
            PlatformFonts::Ready {
                catalog, sources, ..
            } => {
                if catalog.display_density() == preset.density() {
                    return Ok(false);
                }
                // Keep the working density and registrations until both operations succeed.
                let mut next = catalog.clone().with_display_density(preset.density());
                let changed = next.refresh(control)?;
                let registry = build(&next)?;
                if changed {
                    sources.clear();
                }
                install_regional(&mut cache.text, &registry, sources, preset, control);
                *catalog = next;
            }
        }
        Ok(true)
    }

    fn install_regional(
        text: &mut TextLayoutCache,
        registry: &FontRegistry,
        sources: &mut Sources,
        preset: CjkFallbackPreset,
        control: &dyn fonttide::Checkpoint,
    ) {
        let fonts = text.font_collection_mut();
        let regional = REGIONS.map(|(locale, language, script)| {
            let query = regional_query(language, script, preset);
            let family = fallback_family(fonts, registry, sources, Some(&query), "一", control)
                .and_then(|id| fonts.family(id));
            (locale, family)
        });
        for (locale, family) in regional {
            let preferred = family.as_ref().map(|family| family.name());
            text.set_fallback_families(locale, preferred.as_slice());
        }
    }

    fn prefer_generic(fonts: &mut Collection, generic: GenericFamily, id: FamilyId) {
        if fonts.generic_families(generic).next() != Some(id) {
            let previous: Vec<_> = fonts
                .generic_families(generic)
                .filter(|&family| family != id)
                .collect();
            fonts.set_generic_families(generic, std::iter::once(id).chain(previous));
        }
    }

    fn family_for_face(
        fonts: &mut Collection,
        sources: &mut Sources,
        face: &ResolvedFace,
    ) -> Option<FamilyId> {
        if let Some(path) = face.provenance().path()
            && let Some(family) = face
                .metadata()
                .families
                .iter()
                .filter_map(|family| fonts.family_by_name(&family.name))
                .find(|family| family.fonts().iter().any(|font| {
                    matches!(font.source().kind(), SourceKind::Path(source) if paths_match(source.as_ref(), path))
                        && (!face.bytes().starts_with(b"ttcf") || font.index() == face.face_index())
                }))
        {
            return Some(family.id());
        }

        sources
            .entry(face.content_digest())
            .or_insert_with(|| {
                fonts
                    .register_fonts(Blob::new(face.data().shared_bytes()), None)
                    .into_iter()
                    .flat_map(|(id, faces)| faces.into_iter().map(move |font| (font.index(), id)))
                    .collect()
            })
            .iter()
            .find_map(|&(index, id)| (index == face.face_index()).then_some(id))
    }

    #[cfg(test)]
    mod tests {
        use super::super::tests::shape_face;
        use super::super::{FontPolicy, SessionFonts};
        use super::*;
        use fonttide::{CancellationToken, DisplayDensity};

        fn density(cache: &FontCache) -> DisplayDensity {
            let PlatformFonts::Ready { catalog, .. } = &cache.platform else {
                panic!("expected an installed platform catalog");
            };
            catalog.display_density()
        }

        fn registry_for_density(density: DisplayDensity) -> Result<FontRegistry, fonttide::Error> {
            platform_registry(
                &PlatformCatalog::open(&NoopCheckpoint)?.with_display_density(density),
            )
        }

        #[test]
        fn worker_panic_disables_the_backend_without_a_main_thread_retry() {
            use std::sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            };
            let calls = Arc::new(AtomicUsize::new(0));
            let worker_calls = calls.clone();
            let mut fonts = SessionFonts::system(None, |trace| {
                super::super::Warmup::spawn(trace, move |_, _| {
                    worker_calls.fetch_add(1, Ordering::Relaxed);
                    panic!("native font service failed")
                })
            });
            assert!(fonts.warmup.get_mut().is_some());
            assert!(matches!(fonts.get().platform, PlatformFonts::Disabled));
            assert!(!fonts.apply_display_scale(2.0));
            assert_eq!(fonts.has_fonts(), cfg!(feature = "bundled-fonts"));
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }

        #[test]
        fn failed_spawn_times_synchronous_discovery_once() {
            let trace = super::super::StartupTrace::enabled(true).unwrap();
            let mut fonts = SessionFonts::system(Some(&trace), |_| None);
            assert!(!fonts.apply_display_scale(2.0));
            assert_eq!(density(fonts.get()), DisplayDensity::High);
            let elapsed = trace.phases().fonts;
            assert!(!elapsed.is_zero());
            assert_eq!(fonts.font_scope(), fonts.get().text.font_scope());
            assert_eq!(trace.phases().font_wait, elapsed);
        }

        #[test]
        fn dropping_before_density_or_during_discovery_cancels_the_worker() {
            use fonttide::{Checkpoint, Stage};
            use std::sync::mpsc;
            for waiting_for_density in [true, false] {
                let (entered, running) = mpsc::channel();
                let (done, stopped) = mpsc::channel();
                let fonts = SessionFonts::system(None, |trace| {
                    super::super::Warmup::spawn(trace, move |control, density| {
                        if !waiting_for_density {
                            assert_eq!(density(), Some(2.0));
                        }
                        entered.send(()).unwrap();
                        if waiting_for_density {
                            assert_eq!(density(), None);
                        } else {
                            while control.check(Stage::Admission).is_ok() {
                                std::thread::yield_now();
                            }
                        }
                        done.send(control.is_cancelled()).unwrap();
                        None
                    })
                });
                if !waiting_for_density {
                    fonts.select_initial_density(2.0);
                }
                running.recv().unwrap();
                drop(fonts);
                assert!(stopped.try_recv().unwrap());
            }
        }

        #[test]
        fn shutdown_of_a_stalled_native_call_is_bounded() {
            use crate::worker::SHUTDOWN_TIMEOUT;
            use std::sync::mpsc;
            let (entered, running) = mpsc::channel();
            let (release, stalled) = mpsc::channel();
            let (finished, stopped) = mpsc::channel();
            let fonts = SessionFonts::system(None, |trace| {
                super::super::Warmup::spawn(trace, move |control, _| {
                    entered.send(()).unwrap();
                    let released = stalled.recv_timeout(SHUTDOWN_TIMEOUT * 10).is_ok();
                    finished.send(released && control.is_cancelled()).unwrap();
                    None
                })
            });
            running.recv().unwrap();
            let start = std::time::Instant::now();
            drop(fonts);
            let elapsed = start.elapsed();
            release.send(()).unwrap();
            assert!(stopped.recv_timeout(SHUTDOWN_TIMEOUT * 4).unwrap());
            assert!(elapsed < SHUTDOWN_TIMEOUT * 4, "{elapsed:?}");
        }

        #[test]
        fn warmup_joins_on_drop_and_explicit_caches_bypass_discovery() {
            let trace = super::super::StartupTrace::enabled(true).unwrap();
            let mut fonts =
                SessionFonts::with_trace(FontPolicy::SystemFallback, None, Some(&trace));
            // Wait for discovery independently of the host shutdown deadline.
            fonts.select_initial_density(1.0);
            let ready = &fonts.warmup.get_mut().as_ref().unwrap().ready;
            assert!(ready.recv().is_ok());
            drop(fonts);
            assert_eq!(std::sync::Arc::strong_count(&trace), 1);
            for policy in [FontPolicy::SystemFallback, FontPolicy::BundledOnly] {
                let supplied = TextLayoutCache::new();
                let scope = supplied.font_scope();
                let mut fonts = SessionFonts::new(policy, Some(Box::new(supplied)));
                assert!(fonts.warmup.get_mut().is_none());
                assert!(!fonts.apply_display_scale(2.0));
                assert_eq!(fonts.font_scope(), scope);
            }
        }

        #[test]
        fn warmup_reconciles_density_changes_before_first_access() {
            let mut fonts = SessionFonts::new(FontPolicy::SystemFallback, None);
            fonts.select_initial_density(2.0);
            assert!(!fonts.apply_display_scale(1.0));
            assert_eq!(density(fonts.get()), DisplayDensity::Standard);
            assert!(fonts.warmup.get_mut().is_none());
            assert!(fonts.apply_display_scale(2.0));
            assert_eq!(density(fonts.get()), DisplayDensity::High);
        }

        #[test]
        fn first_window_selects_its_density_without_reinstalling_standard_faces() {
            for (scale, expected) in [(1.0, DisplayDensity::Standard), (2.0, DisplayDensity::High)]
            {
                let mut fonts = SessionFonts::new(FontPolicy::SystemFallback, None);
                assert!(!fonts.apply_display_scale(1.0));
                assert!(!fonts.apply_display_scale(scale));
                assert!(fonts.cache.get().is_none());
                let scope = fonts.font_scope();
                assert_eq!(density(fonts.get()), expected);
                assert!(!fonts.apply_display_scale(scale));
                assert_eq!(fonts.font_scope(), scope);
            }
        }

        #[test]
        fn path_matching_handles_windows_verbatim_and_case_differences() {
            let plain = std::path::Path::new(r"C:\WINDOWS\FONTS\ARIAL.TTF");
            let verbatim = std::path::Path::new(r"\\?\C:\Windows\Fonts\arial.ttf");
            #[cfg(windows)]
            assert!(paths_match(plain, verbatim));
            #[cfg(not(windows))]
            assert!(!paths_match(plain, verbatim));
        }

        #[test]
        fn display_density_reinstalls_regional_faces_only_on_transitions() {
            let mut text = SessionFonts::new(FontPolicy::SystemFallback, None);
            for (scale, expected_density, changed) in [
                (1.0, DisplayDensity::Standard, false),
                (2.0, DisplayDensity::High, true),
                (2.0, DisplayDensity::High, false),
                (1.0, DisplayDensity::Standard, true),
                (1.0, DisplayDensity::Standard, false),
            ] {
                let before = text.font_scope();
                assert_eq!(text.apply_display_scale(scale), changed);
                assert_eq!(density(text.get()), expected_density);
                assert_eq!(before != text.font_scope(), changed);
                if changed {
                    let preset = CjkFallbackPreset::for_current_platform_scale(scale);
                    let registry = registry_for_density(expected_density).unwrap();
                    let mut expected = TextLayoutCache::with_system_fonts();
                    install_regional(
                        &mut expected,
                        &registry,
                        &mut Sources::new(),
                        preset,
                        &NoopCheckpoint,
                    );
                    for (locale, _, _) in REGIONS {
                        assert_eq!(
                            text.fallback_families(locale).next(),
                            expected.fallback_families(locale).next()
                        );
                    }
                }
            }
        }

        #[test]
        fn failed_discovery_retries_even_at_the_same_density() {
            let mut cache = pending_cache(TextLayoutCache::with_system_fonts());
            let before = cache.text.font_scope();
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            assert!(update_platform(&mut cache, 1.0, &cancelled, platform_registry).is_err());
            assert!(matches!(cache.platform, PlatformFonts::Retryable { .. }));
            assert_eq!(cache.text.font_scope(), before);
            assert!(apply_display_scale(&mut cache, 1.0));
            assert_eq!(density(&cache), DisplayDensity::Standard);
            assert_ne!(cache.text.font_scope(), before);
            assert!(!apply_display_scale(&mut cache, 1.0));
        }

        #[test]
        fn bundled_only_never_retries_platform_discovery() {
            let mut fonts = SessionFonts::new(FontPolicy::BundledOnly, None);
            let before = fonts.font_scope();
            for scale in [1.0, 2.0, 1.0] {
                assert!(!fonts.apply_display_scale(scale));
                assert!(matches!(fonts.get().platform, PlatformFonts::Disabled));
                assert_eq!(fonts.font_scope(), before);
            }
        }

        #[test]
        fn replacing_session_text_disables_platform_fonts_across_density_changes() {
            use crate::{
                HostWindowId,
                session::{HostSession, HostedSurface},
            };
            use fret_core::{NodeKind, UiTree};

            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, Default::default());
            let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
            let mut session = HostSession::new(Default::default(), ui);
            assert_eq!(density(session.text.get()), DisplayDensity::Standard);
            let mut custom = TextLayoutCache::new();
            custom.register_font_bytes(font_test_data::AHEM);
            custom.set_fallback_families(CjkLocale::Ja, &["Ahem"]);
            let scope = custom.font_scope();
            *session.text_cache_mut() = custom;
            for scale in [2.0, 1.0] {
                session.update_font_density(HostWindowId::PRIMARY, scale);
                assert!(matches!(
                    session.text.get().platform,
                    PlatformFonts::Disabled
                ));
                assert_eq!(session.text.font_scope(), scope);
                assert!(session.text.fallback_families(CjkLocale::Ja).eq(["Ahem"]));
            }
        }

        #[test]
        fn density_refresh_is_transactional_and_skips_duplicates() {
            let mut cache = text_cache(1.0);
            let before = cache.text.font_scope();
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            // A cancelled checkpoint fails at the first call into the native service.
            assert!(!update_platform(&mut cache, 1.0, &cancelled, platform_registry).unwrap());
            assert!(
                update_platform(&mut cache, 2.0, &cancelled, |_| panic!(
                    "built after failed refresh"
                ))
                .is_err()
            );
            assert_eq!(density(&cache), DisplayDensity::Standard);
            assert_eq!(cache.text.font_scope(), before);
            assert!(
                update_platform(&mut cache, 2.0, &NoopCheckpoint, |_| {
                    Catalog::builder().build(&cancelled).map(FontRegistry::new)
                })
                .is_err()
            );
            assert_eq!(density(&cache), DisplayDensity::Standard);
            assert_eq!(cache.text.font_scope(), before);
            assert!(apply_display_scale(&mut cache, 2.0));
            assert_eq!(density(&cache), DisplayDensity::High);
            let after = cache.text.font_scope();
            assert_ne!(after, before);
            assert!(!update_platform(&mut cache, 2.0, &cancelled, platform_registry).unwrap());
            assert_eq!(cache.text.font_scope(), after);
        }

        #[test]
        fn density_round_trips_reuse_memory_backed_faces() {
            let mut cache = pending_cache(TextLayoutCache::new());
            for scale in [1.0, 2.0, 1.0, 2.0] {
                assert!(
                    update_platform(&mut cache, scale, &NoopCheckpoint, |_| {
                        Catalog::builder()
                            .with_source(font_test_data::AHEM.to_vec())
                            .build(&NoopCheckpoint)
                            .map(FontRegistry::new)
                    })
                    .unwrap()
                );
                let fonts = cache.text.font_collection_mut();
                let family = fonts.family_by_name("Ahem").unwrap();
                assert_eq!(family.fonts().len(), 1);
                assert!(matches!(
                    family.fonts()[0].source().kind(),
                    SourceKind::Memory(_)
                ));
            }
        }

        #[test]
        fn regional_queries_use_the_ordered_platform_preset() {
            for scale in [1.0, 1.5] {
                let preset = CjkFallbackPreset::for_current_platform_scale(scale);
                for (_, language, script) in REGIONS {
                    let query = regional_query(language, script, preset);
                    assert_eq!(query.language.as_deref(), Some(language));
                    assert_eq!(query.family_fallback, Some(NativeGeneric::SansSerif));
                    let expected = preset.families(script, NativeGeneric::SansSerif);
                    assert!(!expected.is_empty());
                    assert_eq!(
                        query.families,
                        FontQuery::new(expected.iter().copied()).families
                    );
                }
            }
        }

        #[test]
        fn locating_system_faces_does_not_admit_font_bytes() {
            let Ok(registry) = registry_for_density(DisplayDensity::Standard) else {
                return;
            };
            assert_eq!(
                registry.resident_eviction_policy(),
                ResidentEvictionPolicy::EvictLru
            );
            assert_eq!(registry.limits().max_bytes, 32 * 1024 * 1024);
            let mut cache = TextLayoutCache::with_system_fonts();
            let before = registry.resident_font_bytes();
            let query = generic_query(NativeGeneric::SystemUi, None);
            let fonts = cache.font_collection_mut();
            if let Some(id) = lazy_family(fonts, &registry, &query, Some("A"), &NoopCheckpoint) {
                let mut sources = Sources::new();
                assert_eq!(
                    fallback_family(
                        fonts,
                        &registry,
                        &mut sources,
                        Some(&query),
                        "A",
                        &NoopCheckpoint
                    ),
                    Some(id)
                );
                assert!(sources.is_empty());
            }
            assert_eq!(registry.resident_font_bytes(), before);
        }

        #[test]
        fn admitted_faces_shape_primary_and_han_from_supplied_bytes() {
            let latin = ttf_noto_sans::REGULAR;
            let existing = font_test_data::TINOS_SUBSET;
            let han = font_test_data::AHEM;
            let catalog = Catalog::builder()
                .with_source(latin.to_vec())
                .with_source(han.to_vec())
                .build(&NoopCheckpoint)
                .unwrap();
            let registry = FontRegistry::new(catalog);
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(existing);
            install_platform_faces(
                &mut cache,
                &registry,
                CjkFallbackPreset::for_current_platform(),
                &NoopCheckpoint,
            );
            for locale in [None, Some("ja-JP")] {
                assert!(
                    shape_face(&mut cache, "A", "system-ui", locale)
                        .unwrap()
                        .data
                        .data()
                        == latin
                );
                assert!(
                    shape_face(&mut cache, "一", "sans-serif", locale)
                        .unwrap()
                        .data
                        .data()
                        == han
                );
            }
        }

        #[test]
        fn system_policy_shapes_available_native_fonts() {
            let Ok(registry) = registry_for_density(DisplayDensity::Standard) else {
                return;
            };
            let locale = sys_locale::get_locale();
            let primary = generic_query(NativeGeneric::SystemUi, None);
            let has_native_primary = registry
                .resolve(&primary, &NoopCheckpoint)
                .is_ok_and(|matched| matched.is_some());
            let mut baseline = TextLayoutCache::with_system_fonts();
            let mut cache = SessionFonts::new(FontPolicy::default(), None);

            for (sample, family, platform_available) in [
                ("A", "system-ui", has_native_primary),
                (
                    "一",
                    "sans-serif",
                    has_native_cluster(&registry, "一", locale.as_deref()),
                ),
                (
                    "😀",
                    "sans-serif",
                    has_native_cluster(&registry, "😀", locale.as_deref()),
                ),
            ] {
                let previous = shape_face(&mut baseline, sample, family, locale.as_deref());
                if platform_available || previous.is_some() {
                    let face = shape_face(&mut cache, sample, family, locale.as_deref())
                        .unwrap_or_else(|| panic!("missing native glyph for {sample:?}"));
                    assert!(
                        face.data.data() != ttf_noto_sans::REGULAR
                            || previous
                                .is_some_and(|face| face.data.data() == ttf_noto_sans::REGULAR),
                        "bundled fallback used for {sample:?}"
                    );
                }
            }
        }

        #[test]
        fn shared_generic_and_regional_faces_follow_each_text_locale() {
            use std::sync::Arc;

            use fret_core::{
                NodeKind, NodeStyle, UiTree,
                layout::{Direction, LayoutPass, ViewportMetrics},
                paint::{PaintCache, extract_draw_list},
                text::{RichText, TextSpan},
            };
            use fret_render::DrawList;

            let Ok(registry) = registry_for_density(DisplayDensity::Standard) else {
                return;
            };
            let Some(neutral) = registry
                .resolve(
                    &generic_query(NativeGeneric::SansSerif, None),
                    &NoopCheckpoint,
                )
                .ok()
                .flatten()
            else {
                return;
            };
            let sample = "一";
            let locales = ["zh-CN", "ja-JP"];
            let mut cache = TextLayoutCache::with_system_fonts();
            install_platform_faces(
                &mut cache,
                &registry,
                CjkFallbackPreset::for_current_platform(),
                &NoopCheckpoint,
            );
            let fonts = cache.font_collection_mut();
            let mut sources = Sources::new();
            let neutral_id = family_for_face(fonts, &mut sources, &neutral.face).unwrap();
            assert_eq!(
                fonts.generic_families(GenericFamily::SansSerif).next(),
                Some(neutral_id)
            );
            let regional = locales.map(|language| {
                let script = CjkScript::from_language(language).unwrap();
                let query =
                    regional_query(language, script, CjkFallbackPreset::for_current_platform());
                let family = fallback_family(
                    fonts,
                    &registry,
                    &mut sources,
                    Some(&query),
                    sample,
                    &NoopCheckpoint,
                )?;
                fonts.family(family)
            });
            // A font registered by the application can also cover Han in the shared stack.
            let han = font_test_data::AHEM;
            assert_eq!(cache.register_font_bytes(han), 1);

            let rich = Arc::new(RichText {
                text: sample.into(),
                spans: vec![TextSpan {
                    range: 0..sample.len(),
                    font_family: Some("sans-serif".into()),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::RichText(rich), NodeStyle::default());
            let mut draw = DrawList::new();
            for i in [0, 1, 0] {
                let Some(family) = &regional[i] else {
                    continue;
                };
                let expected = shape_face(&mut cache, sample, family.name(), Some(locales[i]))
                    .unwrap()
                    .clone();
                tree.set_root_language(Direction::Ltr, Some(locales[i].into()));
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([120.0, 40.0])).with_text(&mut cache, 1.0),
                );
                extract_draw_list(
                    &tree,
                    root,
                    &mut cache,
                    &mut PaintCache::new(),
                    1.0,
                    &mut draw,
                );
                let [glyph] = draw.glyphs() else {
                    panic!("expected one glyph for {}", locales[i]);
                };
                assert_ne!(glyph.key.glyph_id, 0);
                let actual = &cache.font(glyph.key.font_id).unwrap().face;
                assert_eq!(
                    (actual.data.id(), actual.index),
                    (expected.data.id(), expected.index),
                    "{} must use {}",
                    locales[i],
                    family.name(),
                );
            }
        }

        fn has_native_cluster(
            registry: &FontRegistry,
            sample: &str,
            language: Option<&str>,
        ) -> bool {
            let query = ClusterQuery {
                language,
                ..ClusterQuery::new(sample)
            };
            registry
                .resolve_fallback(&query, &NoopCheckpoint)
                .is_ok_and(|matched| matched.is_some())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_only_has_exactly_the_configured_bundled_families() {
        let mut cache = SessionFonts::new(FontPolicy::BundledOnly, None);
        #[cfg(feature = "bundled-fonts")]
        {
            assert!(cache.font_collection_mut().family_names().eq(["Noto Sans"]));
            let face = shape_face(&mut cache, "A", "sans-serif", None).unwrap();
            assert!(face.data.data() == ttf_noto_sans::REGULAR);
        }
        #[cfg(not(feature = "bundled-fonts"))]
        assert!(!cache.has_fonts());
    }

    #[cfg(any(feature = "system-fonts", feature = "bundled-fonts"))]
    pub(super) fn shape_face<'a>(
        cache: &'a mut TextLayoutCache,
        sample: &str,
        family: &str,
        locale: Option<&str>,
    ) -> Option<&'a fret_core::text::FontData> {
        use fret_core::{NodeKind, NodeStyle, UiTree, layout::Direction, text::TextStyle};

        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Text(sample.into()), NodeStyle::default());
        let style = TextStyle::default().with(|style| {
            style.font_family = family.into();
            style.locale = locale.map(Into::into);
        });
        let glyph = cache
            .shape_glyph_runs(
                (tree.id(), node),
                sample,
                style.resolve(Direction::Ltr, None, 16.0),
                None,
                1.0,
            )
            .first()?
            .key;
        if glyph.glyph_id == 0 {
            return None;
        }
        cache.font(glyph.font_id).map(|font| &font.face)
    }
}
