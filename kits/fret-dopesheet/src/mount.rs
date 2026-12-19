//! Retained canvas credentials and read-only studio projections.

use crate::DopesheetSession;
use dopesheet::{
    InstanceId, SessionId, Tick,
    curve::{Interpolation, QuatInterp, TangentMode},
    model::{TrackKind, preview::ResolvedCurveTrack},
    view::{RowMetrics, ViewMode, VisibleTrackKind, VisibleTrackRow},
};
use fret_base::BaseRuntime;
use fret_core::{NodeId, OccupantId, PathId, UiTree, UiValue};
use fret_data::{
    BlueprintError, DataStore,
    patch::{MountedBlueprint, TagSpec},
    store::StoreId,
};

/// Projected canvas extension for a single timeline pane.
pub const DOPESHEET_TAG: TagSpec =
    TagSpec::new("dopesheet", &[]).with_projected_contract("fret-dopesheet", 1);
/// Append to the host's tag registry before compiling and mounting a studio component.
pub const DOPESHEET_TAGS: &[TagSpec] = &[DOPESHEET_TAG];

/// Credential for a retained canvas. Rebind after reconciliation.
#[derive(Debug, Default, Clone, Copy)]
pub struct DopesheetPanes {
    canvas: Option<OccupantId>,
}

impl DopesheetPanes {
    /// Bind only a registered dopesheet node from the issuing tree.
    pub fn bind(tree: &UiTree, mounted: &MountedBlueprint, node: Option<NodeId>) -> Self {
        let canvas = node
            .filter(|&id| {
                mounted.tree_id() == tree.id()
                    && mounted.tag(id) == Some(DOPESHEET_TAG.tag)
                    && mounted
                        .module()
                        .custom_tags()
                        .iter()
                        .any(|tag| tag.is_compatible_with(&DOPESHEET_TAG))
            })
            .and_then(|id| tree.occupant_id(id));
        Self { canvas }
    }

    /// Validate the tree, node generation and occupancy epoch before routing or painting.
    pub fn canvas(&self, tree: &UiTree) -> Option<OccupantId> {
        self.canvas.filter(|id| id.is_live_in(tree))
    }
}

/// Paths scoped to a single host store. Seed before mounting, then publish after rebuilding
/// the active snapshot. Zoom is logical pixels per second. Track IDs include their generation.
/// The optional selected_key record has a stable schema (see the crate README).
/// Discrete payloads must fit the signed Int domain of the host.
#[derive(Debug)]
pub struct DopesheetMount {
    store: StoreId,
    playhead_readout: PathId,
    playhead_tick: PathId,
    fps: PathId,
    ticks_per_second: PathId,
    fps_num: PathId,
    fps_den: PathId,
    playing: PathId,
    loop_enabled: PathId,
    zoom: PathId,
    view_mode: PathId,
    selection_count: PathId,
    can_undo: PathId,
    can_redo: PathId,
    tracks: PathId,
    selected_key: PathId,
    rows: Vec<CachedRow>,
    ruler_height: PathId,
    sheet_height: PathId,
    content_height: PathId,
    scroll_y: PathId,
    projection: RowProjection,
    published: Option<(InstanceId, SessionId)>,
    row_revision: Option<u64>,
    inspector: Option<(Option<KeyInfo>, u64)>,
}

impl DopesheetMount {
    /// Intern the read-only paths under the supplied namespace.
    pub fn new(store: &mut DataStore, namespace: &str) -> Self {
        let id = store.id();
        let mut path = |name| store.path(&format!("{namespace}.{name}"));
        Self {
            store: id,
            playhead_readout: path("playhead_readout"),
            playhead_tick: path("playhead_tick"),
            fps: path("fps"),
            ticks_per_second: path("ticks_per_second"),
            fps_num: path("fps_num"),
            fps_den: path("fps_den"),
            playing: path("playing"),
            loop_enabled: path("loop_enabled"),
            zoom: path("zoom"),
            view_mode: path("view_mode"),
            selection_count: path("selection_count"),
            can_undo: path("can_undo"),
            can_redo: path("can_redo"),
            tracks: path("tracks"),
            selected_key: path("selected_key"),
            rows: Vec::new(),
            ruler_height: path("ruler_height_px"),
            sheet_height: path("sheet_height_px"),
            content_height: path("content_height_px"),
            scroll_y: path("scroll_y_px"),
            projection: RowProjection::default(),
            published: None,
            row_revision: None,
            inspector: None,
        }
    }

