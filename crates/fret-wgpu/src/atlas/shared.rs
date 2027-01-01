//! Device ownership, scheduling and aggregate residency of public glyphs.
use super::*;
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, atomic::AtomicU64};

/// Priority for consuming the remaining shared frame allowance.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GlyphPriority {
    /// Foreground UI.
    #[default]
    UiCritical,
    /// Dialogue and subtitles.
    Dialogue,
    /// Projected panels.
    World3D,
    /// Speculative loading.
    Prewarm,
}

/// Aggregate work limits across all surfaces between begin_frame and end_frame.
/// Watermarks are percentages of the total, in priority order from UI to prewarm.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct FrameGlyphBudget {
    /// All raster attempts, including empty glyphs and icons.
    pub max_new_glyphs: u32,
    /// Subset allowed to attempt vector distance baking.
    pub max_mtsdf: u32,
    /// Page replacements and recycling operations.
    pub max_evictions: u32,
    /// Cumulative ceilings. Lower priorities cannot exceed a higher ceiling.
    pub watermarks: [u8; 4],
}
impl Default for FrameGlyphBudget {
    fn default() -> Self {
        Self {
            max_new_glyphs: DEFAULT_NEW_GLYPHS,
            max_mtsdf: DEFAULT_NEW_GLYPHS,
            max_evictions: DEFAULT_MAX_EVICTIONS,
            watermarks: [100, 85, 60, 30],
        }
    }
}

pub(super) struct FrameUsage {
    budget: FrameGlyphBudget,
    rasters: u32,
    mtsdf: u32,
    evictions: u32,
}

#[derive(Debug, Default)]
pub(crate) struct GlyphCounters {
    pub vector: u32,
    pub fallbacks: MtsdfFallbackCounts,
    pub dynamic: u32,
    pub cooked: u32,
    pub provisional: u32,
}

type Wake = Arc<dyn Fn() + Send + Sync>;
#[derive(Default)]
pub(super) struct Reclaim {
    pub pending: AtomicBool,
    pub over_budget: AtomicBool,
    // Shared with the cache so a prepare hit can check capacity without locking.
    pub(super) capacity_revision: AtomicU64,
    // Some platforms allocate the native mutex on first lock. Leave it to
    // callback registration so releasing pins needs no lock by default.
    wake: OnceLock<Mutex<Option<Wake>>>,
}
impl fmt::Debug for Reclaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reclaim")
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}
impl Reclaim {
    pub(super) fn set_reclaim_wake(&self, mut incoming: Option<Wake>) {
        let slot = if let Some(slot) = self.wake.get() {
            slot
        } else {
            if incoming.is_none() {
                return;
            }
            // Publish the callback with the slot. Only a racing initializer
            // can leave our callback unconsumed here.
            let slot = self.wake.get_or_init(|| Mutex::new(incoming.take()));
            if incoming.is_none() {
                return;
            }
            slot
        };
        let old = std::mem::replace(
            &mut *slot.lock().unwrap_or_else(PoisonError::into_inner),
            incoming,
        );
        drop(old);
    }

    pub(super) fn signal(&self) {
        if !self.pending.swap(true, Ordering::AcqRel)
            && let Some(slot) = self.wake.get()
        {
            let wake = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(wake) = wake {
                wake();
            }
        }
    }
}

