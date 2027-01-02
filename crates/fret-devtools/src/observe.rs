use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, PoisonError, Weak},
};

use fret_core::{
    DirtyFlags, NodeId, OccupantId, TreeId, UiTree,
    observe::{CoreFrameStats, InvalidationCause, UiObserver},
};

use crate::{DevTools, Preview};

const INVALIDATION_LIMIT: usize = 512;
const HIERARCHY_CANDIDATE_LIMIT: usize = 128;
static INSPECTED_TREES: Mutex<BTreeMap<TreeId, TreeObservers>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
struct TreeObservers {
    surfaces: BTreeSet<NodeId>,
    observer: Weak<Observer>,
}

/// The latest structural work counts. Fingerprints are left with the host observer.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameCounters {
    /// Nodes still present at the frame sample.
    pub live_nodes: usize,
    /// Nodes created during the sampled frame.
    pub spawned: usize,
    /// Nodes retired during the sampled frame.
    pub removed: usize,
    /// Dirty notifications recorded during the frame.
    pub invalidations: usize,
    /// Layout passes performed by the tree.
    pub layout_passes: usize,
    /// Affine transform refreshes performed by the tree.
    pub affine_refreshes: usize,
    /// Input events processed in the sampled frame.
    pub input_events: usize,
    /// Commands emitted to the frame's draw list.
    pub draw_commands: usize,
    /// Glyphs counted in the frame's paint output.
    pub glyphs: usize,
}

impl From<CoreFrameStats> for FrameCounters {
    fn from(stats: CoreFrameStats) -> Self {
        Self {
            live_nodes: stats.live_nodes,
            spawned: stats.spawned,
            removed: stats.removed,
            invalidations: stats.invalidations,
            layout_passes: stats.layout_passes,
            affine_refreshes: stats.affine_refreshes,
            input_events: stats.input_events,
            draw_commands: stats.draw_commands,
            glyphs: stats.glyphs,
        }
    }
}

/// Renderer work and memory estimates supplied by the host for one UI frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RendererStatsSnapshot {
    /// Prepared quad, glyph, image, and custom material instances.
    pub instances: u64,
    /// Draw calls represented by prepared batches, including composites.
    pub draw_calls: u32,
    /// Draw boundaries attributed to changes in batching state or order.
    pub batch_breaks: u64,
    /// Area of the prepared surface in physical pixels.
    pub viewport_pixels: u64,
    /// Sum of the clipped pixel bounds of emitted primitives.
    pub estimated_shaded_pixels: u64,
    /// Estimated overdraw in thousandths of one viewport.
    pub estimated_overdraw_thousandths: u32,
    /// Estimated pixels touched by the main pass, prepasses, and backdrop copies.
    pub pass_pixel_traffic: u64,
    /// Public glyph atlas texture pages, including retired leases.
    pub glyph_atlas_pages: usize,
    /// Public glyph atlas texture residency in bytes.
    pub glyph_atlas_bytes: u64,
    /// Peak offscreen attachment residency in bytes.
    pub peak_offscreen_attachment_bytes: u64,
    /// Active isolated layer attachment residency in bytes.
    pub layer_attachment_bytes: u64,
    /// Active backdrop and filter attachment residency in bytes.
    pub backdrop_attachment_bytes: u64,
    /// Estimated atlas, peak offscreen attachment, and instance upload bytes.
    pub peak_vram_estimate_bytes: u64,
    /// Bytes copied by backdrop capture commands.
    pub backdrop_copy_bytes: u64,
    /// Public glyph raster requests deferred to later frames.
    pub deferred_glyph_rasters: u32,
    /// Public atlas page evictions or recycles in the frame.
    pub glyph_evictions: u32,
    /// Glyph atlas tiles reclaimed by partial page recycling.
    pub reclaimed_atlas_tiles: u32,
    /// Prepared instances using registered custom materials.
    pub custom_materials: u32,
}

impl RendererStatsSnapshot {
    /// Edits the counters in a snapshot and returns the updated value.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl DevTools {
    /// Updates the renderer sample for the open inspection session.
    pub fn set_renderer_stats(&mut self, stats: RendererStatsSnapshot) {
        if let Some(mut observed) = self
            .session
            .as_deref()
            .and_then(|session| session.observed())
            && observed.renderer_stats != Some(stats)
        {
            observed.renderer_stats = Some(stats);
            observed.stats_revision = observed.stats_revision.wrapping_add(1);
        }
    }

    /// Returns the latest renderer sample for the open inspection session.
    pub fn renderer_stats(&self) -> Option<RendererStatsSnapshot> {
        self.session.as_deref()?.observed()?.renderer_stats
    }

