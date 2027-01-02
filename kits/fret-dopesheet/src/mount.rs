//! Retained canvas credentials and read-only studio projections.

use crate::DopesheetSession;
use dopesheet::{
    AutoKeyMode, InstanceId, RetimePivotMode, SessionId, Tick, TickRange, TrackId,
    curve::{Interpolation, QuatInterp, TangentMode},
    interaction::EditToolMode,
    model::{TrackKind, preview::ResolvedCurveTrack},
    studio::{
        ClipInspectorSnapshot, FieldValue, InspectorModel, KeyInspectorSnapshot,
        MarkerInspectorSnapshot, ToolbarState,
    },
    time::ruler::RulerMode,
    view::{CurveIsolationMode, SnapshotTextPool, ViewMode, VisibleTrackKind, VisibleTrackRow},
};
use fret_base::BaseRuntime;
use fret_core::{
    NodeId, OccupantId, PathId, PseudoState, UiTree, UiValue, semantics::SemanticsRole,
};
use fret_data::{
    BlueprintError, DataStore, patch::TagSpec, runtime::MountedBundle, schema::ProjectionSpec,
    store::StoreId,
};
use rustc_hash::FxHashMap;

/// Projected canvas extension for a single timeline pane.
pub const DOPESHEET_TAG: TagSpec = TagSpec::new("dopesheet", &[])
    .with_parts(&[])
    .with_control_metadata(
        &[],
        &[ProjectionSpec::new(
            None,
            SemanticsRole::Group,
            PseudoState::empty(),
            &[
                "data-dopesheet-mode",
                "data-dopesheet-tool",
                "data-dopesheet-playing",
                "data-dopesheet-selection",
            ],
        )],
    )
    .with_projected_contract("fret-dopesheet", 1);
/// Append to the host's tag registry before compiling and mounting a studio component.
pub const DOPESHEET_TAGS: &[TagSpec] = &[DOPESHEET_TAG];

/// Credential for a retained canvas. Rebind after reconciliation.
#[derive(Debug, Default, Clone, Copy)]
pub struct DopesheetPanes {
    canvas: Option<OccupantId>,
}