    /// Resolve a header event against the current generation-qualified row cache.
    pub fn track_id(&self, id: &str) -> Option<dopesheet::TrackId> {
        self.rows.iter().find_map(|row| {
            (row.value.as_object()?.get("id")?.as_str()? == id).then_some(row.fields.id)
        })
    }

    /// Resolve a published header only in the document and pane that supplied it.
    pub fn track_id_for(&self, session: &DopesheetSession, id: &str) -> Option<dopesheet::TrackId> {
        if self.published != Some((session.doc().instance_id(), session.active_pane())) {
            return None;
        }
        self.track_id(id)
            .filter(|&track| session.doc().track(track).is_some())
    }

    /// Capture focus from the document and pane owning the published header.
    pub fn track_focus_for(
        &self,
        session: &DopesheetSession,
        id: &str,
    ) -> Option<crate::TrackFocus> {
        crate::TrackFocus::capture(session, self.track_id_for(session, id)?)
    }

    /// Apply a pane-local disclosure or selection without bypassing a live gesture.
    pub fn activate_header(
        &self,
        session: &mut DopesheetSession,
        id: &str,
        disclosure: bool,
    ) -> bool {
        let Some(track) = self.track_id_for(session, id) else {
            return false;
        };
        if session.capture.is_some() {
            return false;
        }
        if disclosure {
            session.toggle_collapsed(track).unwrap_or(false)
        } else {
            session
                .view_mut()
                .selection
                .select_track(track, dopesheet::interaction::SelectionIntent::Replace)
        }
    }

    /// Convenience for callers interested only in successful changes. Use try_publish
    /// to distinguish a rejection from an unchanged projection.
    pub fn publish(&mut self, s: &DopesheetSession, store: &mut DataStore) -> bool {
        self.try_publish(s, store).unwrap_or(false)
    }

    /// Publish all fields. A rejected path is named in the error and retried next time.
    pub fn try_publish(
        &mut self,
        s: &DopesheetSession,
        store: &mut DataStore,
    ) -> Result<bool, BlueprintError> {
        self.publish_inner(s, store, true)
    }

    /// Publish without formatting or changing playhead_readout. Call try_publish
    /// whenever a visible text clock needs to catch up.
    pub fn publish_numeric(
        &mut self,
        s: &DopesheetSession,
        store: &mut DataStore,
    ) -> Result<bool, BlueprintError> {
        self.publish_inner(s, store, false)
    }

    fn publish_inner(
        &mut self,
        s: &DopesheetSession,
        store: &mut DataStore,
        readout: bool,
    ) -> Result<bool, BlueprintError> {
        if store.id() != self.store {
            return Err(owner_error());
        }
        let base = s.doc().timebase();
        let rate = base.frame_rate;
        let mode = match s.view_mode() {
            ViewMode::GraphEditor { .. } => "curve",
            ViewMode::Split { .. } => "split",
            _ => "dopesheet",
        };
        let tick = s
            .playhead()
            .round_tick()
            .unwrap_or_else(|| s.playhead().floor_tick());
        let mut changed = false;
        for (path, value) in [
            (self.playhead_tick, UiValue::I64(tick.as_i64())),
            (
                self.fps,
                (f64::from(rate.num()) / f64::from(rate.den())).into(),
            ),
            (self.ticks_per_second, UiValue::I64(base.ticks_per_second)),
            (self.fps_num, UiValue::I64(rate.num().into())),
            (self.fps_den, UiValue::I64(rate.den().into())),
            (self.playing, s.is_playing().into()),
            (
                self.loop_enabled,
                s.playback().loop_mode.range().is_some().into(),
            ),
            (
                self.zoom,
                (s.viewport().px_per_tick() * base.ticks_per_second as f64).into(),
            ),
            (
                self.selection_count,
                UiValue::I64(s.selection_count() as i64),
            ),
            (self.can_undo, s.can_undo().into()),
            (self.can_redo, s.can_redo().into()),
        ] {
            changed |= write(store, path, value)?;
        }
        changed |= write_text(store, self.view_mode, mode)?;
        if readout {
            changed |= write_text(store, self.playhead_readout, s.readout().as_str())?;
        }

        changed |= self.publish_rows(s, store)?;
        let info = key_info(s);
        if self.inspector.is_none()
            || self.inspector
                != store
                    .revision(self.selected_key)
                    .map(|rev| (info.clone(), rev))
        {
            let value = info.as_ref().map_or(Ok(UiValue::Null), KeyInfo::record)?;
            changed |= write(store, self.selected_key, value)?;
            self.inspector = store.revision(self.selected_key).map(|rev| (info, rev));
        }
        Ok(changed)
    }