    /// Publishes a renderer sample to the inspection session for this surface, if open.
    /// Pass `None` when the surface presents without renderer telemetry.
    pub fn publish_renderer_stats(
        tree: &UiTree,
        surface: NodeId,
        stats: Option<RendererStatsSnapshot>,
    ) {
        if tree.observer().is_none() {
            return;
        }
        let Some(owner) = tree.occupant_id(surface) else {
            return;
        };
        let observer = INSPECTED_TREES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&tree.id())
            .and_then(|state| state.observer.upgrade());
        if let Some(observer) = observer.filter(|observer| observer.is_installed(tree)) {
            let samples = observer
                .observed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(sample) = samples
                .iter()
                .find(|sample| sample.owner == owner)
                .and_then(|sample| sample.observed.upgrade())
            {
                let mut observed = sample.lock().unwrap_or_else(PoisonError::into_inner);
                if observed.renderer_stats != stats {
                    observed.renderer_stats = stats;
                    observed.stats_revision = observed.stats_revision.wrapping_add(1);
                }
            }
        }
    }
}

/// Dirty notification attributed to a specific retained node lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalidation {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) flags: DirtyFlags,
    pub(crate) cause: InvalidationCause,
}

impl Invalidation {
    /// Tree node marked dirty.
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Occupant at the time of the notification, guarding against slot reuse.
    pub const fn occupant(&self) -> OccupantId {
        self.occupant
    }

    /// Categories of work invalidated by this change.
    pub const fn flags(&self) -> DirtyFlags {
        self.flags
    }

    /// Operation that triggered the dirty notification.
    pub const fn cause(&self) -> InvalidationCause {
        self.cause
    }
}

#[derive(Default)]
pub(crate) struct Observed {
    pub paused: bool,
    pub frames: u64,
    pub stats_revision: u64,
    pub invalidation_seq: u64,
    pub counters: Option<FrameCounters>,
    pub renderer_stats: Option<RendererStatsSnapshot>,
    pub hierarchy_revision: u64,
    hierarchy_candidates: Vec<NodeId>,
    hierarchy_overflow: bool,
    pub selected: Option<OccupantId>,
    pub preview: Option<Preview>,
    pub collapsed: HashSet<OccupantId>,
    pub panel_occupants: HashSet<OccupantId>,
    pub recent_invalidations: VecDeque<(u64, Invalidation)>,
    last_by_node: HashMap<NodeId, (u64, Invalidation)>,
}

impl Observed {
    pub fn register_panel_occupant(&mut self, occupant: OccupantId) {
        self.panel_occupants.insert(occupant);
    }

    pub fn clear_invalidations(&mut self) {
        self.recent_invalidations.clear();
        self.last_by_node.clear();
    }

    pub fn last_invalidation(&self, node: NodeId) -> Option<Invalidation> {
        self.last_by_node.get(&node).map(|&(_, event)| event)
    }

    fn note_hierarchy_change(&mut self, node: NodeId) {
        if self.hierarchy_overflow || self.hierarchy_candidates.contains(&node) {
            return;
        }
        if self.hierarchy_candidates.len() == HIERARCHY_CANDIDATE_LIMIT {
            self.hierarchy_overflow = true;
            self.hierarchy_candidates.clear();
        } else {
            self.hierarchy_candidates.push(node);
        }
    }

    pub fn finish_hierarchy_changes(
        &mut self,
        is_subject: impl FnMut(NodeId) -> bool,
        overflow_changed: impl FnOnce(&HashSet<OccupantId>) -> bool,
    ) {
        let changed = if std::mem::take(&mut self.hierarchy_overflow) {
            overflow_changed(&self.collapsed)
        } else {
            self.hierarchy_candidates.iter().copied().any(is_subject)
        };
        if changed {
            self.hierarchy_revision = self.hierarchy_revision.wrapping_add(1);
        }
        self.hierarchy_candidates.clear();
    }
}

pub(crate) struct ObserverSlot(TreeId, NodeId);

impl ObserverSlot {
    pub fn reserve(tree: TreeId, surface: NodeId) -> Option<Self> {
        let mut trees = INSPECTED_TREES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        trees.retain(|_, state| !state.surfaces.is_empty() || state.observer.strong_count() != 0);
        if !trees.entry(tree).or_default().surfaces.insert(surface) {
            return None;
        }
        Some(Self(tree, surface))
    }
}

impl Drop for ObserverSlot {
    fn drop(&mut self) {
        let mut trees = INSPECTED_TREES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(state) = trees.get_mut(&self.0) {
            state.surfaces.remove(&self.1);
        }
        trees.retain(|_, state| !state.surfaces.is_empty() || state.observer.strong_count() != 0);
    }
}

