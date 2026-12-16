use fret_canvas::{
    BezierCurve, CurveSnapshot, EditTransaction, GradientInterpolation, GradientRamp,
    GradientSnapshot,
};
use fret_core::UiValue;
use fret_data::{
    FieldKind, UiReflect, UiSchema, fret_schema,
    reflect::{KeyframeAddress, SmolStr, map_entry_path},
};
use fret_inspector::{
    DocumentEdit as PropertyEdit, DocumentEditSink, DocumentId, EditHistory, EditValue,
    HistoryEntry, HistorySink, InspectorTargets, MergeMode, ReflectedSink, TargetEdit, TargetId,
    TargetRef, TransactionSink,
};
use fret_render::Color;

use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use super::{HistoryDirection, Result};

mod hierarchy;
pub(super) use hierarchy::{Destination, RowChange};

pub(super) const GROUPS: usize = 1_000;
pub(super) const GROUP_SIZE: usize = 10;
pub(super) const DOCUMENT: DocumentId = DocumentId(1);
pub(super) const SIZE: &str = "editor.object.size";
pub(super) const POSITION: &str = "editor.object.position";
pub(super) const OFFSET: &str = "editor.object.offset";
pub(super) const ROTATION: &str = "editor.object.rotation";
pub(super) const TINT: &str = "editor.object.tint";
pub(super) const NOTE: &str = "editor.object.note";
pub(super) const LOD_DISTANCES: &str = "editor.object.lod_distances";
pub(super) const METADATA: &str = "editor.object.metadata";
pub(super) const DRAW_DIAMETER: &str = "editor.object.draw_diameter";
pub(super) const MESH: &str = "editor.preview.mesh";
pub(super) const SOURCE_MESH: &str = "editor.preview.source_mesh";
pub(super) const PREVIEW_OBJECT: TargetId = TargetId(u64::MAX);

const NAME: &str = "editor.object.name";
const VISIBLE: &str = "editor.object.visible";
pub(super) const SCENE_SCHEMA: &str = "Scene Object";
const SIZE_LIMITS: [f64; 2] = [0.25, 2.0];
pub(super) const SIZE_SOFT_LIMITS: [f64; 2] = [0.4, 1.85];
const PLAYHEAD: KeyframeAddress = KeyframeAddress(0);

pub(super) enum DocumentEdit {
    Property(PropertyEdit),
    Structure(hierarchy::Structure),
    Curve(EditTransaction<CurveSnapshot>),
    Gradient(EditTransaction<GradientSnapshot>),
}