    fn publish_rows(
        &mut self,
        s: &DopesheetSession,
        store: &mut DataStore,
    ) -> Result<bool, BlueprintError> {
        let viewport = s.viewport();
        let (top, bottom) = viewport.pane_y_ranges().dopesheet.unwrap_or((
            viewport.layout.ruler_height_px,
            viewport.canvas_px.1.max(viewport.layout.ruler_height_px),
        ));
        if self.projection.refresh(s)? {
            // A rejected geometry path must leave the row publication pending for retry.
            self.published = None;
        }
        let mut changed = false;
        for (path, px) in [
            (self.ruler_height, top),
            (self.sheet_height, bottom - top),
            (
                self.content_height,
                self.projection.metrics.content_height_px,
            ),
            (self.scroll_y, viewport.scroll_y_px),
        ] {
            changed |= write(store, path, f64::from(px).into())?;
        }
        let owner = (s.doc().instance_id(), s.active_pane());
        if self.published == Some(owner)
            && self.row_revision.is_some()
            && self.row_revision == store.revision(self.tracks)
        {
            return Ok(changed);
        }
        self.published = None;
        let rows = &self.projection.rows;
        let mut dirty = self.row_revision.is_none()
            || self.row_revision != store.revision(self.tracks)
            || self.rows.len() != rows.len();
        self.rows.truncate(rows.len());
        for (i, row) in rows.iter().enumerate() {
            let name = s
                .doc()
                .track(row.track_id)
                .map_or("", |t| t.properties().name.as_str());
            let fields = RowFields::new(row, top, viewport.scroll_y_px);
            if let Some(old) = self.rows.get(i)
                && old.fields == fields
                && old.name == name
            {
                continue;
            }
            let cached = CachedRow {
                value: fields.record(name),
                fields,
                name: name.into(),
            };
            if i == self.rows.len() {
                self.rows.push(cached);
            } else {
                self.rows[i] = cached;
            }
            dirty = true;
        }
        if dirty {
            self.row_revision = None;
            let values: Vec<_> = self.rows.iter().map(|r| r.value.clone()).collect();
            changed |= write(store, self.tracks, values.into())?;
            self.row_revision = store.revision(self.tracks);
        }
        self.published = Some(owner);
        Ok(changed)
    }

    /// Publish and settle host controls. Reject the wrong store before touching paths or controls.
    pub fn flush(
        &mut self,
        s: &DopesheetSession,
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounted: &mut MountedBlueprint,
    ) -> Result<bool, BlueprintError> {
        runtime.check_owner(tree, store)?;
        if self.store != store.id()
            || mounted.tree_id() != tree.id()
            || mounted
                .mounted_bundle()
                .is_none_or(|bundle| bundle.check_owner_identity(tree, store).is_err())
        {
            return Err(owner_error());
        }
        let changed = self.try_publish(s, store)?;
        runtime.flush(tree, store, mounted)?;
        Ok(changed)
    }
}

fn owner_error() -> BlueprintError {
    BlueprintError::new(Default::default(), "dopesheet mount owner mismatch")
}

fn write_text(store: &mut DataStore, path: PathId, text: &str) -> Result<bool, BlueprintError> {
    if store.get(path).and_then(UiValue::as_str) == Some(text) {
        return Ok(false);
    }
    write(store, path, text.into())
}

fn write(store: &mut DataStore, path: PathId, value: UiValue) -> Result<bool, BlueprintError> {
    if store.get(path) == Some(&value) {
        return Ok(false);
    }
    if !store.set(path, value) {
        let name = store.resolve_path(path).unwrap_or("<unknown>");
        return Err(BlueprintError::new(
            Default::default(),
            format!("rejected dopesheet field {name}"),
        ));
    }
    Ok(true)
}

fn record<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(std::sync::Arc::new(
        fields
            .into_iter()
            .map(|(name, v)| (name.into(), v))
            .collect(),
    ))
}

// Graph snapshots omit the sheet. Keep the filtered row window and full extent
// together. View revisions include direct filter and disclosure edits.
#[derive(Debug, PartialEq)]
struct RowStamp {
    document: InstanceId,
    pane: SessionId,
    revisions: dopesheet::DocumentRevisions,
    visibility: u64,
    selection: u64,
    viewport: u64,
}

