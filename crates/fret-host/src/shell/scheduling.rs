//! Dock pane admission. The draw list and paint cache stay on their owning surface.

use super::{
    HostApp, HostedSurface,
    environment::{AppliedWindowEnvironment, NativeSurfaceEnvironment},
};
use crate::SurfaceId;
use fret_core::WakeDemand;
use fret_dockspace::PanePlacement;
use fret_render::{FontScope, SurfaceMapping};
use std::time::Instant;

#[cfg(feature = "devtools")]
use super::{HostSession, PaneWakeReason, PaneWakeStats};

/// Controls the native dock compositor's per-pane callback cadence.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaneScheduling {
    #[default]
    AlwaysBeforeFrame,
    /// Reuse settled output until this pane has work.
    OnDirty,
}

#[derive(Debug, Default)]
pub(super) struct PaneState {
    painted: Option<PaintedPane>,
    input: bool,
    explicit: bool,
    sibling: bool,
    next_frame: bool,
    #[cfg(feature = "devtools")]
    stats: PaneWakeStats,
    #[cfg(feature = "devtools")]
    revisions: Vec<(fret_data::PathId, u64)>,
}

#[derive(Debug)]
struct PaintedPane {
    placement: PanePlacement,
    mapping: SurfaceMapping,
    environment: Option<NativeSurfaceEnvironment>,
    window: Option<AppliedWindowEnvironment>,
    tree: fret_core::TreeId,
    root: fret_core::NodeId,
    layout: u64,
    list: u64,
    store: fret_data::store::StoreId,
    revision: u64,
}

impl PaneState {
    pub(super) fn input(&mut self) {
        self.input = true;
    }

    pub(super) fn redraw(&mut self) {
        self.explicit = true;
    }

    pub(super) fn sibling(&mut self) {
        self.sibling = true;
    }

    #[cfg(feature = "devtools")]
    fn observe_writes(&mut self, store: &fret_data::DataStore) -> Option<fret_data::PathId> {
        // The publisher's inbox is private. Compare public path revisions only
        // on a store change, without copying values or retaining their names.
        let mut changed = None;
        let mut count = 0;
        for (key, _, _) in store.inspect_paths(usize::MAX) {
            if store.is_diagnostic_redacted(key) {
                continue;
            }
            let revision = store.revision(key).unwrap_or_default();
            let entry = (key, revision);
            if self.revisions.get(count) != Some(&entry) {
                if revision != 0 || self.revisions.get(count).is_some_and(|old| old.0 == key) {
                    changed.get_or_insert(key);
                }
                if count == self.revisions.len() {
                    self.revisions.push(entry);
                } else {
                    self.revisions[count] = entry;
                }
            }
            count += 1;
        }
        self.revisions.truncate(count);
        changed
    }
}

pub(super) struct PaneUpdate {
    painted: PaintedPane,
    pub force_extract: bool,
    #[cfg(feature = "devtools")]
    reason: PaneWakeReason,
    #[cfg(feature = "devtools")]
    fallback: bool,
}