impl DopesheetPanes {
    /// Bind only a registered dopesheet node from the issuing tree.
    pub fn bind(tree: &UiTree, mounted: &MountedBundle, node: Option<NodeId>) -> Self {
        let canvas = node
            .filter(|&id| {
                mounted.tree_id() == tree.id()
                    && mounted.tag(id) == Some(DOPESHEET_TAG.tag)
                    && mounted
                        .registered_tags()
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
    // Core 20 backward-compatible paths.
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
    ruler_height: PathId,
    sheet_height: PathId,
    content_height: PathId,
    scroll_y: PathId,
    // Extended 0.7.0 studio paths backed by ToolbarState and InspectorModel.
    tool_mode: PathId,
    ruler_mode: PathId,
    speed: PathId,
    snap_enabled: PathId,
    retime_enabled: PathId,
    can_retime: PathId,
    loop_range: PathId,
    work_range: PathId,
    curve_isolation: PathId,
    ghost_curves_visible: PathId,
    selected_clip: PathId,
    selected_marker: PathId,
    selected_keys_count: PathId,
    selected_keys_mixed: PathId,
    // Extended 0.8.0 optional studio paths (dedicated paths so TrackProjection stays intact).
    pinned_rows_height: PathId,
    secondary_ruler_mode: PathId,
    auto_key_mode: PathId,
    retime_pivot_mode: PathId,
    can_submit_edit: PathId,
    pinned_rows: PathId,
    // Cached rows & O(1) track lookup indices.
    rows: Vec<CachedRow>,
    row_by_id: FxHashMap<Box<str>, TrackId>,
    row_index_by_track: FxHashMap<TrackId, usize>,
    labels: SnapshotTextPool,
    published: Option<(InstanceId, SessionId)>,
    rows_stamp: Option<(u64, u64, u64)>,
    row_revision: Option<u64>,
    // Cached structured projections so steady-state `publish_numeric` allocates 0 B.
    inspector: Option<(Option<KeyInfo>, u64)>,
    loop_range_cache: Option<(Option<TickRange>, u64)>,
    work_range_cache: Option<(Option<TickRange>, u64)>,
    selected_clip_cache: Option<(Option<ClipInspectorSnapshot>, u64)>,
    selected_marker_cache: Option<(Option<MarkerInspectorSnapshot>, u64)>,
    selected_keys_mixed_cache: Option<(Option<KeyInspectorSnapshot>, u64)>,
    pinned_rows_cache: Option<(Vec<TrackId>, u64)>,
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
            ruler_height: path("ruler_height_px"),
            sheet_height: path("sheet_height_px"),
            content_height: path("content_height_px"),
            scroll_y: path("scroll_y_px"),
            tool_mode: path("tool_mode"),
            ruler_mode: path("ruler_mode"),
            speed: path("speed"),
            snap_enabled: path("snap_enabled"),
            retime_enabled: path("retime_enabled"),
            can_retime: path("can_retime"),
            loop_range: path("loop_range"),
            work_range: path("work_range"),
            curve_isolation: path("curve_isolation"),
            ghost_curves_visible: path("ghost_curves_visible"),
            selected_clip: path("selected_clip"),
            selected_marker: path("selected_marker"),
            selected_keys_count: path("selected_keys_count"),
            selected_keys_mixed: path("selected_keys_mixed"),
            pinned_rows_height: path("pinned_rows_height_px"),
            secondary_ruler_mode: path("secondary_ruler_mode"),
            auto_key_mode: path("auto_key_mode"),
            retime_pivot_mode: path("retime_pivot_mode"),
            can_submit_edit: path("can_submit_edit"),
            pinned_rows: path("pinned_rows"),
            rows: Vec::new(),
            row_by_id: FxHashMap::default(),
            row_index_by_track: FxHashMap::default(),
            labels: SnapshotTextPool::default(),
            published: None,
            rows_stamp: None,
            row_revision: None,
            inspector: None,
            loop_range_cache: None,
            work_range_cache: None,
            selected_clip_cache: None,
            selected_marker_cache: None,
            selected_keys_mixed_cache: None,
            pinned_rows_cache: None,
        }
    }

    /// Resolve a header event against the current generation-qualified row cache in O(1).
    pub fn track_id(&self, id: &str) -> Option<TrackId> {
        self.row_by_id.get(id).copied()
    }

    /// Look up the visible row index for a published track in O(1).
    pub fn visible_row_index(&self, track: TrackId) -> Option<usize> {
        self.row_index_by_track.get(&track).copied()
    }

    /// Resolve a published header only in the document and pane that supplied it.
    pub fn track_id_for(&self, session: &DopesheetSession, id: &str) -> Option<TrackId> {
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

    /// Publish all fields after rebuilding the active pane's snapshot.
    /// A rejected path is named in the error and retried next time.
    pub fn try_publish(
        &mut self,
        s: &DopesheetSession,
        store: &mut DataStore,
    ) -> Result<bool, BlueprintError> {
        self.publish_inner(s, store, true)
    }

    /// Publish the rebuilt pane without changing `playhead_readout`.
    /// Call [Self::try_publish] when the visible text clock needs to catch up.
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
        let toolbar = ToolbarState::from_session(s.view());
        let mode = match toolbar.view_mode {
            ViewMode::GraphEditor { .. } => "curve",
            ViewMode::Split { .. } => "split",
            _ => "dopesheet",
        };
        let tool_mode = match toolbar.tool_mode {
            EditToolMode::Select => "select",
            EditToolMode::Trim => "trim",
            EditToolMode::Roll => "roll",
            EditToolMode::Ripple => "ripple",
            EditToolMode::Razor => "razor",
            EditToolMode::Slip => "slip",
            EditToolMode::Slide => "slide",
            _ => "select",
        };
        let ruler_mode = ruler_mode_name(s.viewport().ruler_mode);
        let secondary_ruler_mode = toolbar.secondary_ruler_mode.map_or("none", ruler_mode_name);
        let auto_key_mode = match toolbar.auto_key_mode {
            AutoKeyMode::Off => "off",
            AutoKeyMode::ReplaceOnly => "replace_only",
            AutoKeyMode::InsertOrReplace => "insert_or_replace",
            _ => "off",
        };
        let retime_pivot_mode = match toolbar.retime_pivot_mode {
            RetimePivotMode::OppositeEdge => "opposite_edge",
            RetimePivotMode::SelectionCenter => "selection_center",
            RetimePivotMode::Playhead => "playhead",
            RetimePivotMode::Custom(_) => "custom",
            _ => "opposite_edge",
        };
        let curve_isolation = match toolbar.curve_isolation {
            CurveIsolationMode::Off => "off",
            CurveIsolationMode::SoloPinned => "solo_pinned",
            CurveIsolationMode::DimUnpinned => "dim_unpinned",
            _ => "off",
        };
        let tick = s
            .playhead()
            .round_tick()
            .unwrap_or_else(|| s.playhead().floor_tick());
        let keys_count = s.selection().keys.len();
        let can_submit_edit = s.frame_edit_gate().can_submit();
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
            (self.loop_enabled, toolbar.loop_enabled.into()),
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
            (self.speed, s.playback().speed().into()),
            (self.snap_enabled, toolbar.snap_enabled.into()),
            (self.retime_enabled, toolbar.retime_cage_enabled.into()),
            (self.can_retime, (keys_count >= 2).into()),
            (
                self.ghost_curves_visible,
                (toolbar.has_ghost_curves && toolbar.ghost_curves_visible).into(),
            ),
            (self.selected_keys_count, UiValue::I64(keys_count as i64)),
            (self.can_submit_edit, can_submit_edit.into()),
        ] {
            changed |= write(store, path, value)?;
        }
        changed |= write_text(store, self.view_mode, mode)?;
        changed |= write_text(store, self.tool_mode, tool_mode)?;
        changed |= write_text(store, self.ruler_mode, ruler_mode)?;
        changed |= write_text(store, self.secondary_ruler_mode, secondary_ruler_mode)?;
        changed |= write_text(store, self.auto_key_mode, auto_key_mode)?;
        changed |= write_text(store, self.retime_pivot_mode, retime_pivot_mode)?;
        changed |= write_text(store, self.curve_isolation, curve_isolation)?;
        if readout {
            changed |= write_text(store, self.playhead_readout, s.readout().as_str())?;
        }
        changed |= publish_pinned_rows(
            store,
            self.pinned_rows,
            &mut self.pinned_rows_cache,
            s.pinned_rows(),
        )?;

        // Cached range & inspector records (0 B allocation when unchanged).
        let loop_range = s.playback().loop_range();
        changed |= publish_cached(
            store,
            self.loop_range,
            &mut self.loop_range_cache,
            loop_range,
            |r| Ok(range_record(r)),
        )?;
        let work_range = s.work_range();
        changed |= publish_cached(
            store,
            self.work_range,
            &mut self.work_range_cache,
            work_range,
            |r| Ok(range_record(r)),
        )?;

        changed |= self.publish_rows(s, store)?;

        let info = key_info(s);
        changed |= publish_cached(
            store,
            self.selected_key,
            &mut self.inspector,
            info,
            KeyInfo::record,
        )?;

        let clip_snap = (!s.selection().clips.is_empty())
            .then(|| InspectorModel::inspect_clips(s.doc(), &s.selection().clips));
        changed |= publish_cached(
            store,
            self.selected_clip,
            &mut self.selected_clip_cache,
            clip_snap,
            |c| Ok(clip_record(c)),
        )?;

        let marker_snap = (!s.selection().markers.is_empty())
            .then(|| InspectorModel::inspect_markers(s.doc(), &s.selection().markers));
        changed |= publish_cached(
            store,
            self.selected_marker,
            &mut self.selected_marker_cache,
            marker_snap,
            |m| Ok(marker_record(m)),
        )?;

        let keys_snap = (!s.selection().keys.is_empty())
            .then(|| InspectorModel::inspect_keys(s.doc(), &s.selection().keys));
        changed |= publish_cached(
            store,
            self.selected_keys_mixed,
            &mut self.selected_keys_mixed_cache,
            keys_snap,
            |k| Ok(keys_mixed_record(k)),
        )?;

        // Refresh cached store revisions after all sibling writes in this pass complete so
        // nested namespace paths sharing a base revision never false-miss on the next frame.
        if let Some(rev) = store.revision(self.tracks)
            && self.row_revision.is_some()
        {
            self.row_revision = Some(rev);
        }
        refresh_cache_rev(store, self.loop_range, &mut self.loop_range_cache);
        refresh_cache_rev(store, self.work_range, &mut self.work_range_cache);
        refresh_cache_rev(store, self.selected_key, &mut self.inspector);
        refresh_cache_rev(store, self.selected_clip, &mut self.selected_clip_cache);
        refresh_cache_rev(store, self.selected_marker, &mut self.selected_marker_cache);
        refresh_cache_rev(
            store,
            self.selected_keys_mixed,
            &mut self.selected_keys_mixed_cache,
        );
        if let (Some((_, rev)), Some(latest)) = (
            self.pinned_rows_cache.as_mut(),
            store.revision(self.pinned_rows),
        ) {
            *rev = latest;
        }

        Ok(changed)
    }

