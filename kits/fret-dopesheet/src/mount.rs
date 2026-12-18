//! Retained canvas credentials and read-only studio projections.

use crate::DopesheetSession;
use dopesheet::{
    InstanceId, Tick,
    curve::{Interpolation, QuatInterp, TangentMode},
    model::{TrackKind, preview::ResolvedCurveTrack},
    view::{ViewMode, VisibleTrackKind, VisibleTrackRow},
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
                mounted.tree_id() == tree.id() && mounted.tag(id) == Some(DOPESHEET_TAG.tag)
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
/// The optional selected_key record uses a Number for scalar keys, a Vec4 for quaternion
/// keys and an unsigned payload ID for discrete keys. Interpolation and tangent names
/// use lowercase snake case.
#[derive(Debug)]
pub struct DopesheetMount {
    store: StoreId,
    playhead_readout: PathId,
    playhead_tick: PathId,
    fps: PathId,
    playing: PathId,
    loop_enabled: PathId,
    zoom: PathId,
    view_mode: PathId,
    selection_count: PathId,
    can_undo: PathId,
    can_redo: PathId,
    tracks: PathId,
    selected_key: PathId,
    rows: Vec<VisibleTrackRow>,
    row_stamp: Option<(InstanceId, u64)>,
    inspector: Option<(Option<KeyInfo>, u64)>,
}

impl DopesheetMount {
    /// Intern the twelve read-only paths under the supplied namespace.
    pub fn new(store: &mut DataStore, namespace: &str) -> Self {
        let id = store.id();
        let mut path = |name| store.path(&format!("{namespace}.{name}"));
        Self {
            store: id,
            playhead_readout: path("playhead_readout"),
            playhead_tick: path("playhead_tick"),
            fps: path("fps"),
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
            row_stamp: None,
            inspector: None,
        }
    }

    /// Write only changed values. Returns false for unchanged state or an unrelated store.
    pub fn publish(&mut self, s: &DopesheetSession, store: &mut DataStore) -> bool {
        if store.id() != self.store {
            return false;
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
            changed |= write(store, path, value);
        }
        for (path, text) in [
            (self.view_mode, mode),
            (self.playhead_readout, s.readout().as_str()),
        ] {
            if store.get(path).and_then(UiValue::as_str) != Some(text) {
                changed |= store.set(path, text.into());
            }
        }
        // A host can overwrite a path between frames. Include its revision in each cache key.
        let rows = &s.snapshot().visible_rows;
        let instance = s.doc().instance_id();
        if self.row_stamp.is_none()
            || self.row_stamp != store.revision(self.tracks).map(|rev| (instance, rev))
            || self.rows != *rows
        {
            let values: Vec<_> = rows.iter().map(|r| track_record(s, r)).collect();
            let revision = publish_record(store, self.tracks, values.into(), &mut changed);
            self.rows.clone_from(rows);
            self.row_stamp = revision.map(|rev| (instance, rev));
        }
        let info = key_info(s);
        if self.inspector.is_none()
            || self.inspector
                != store
                    .revision(self.selected_key)
                    .map(|rev| (info.clone(), rev))
        {
            let value = info.as_ref().map_or(UiValue::Null, KeyInfo::record);
            let revision = publish_record(store, self.selected_key, value, &mut changed);
            self.inspector = revision.map(|rev| (info, rev));
        }
        changed
    }

    /// Publish and settle host controls. Reject the wrong store before touching paths or controls.
    pub fn flush(
        &mut self,
        s: &DopesheetSession,
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounted: &mut MountedBlueprint,
    ) -> Result<(), BlueprintError> {
        if self.store != store.id() || mounted.tree_id() != tree.id() {
            return Err(BlueprintError::new(
                Default::default(),
                "dopesheet mount owner mismatch",
            ));
        }
        self.publish(s, store);
        runtime.flush(tree, store, mounted)
    }
}

fn write(store: &mut DataStore, path: PathId, value: UiValue) -> bool {
    store.get(path) != Some(&value) && store.set(path, value)
}
// A rejected write must be retried even when the store revision stays unchanged.
fn publish_record(
    store: &mut DataStore,
    path: PathId,
    value: UiValue,
    changed: &mut bool,
) -> Option<u64> {
    if store.get(path) != Some(&value) {
        if !store.set(path, value) {
            return None;
        }
        *changed = true;
    }
    store.revision(path)
}

fn record<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(std::sync::Arc::new(
        fields
            .into_iter()
            .map(|(name, v)| (name.into(), v))
            .collect(),
    ))
}

fn track_record(s: &DopesheetSession, r: &VisibleTrackRow) -> UiValue {
    let id = r.track_id;
    let name = s
        .doc()
        .track(id)
        .map_or("", |t| t.properties().name.as_str());
    let kind = match r.kind {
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
        ("muted", r.muted.into()),
        ("locked", r.locked.into()),
        ("solo", r.solo.into()),
        ("expanded", (!r.collapsed).into()),
        ("selected", r.selected.into()),
        ("depth", UiValue::I64(r.depth as i64)),
    ])
}

#[derive(Debug, Clone, PartialEq)]
struct KeyInfo {
    tick: Tick,
    value: UiValue,
    interpolation: &'static str,
    tangent_mode: &'static str,
}

impl KeyInfo {
    fn record(&self) -> UiValue {
        record([
            ("tick", UiValue::I64(self.tick.as_i64())),
            ("value", self.value.clone()),
            ("interpolation", self.interpolation.into()),
            ("tangent_mode", self.tangent_mode.into()),
        ])
    }
}

fn key_info(s: &DopesheetSession) -> Option<KeyInfo> {
    let &[(track, id)] = s.selection().keys.as_slice() else {
        return None;
    };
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
                tick: key.tick,
                value: key.value.into(),
                interpolation,
                tangent_mode,
            })
        }
        TrackKind::Discrete(t) => {
            let i = t.dense_index(id)?;
            Some(KeyInfo {
                tick: t.times()[i],
                value: UiValue::U64(t.payloads()[i].0),
                interpolation: "constant",
                tangent_mode: "none",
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
                tick: t.times()[i],
                value: UiValue::Vec4(t.quats()[i].map(|v| v as f32)),
                interpolation,
                tangent_mode: "none",
            })
        }
        _ => None,
    }
}