impl HostedSurface {
    pub(super) fn begin_pane(
        &mut self,
        id: SurfaceId,
        app: &mut impl HostApp,
        placement: PanePlacement,
        mapping: SurfaceMapping,
        fonts: FontScope,
        now: Instant,
    ) -> Option<PaneUpdate> {
        let last = self.pane.painted.as_ref();
        let geometry = last.is_none_or(|old| {
            old.placement != placement
                || old.mapping != mapping
                || old.environment != self.pending_environment
                || old.window != self.window_environment
                || old.tree != self.tree.id()
                || old.root != self.root
                || old.layout != self.tree.settled_layout_revision()
                || old.list != self.list.revision()
                || old.store != self.store.id()
                || self.list.font_scope() != fonts
        });
        let written = last.is_some_and(|old| old.revision != self.store.value_revision());
        let nanos = self.control_clock_ns(now);
        let demand = self.wake_demand(nanos).demand;
        let animation = self.pane.next_frame
            || self.tree.has_anim_frame_request()
            || self.tree.has_active_animations()
            || self.tree.caret_redraw_after(self.root).is_some()
            || demand == WakeDemand::ContinuousFrame
            || demand.deadline_ns().is_some_and(|due| due <= nanos)
            || self.shortcut_deadline().is_some_and(|due| due <= now);
        let pending = self.store.has_pending_publication(&self.tree)
            || self.tree.has_dirty_surface_visuals(self.root)
            || self.tree.active_frame_epoch().is_some()
            || !self.delivered_edits.is_empty();
        let on_dirty = app.pane_scheduling(id) == PaneScheduling::OnDirty;
        let dynamic = on_dirty && (app.sim_clock_active(id) || app.pane_has_pending_work(id));
        #[cfg(feature = "devtools")]
        let pending = pending || self.inspector.is_open();
        if on_dirty
            && !(geometry
                || written
                || animation
                || pending
                || dynamic
                || self.pane.input
                || self.pane.explicit
                || self.pane.sibling)
            && !self.has_mount_feedback(id, app)
        {
            self.pending_environment = None;
            #[cfg(feature = "devtools")]
            self.pane.stats.record_reuse();
            return None;
        }

        #[cfg(feature = "devtools")]
        let reason = if last.is_none() {
            PaneWakeReason::InitialMount
        } else if written && let Some(key) = self.pane.observe_writes(&self.store) {
            PaneWakeReason::StoreWrite { key }
        } else if self.pane.input {
            PaneWakeReason::Input
        } else if self.pane.sibling {
            PaneWakeReason::SiblingRedraw
        } else if self.pane.explicit {
            PaneWakeReason::ExplicitRedraw
        } else if geometry {
            PaneWakeReason::GeometryOrEnvironment
        } else if animation {
            PaneWakeReason::AnimationOrTimer
        } else if pending || dynamic || written {
            PaneWakeReason::PendingWork
        } else {
            PaneWakeReason::AlwaysBeforeFrame
        };
        // A failed callback or extraction must never make a partial list reusable.
        let previous = self.pane.painted.take();
        let environment = if geometry {
            self.pending_environment.clone()
        } else {
            previous.and_then(|old| old.environment)
        };
        Some(PaneUpdate {
            painted: PaintedPane {
                placement,
                mapping,
                environment,
                window: self.window_environment,
                tree: self.tree.id(),
                root: self.root,
                layout: self.tree.settled_layout_revision(),
                list: self.list.revision(),
                store: self.store.id(),
                revision: self.store.value_revision(),
            },
            force_extract: geometry && on_dirty,
            #[cfg(feature = "devtools")]
            reason,
            #[cfg(feature = "devtools")]
            fallback: self.store.has_pending_fallback(),
        })
    }

    fn has_mount_feedback(&self, id: SurfaceId, app: &mut impl HostApp) -> bool {
        let (mut mounts, mut bundles) = app.frame_mount_group(id);
        mounts.any(|mount| mount.has_pending_container_feedback(&self.tree, self.root))
            || bundles.any(|bundle| bundle.has_pending_container_feedback(&self.tree, self.root))
    }

    pub(super) fn finish_pane(
        &mut self,
        mut update: PaneUpdate,
        next_frame: bool,
        repainted: bool,
    ) {
        #[cfg(feature = "devtools")]
        {
            let mut reason = update.reason;
            if reason == PaneWakeReason::InitialMount
                || update.painted.revision != self.store.value_revision()
            {
                let key = self.pane.observe_writes(&self.store);
                if update.fallback
                    && reason != PaneWakeReason::InitialMount
                    && let Some(key) = key
                {
                    reason = PaneWakeReason::SharedFallback { key };
                }
            }
            let rebuilt = if repainted {
                self.paint_cache.last_stats().visited_nodes()
            } else {
                0
            };
            self.pane.stats.record_wake(reason, rebuilt);
        }
        #[cfg(not(feature = "devtools"))]
        let _ = repainted;
        update.painted.layout = self.tree.settled_layout_revision();
        update.painted.list = self.list.revision();
        update.painted.revision = self.store.value_revision();
        self.pane.painted = Some(update.painted);
        self.pane.next_frame = next_frame;
        self.pane.input = false;
        self.pane.explicit = false;
        self.pane.sibling = false;
    }
}

#[cfg(feature = "devtools")]
impl HostSession {
    /// Dock frame counts for the currently installed surface.
    pub fn pane_wake_stats(&self, surface: SurfaceId) -> Option<PaneWakeStats> {
        Some(self.surface(surface)?.pane.stats)
    }

    /// Return the previous counters and start a fresh measurement interval.
    pub fn reset_pane_wake_stats(&mut self, surface: SurfaceId) -> Option<PaneWakeStats> {
        Some(std::mem::take(&mut self.surface_mut(surface)?.pane.stats))
    }
}