    fn publish_rows(
        &mut self,
        s: &DopesheetSession,
        store: &mut DataStore,
    ) -> Result<bool, BlueprintError> {
        let viewport = s.viewport();
        let eff_ruler = viewport.effective_ruler_height_px();
        let (top, bottom) = viewport
            .pane_y_ranges()
            .dopesheet
            .unwrap_or((eff_ruler, viewport.canvas_px.1.max(eff_ruler)));
        let snapshot = s.snapshot();
        let mut changed = false;
        for (path, px) in [
            (self.ruler_height, top),
            (self.sheet_height, bottom - top),
            (self.content_height, snapshot.row_metrics.content_height_px),
            (self.scroll_y, viewport.scroll_y_px),
            (self.pinned_rows_height, snapshot.pinned_rows_height_px),
        ] {
            changed |= write(store, path, f64::from(px).into())?;
        }
        let owner = (s.doc().instance_id(), s.active_pane());
        let rev = snapshot.layer_revisions;
        let stamp = (rev.snapshot_id, rev.rows, rev.selection);
        if self.published == Some(owner)
            && self.rows_stamp == Some(stamp)
            && self.row_revision.is_some()
            && self.row_revision == store.revision(self.tracks)
        {
            return Ok(changed);
        }
        self.published = None;
        let rows = &snapshot.visible_rows;
        if self
            .rows_stamp
            .is_none_or(|(id, rows, _)| (id, rows) != (rev.snapshot_id, rev.rows))
        {
            self.labels.pack(s.doc(), snapshot);
        }
        let mut dirty = self.row_revision.is_none()
            || self.row_revision != store.revision(self.tracks)
            || self.rows.len() != rows.len();
        self.rows.truncate(rows.len());
        for (i, row) in rows.iter().enumerate() {
            let name = self.labels.row_name(i).unwrap_or_default();
            let fields = RowFields::new(row, snapshot.interaction.is_row_selected(i));
            if let Some(old) = self.rows.get(i)
                && old.fields == fields
                && old
                    .value
                    .as_object()
                    .and_then(|v| v.get("name"))
                    .and_then(UiValue::as_str)
                    == Some(name)
            {
                continue;
            }
            let cached = CachedRow {
                id_key: format!("{}:{}", fields.id.index(), fields.id.generation())
                    .into_boxed_str(),
                value: fields.record(name),
                fields,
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
            self.row_by_id.clear();
            self.row_index_by_track.clear();
            for (idx, row) in self.rows.iter().enumerate() {
                self.row_by_id.insert(row.id_key.clone(), row.fields.id);
                self.row_index_by_track.insert(row.fields.id, idx);
            }
            let values: Vec<_> = self.rows.iter().map(|r| r.value.clone()).collect();
            changed |= write(store, self.tracks, values.into())?;
            self.row_revision = store.revision(self.tracks);
        }
        self.published = Some(owner);
        self.rows_stamp = Some(stamp);
        Ok(changed)
    }

    /// Publish and settle host controls. Reject the wrong store before touching paths or controls.
    pub fn flush(
        &mut self,
        s: &DopesheetSession,
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounted: &mut MountedBundle,
    ) -> Result<bool, BlueprintError> {
        runtime.check_owner(tree, store)?;
        if self.store != store.id()
            || mounted.tree_id() != tree.id()
            || mounted.check_owner_identity(tree, store).is_err()
            || tree.kind(mounted.root()).is_none()
        {
            return Err(owner_error());
        }
        let changed = self.try_publish(s, store)?;
        runtime.flush(tree, store, mounted)?;
        Ok(changed)
    }
}

fn ruler_mode_name(mode: RulerMode) -> &'static str {
    match mode {
        RulerMode::Seconds => "seconds",
        RulerMode::Frames => "frames",
        RulerMode::Smpte { drop_frame: false } => "smpte",
        RulerMode::Smpte { drop_frame: true } => "smpte_drop",
        RulerMode::Musical => "musical",
    }
}