/// Cloneable public cache for a single wgpu device generation.
#[derive(Debug, Clone)]
pub struct SharedGlyphCache(pub(crate) Arc<SharedGlyphCacheInner>);
#[derive(Debug)]
pub(crate) struct SharedGlyphCacheInner {
    pub device: wgpu::Device,
    pub adapter: wgpu::Adapter,
    atlas: Mutex<GlyphAtlas>,
    revision: AtomicU64,
    reclaim: Arc<Reclaim>,
}
impl SharedGlyphCache {
    pub(crate) fn from_atlas(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        atlas: GlyphAtlas,
    ) -> Self {
        Self(Arc::new(SharedGlyphCacheInner {
            device: device.clone(),
            adapter: adapter.clone(),
            reclaim: atlas.retire_pages.clone(),
            atlas: Mutex::new(atlas),
            revision: AtomicU64::new(0),
        }))
    }
    pub(crate) fn lock(&self) -> MutexGuard<'_, GlyphAtlas> {
        self.0.atlas.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub(crate) fn needs_maintenance(&self) -> bool {
        self.0.reclaim.pending.load(Ordering::Acquire)
            || self.0.reclaim.over_budget.load(Ordering::Acquire)
    }
    pub(crate) fn revisions(&self) -> AtlasRevisions {
        AtlasRevisions {
            content: self.0.revision.load(Ordering::Acquire),
            capacity: self.0.reclaim.capacity_revision.load(Ordering::Acquire),
        }
    }
    pub(super) fn publish(&self, atlas: &mut GlyphAtlas) {
        atlas.revision = atlas.revision.wrapping_add(1);
        self.0.revision.store(atlas.revision, Ordering::Release);
    }
    pub(crate) fn clear(&self) {
        let mut a = self.lock();
        a.clear();
        self.0.revision.store(a.revision, Ordering::Release);
    }
    /// Number of dynamic upload regions awaiting submission confirmation.
    #[cfg(feature = "test-support")]
    pub fn pending_upload_regions(&self) -> usize {
        self.lock()
            .pages
            .iter()
            .flatten()
            .map(Page::pending_uploads)
            .sum()
    }

    /// Opens a fresh aggregate frame. Repeated calls start a new frame.
    pub fn begin_frame(&self, budget: FrameGlyphBudget) {
        let mut a = self.lock();
        a.frame_id += 1;
        a.frame = Some(FrameUsage {
            budget,
            rasters: 0,
            mtsdf: 0,
            evictions: 0,
        });
    }
    /// Restores independent per-prepare allowances.
    pub fn end_frame(&self) {
        self.lock().frame = None;
    }
    /// Receives one wake when a group of retired leases first becomes reclaimable.
    pub fn set_reclaim_wake(&self, wake: Option<Wake>) {
        self.0.reclaim.set_reclaim_wake(wake);
    }
    /// Releases unused dynamic pages, oldest first, until the target byte count is met.
    pub fn trim_idle_pages(&self, min_idle_frames: u64, target_bytes: u64) -> usize {
        self.lock().trim_idle_pages(min_idle_frames, target_bytes)
    }
    pub(crate) fn prepare(
        &self,
        priority: GlyphPriority,
        maximum: u32,
        evictions: u32,
        provisional: bool,
    ) -> PublicPrepare<'_> {
        let mut a = self.lock();
        a.collect_retired_pages();
        a.begin_frame();
        a.max_new_glyphs = maximum;
        a.max_evictions = evictions;
        a.max_mtsdf = maximum;
        a.provisional = provisional;
        if let Some(frame) = &a.frame {
            let pct = frame.budget.watermarks[..=priority as usize]
                .iter()
                .copied()
                .min()
                .unwrap()
                .min(100);
            let allowance = |max: u32, used| {
                ((u64::from(max) * u64::from(pct) / 100) as u32).saturating_sub(used)
            };
            let rasters = allowance(frame.budget.max_new_glyphs, frame.rasters);
            let distance = allowance(frame.budget.max_mtsdf, frame.mtsdf);
            let replacements = allowance(frame.budget.max_evictions, frame.evictions);
            a.max_new_glyphs = maximum.min(rasters);
            a.max_mtsdf = distance;
            a.max_evictions = evictions.min(replacements);
        }
        PublicPrepare(a)
    }
}