pub(crate) struct Observer {
    previous: Option<Arc<dyn UiObserver>>,
    observed: Mutex<Vec<ObservationSample>>,
}

struct ObservationSample {
    owner: OccupantId,
    observed: Weak<Mutex<Observed>>,
}

impl Observer {
    pub fn install(
        tree: &mut UiTree,
        owner: OccupantId,
        observed: &Arc<Mutex<Observed>>,
    ) -> Arc<Self> {
        let sample = ObservationSample {
            owner,
            observed: Arc::downgrade(observed),
        };
        let mut trees = INSPECTED_TREES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let state = trees.entry(tree.id()).or_default();
        if let Some(observer) = state.observer.upgrade()
            && observer.is_installed(tree)
        {
            let mut samples = observer
                .observed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            samples.retain(|sample| sample.observed.strong_count() != 0);
            samples.push(sample);
            drop(samples);
            return observer;
        }
        let observer = Arc::new(Self {
            previous: tree.observer().cloned(),
            observed: Mutex::new(vec![sample]),
        });
        state.observer = Arc::downgrade(&observer);
        tree.set_observer(Some(observer.clone()));
        observer
    }

    fn is_installed(self: &Arc<Self>, tree: &UiTree) -> bool {
        let installed: Arc<dyn UiObserver> = self.clone();
        tree.observer()
            .is_some_and(|observer| Arc::ptr_eq(observer, &installed))
    }

    pub fn restore(self: &Arc<Self>, tree: &mut UiTree) {
        let mut samples = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        samples.retain(|sample| sample.observed.strong_count() != 0);
        if samples.is_empty() && self.is_installed(tree) {
            tree.set_observer(self.previous.clone());
        }
    }

    fn for_each_sample(&self, mut update: impl FnMut(&mut Observed)) {
        let samples = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        for sample in samples
            .iter()
            .filter_map(|sample| sample.observed.upgrade())
        {
            update(&mut sample.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }
}

impl UiObserver for Observer {
    fn on_frame(&self, stats: CoreFrameStats) {
        self.for_each_sample(|observed| {
            if !observed.paused {
                observed.frames = observed.frames.saturating_add(1);
                observed.counters = Some(stats.into());
                observed.stats_revision = observed.stats_revision.wrapping_add(1);
            }
        });
        if let Some(previous) = &self.previous {
            previous.on_frame(stats);
        }
    }

    fn on_occupant_invalidation(
        &self,
        occupant: OccupantId,
        flags: DirtyFlags,
        cause: InvalidationCause,
    ) {
        self.for_each_sample(|observed| {
            if observed.paused || observed.panel_occupants.contains(&occupant) {
                return;
            }
            observed.invalidation_seq = observed.invalidation_seq.wrapping_add(1);
            let seq = observed.invalidation_seq;
            if matches!(
                cause,
                InvalidationCause::Topology | InvalidationCause::Semantics
            ) {
                observed.note_hierarchy_change(occupant.node());
            }
            if observed.recent_invalidations.len() == INVALIDATION_LIMIT
                && let Some((old_seq, old_event)) = observed.recent_invalidations.pop_front()
                && observed
                    .last_by_node
                    .get(&old_event.node)
                    .is_some_and(|&(latest_seq, _)| latest_seq == old_seq)
            {
                observed.last_by_node.remove(&old_event.node);
            }
            let event = Invalidation {
                node: occupant.node(),
                occupant,
                flags,
                cause,
            };
            observed.recent_invalidations.push_back((seq, event));
            observed.last_by_node.insert(event.node, (seq, event));
        });
        if let Some(previous) = &self.previous {
            previous.on_occupant_invalidation(occupant, flags, cause);
        }
    }

    fn on_occupant_retired(&self, occupant: OccupantId) {
        self.for_each_sample(|observed| {
            if observed.panel_occupants.remove(&occupant) {
                return;
            }
            if observed.selected == Some(occupant) {
                observed.selected = None;
            }
            if observed
                .preview
                .is_some_and(|preview| preview.owner == occupant)
            {
                observed.preview = None;
            }
            observed.collapsed.remove(&occupant);
            if observed
                .last_by_node
                .get(&occupant.node())
                .is_some_and(|&(_, event)| event.occupant == occupant)
            {
                observed.last_by_node.remove(&occupant.node());
            }
            if !observed.paused {
                observed.invalidation_seq = observed.invalidation_seq.wrapping_add(1);
                observed.note_hierarchy_change(occupant.node());
            }
        });
        if let Some(previous) = &self.previous {
            previous.on_occupant_retired(occupant);
        }
    }

    fn wants_semantics_fingerprint(&self) -> bool {
        self.previous
            .as_ref()
            .is_some_and(|observer| observer.wants_semantics_fingerprint())
    }
}