fn publish_pinned_rows(
    store: &mut DataStore,
    path: PathId,
    cache: &mut Option<(Vec<TrackId>, u64)>,
    pinned: &[TrackId],
) -> Result<bool, BlueprintError> {
    if let Some((cached, rev)) = cache.as_ref()
        && store.revision(path) == Some(*rev)
        && cached.as_slice() == pinned
    {
        return Ok(false);
    }
    let values: Vec<UiValue> = pinned
        .iter()
        .map(|id| format!("{}:{}", id.index(), id.generation()).into())
        .collect();
    let changed = write(store, path, values.into())?;
    if let Some(rev) = store.revision(path) {
        if let Some((cached, cached_rev)) = cache.as_mut() {
            cached.clear();
            cached.extend_from_slice(pinned);
            *cached_rev = rev;
        } else {
            *cache = Some((pinned.to_vec(), rev));
        }
    } else {
        *cache = None;
    }
    Ok(changed)
}

fn refresh_cache_rev<T>(store: &DataStore, path: PathId, cache: &mut Option<(Option<T>, u64)>) {
    if let (Some((_, rev)), Some(latest)) = (cache.as_mut(), store.revision(path)) {
        *rev = latest;
    }
}

fn publish_cached<T: PartialEq>(
    store: &mut DataStore,
    path: PathId,
    cache: &mut Option<(Option<T>, u64)>,
    next: Option<T>,
    encode: impl FnOnce(&T) -> Result<UiValue, BlueprintError>,
) -> Result<bool, BlueprintError> {
    if let Some((cached, rev)) = cache.as_ref()
        && store.revision(path) == Some(*rev)
        && *cached == next
    {
        return Ok(false);
    }
    let value = match next.as_ref() {
        Some(item) => encode(item)?,
        None => UiValue::Null,
    };
    let changed = write(store, path, value)?;
    *cache = store.revision(path).map(|rev| (next, rev));
    Ok(changed)
}