impl From<PropertyEdit> for DocumentEdit {
    fn from(edit: PropertyEdit) -> Self {
        Self::Property(edit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SaveTicket {
    document: DocumentId,
    request_id: u64,
    revision: u64,
}

// The synchronous history save point cannot name an older state captured by an async save.
pub(super) struct DocumentHistory {
    document: DocumentId,
    entries: EditHistory<DocumentEdit>,
    saved_revision: Option<u64>,
    in_flight_save: Option<SaveTicket>,
    last_save_id: u64,
}

impl DocumentHistory {
    pub fn undo_len(&self) -> usize {
        self.entries.undo_len()
    }

    pub fn redo_len(&self) -> usize {
        self.entries.redo_len()
    }

    pub fn undo_entry(&self) -> Option<&HistoryEntry<DocumentEdit>> {
        self.entries.undo_entry()
    }

    pub fn redo_entry(&self) -> Option<&HistoryEntry<DocumentEdit>> {
        self.entries.redo_entry()
    }

    #[cfg(test)]
    pub fn cursor(&self) -> usize {
        self.entries.cursor()
    }

    pub fn is_dirty(&self) -> bool {
        Some(self.entries.revision()) != self.saved_revision
    }

    pub fn begin_save(&mut self) -> Option<SaveTicket> {
        if self.in_flight_save.is_some() {
            return None;
        }
        self.last_save_id = self.last_save_id.checked_add(1)?;
        self.in_flight_save = Some(SaveTicket {
            document: self.document,
            request_id: self.last_save_id,
            revision: self.entries.revision(),
        });
        self.in_flight_save
    }

    pub fn finish_save(&mut self, ticket: SaveTicket, succeeded: bool) {
        if self.in_flight_save == Some(ticket) {
            self.in_flight_save = None;
            if succeeded {
                self.saved_revision = Some(ticket.revision);
            }
        }
    }
}

pub(super) struct Document {
    pub title: &'static str,
    pub assets: Vec<AssetUse>,
    pub targets: Targets,
    pub history: DocumentHistory,
    pub revision: u64,
    pub changes: Vec<RowChange>,
    pub curve: BezierCurve,
    pub curve_revision: u64,
    pub gradient: GradientRamp,
    pub gradient_revision: u64,
    pub selection: Vec<TargetId>,
    pub selection_revision: u64,
    pub expansion: Vec<Option<bool>>,
    pub outliner_scroll: Option<[f32; 2]>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new(DOCUMENT, "Observatory")
    }
}

impl Document {
    pub fn new(id: DocumentId, title: &'static str) -> Self {
        Self {
            title,
            assets: vec![
                AssetUse::new("Environment", "sky", "Texture"),
                AssetUse::new("Lens coating", "optics", "Material"),
                AssetUse::new("Mount", "stage", "Mesh"),
                AssetUse::new("Guide camera", "guide-camera", "Mesh"),
                AssetUse::new("Calibration map", "optics", "Texture"),
            ],
            targets: Targets::scene(id),
            history: DocumentHistory {
                document: id,
                entries: EditHistory::default(),
                saved_revision: Some(0),
                in_flight_save: None,
                last_save_id: 0,
            },
            revision: 0,
            changes: Vec::new(),
            curve: initial_curve(),
            curve_revision: 0,
            gradient: initial_gradient(),
            gradient_revision: 0,
            selection: vec![TargetId(0)],
            selection_revision: 0,
            expansion: Vec::new(),
            outliner_scroll: None,
        }
    }
}

impl Document {
    pub fn edit<T>(&mut self, apply: impl FnOnce(&mut DocumentEditSink<'_>) -> T) -> T {
        self.edit_targets(|targets, history| {
            apply(&mut HistorySink::new(history, &mut ReflectedSink(targets)))
        })
    }

    // Inspector sessions own their transaction sinks. Publish their version at the same
    // boundary as a direct edit, before the next panel can read the document.
    pub fn edit_targets<T>(
        &mut self,
        apply: impl FnOnce(&mut Targets, &mut EditHistory<DocumentEdit>) -> T,
    ) -> T {
        let result = apply(&mut self.targets, &mut self.history.entries);
        if self.revision != self.history.entries.version()
            && let Some([DocumentEdit::Property(edit)]) =
                self.history.undo_entry().map(HistoryEntry::commands)
        {
            self.targets.record_property(edit, &mut self.changes);
        }
        self.revision = self.history.entries.version();
        result
    }

    pub fn commit_curve(&mut self, edit: EditTransaction<CurveSnapshot>) -> bool {
        if self.curve.active_gesture().is_some() {
            return false;
        }
        if self.curve.matches_snapshot(&edit.after) {
            return true;
        }
        if !self.curve.replay_transaction(&edit) {
            return false;
        }
        self.record("Edit curve", DocumentEdit::Curve(edit));
        self.curve_revision = self.revision;
        true
    }

    pub fn commit_gradient(&mut self, edit: EditTransaction<GradientSnapshot>) -> bool {
        if self.gradient.snapshot() != edit.before {
            return false;
        }
        self.gradient.restore(&edit.after);
        self.record("Edit gradient", DocumentEdit::Gradient(edit));
        self.gradient_revision = self.revision;
        true
    }

    fn record(&mut self, label: &str, edit: DocumentEdit) {
        self.history
            .entries
            .push_with(label, [edit], MergeMode::Disable, true);
        self.revision = self.history.entries.version();
    }

    pub fn toggle_visibility(&mut self, index: usize) -> Result<bool> {
        self.toggle_targets(&[TargetId(index as u64)])
    }

    pub fn live(&self, target: TargetId) -> bool {
        usize::try_from(target.0)
            .ok()
            .and_then(|idx| self.targets.objects.get(idx))
            .is_some_and(|obj| obj.alive)
    }

    pub fn toggle_targets(&mut self, targets: &[TargetId]) -> Result<bool> {
        if targets.is_empty() || !targets.iter().all(|&id| self.live(id)) {
            return Ok(false);
        }
        let changes = targets
            .iter()
            .map(|&target| {
                let visible = self.targets.objects[target.0 as usize].visible;
                TargetEdit {
                    target: TargetRef {
                        document: self.targets.document,
                        target,
                    },
                    before: EditValue::Field(visible.into()),
                    after: EditValue::Field((!visible).into()),
                }
            })
            .collect();
        self.edit(|sink| {
            sink.apply(PropertyEdit {
                label: "Toggle visibility".into(),
                path: VISIBLE.into(),
                changes,
            })
        })
        .map_err(|issue| issue.message.to_string())?;
        Ok(true)
    }

    pub fn replay(&mut self, direction: HistoryDirection) -> Result<bool> {
        let Self {
            targets,
            history,
            curve,
            changes,
            curve_revision,
            gradient,
            gradient_revision,
            ..
        } = self;
        let next = history.entries.version() + 1;
        let redo = matches!(direction, HistoryDirection::Redo);
        let apply = |edits: &[DocumentEdit]| -> Result<()> {
            match edits {
                [DocumentEdit::Structure(edit)] => {
                    targets.apply_structure(edit, redo)?;
                    targets.record_structure(edit, redo, changes);
                    Ok(())
                }
                [DocumentEdit::Gradient(edit)] => {
                    let (from, to) = if redo {
                        (&edit.before, &edit.after)
                    } else {
                        (&edit.after, &edit.before)
                    };
                    if gradient.snapshot() != *from {
                        return Err("Stale gradient edit".into());
                    }
                    gradient.restore(to);
                    *gradient_revision = next;
                    Ok(())
                }
                [DocumentEdit::Curve(edit)] => {
                    let (from, to) = if redo {
                        (&edit.before, &edit.after)
                    } else {
                        (&edit.after, &edit.before)
                    };
                    if !curve.matches_snapshot(from) {
                        return Err("Stale curve edit".into());
                    }
                    curve.restore(to);
                    *curve_revision = next;
                    Ok(())
                }
                [DocumentEdit::Property(edit)] => {
                    let replay = match direction {
                        HistoryDirection::Undo => edit.reversed(),
                        HistoryDirection::Redo => edit.clone(),
                    };
                    ReflectedSink(targets)
                        .apply(replay)
                        .map_err(|issue| issue.message.to_string())?;
                    targets.record_property(edit, changes);
                    Ok(())
                }
                _ => Err("Invalid editor history entry".into()),
            }
        };
        let changed = match direction {
            HistoryDirection::Undo => history.entries.try_undo(apply),
            HistoryDirection::Redo => history.entries.try_redo(apply),
        }?;
        self.revision = history.entries.version();
        Ok(changed)
    }
}

pub(super) fn initial_gradient() -> GradientRamp {
    // The initial gradient is editable document content. The skin supplies the chrome.
    let mut gradient = GradientRamp::new(
        Color::from_srgb8(51, 91, 179, 255),
        Color::from_srgb8(250, 184, 94, 255),
    )
    .expect("valid ramp colors");
    let stop = gradient.add_stop(0.46).expect("finite stop offset");
    gradient.set_color(stop, Color::from_srgb8(180, 91, 151, 255));
    gradient.set_interpolation(GradientInterpolation::Oklab);

    gradient
}

fn initial_curve() -> BezierCurve {
    use fret_canvas::{TangentMode, TangentSide};

    let mut curve = BezierCurve::new(0.0..=1.0, 0.0..=1.0).expect("valid curve ranges");
    let start = curve.add_key([0.0, 0.12]).expect("unique key");
    curve.add_key([0.48, 0.60]).expect("unique key");
    let end = curve.add_key([1.0, 0.88]).expect("unique key");
    curve.set_tangent_mode(start, TangentMode::Broken);
    curve.drag_tangent(start, TangentSide::Out, [0.19, 0.0]);
    curve.set_tangent_mode(end, TangentMode::Broken);
    curve.drag_tangent(end, TangentSide::In, [-0.17, 0.0]);

    curve
}

pub(super) struct Targets {
    pub document: DocumentId,
    pub roots: Vec<usize>,
    pub objects: Vec<SceneObject>,
    pub preview: PreviewObject,
}

impl InspectorTargets for Targets {
    fn resolve(&self, id: TargetRef) -> Option<&dyn UiReflect> {
        if id.document != self.document {
            return None;
        }
        if id.target == PREVIEW_OBJECT {
            return Some(&self.preview);
        }
        let object = self.objects.get(usize::try_from(id.target.0).ok()?)?;
        object.alive.then_some(object)
    }

    fn resolve_mut(&mut self, id: TargetRef) -> Option<&mut dyn UiReflect> {
        if id.document != self.document {
            return None;
        }
        if id.target == PREVIEW_OBJECT {
            return Some(&mut self.preview);
        }
        let object = self.objects.get_mut(usize::try_from(id.target.0).ok()?)?;
        object.alive.then_some(object)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SceneObject {
    pub id: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub locked: bool,
    pub layer: u8,
    pub position: [f32; 3],
    pub size: f64,
    pub visible: bool,
    pub tint: Color,
    pub tint_revision: u64,
    pub name: String,
    pub alive: bool,
    offset: [f32; 2],
    pub rotation: [f32; 4],
    prefab_size: f64,
    size_override: Option<f64>,
    keyframes: BTreeMap<(&'static str, u64), UiValue>,
    note: UiValue,
    lod_distances: Arc<[UiValue]>,
    metadata: Arc<BTreeMap<SmolStr, UiValue>>,
}

impl SceneObject {
    pub fn new(id: usize) -> Self {
        const NAMES: [&str; GROUP_SIZE - 1] = [
            "Relay",
            "Sensor",
            "Power Cell",
            "Beacon",
            "Habitat",
            "Terminal",
            "Antenna",
            "Service Module",
            "Probe",
        ];
        static LOD_DEFAULTS: OnceLock<Arc<[UiValue]>> = OnceLock::new();
        static METADATA_DEFAULTS: OnceLock<Arc<BTreeMap<SmolStr, UiValue>>> = OnceLock::new();
        let slot = id % GROUP_SIZE;
        let size = if slot == 0 {
            1.4
        } else {
            0.55 + ((slot + id / GROUP_SIZE) % 5) as f64 * 0.09
        };
        let rotation = [0.0, 0.0, 0.0, 1.0];
        let position = [0.0, if slot == 0 { 0.2 } else { 0.0 }, 0.0];
        let mut keyframes = BTreeMap::new();
        if id == 0 {
            keyframes.insert((POSITION, 24), UiValue::Vec3(position));
            keyframes.insert((ROTATION, PLAYHEAD.0), UiValue::Vec4(rotation));
        }
        Self {
            id,
            parent: None,
            children: Vec::new(),
            locked: false,
            layer: 1,
            position,
            size,
            visible: true,
            tint: if slot.is_multiple_of(2) {
                Color::from_srgb8(213, 73, 71, 255)
            } else {
                Color::from_srgb8(77, 125, 239, 255)
            },
            tint_revision: 0,
            name: if slot == 0 {
                format!("Sector {:04}", id / GROUP_SIZE + 1)
            } else {
                NAMES[slot - 1].to_owned()
            },
            alive: true,
            offset: [0.0; 2],
            rotation,
            prefab_size: if slot == 0 { 1.25 } else { size },
            size_override: (slot == 0).then_some(size),
            keyframes,
            note: UiValue::Null,
            lod_distances: Arc::clone(
                LOD_DEFAULTS.get_or_init(|| [12.0.into(), 32.0.into()].into()),
            ),
            metadata: Arc::clone(
                METADATA_DEFAULTS.get_or_init(|| {
                    Arc::new(BTreeMap::from([("variant".into(), "Default".into())]))
                }),
            ),
        }
    }
}

impl UiReflect for SceneObject {
    fn schema(&self) -> Cow<'static, UiSchema> {
        static SCHEMA: OnceLock<UiSchema> = OnceLock::new();
        Cow::Borrowed(SCHEMA.get_or_init(|| {
            fret_schema!(SCENE_SCHEMA;
                "editor.object.name" => "Name", FieldKind::String, category = "Object", read_only = true;
                "editor.object.note" => "Note", FieldKind::Optional(Box::new(FieldKind::String)), category = "Object";
                "editor.object.position" => "Position", FieldKind::Vec3 {
                    drag_speed: 0.012,
                }, category = "Transform";
                "editor.object.rotation" => "Rotation", FieldKind::Vec4 {
                    drag_speed: 0.01,
                }, category = "Transform";
                "editor.object.size" => "Size", FieldKind::Float {
                    min: Some(SIZE_LIMITS[0]), max: Some(SIZE_LIMITS[1]), drag_speed: 0.009,
                }, category = "Transform";
                "editor.object.draw_diameter" => "Diameter", FieldKind::Float {
                    min: None, max: None, drag_speed: 0.01,
                }, category = "Transform", read_only = true;
                "editor.object.visible" => "Visible", FieldKind::Bool, category = "Rendering";
                "editor.object.tint" => "Tint", FieldKind::Color, category = "Rendering";
                "editor.object.offset" => "UV offset", FieldKind::Vec2 {
                    drag_speed: 0.01,
                }, category = "Rendering";
                "editor.object.lod_distances" => "LOD distances", FieldKind::List(Box::new(FieldKind::Float {
                    min: Some(0.0), max: None, drag_speed: 0.1,
                })), category = "Data";
                "editor.object.metadata" => "Metadata", FieldKind::Map {
                    key: Box::new(FieldKind::String), value: Box::new(FieldKind::String),
                }, category = "Data";
            )
        }))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        Some(match path {
            NAME => self.name.as_str().into(),
            NOTE => self.note.clone(),
            POSITION => UiValue::Vec3(self.position),
            ROTATION => UiValue::Vec4(self.rotation),
            OFFSET => UiValue::Vec2(self.offset),
            SIZE => UiValue::F64(self.size),
            DRAW_DIAMETER => UiValue::F64(self.size * 2.0),
            VISIBLE => UiValue::Bool(self.visible),
            TINT => UiValue::Color(self.tint),
            LOD_DISTANCES => UiValue::List(Arc::clone(&self.lod_distances)),
            METADATA => UiValue::Object(Arc::clone(&self.metadata)),
            _ => {
                if let Some(index) = lod_index(path) {
                    return self.lod_distances.get(index).cloned();
                }
                return self
                    .metadata
                    .iter()
                    .find(|(key, _)| map_entry_path(METADATA, key) == path)
                    .map(|(_, value)| value.clone());
            }
        })
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        match (path, value) {
            (POSITION, UiValue::Vec3(value)) if value.iter().all(|axis| axis.is_finite()) => {
                self.position = value;
            }
            (ROTATION, UiValue::Vec4(value)) if value.iter().all(|axis| axis.is_finite()) => {
                self.rotation = value;
            }
            (OFFSET, UiValue::Vec2(value)) if value.iter().all(|axis| axis.is_finite()) => {
                self.offset = value;
            }
            (SIZE, value @ UiValue::F64(_)) => return self.set_field_override(SIZE, Some(value)),
            (VISIBLE, UiValue::Bool(value)) => self.visible = value,
            (TINT, UiValue::Color(value)) if value.to_array().iter().all(|v| v.is_finite()) => {
                if self.tint != value {
                    self.tint = value;
                    self.tint_revision += 1;
                }
            }
            (NOTE, value @ (UiValue::Null | UiValue::Str(_))) => self.note = value,
            (LOD_DISTANCES, UiValue::List(values)) if values.iter().all(valid_distance) => {
                self.lod_distances = values;
            }
            (METADATA, UiValue::Object(values))
                if values.values().all(|v| v.as_str().is_some()) =>
            {
                self.metadata = values;
            }
            (path, value) if valid_distance(&value) => {
                let Some(index) = lod_index(path).filter(|&index| index < self.lod_distances.len())
                else {
                    return false;
                };
                Arc::make_mut(&mut self.lod_distances)[index] = value;
            }
            (path, value @ UiValue::Str(_)) => {
                let Some(key) = self
                    .metadata
                    .keys()
                    .find(|key| map_entry_path(METADATA, key) == path)
                    .cloned()
                else {
                    return false;
                };
                Arc::make_mut(&mut self.metadata).insert(key, value);
            }
            _ => return false,
        }
        true
    }

    fn read_only_reason(&self, path: &str) -> Option<SmolStr> {
        (path == DRAW_DIAMETER).then(|| "Driven by Size".into())
    }

    fn field_override(&self, path: &str) -> Option<Option<UiValue>> {
        (path == SIZE).then(|| self.size_override.map(UiValue::F64))
    }

    fn set_field_override(&mut self, path: &str, value: Option<UiValue>) -> bool {
        if path != SIZE {
            return false;
        }
        self.size_override = match value {
            None => None,
            Some(UiValue::F64(value)) if value.is_finite() => {
                Some(value.clamp(SIZE_LIMITS[0], SIZE_LIMITS[1]))
            }
            _ => return false,
        };
        self.size = self.size_override.unwrap_or(self.prefab_size);
        true
    }

    fn field_keyframe_address(&self, path: &str) -> Option<KeyframeAddress> {
        keyframe_field(path).map(|_| PLAYHEAD)
    }

    fn field_keyframe_at(&self, path: &str, address: KeyframeAddress) -> Option<Option<UiValue>> {
        let path = keyframe_field(path)?;
        Some(self.keyframes.get(&(path, address.0)).cloned())
    }

    fn field_is_animated(&self, path: &str) -> bool {
        self.keyframes.keys().any(|(field, _)| *field == path)
    }

    fn set_field_keyframe_at(
        &mut self,
        path: &str,
        address: KeyframeAddress,
        value: Option<UiValue>,
    ) -> bool {
        let Some(path) = keyframe_field(path) else {
            return false;
        };
        let key = (path, address.0);
        if let Some(value) = value {
            self.keyframes.insert(key, value);
        } else {
            self.keyframes.remove(&key);
        }
        true
    }
}

fn keyframe_field(path: &str) -> Option<&'static str> {
    [SIZE, POSITION, ROTATION]
        .into_iter()
        .find(|field| *field == path)
}

fn lod_index(path: &str) -> Option<usize> {
    path.strip_prefix(LOD_DISTANCES)?
        .strip_prefix('[')?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn valid_distance(value: &UiValue) -> bool {
    matches!(value, UiValue::F64(distance) if distance.is_finite() && *distance >= 0.0)
}

#[derive(Default)]
pub(super) struct PreviewObject {
    pub mesh: String,
    pub mesh_revision: u64,
}

impl UiReflect for PreviewObject {
    fn schema(&self) -> Cow<'static, UiSchema> {
        static SCHEMA: OnceLock<UiSchema> = OnceLock::new();
        Cow::Borrowed(SCHEMA.get_or_init(|| {
            fret_schema!("Preview";
                "editor.preview.mesh" => "Preview Mesh", FieldKind::Asset { types: vec!["Mesh".into()] };
                "editor.preview.source_mesh" => "Source Mesh", FieldKind::Asset { types: vec!["Mesh".into()] }, read_only = true;
            )
        }))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        match path {
            MESH => Some(self.mesh.as_str().into()),
            SOURCE_MESH => Some("Built-in".into()),
            _ => None,
        }
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        let Some(mesh) = value.as_str().filter(|_| path == MESH) else {
            return false;
        };
        self.mesh = mesh.to_owned();
        self.mesh_revision += 1;
        true
    }
}

/// The scene edits the active document. Pinned panels always resolve by identity.
pub(super) struct DocumentStore {
    active: Document,
    others: BTreeMap<DocumentId, Document>,
}

impl DocumentStore {
    pub fn new(active: Document) -> Self {
        let mut rig = Document::new(DocumentId(2), "Orbital Rig");
        rig.targets.objects[0].name = "Orbital Rig".into();
        rig.targets.objects[0].position[0] = 2.5;
        Self {
            active,
            others: BTreeMap::from([(rig.targets.document, rig)]),
        }
    }

    pub fn get(&self, id: DocumentId) -> Option<&Document> {
        if id == self.active.targets.document {
            Some(&self.active)
        } else {
            self.others.get(&id)
        }
    }

    pub fn get_mut(&mut self, id: DocumentId) -> Option<&mut Document> {
        if id == self.active.targets.document {
            Some(&mut self.active)
        } else {
            self.others.get_mut(&id)
        }
    }

    pub fn activate(&mut self, id: DocumentId) -> Result<()> {
        if id != self.active.targets.document {
            let next = self.others.remove(&id).ok_or("Unknown document")?;
            let old = std::mem::replace(&mut self.active, next);
            self.others.insert(old.targets.document, old);
        }
        Ok(())
    }

    pub fn close_document(&mut self, id: DocumentId) -> bool {
        if id == self.active.targets.document {
            let Some((_, next)) = self.others.pop_first() else {
                return false;
            };
            self.active = next;
            true
        } else {
            self.others.remove(&id).is_some()
        }
    }

    pub fn other(&self) -> Option<DocumentId> {
        self.others.keys().next().copied()
    }

    pub fn any_dirty(&self) -> bool {
        self.history.is_dirty() || self.others.values().any(|doc| doc.history.is_dirty())
    }
}

impl std::ops::Deref for DocumentStore {
    type Target = Document;
    fn deref(&self) -> &Document {
        &self.active
    }
}

impl std::ops::DerefMut for DocumentStore {
    fn deref_mut(&mut self) -> &mut Document {
        &mut self.active
    }
}

pub struct AssetUse {
    pub slot: &'static str,
    pub reference: String,
    pub field: FieldKind,
}
impl AssetUse {
    pub fn new(slot: &'static str, reference: &str, kind: &str) -> Self {
        Self {
            slot,
            reference: reference.into(),
            field: FieldKind::Asset {
                types: vec![kind.into()],
            },
        }
    }
}