/// Charge even partially completed preparations on all return paths.
pub(crate) struct PublicPrepare<'a>(MutexGuard<'a, GlyphAtlas>);
impl Deref for PublicPrepare<'_> {
    type Target = GlyphAtlas;
    fn deref(&self) -> &GlyphAtlas {
        &self.0
    }
}
impl DerefMut for PublicPrepare<'_> {
    fn deref_mut(&mut self) -> &mut GlyphAtlas {
        &mut self.0
    }
}
impl Drop for PublicPrepare<'_> {
    fn drop(&mut self) {
        let a = &mut *self.0;
        if let Some(frame) = &mut a.frame {
            frame.rasters = frame.rasters.saturating_add(a.rasterizations);
            frame.mtsdf = frame.mtsdf.saturating_add(a.mtsdf_attempts);
            frame.evictions = frame.evictions.saturating_add(a.evictions);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn manual_trims_reset_shared_and_local_budget_latches() {
    let (adapter, device, _) = crate::renderer::noop_device();
    let cache = SharedGlyphCache::new(&device, &adapter, Default::default()).unwrap();
    for idle in [true, false] {
        let mut atlas = cache.lock();
        let page = Page::new(32, PageKind::Coverage, 1);
        let lease = page.pin.clone();
        atlas.pages.push(Some(page));
        atlas.set_budget(GlyphAtlasBudget::new(0, 0));
        assert!(atlas.needs_trim() && cache.needs_maintenance());
        drop(atlas);
        drop(lease);
        cache.0.reclaim.signal();
        if idle {
            assert_eq!(cache.trim_idle_pages(0, 0), 1);
        } else {
            assert_eq!(cache.lock().reclaim_unused_pages(), 1);
        }
        assert!(!cache.lock().needs_trim());
        assert!(!cache.needs_maintenance());
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn public_prepare_accounting_saturates_at_counter_limits() {
    let (adapter, device, _) = crate::renderer::noop_device();
    let cache = SharedGlyphCache::new(&device, &adapter, Default::default()).unwrap();
    cache.begin_frame(Default::default());
    {
        let mut atlas = cache.prepare(GlyphPriority::UiCritical, 1, 1, false);
        let frame = atlas.frame.as_mut().unwrap();
        frame.rasters = u32::MAX;
        frame.mtsdf = u32::MAX;
        frame.evictions = u32::MAX;
        atlas.rasterizations = 1;
        atlas.mtsdf_attempts = 1;
        atlas.evictions = 1;
    }
    let atlas = cache.lock();
    let frame = atlas.frame.as_ref().unwrap();
    assert_eq!([frame.rasters, frame.mtsdf, frame.evictions], [u32::MAX; 3]);
}

impl GlyphAtlas {
    pub(crate) fn report(&self, stats: &mut crate::FrameStats, reuse: bool) {
        stats.mtsdf_vector_rasterizations = self.hits.vector;
        stats.mtsdf_edt_fallbacks = self.hits.fallbacks;
        stats.static_glyph_hits = self.hits.cooked;
        stats.dynamic_glyph_hits = self.hits.dynamic;
        stats.provisional_glyph_substitutions = self.hits.provisional;
        stats.retired_inflight_bytes = 0;
        stats.prepared_peer_bytes = 0;
        for (pin, bytes) in &self.retired_pages {
            if let Some(pin) = pin.upgrade() {
                if pin.is_prepared() {
                    stats.prepared_peer_bytes += bytes;
                } else {
                    stats.retired_inflight_bytes += bytes;
                }
            }
        }
        for page in self.pages.iter().flatten() {
            let own = usize::from(reuse && page.used == self.serial);
            if page.pin.prepared_count() > own {
                stats.prepared_peer_bytes += page.byte_len();
            } else if page.is_pinned() && page.pin.is_retired() {
                stats.retired_inflight_bytes += page.byte_len();
            }
        }
        stats.glyph_evictions = self.evictions;
        stats.reclaimed_tiles = self.reclaimed_tiles;
        stats.atlas_rasterizations = self.rasterizations;
        stats.deferred_glyph_rasters = self.deferred;
        if !reuse {
            stats.budget_dropped_glyphs = self.budget_dropped;
        }
        (stats.atlas_pages, stats.atlas_bytes) = self.usage();
    }
}