fn range_record(r: &TickRange) -> UiValue {
    record([
        ("start", UiValue::I64(r.start().as_i64())),
        ("end", UiValue::I64(r.end().as_i64())),
        ("duration", UiValue::I64(r.duration().as_i64())),
    ])
}

fn field_tick(v: FieldValue<Tick>) -> UiValue {
    match v {
        FieldValue::Uniform(t) => UiValue::I64(t.as_i64()),
        FieldValue::Empty | FieldValue::Mixed => UiValue::Null,
    }
}

fn clip_record(c: &ClipInspectorSnapshot) -> UiValue {
    record([
        ("count", UiValue::I64(c.count as i64)),
        ("editable_count", UiValue::I64(c.editable_count as i64)),
        ("start", field_tick(c.start)),
        ("start_mixed", c.start.is_mixed().into()),
        ("duration", field_tick(c.duration)),
        ("duration_mixed", c.duration.is_mixed().into()),
        ("source_in", field_tick(c.source_in)),
        ("fade_in", field_tick(c.fade_in)),
        ("fade_out", field_tick(c.fade_out)),
        ("has_curve_warp", c.has_curve_warp.into()),
        ("has_media_bounds", c.has_media_bounds.into()),
    ])
}

fn marker_record(m: &MarkerInspectorSnapshot) -> UiValue {
    record([
        ("count", UiValue::I64(m.count as i64)),
        ("editable_count", UiValue::I64(m.editable_count as i64)),
        ("start", field_tick(m.start)),
        ("start_mixed", m.start.is_mixed().into()),
        ("duration", field_tick(m.duration)),
        ("duration_mixed", m.duration.is_mixed().into()),
        ("is_range", m.is_range.into()),
    ])
}

