//! Dock pane admission. The draw list and paint cache stay on their owning surface.

// The pane scheduler is retained in the host's common session type so the
// public scheduling policy has one definition across backends. Its state and
// admission methods are only exercised by a rendering backend or unit tests.
#![allow(dead_code)]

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
    uncommitted: bool,
    input: bool,
    explicit: bool,
    sibling: bool,
    next_frame: bool,
    #[cfg(feature = "devtools")]
    stats: PaneWakeStats,
    #[cfg(feature = "devtools")]
    write_cursor: fret_data::PublicWriteCursor,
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
    material_revision: u64,
}

impl PaneState {
    pub(super) fn is_unpainted(&self) -> bool {
        self.painted.is_none()
    }

    pub(super) fn input(&mut self) {
        self.input = true;
    }

    pub(super) fn redraw(&mut self) {
        self.explicit = true;
    }

    pub(super) fn sibling(&mut self) {
        self.sibling = true;
    }
}

pub(super) struct PaneUpdate {
    painted: PaintedPane,
    pub force_extract: bool,
    #[cfg(feature = "devtools")]
    reason: PaneWakeReason,
    #[cfg(feature = "devtools")]
    fallback: bool,
    #[cfg(feature = "devtools")]
    after_begin_cursor: fret_data::PublicWriteCursor,
}

#[derive(Debug)]
pub(super) struct StagedPaneCommit {
    painted: PaintedPane,
    next_frame: bool,
    #[cfg(feature = "devtools")]
    reason: PaneWakeReason,
    #[cfg(feature = "devtools")]
    rebuilt: usize,
    #[cfg(feature = "devtools")]
    end_cursor: fret_data::PublicWriteCursor,
}

#[derive(Debug, Default)]
pub(super) struct StagedDockPanes {
    pub(super) reused: Vec<SurfaceId>,
    pub(super) redrawn: Vec<(SurfaceId, StagedPaneCommit)>,
}

impl StagedDockPanes {
    pub(super) fn clear(&mut self) {
        self.reused.clear();
        self.redrawn.clear();
    }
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
        let material_changed = last
            .is_some_and(|old| old.material_revision != self.store.material_registry().revision());
        let nanos = self.control_clock_ns(now);
        let demand = self.wake_demand(nanos).demand;
        let animation = self.pane.next_frame
            || self.tree.has_anim_frame_request()
            || self.tree.has_active_animations()
            || demand == WakeDemand::ContinuousFrame
            || demand.deadline_ns().is_some_and(|due| due <= nanos)
            || self.shortcut_deadline().is_some_and(|due| due <= now);
        let pending = self.store.has_pending_sync(&self.tree)
            || material_changed
            || self.tree.has_dirty_surface_visuals(self.root)
            || self.tree.active_frame_epoch().is_some()
            || !self.delivered_edits.is_empty();
        let on_dirty = app.pane_scheduling(id) == PaneScheduling::OnDirty;
        let dynamic = on_dirty && (app.sim_clock_active(id) || app.pane_has_pending_work(id));
        #[cfg(feature = "devtools")]
        let pending = pending || self.inspector.is_open();
        let uncommitted = self.pane.uncommitted;
        let dirty_before_mounts = geometry
            || uncommitted
            || written
            || animation
            || pending
            || dynamic
            || self.pane.input
            || self.pane.explicit
            || self.pane.sibling;
        let mount_feedback = (!dirty_before_mounts && (on_dirty || cfg!(feature = "devtools")))
            && self.has_mount_feedback(id, app);
        if on_dirty && !dirty_before_mounts && !mount_feedback {
            return None;
        }