#[derive(Debug, Default)]
struct RowProjection {
    stamp: Option<RowStamp>,
    rows: Vec<VisibleTrackRow>,
    metrics: RowMetrics,
}

impl RowProjection {
    fn refresh(&mut self, s: &DopesheetSession) -> Result<bool, BlueprintError> {
        let view = s.view().revisions();
        let stamp = RowStamp {
            document: s.doc().instance_id(),
            pane: s.active_pane(),
            revisions: s.doc().revisions(),
            visibility: view.visibility,
            selection: view.selection,
            viewport: view.viewport,
        };
        if self.stamp.as_ref() == Some(&stamp) {
            return Ok(false);
        }
        self.stamp = None;
        self.metrics = dopesheet::view::project_track_rows(
            s.doc(),
            s.viewport(),
            &s.view().overlay_input(),
            &mut self.rows,
        )
        .map_err(|e| BlueprintError::new(Default::default(), e.to_string()))?;
        self.stamp = Some(stamp);
        Ok(true)
    }
}

#[derive(Debug)]
struct CachedRow {
    fields: RowFields,
    name: smol_str::SmolStr,
    value: UiValue,
}

#[derive(Debug, PartialEq)]
struct RowFields {
    id: dopesheet::TrackId,
    kind: VisibleTrackKind,
    depth: usize,
    muted: bool,
    locked: bool,
    effective_locked: bool,
    top: f32,
    height: f32,
    solo: bool,
    collapsed: bool,
    selected: bool,
}

impl RowFields {
    fn new(r: &VisibleTrackRow, ruler: f32, scroll: f32) -> Self {
        // Recover the integral row index so fractional scrolling changes only one scalar.
        let index = ((r.row_y_px - ruler + scroll) / r.height_px).round();
        Self {
            id: r.track_id,
            kind: r.kind,
            depth: r.depth,
            muted: r.muted,
            locked: r.locked,
            effective_locked: r.effective_locked,
            top: index * r.height_px,
            height: r.height_px,
            solo: r.solo,
            collapsed: r.collapsed,
            selected: r.selected,
        }
    }

    fn record(&self, name: &str) -> UiValue {
        let id = self.id;
        let kind = match self.kind {
            VisibleTrackKind::Group => "group",
            VisibleTrackKind::Curve => "curve",
            VisibleTrackKind::Quat => "quat",
            VisibleTrackKind::Discrete => "discrete",
            VisibleTrackKind::Clip => "clip",
            VisibleTrackKind::Marker => "marker",
        };
        record([
            ("id", format!("{}:{}", id.index(), id.generation()).into()),
            ("name", name.into()),
            ("kind", kind.into()),
            ("muted", self.muted.into()),
            ("locked", self.locked.into()),
            ("effective_locked", self.effective_locked.into()),
            ("top_px", f64::from(self.top).into()),
            ("height_px", f64::from(self.height).into()),
            ("solo", self.solo.into()),
            ("expanded", (!self.collapsed).into()),
            ("selected", self.selected.into()),
            ("depth", UiValue::I64(self.depth as i64)),
        ])
    }
}