fn keys_mixed_record(k: &KeyInspectorSnapshot) -> UiValue {
    record([
        ("count", UiValue::I64(k.count as i64)),
        ("editable_count", UiValue::I64(k.editable_count as i64)),
        ("curve_key_count", UiValue::I64(k.curve_key_count as i64)),
        ("tick_mixed", k.tick.is_mixed().into()),
        ("value_mixed", k.value.is_mixed().into()),
        ("interpolation_mixed", k.interpolation.is_mixed().into()),
        ("tangent_mode_mixed", k.tangent_mode.is_mixed().into()),
        ("key_type_mixed", k.key_type.is_mixed().into()),
        ("weighted_mixed", k.weighted.is_mixed().into()),
    ])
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

#[derive(Debug)]
struct CachedRow {
    id_key: Box<str>,
    fields: RowFields,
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
    fn new(r: &VisibleTrackRow, selected: bool) -> Self {
        Self {
            id: r.track_id,
            kind: r.kind,
            depth: r.depth,
            muted: r.muted,
            locked: r.locked,
            effective_locked: r.effective_locked,
            top: r.content_y_px,
            height: r.height_px,
            solo: r.solo,
            collapsed: r.collapsed,
            selected,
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
        let mut store = DataStore::new();
        let mut mount = DopesheetMount::new(&mut store, "ds");
        s.rebuild_snapshot().unwrap();
        mount.try_publish(&s, &mut store).unwrap();
        let rows = store.revision(mount.tracks);
        s.toggle_playback();
        for _ in 0..32 {
            s.step_playback(0.016).unwrap();
            s.rebuild_snapshot().unwrap();
            mount.publish_numeric(&s, &mut store).unwrap();
            assert_eq!(store.revision(mount.tracks), rows);
            assert_eq!(s.snapshot().row_metrics.total_rows, 101);
        }
        s.scroll_tracks(10.).unwrap();
        assert!(s.update_snapshot().unwrap().0.rows);
        s.view_mut().selection.tracks.push(group);
        let layers = s.update_snapshot().unwrap().0;
        assert!(layers.selection && !layers.rows);
        mount.publish_numeric(&s, &mut store).unwrap();
        assert_ne!(store.revision(mount.tracks), rows);
        s.toggle_collapsed(group).unwrap();
        assert_eq!(s.rebuild_snapshot().unwrap().row_metrics.total_rows, 1);
        s.view_mut().track_filter.name_query = "missing".into();
        assert_eq!(s.rebuild_snapshot().unwrap().row_metrics.total_rows, 0);
    }
}