        #[cfg(feature = "devtools")]
        let (reason, after_begin_cursor) = {
            let store_switched = last.is_none_or(|old| old.store != self.store.id());
            let mut cursor = if store_switched {
                self.store.public_write_cursor()
            } else {
                self.pane.write_cursor
            };
            let mut store_key = None;
            let mut fallback_key = None;
            if written && !store_switched {
                self.store
                    .visit_public_writes(&mut cursor, |event| match event.kind {
                        fret_data::PublicWriteKind::SharedFallback => {
                            fallback_key.get_or_insert(event.path);
                        }
                        _ => {
                            store_key.get_or_insert(event.path);
                        }
                    });
            } else {
                cursor = self.store.public_write_cursor();
            }
            let reason = if last.is_none() {
                PaneWakeReason::InitialMount
            } else if let Some(key) = fallback_key {
                PaneWakeReason::SharedFallback { key }
            } else if let Some(key) = store_key {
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
            } else if pending || dynamic || mount_feedback || uncommitted || written {
                PaneWakeReason::PendingWork
            } else {
                PaneWakeReason::AlwaysBeforeFrame
            };
            (reason, cursor)
        };
        // A failed callback, extraction, or window commit must never make a partial frame reusable.
        self.pane.uncommitted = true;
        let environment = if geometry {
            self.pending_environment.clone()
        } else {
            last.and_then(|old| old.environment.clone())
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
                material_revision: self.store.material_registry().revision(),
            },
            force_extract: (geometry || uncommitted) && on_dirty,
            #[cfg(feature = "devtools")]
            reason,
            #[cfg(feature = "devtools")]
            fallback: self.store.has_pending_fallback(),
            #[cfg(feature = "devtools")]
            after_begin_cursor,
        })
    }

    fn has_mount_feedback(&self, id: SurfaceId, app: &mut impl HostApp) -> bool {
        if self
            .live_mount
            .as_ref()
            .is_some_and(|mount| mount.has_pending_container_feedback(&self.tree, self.root))
        {
            return true;
        }
        let (mut mounts, mut bundles) = app.frame_mount_group(id);
        mounts.any(|mount| mount.has_pending_container_feedback(&self.tree, self.root))
            || bundles.any(|bundle| bundle.has_pending_container_feedback(&self.tree, self.root))
    }

    pub(super) fn stage_pane(
        &self,
        mut update: PaneUpdate,
        next_frame: bool,
        repainted: bool,
    ) -> StagedPaneCommit {
        #[cfg(feature = "devtools")]
        let (reason, rebuilt, end_cursor) = {
            let mut reason = update.reason;
            let mut cursor = update.after_begin_cursor;
            let mut fallback_key = None;
            if update.fallback && reason != PaneWakeReason::InitialMount {
                self.store.visit_public_writes(&mut cursor, |event| {
                    if event.kind == fret_data::PublicWriteKind::SharedFallback {
                        fallback_key.get_or_insert(event.path);
                    }
                });
                if let Some(key) = fallback_key {
                    reason = PaneWakeReason::SharedFallback { key };
                }
            } else {
                cursor = self.store.public_write_cursor();
            }
            let rebuilt = if repainted {
                self.paint_cache.last_stats().visited_nodes()
            } else {
                0
            };
            (reason, rebuilt, cursor)
        };
        #[cfg(not(feature = "devtools"))]
        let _ = repainted;
        update.painted.layout = self.tree.settled_layout_revision();
        update.painted.list = self.list.revision();
        update.painted.revision = self.store.value_revision();
        update.painted.material_revision = self.store.material_registry().revision();
        StagedPaneCommit {
            painted: update.painted,
            next_frame,
            #[cfg(feature = "devtools")]
            reason,
            #[cfg(feature = "devtools")]
            rebuilt,
            #[cfg(feature = "devtools")]
            end_cursor,
        }
    }

    pub(super) fn commit_pane(&mut self, commit: Option<StagedPaneCommit>) {
        match commit {
            None => {
                self.pending_environment = None;
                #[cfg(feature = "devtools")]
                self.pane.stats.record_reuse();
            }
            Some(staged) => {
                #[cfg(feature = "devtools")]
                {
                    self.pane.write_cursor = staged.end_cursor;
                    self.pane.stats.record_wake(staged.reason, staged.rebuilt);
                }
                self.pane.painted = Some(staged.painted);
                self.pane.uncommitted = false;
                self.pane.next_frame = staged.next_frame;
                self.pane.input = false;
                self.pane.explicit = false;
                self.pane.sibling = false;
            }
        }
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