#[derive(Debug, Clone, PartialEq)]
struct KeyInfo {
    effective_locked: bool,
    tick: Tick,
    value: KeyValue,
    interpolation: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
enum KeyValue {
    Curve(f64, &'static str),
    Discrete(u64),
    Quat([f64; 4]),
}

impl KeyInfo {
    fn record(&self) -> Result<UiValue, BlueprintError> {
        let mut scalar = UiValue::Null;
        let mut quaternion = [UiValue::Null, UiValue::Null, UiValue::Null, UiValue::Null];
        let mut payload = UiValue::Null;
        let mut tangent = UiValue::Null;
        let kind = match self.value {
            KeyValue::Curve(value, mode) => {
                scalar = value.into();
                tangent = mode.into();
                "curve"
            }
            KeyValue::Discrete(id) => {
                payload = UiValue::I64(i64::try_from(id).map_err(|_| {
                    BlueprintError::new(Default::default(), "selected_key.payload_id exceeds Int")
                })?);
                "discrete"
            }
            KeyValue::Quat(q) => {
                quaternion = q.map(UiValue::F64);
                "quat"
            }
        };
        let [x, y, z, w] = quaternion;
        Ok(record([
            ("kind", kind.into()),
            ("effective_locked", self.effective_locked.into()),
            ("tick", UiValue::I64(self.tick.as_i64())),
            ("scalar", scalar),
            ("quaternion_x", x),
            ("quaternion_y", y),
            ("quaternion_z", z),
            ("quaternion_w", w),
            ("payload_id", payload),
            ("interpolation", self.interpolation.into()),
            ("tangent_mode", tangent),
        ]))
    }
}

fn key_info(s: &DopesheetSession) -> Option<KeyInfo> {
    let &[(track, id)] = s.selection().keys.as_slice() else {
        return None;
    };
    let effective_locked = s.doc().locking_track(track).ok()?.is_some();
    match s.doc().track(track)?.kind() {
        TrackKind::Curve(curve) => {
            let resolved = s
                .doc()
                .resolve_curve_track(track, s.view().read_view())
                .ok()?;
            // The gesture buffer preserves begin order even when keys cross in the projection.
            let key = match resolved {
                ResolvedCurveTrack::Committed(_) => curve.key(id)?,
                ResolvedCurveTrack::Preview(p) => {
                    p.gesture_keys()
                        .get(curve.dense_index(id)?)
                        .filter(|key| key.id == id)?
                        .current
                }
            };
            let tangent = key.tangent;
            let interpolation = match tangent.interpolation {
                Interpolation::Constant => "constant",
                Interpolation::Linear => "linear",
                Interpolation::CubicBezier => "cubic_bezier",
                Interpolation::Easing(_) => "easing",
            };
            let tangent_mode = match tangent.tangent_mode {
                TangentMode::AutoClamped => "auto_clamped",
                TangentMode::Auto => "auto",
                TangentMode::Vector => "vector",
                TangentMode::Aligned => "aligned",
                TangentMode::Free => "free",
            };
            Some(KeyInfo {
                effective_locked,
                tick: key.tick,
                value: KeyValue::Curve(key.value, tangent_mode),
                interpolation,
            })
        }
        TrackKind::Discrete(t) => {
            let i = t.dense_index(id)?;
            Some(KeyInfo {
                effective_locked,
                tick: t.times()[i],
                value: KeyValue::Discrete(t.payloads()[i].0),
                interpolation: "constant",
            })
        }
        TrackKind::Quat(t) => {
            let i = t.dense_index(id)?;
            let interpolation = match t.interps()[i] {
                QuatInterp::Constant => "constant",
                QuatInterp::Slerp => "slerp",
                QuatInterp::Squad => "squad",
                QuatInterp::CubicHermite => "cubic_hermite",
            };
            Some(KeyInfo {
                effective_locked,
                tick: t.times()[i],
                value: KeyValue::Quat(t.quats()[i]),
                interpolation,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dopesheet::{
        DocId,
        model::TimelineDoc,
        view::{Viewport2D, YAxisMode},
    };

    #[test]
    fn graph_playback_reuses_rows_and_metrics_until_a_dependency_changes() {
        let mut doc = TimelineDoc::new(DocId(47));
        let group = doc.add_track(None, TrackKind::Group).unwrap();
        for _ in 0..100 {
            doc.add_track(Some(group), TrackKind::Group).unwrap();
        }
        let mut s = DopesheetSession::from_doc(
            doc,
            Viewport2D {
                mode: ViewMode::GraphEditor {
                    y_mode: YAxisMode::Raw,
                },
                ..Default::default()
            },
        )
        .unwrap();
        let mut cache = RowProjection::default();
        assert!(cache.refresh(&s).unwrap());
        s.toggle_playback();
        for _ in 0..32 {
            s.step_playback(0.016).unwrap();
            s.rebuild_snapshot().unwrap();
            assert!(!cache.refresh(&s).unwrap());
            assert_eq!(cache.metrics.total_rows, 101);
        }
        s.scroll_tracks(10.).unwrap();
        assert!(cache.refresh(&s).unwrap());
        s.view_mut().selection.tracks.push(group);
        assert!(cache.refresh(&s).unwrap());
        s.toggle_collapsed(group).unwrap();
        assert!(cache.refresh(&s).unwrap());
        assert_eq!(cache.metrics.total_rows, 1);
        s.view_mut().track_filter.name_query = "missing".into();
        assert!(cache.refresh(&s).unwrap());
        assert_eq!(cache.metrics.total_rows, 0);
    }
}
