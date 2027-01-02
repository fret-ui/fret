mod structure;

pub(crate) use structure::{MAX_INSPECT_DEPTH, kinds_compatible};

pub(crate) const MAX_EXACT_INTEGER: u64 = 1 << 53;

pub(crate) fn exact_integer(number: f64) -> bool {
    number.is_finite() && number.abs() <= MAX_EXACT_INTEGER as f64 && number.fract() == 0.0
}

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

#[cfg(feature = "canvas")]
use fret_canvas::CanvasGesture;
use fret_core::{
    CoreEditProposal, EditMode, EditPhase, NodeId, OccupantId, SeatId, SurfaceOrigin,
    TransactionId, UiAction, UiTree, input::ContextSlotValue, value::VectorChannel,
};
#[cfg(feature = "color")]
use fret_data::runtime::MountedBundle;
use fret_data::{FieldKind, UiValue, frame::PublishedAction};
use fret_render::Color;
use smol_str::SmolStr;

#[cfg(feature = "canvas")]
use crate::FieldWidgetKind;
#[cfg(feature = "color")]
use crate::color::{ColorEdit, ColorEditKind};
use crate::{
    Consensus, DocumentEdit, DocumentEditSink, DocumentId, DraftId, EditReceipt, EditValue,
    FieldDraft, FieldView, FieldWidgetRegistry, GroupId, InspectorTargets, InspectorView, SchemaId,
    SectionFolds, SectionView, TargetEdit, TargetId, TargetRef, WidgetGesture, WriteRejection,
    collections::{MapDrafts, payload_kind},
    transaction::{rejection, same_opt_ui_value, same_ui_value},
    view::{FieldSnapshot, Sample, component},
    widgets::widget_gesture_conflict,
};

/// Resolution of a single target's unchanged asset reference.
#[cfg(feature = "asset")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AssetResolution {
    /// The field holds an empty asset reference.
    Empty,
    /// The catalog contains a compatible asset.
    Resolved,
    /// The reference names an asset absent from the catalog.
    Missing,
    /// The asset exists but fails the field's type requirements.
    Incompatible,
    /// No resolution result is available for this target.
    Unavailable,
}

/// The inventory projection preserves target identity even for mixed fields.
#[cfg(feature = "asset")]
#[derive(Debug, Default)]
pub struct AssetSummary {
    samples: Vec<(TargetRef, Option<SmolStr>, AssetResolution)>,
}
#[cfg(feature = "asset")]
impl AssetSummary {
    /// Yields target identity, original reference text, and resolution for each sample.
    pub fn samples(&self) -> impl Iterator<Item = (TargetRef, Option<&str>, AssetResolution)> {
        self.samples
            .iter()
            .map(|(id, raw, status)| (*id, raw.as_deref(), *status))
    }
    /// Counts selected targets with the requested resolution status.
    pub fn count(&self, status: AssetResolution) -> usize {
        self.samples.iter().filter(|s| s.2 == status).count()
    }
}

/// Determines which objects supply the inspector's reflected values.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InspectorPin {
    /// Track the host's current selection.
    #[default]
    FollowSelection,
    /// Keep inspecting one target in its captured document.
    Pinned(TargetId),
}

/// One open color picker bound to a specific inspector row, mount, and surface.
#[cfg(feature = "color")]
#[derive(Debug)]
pub struct ColorEditTarget {
    path: SmolStr,
    generation: (u64, u64),
    mount: NodeId,
    source: NodeId,
    surface: SurfaceOrigin,
    floor: TransactionId,
}

#[cfg(feature = "color")]
impl ColorEditTarget {
    /// Returns the reflected field path captured when the picker opened.
    pub fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn generation(&self) -> (u64, u64) {
        self.generation
    }

    fn owns(&self, origin: EditOrigin) -> bool {
        self.source == origin.source.node()
            && self.surface == origin.surface
            && self.floor.0 < origin.tx.0
    }
}

#[cfg(feature = "color")]
#[derive(Debug, Clone)]
pub(crate) struct ActiveColorPicker {
    pub(crate) path: SmolStr,
    pub(crate) generation: (u64, u64),
    pub(crate) controls: fret_core::OccupantId,
    pub(crate) trigger: fret_core::OccupantId,
    pub(crate) panel: fret_core::OccupantId,
    pub(crate) open: fret_data::PathId,
    pub(crate) view: fret_data::PathId,
    pub(crate) store: fret_data::store::StoreId,
    pub(crate) row_key: Option<u64>,
}

#[derive(Debug)]
struct WidgetEditSession {
    gesture: WidgetGesture,
    #[cfg(feature = "canvas")]
    canvas: Option<CanvasGesture>,
    baseline: FieldBaseline,
}

/// Owns pane-local state, including drafts. Refresh from the host after applying a receipt,
/// changing the selection, or importing external writes. Edits address the captured targets.
#[derive(Debug, Default)]
pub struct InspectorController {
    selected_document: Option<DocumentId>,
    selection: Vec<TargetRef>,
    pin: InspectorPin,
    pinned: Option<TargetRef>,
    schema: Option<SchemaId>,
    favorites: BTreeMap<SchemaId, Vec<SmolStr>>,
    groups: Vec<(GroupId, Vec<SmolStr>)>,
    fields: HashMap<SmolStr, FieldSnapshot>,
    refresh_revision: u64,
    #[cfg(feature = "asset")]
    asset_refresh: Option<u64>,
    #[cfg(feature = "asset")]
    assets: HashMap<SmolStr, AssetSummary>,
    refresh_keys: HashSet<DraftId>,
    member_scratch: Vec<Vec<(fret_data::FieldMeta, structure::Member)>>,
    drafts: HashMap<(SmolStr, Option<VectorChannel>), DraftSession>,
    field_transactions: HashMap<(SmolStr, Option<VectorChannel>), TransactionId>,
    widget_edits: HashMap<SmolStr, WidgetEditSession>,
    live_preview: Option<(SmolStr, Option<VectorChannel>)>,
    driven: HashSet<SmolStr>,
    map: MapDrafts,
    generation: u64,
    structure_revision: u64,
    list_revisions: BTreeMap<SmolStr, u64>,
    /// Section expansion preferences keyed by schema and group.
    pub folds: SectionFolds,
    /// Editor mappings used when projecting reflected fields.
    pub widgets: FieldWidgetRegistry,
    query: SmolStr,
    pub(crate) soft_bounds: HashMap<SmolStr, [f64; 2]>,
    schema_soft_bounds: HashMap<SchemaId, HashMap<SmolStr, [f64; 2]>>,
    copy_enabled: bool,
    #[cfg(feature = "color")]
    pub(crate) active_color_picker: Option<ActiveColorPicker>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditOrigin {
    source: OccupantId,
    surface: SurfaceOrigin,
    seat: SeatId,
    tx: TransactionId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ColorOperation {
    #[default]
    Replace,
    #[cfg(feature = "color")]
    PreserveAlpha,
    #[cfg(feature = "color")]
    Map(fret_render::color::Gamut),
}
#[cfg(feature = "color")]
impl From<bool> for ColorOperation {
    fn from(operation: bool) -> Self {
        if operation {
            Self::PreserveAlpha
        } else {
            Self::Replace
        }
    }
}
#[derive(Debug)]
struct DraftSession {
    baseline: Arc<FieldBaseline>,
    origin: Option<EditOrigin>,
    operation: ColorOperation,
    committed: bool,
    draft: FieldDraft,
}

impl EditOrigin {
    fn same_gesture(self, other: Self) -> bool {
        self.tx == other.tx && self.seat == other.seat && self.surface == other.surface
    }
}

impl DraftSession {
    fn owner(&self) -> Option<EditOrigin> {
        self.origin.filter(|_| self.draft.issue.is_none())
    }

    fn reject(&mut self, issue: &WriteRejection) {
        self.origin = None;
        self.committed = false;
        self.draft.issue = Some(issue.clone());
    }
}

#[derive(Debug)]
struct FieldBaseline {
    generation: (u64, u64),
    samples: Vec<DraftSample>,
}

#[derive(Debug)]
struct DraftSample {
    target: TargetRef,
    value: Option<UiValue>,
    local_override: Option<Option<UiValue>>,
}

impl InspectorController {
    /// Records unique targets in selection order, leaving an active pin in place.
    pub fn set_selection(
        &mut self,
        document: DocumentId,
        selection: impl IntoIterator<Item = TargetId>,
    ) {
        let mut unique = HashSet::new();
        let next: Vec<_> = selection
            .into_iter()
            .filter(|&id| unique.insert(id))
            .map(|target| TargetRef { document, target })
            .collect();
        if self.pin == InspectorPin::FollowSelection && self.selection != next {
            self.retire_selection();
        }
        self.selected_document = Some(document);
        self.selection = next;
    }

    /// Forgets the host selection without releasing a pinned target.
    pub fn clear_selection(&mut self) {
        if self.pin == InspectorPin::FollowSelection && !self.selection.is_empty() {
            self.retire_selection();
        }
        self.selection.clear();
        self.selected_document = None;
    }

    /// Returns the current selection-following or pinning policy.
    pub fn pin(&self) -> InspectorPin {
        self.pin
    }

    /// Pins within the current selection's document. The document is captured at this call.
    pub fn set_pin(&mut self, pin: InspectorPin) {
        if self.pin == pin {
            return;
        }
        match pin {
            InspectorPin::FollowSelection => self.change_pin(pin, None),
            InspectorPin::Pinned(target) => {
                let pinned = self
                    .selected_document
                    .map(|document| TargetRef { document, target });
                self.change_pin(pin, pinned);
            }
        }
    }

    /// Pins an explicit document and target independently of the current selection.
    pub fn pin_target(&mut self, target: TargetRef) {
        self.change_pin(InspectorPin::Pinned(target.target), Some(target));
    }

    fn change_pin(&mut self, pin: InspectorPin, pinned: Option<TargetRef>) {
        if (self.pin, self.pinned) != (pin, pinned) {
            self.retire_selection();
            self.pin = pin;
            self.pinned = pinned;
        }
    }

    fn retire_selection(&mut self) {
        self.generation += 1;
        self.schema = None;
        self.groups.clear();
        self.fields.clear();
        self.drafts.clear();
        self.field_transactions.clear();
        self.widget_edits.clear();
        self.live_preview = None;
        self.driven.clear();
        self.map.rows.clear();
        self.list_revisions.clear();
        #[cfg(feature = "color")]
        {
            self.active_color_picker = None;
        }
    }

    /// Borrows the effective targets after applying the pin policy.
    pub fn targets(&self) -> &[TargetRef] {
        match self.pin {
            InspectorPin::FollowSelection => &self.selection,
            InspectorPin::Pinned(_) => self.pinned.as_slice(),
        }
    }

    /// Refresh these reserved pane slots on selection changes and immediately on document close.
    /// A closed pin masks both keys, including when the context has a foreign fallback.
    pub fn sync_command_context(
        &self,
        tree: &mut UiTree,
        pane: NodeId,
        targets: &dyn InspectorTargets,
    ) {
        let pinned = self
            .pinned
            .filter(|&target| targets.resolve(target).is_some());
        let (target, document, domain) = match self.pin {
            InspectorPin::FollowSelection => (None, None, None),
            InspectorPin::Pinned(_) => match pinned {
                Some(pinned) => (
                    Some(ContextSlotValue::Value(pinned.target.0.to_string().into())),
                    Some(ContextSlotValue::Value(
                        pinned.document.0.to_string().into(),
                    )),
                    Some(pinned.document.context_domain()),
                ),
                None => (
                    Some(ContextSlotValue::Mask),
                    Some(ContextSlotValue::Mask),
                    None,
                ),
            },
        };
        tree.set_command_context_domain(pane, domain);
        tree.set_command_context_slot(pane, "target", target);
        tree.set_command_context_slot(pane, "document", document);
    }

    /// Returns the active reflected schema for the current selection, if any.
    pub fn schema(&self) -> Option<&SchemaId> {
        self.schema.as_ref()
    }

    /// Override presentation bounds without changing hard validation in the schema.
    pub fn set_soft_bounds(&mut self, path: impl Into<SmolStr>, bounds: [f64; 2]) {
        if valid_soft_bounds(bounds) {
            self.soft_bounds.insert(path.into(), bounds);
        }
    }

    /// Monotonically tightens the global presentation bounds for a field path.
    ///
    /// Rejects non-finite, inverted, or disjoint bounds without loosening existing limits.
    pub fn tighten_soft_bounds(&mut self, path: impl Into<SmolStr>, bounds: [f64; 2]) -> bool {
        let path = path.into();
        let Some(next) = tighten_bounds(self.soft_bounds.get(&path).copied(), bounds) else {
            return false;
        };
        self.soft_bounds.insert(path, next);
        true
    }

    /// Removes global presentation bounds for a field path.
    pub fn remove_soft_bounds(&mut self, path: &str) -> bool {
        self.soft_bounds.remove(path).is_some()
    }

    /// Clears all global and schema-scoped presentation bounds.
    pub fn clear_soft_bounds(&mut self) {
        self.soft_bounds.clear();
        self.schema_soft_bounds.clear();
    }

    /// Overrides presentation bounds scoped to a specific schema and field path.
    pub fn set_schema_soft_bounds(
        &mut self,
        schema: SchemaId,
        path: impl Into<SmolStr>,
        bounds: [f64; 2],
    ) {
        if valid_soft_bounds(bounds) {
            self.schema_soft_bounds
                .entry(schema)
                .or_default()
                .insert(path.into(), bounds);
        }
    }

    /// Monotonically tightens schema-scoped presentation bounds for a field path.
    ///
    /// Rejects non-finite, inverted, or disjoint bounds without loosening existing limits.
    pub fn tighten_schema_soft_bounds(
        &mut self,
        schema: SchemaId,
        path: impl Into<SmolStr>,
        bounds: [f64; 2],
    ) -> bool {
        let path = path.into();
        let existing = self
            .schema_soft_bounds
            .get(&schema)
            .and_then(|fields| fields.get(&path))
            .copied();
        let Some(next) = tighten_bounds(existing, bounds) else {
            return false;
        };
        self.schema_soft_bounds
            .entry(schema)
            .or_default()
            .insert(path, next);
        true
    }

    /// Removes schema-scoped presentation bounds for one field path.
    pub fn remove_schema_soft_bounds(&mut self, schema: &SchemaId, path: &str) -> bool {
        let Some(fields) = self.schema_soft_bounds.get_mut(schema) else {
            return false;
        };
        let removed = fields.remove(path).is_some();
        if fields.is_empty() {
            self.schema_soft_bounds.remove(schema);
        }
        removed
    }

    /// Removes all presentation bounds scoped to the given schema.
    pub fn clear_schema_soft_bounds(&mut self, schema: &SchemaId) {
        self.schema_soft_bounds.remove(schema);
    }

    pub(crate) fn soft_bounds_for(&self, path: &str) -> Option<[f64; 2]> {
        self.schema
            .as_ref()
            .and_then(|schema| self.schema_soft_bounds.get(schema))
            .and_then(|fields| fields.get(path))
            .or_else(|| self.soft_bounds.get(path))
            .copied()
    }

    pub(crate) fn relative_bounds(
        &self,
        path: &str,
        channel: Option<VectorChannel>,
        min: Option<f64>,
        max: Option<f64>,
    ) -> [Option<f64>; 2] {
        let mut bounds = [None::<f64>, None::<f64>];
        if let Some(field) = self.fields.get(path) {
            for sample in &field.samples {
                let integer_delta = |value: i128, endpoints: [i128; 2]| {
                    (
                        value as f64,
                        endpoints.map(|bound| Some((bound - value) as f64)),
                    )
                };
                let Ok(value) = &sample.value else { continue };
                let projected;
                let value = if let Some(channel) = channel {
                    let Some(scalar) = component(value, channel) else {
                        continue;
                    };
                    projected = scalar;
                    &projected
                } else {
                    value
                };
                let (value, [lo, hi]) = match (value, payload_kind(field.meta.kind())) {
                    (UiValue::I64(v), FieldKind::Int { min, max }) => integer_delta(
                        (*v).into(),
                        [
                            min.unwrap_or(i64::MIN).into(),
                            max.unwrap_or(i64::MAX).into(),
                        ],
                    ),
                    (UiValue::U64(v), FieldKind::UInt { min, max }) => integer_delta(
                        (*v).into(),
                        [min.unwrap_or(0).into(), max.unwrap_or(u64::MAX).into()],
                    ),
                    (UiValue::F64(v), _) => (*v, [min.map(|lo| lo - v), max.map(|hi| hi - v)]),
                    _ => continue,
                };
                let [lo, hi] = self
                    .soft_bounds_for(path)
                    .map_or([lo, hi], |[soft_lo, soft_hi]| {
                        [
                            Some(lo.unwrap_or(f64::MIN).max(soft_lo - value)),
                            Some(hi.unwrap_or(f64::MAX).min(soft_hi - value)),
                        ]
                    });
                bounds[0] = lo.map(|lo| lo.min(0.).max(bounds[0].unwrap_or(f64::MIN)));
                bounds[1] = hi.map(|hi| hi.max(0.).min(bounds[1].unwrap_or(f64::MAX)));
            }
        }
        bounds
    }

    /// Sets the query used to match fields and section names on the next projection.
    pub fn set_filter(&mut self, query: impl Into<SmolStr>) {
        self.query = query.into();
    }

    /// Returns the unmodified search text supplied by the host.
    pub fn filter(&self) -> &str {
        &self.query
    }

    /// Restores host-owned preferences in their original order, keeping the first occurrence.
    /// Paths that are absent from the current schema remain available for saving.
    pub fn set_favorites(
        &mut self,
        schema: SchemaId,
        paths: impl IntoIterator<Item = impl Into<SmolStr>>,
    ) {
        let mut seen = HashSet::new();
        let paths: Vec<SmolStr> = paths
            .into_iter()
            .map(Into::into)
            .filter(|path| seen.insert(path.clone()))
            .collect();
        if self.favorites(schema.clone()) == paths {
            return;
        }
        self.favorites_changed(&schema);
        if paths.is_empty() {
            self.favorites.remove(&schema);
        } else {
            self.favorites.insert(schema, paths);
        }
    }

    /// Returns the ordered field paths for a schema, including currently absent paths.
    pub fn favorites(&self, schema: SchemaId) -> &[SmolStr] {
        self.favorites.get(&schema).map_or(&[], Vec::as_slice)
    }

    /// Checks whether the schema's saved preferences include this field path.
    pub fn is_favorite(&self, schema: SchemaId, path: &str) -> bool {
        self.favorites(schema)
            .iter()
            .any(|favorite| favorite == path)
    }

    /// Toggles a path and returns its new favorite state.
    pub fn toggle_favorite(&mut self, schema: SchemaId, path: impl Into<SmolStr>) -> bool {
        let path = path.into();
        self.favorites_changed(&schema);
        let paths = self.favorites.entry(schema.clone()).or_default();
        if let Some(index) = paths.iter().position(|favorite| *favorite == path) {
            paths.remove(index);
            if paths.is_empty() {
                self.favorites.remove(&schema);
            }
            false
        } else {
            paths.push(path);
            true
        }
    }

    /// Forgets all favorite paths for one schema.
    pub fn clear_favorites(&mut self, schema: SchemaId) {
        if self.favorites.remove(&schema).is_some() {
            self.favorites_changed(&schema);
        }
    }

    fn favorites_changed(&mut self, schema: &SchemaId) {
        if self.schema.as_ref() == Some(schema) {
            self.structure_revision += 1;
        }
    }

    /// Changes on list structure edits and changes to the active schema's favorites.
    pub fn structure_revision(&self) -> u64 {
        self.structure_revision
    }

    /// Marks whether the inspected selection's field is driven by an external value source.
    pub fn set_field_driven(&mut self, path: &str, driven: bool) {
        if driven {
            self.driven.insert(path.into());
            self.drafts.retain(|(draft_path, _), _| draft_path != path);
        } else {
            self.driven.remove(path);
        }
    }

    /// Enables or disables the copy affordance projected into Studio row status.
    pub fn set_copy_enabled(&mut self, enabled: bool) {
        self.copy_enabled = enabled;
    }

    /// Whether copying inspected field values is enabled for Studio row status.
    pub fn copy_enabled(&self) -> bool {
        self.copy_enabled
    }

    #[cfg(feature = "color")]
    pub(crate) fn set_active_color_picker(&mut self, picker: ActiveColorPicker) {
        self.active_color_picker = Some(picker);
    }

    /// A filtered view expands matches without writing the persistent fold preferences.
    pub fn toggle_section(&mut self, group: &GroupId) {
        if self.query.trim().is_empty()
            && let Some(schema) = &self.schema
        {
            let folded = self.folds.is_folded(schema, group);
            self.folds.set(schema.clone(), group.clone(), !folded);
        }
    }

    /// Returns per-target resolution details for a reflected asset field, if available.
    #[cfg(feature = "asset")]
    pub fn asset_summary(&self, path: &str) -> Option<&AssetSummary> {
        self.assets
            .get(path)
            .filter(|_| self.asset_refresh == Some(self.refresh_revision))
    }

    #[cfg(feature = "asset")]
    pub(crate) fn invalidate_assets(&mut self) {
        self.asset_refresh = None;
        self.assets.clear();
    }

    #[cfg(feature = "asset")]
    pub(crate) fn sync_assets(&mut self, catalog: &crate::asset::AssetCatalog, changed: bool) {
        use crate::asset::AssetReference;
        if !changed && self.asset_refresh == Some(self.refresh_revision) {
            return;
        }
        self.assets.clear();
        for (path, field) in &self.fields {
            let kind = payload_kind(field.meta.kind());
            if !matches!(kind, FieldKind::Asset { .. }) {
                continue;
            }
            let samples = field
                .samples
                .iter()
                .map(|sample| {
                    let raw = sample.value.as_ref().ok().and_then(UiValue::as_str);
                    let status = match raw.map(|r| catalog.reference_state(kind, r)) {
                        Some(AssetReference::Missing(_)) => AssetResolution::Missing,
                        Some(AssetReference::Incompatible(_)) => AssetResolution::Incompatible,
                        Some(AssetReference::Resolved(_)) => AssetResolution::Resolved,
                        Some(AssetReference::Empty) => AssetResolution::Empty,
                        None => AssetResolution::Unavailable,
                    };
                    (sample.id, raw.map(SmolStr::from), status)
                })
                .collect();
            self.assets.insert(path.clone(), AssetSummary { samples });
        }
        self.asset_refresh = Some(self.refresh_revision);
    }

    /// Builds a filtered snapshot, expanding matching sections while a query is active.
    pub fn view(&self) -> InspectorView {
        let query = self.query.trim().to_lowercase();
        let favorite_paths = self
            .schema
            .as_ref()
            .and_then(|schema| self.favorites.get(schema))
            .map_or(&[][..], Vec::as_slice);
        let favorites: HashSet<&str> = favorite_paths.iter().map(SmolStr::as_str).collect();
        let sections: Vec<_> = self
            .schema
            .iter()
            .flat_map(|schema| {
                self.groups.iter().filter_map(|(group, paths)| {
                    // A group-name match includes all of its fields.
                    let include_all = group.0.to_lowercase().contains(&query);
                    let fields: Vec<_> = paths
                        .iter()
                        .filter_map(|path| {
                            self.field_view(schema, path, &query, include_all, &favorites)
                        })
                        .collect();
                    (!fields.is_empty()).then(|| SectionView {
                        id: group.clone(),
                        expanded: !query.is_empty() || !self.folds.is_folded(schema, group),
                        fields,
                    })
                })
            })
            .collect();
        let mut matched = HashMap::new();
        if !favorites.is_empty() {
            for section in &sections {
                collect_favorites(&section.fields, &mut matched);
            }
        }
        let favorites = favorite_paths
            .iter()
            .filter_map(|path| matched.get(path.as_str()).map(|&field| field.clone()))
            .collect();
        InspectorView {
            schema: self.schema.clone(),
            filter: self.query.clone(),
            favorites,
            sections,
        }
    }

    fn field_view(
        &self,
        schema: &SchemaId,
        path: &str,
        query: &str,
        all: bool,
        favorites: &HashSet<&str>,
    ) -> Option<FieldView> {
        let field = self.fields.get(path)?;
        let all = all || fuzzy_matches(field.meta.label(), query) || fuzzy_matches(path, query);
        let children: Vec<_> = field
            .children
            .iter()
            .filter_map(|path| self.field_view(schema, path, query, all, favorites))
            .collect();
        (all || !children.is_empty()).then(|| {
            #[cfg_attr(not(feature = "asset"), allow(unused_mut))]
            let mut view = field.view(
                self.widgets.resolve(schema, path, field.meta.kind()),
                self.driven.contains(path),
                favorites.contains(path),
                |channel| self.draft(path, channel).cloned(),
                children,
            );
            #[cfg(feature = "asset")]
            if let Some(summary) = self.asset_summary(path) {
                let missing = summary.count(AssetResolution::Missing);
                let incompatible = summary.count(AssetResolution::Incompatible);
                view.missing_count = missing;
                view.incompatible_count = incompatible;
                view.asset_status = Some(if missing > 0 {
                    "missing"
                } else if incompatible > 0 {
                    "incompatible"
                } else {
                    "ok"
                });
            }
            view
        })
    }

    /// Borrows the pending edit for a whole field or one vector component.
    pub fn draft(&self, path: &str, channel: Option<VectorChannel>) -> Option<&FieldDraft> {
        self.drafts
            .get(&(path.into(), channel))
            .map(|draft| &draft.draft)
    }

    /// Discards the specified draft and reports whether it existed.
    pub fn cancel_field_draft(&mut self, path: &str, channel: Option<VectorChannel>) -> bool {
        self.drafts.remove(&(path.into(), channel)).is_some()
    }

    /// Submits an absolute replacement for the selected field or component.
    pub fn write_field(
        &mut self,
        path: &str,
        channel: Option<VectorChannel>,
        value: UiValue,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        self.apply_field_mode(path, channel, EditMode::Absolute(value), sink)
    }

    /// Stages the requested edit mode and immediately attempts to commit it.
    pub fn apply_field_mode(
        &mut self,
        path: &str,
        channel: Option<VectorChannel>,
        mode: EditMode,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let key = (path.into(), channel);
        self.drafts.insert(key, self.new_draft(path, None, mode));
        self.commit_field_draft(path, channel, sink)
    }

    /// Validates a picker or drop action against the live catalog immediately before writing.
    #[cfg(feature = "asset")]
    pub fn assign_asset(
        &mut self,
        path: &str,
        catalog: &crate::asset::AssetCatalog,
        assignment: crate::asset::AssetAssignment,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let field = self.writable_field(path)?;
        let reference = catalog.resolve_assignment(field.meta.kind(), assignment)?;
        self.write_field(path, None, reference.into(), sink)
    }

    /// Sends the picker's authoritative linear color to the selected targets.
    #[cfg(feature = "color")]
    pub fn apply_color(
        &mut self,
        path: &str,
        picker: &crate::color::ColorPicker,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        self.write_field(path, None, UiValue::Color(picker.linear()), sink)
    }

    /// Captures a writable color row and its live picker, mount, and surface identities.
    #[cfg(feature = "color")]
    pub fn capture_color_target(
        &self,
        path: &str,
        tree: &UiTree,
        mount: &MountedBundle,
        picker: NodeId,
    ) -> Option<ColorEditTarget> {
        let field = self.writable_field(path).ok()?;
        (matches!(
            payload_kind(field.meta.kind()),
            FieldKind::Color | FieldKind::Rgb
        ) && mount.tree_id() == tree.id()
            && mount.is_live_node(picker)
            && tree.kind(picker).is_some())
        .then(|| ColorEditTarget {
            path: path.into(),
            generation: self.row_generation(path),
            mount: mount.root(),
            source: picker,
            surface: tree.surface_origin(tree.interaction_root(picker)),
            floor: TransactionId::allocate(),
        })
    }

    /// Checks the captured row generation and attachment before accepting a picker edit.
    #[cfg(feature = "color")]
    pub fn color_target_is_current(
        &self,
        target: &ColorEditTarget,
        tree: &UiTree,
        mount: &MountedBundle,
    ) -> bool {
        target.generation == self.row_generation(target.path())
            && mount.tree_id() == tree.id()
            && target.mount == mount.root()
            && mount.is_live_node(target.source)
            && tree.kind(target.source).is_some()
            && target.surface == tree.surface_origin(tree.interaction_root(target.source))
    }

    /// First readable selected color, including canonical sink results after a commit.
    pub fn selected_color(&self, path: &str) -> Option<Color> {
        self.fields
            .get(path)?
            .samples
            .iter()
            .find_map(|sample| sample.value.as_ref().ok()?.as_color())
    }

    #[cfg(feature = "color")]
    pub(crate) fn other_outside(&self, path: &str) -> [bool; 2] {
        use fret_render::color::Gamut;
        let mut outside = [false; 2];
        if let Some(field) = self.fields.get(path) {
            for color in field
                .samples
                .iter()
                .filter_map(|s| s.value.as_ref().ok()?.as_color())
                .skip(1)
            {
                if let Ok(picker) = crate::color::ColorPicker::new_oklch(color) {
                    let view = picker.wide_view();
                    outside[0] |= !view.in_gamut(Gamut::Srgb);
                    outside[1] |= !view.in_gamut(Gamut::DisplayP3);
                }
            }
        }
        outside
    }
    /// Retires the target and its preview before closing or replacing the picker.
    #[cfg(feature = "color")]
    pub fn retire_color_target(&mut self, target: ColorEditTarget) {
        if self.active_color_picker.as_ref().is_some_and(|active| {
            active.path == target.path && active.generation == target.generation
        }) {
            self.active_color_picker = None;
        }
        self.cancel_color_draft(&target);
    }

    #[cfg(feature = "color")]
    fn cancel_color_draft(&mut self, target: &ColorEditTarget) {
        self.drafts.retain(|(path, _), draft| {
            path != &target.path
                || draft.baseline.generation != target.generation
                || !draft.origin.is_some_and(|origin| target.owns(origin))
        });
    }

    #[cfg(feature = "color")]
    pub(crate) fn retains_rejected_color_edit(
        &self,
        target: &ColorEditTarget,
        edit: ColorEdit,
    ) -> bool {
        let channel = matches!(edit.kind, ColorEditKind::Alpha { .. }).then_some(VectorChannel::W);
        self.drafts
            .get(&(target.path.clone(), channel))
            .is_some_and(|draft| {
                draft.draft.issue.is_some()
                    && draft
                        .origin
                        .is_some_and(|origin| origin.tx == edit.tx && target.owns(origin))
            })
    }

    /// Previews locally, then submits one edit against the baseline captured on Begin.
    /// A session completion without its matching Begin never writes to the document.
    #[cfg(feature = "color")]
    pub fn route_color_edit(
        &mut self,
        target: &ColorEditTarget,
        tree: &UiTree,
        mount: &MountedBundle,
        edit: ColorEdit,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        if !self.color_target_is_current(target, tree, mount) {
            self.cancel_color_draft(target);
            return Ok(None);
        }
        if edit.tx.0 <= target.floor.0 {
            return Ok(None);
        }
        let Some(source) = tree.occupant_id(target.source) else {
            return Ok(None);
        };
        let path = target.path();
        let (channel, mode, session) = match edit.kind {
            ColorEditKind::Alpha { session } => (
                Some(VectorChannel::W),
                EditMode::Absolute(UiValue::F64(edit.after.a.into())),
                session,
            ),
            ColorEditKind::Exposure { session, stops } => {
                (None, EditMode::RelativeDelta(stops), session)
            }
            ColorEditKind::Session | ColorEditKind::Eyedropper => {
                (None, EditMode::Absolute(UiValue::Color(edit.after)), true)
            }
            ColorEditKind::MapGamut(_) | ColorEditKind::OneShot | ColorEditKind::RgbOnly => {
                (None, EditMode::Absolute(UiValue::Color(edit.after)), false)
            }
        };
        let operation = match edit.kind {
            ColorEditKind::MapGamut(gamut) => ColorOperation::Map(gamut),
            ColorEditKind::Eyedropper | ColorEditKind::RgbOnly => ColorOperation::PreserveAlpha,
            _ => ColorOperation::Replace,
        };
        let proposal = CoreEditProposal::new(
            edit.tx,
            edit.phase,
            mode,
            fret_core::ChangeReason::Programmatic,
            SeatId::PRIMARY,
            target.surface,
        );
        self.route_color_proposal(
            (path, channel),
            source,
            &proposal,
            (session, operation),
            sink,
        )
    }

    #[cfg(feature = "color")]
    pub(crate) fn route_color_proposal(
        &mut self,
        address: (&str, Option<VectorChannel>),
        source: OccupantId,
        proposal: &CoreEditProposal,
        (session, operation): (bool, ColorOperation),
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        let key = (address.0.into(), address.1);
        let active = self.drafts.get(&key).and_then(DraftSession::owner);
        let owner = EditOrigin {
            source,
            surface: proposal.surface(),
            seat: proposal.seat(),
            tx: proposal.tx(),
        };
        let result = match (session, proposal.phase()) {
            (false, EditPhase::Commit)
                if active.is_none() && matches!(proposal.mode(), EditMode::RelativeDelta(_)) =>
            {
                self.route_field_edit(
                    address,
                    source,
                    &proposal.clone().with_phase(EditPhase::Begin),
                    sink,
                )
                .and_then(|_| {
                    self.route_field_edit_with_channels(address, source, proposal, operation, sink)
                })
            }
            (false, EditPhase::Commit) | (true, EditPhase::Begin) if active.is_none() => {
                self.route_field_edit_with_channels(address, source, proposal, operation, sink)
            }
            (true, _)
                if active == Some(owner)
                    && self.drafts[&key].operation == operation
                    && std::mem::discriminant(&self.drafts[&key].draft.mode)
                        == std::mem::discriminant(proposal.mode()) =>
            {
                self.route_field_edit(address, source, proposal, sink)
            }
            _ => return Ok(None),
        };
        if let Ok(Some(_)) = &result {
            // A picker owns one retryable edit across the whole color and its alpha channel.
            let peer = if address.1.is_none() {
                Some(VectorChannel::W)
            } else {
                None
            };
            let peer_key = (key.0.clone(), peer);
            if self.drafts.get(&peer_key).is_some_and(|draft| {
                draft.draft.issue.is_some()
                    && draft.origin.is_some_and(|previous| {
                        previous.source == source && previous.surface == owner.surface
                    })
            }) {
                self.drafts.remove(&peer_key);
            }
        }
        if let Err(issue) = &result {
            if matches!(
                issue.code().as_str(),
                "edit.conflict"
                    | "target.unavailable"
                    | "field.unavailable"
                    | "field.read_only"
                    | "field.channel"
                    | "edit.rollback_failed"
            ) {
                self.drafts.remove(&key);
            } else if let Some(draft) = self.drafts.get_mut(&key) {
                draft.origin = Some(owner);
            }
        }
        result
    }

    /// Submits the draft against its captured baseline and retains rejection details on failure.
    pub fn commit_field_draft(
        &mut self,
        path: &str,
        channel: Option<VectorChannel>,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let key = (path.into(), channel);
        let draft = self
            .drafts
            .get(&key)
            .ok_or_else(|| rejection("edit.missing", "No active field draft"))?;
        let result = self
            .field_edit(
                path,
                channel,
                &draft.baseline,
                &draft.draft.mode,
                draft.operation,
            )
            .and_then(|edit| sink.apply(edit));
        match &result {
            Ok(receipt) => {
                self.observe_field_edit(path, receipt);
                self.drafts.remove(&key);
            }
            Err(issue) => {
                if let Some(session) = self.drafts.get_mut(&key) {
                    session.reject(issue);
                }
            }
        }
        result
    }

    pub(crate) fn route_field_edit(
        &mut self,
        address: (&str, Option<VectorChannel>),
        source: OccupantId,
        proposal: &CoreEditProposal,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        self.route_field_edit_with_channels(
            address,
            source,
            proposal,
            ColorOperation::Replace,
            sink,
        )
    }

    fn route_field_edit_with_channels(
        &mut self,
        (path, channel): (&str, Option<VectorChannel>),
        source: OccupantId,
        proposal: &CoreEditProposal,
        operation: ColorOperation,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        let key = (path.into(), channel);
        let owner = EditOrigin {
            source,
            surface: proposal.surface(),
            seat: proposal.seat(),
            tx: proposal.tx(),
        };
        let phase = proposal.phase();
        let mode = proposal.mode();
        let current_owner = self.drafts.get(&key).and_then(DraftSession::owner);
        if current_owner != Some(owner) {
            if current_owner.is_some()
                || self
                    .field_transactions
                    .get(&key)
                    .is_some_and(|tx| tx.0 >= owner.tx.0)
                || !matches!(
                    (phase, mode),
                    (EditPhase::Begin, _) | (EditPhase::Commit, EditMode::Absolute(_))
                )
            {
                return Ok(None);
            }
            self.writable_field(path)?;
            self.field_transactions.insert(key.clone(), owner.tx);
            let mut draft = self.new_draft(path, Some(owner), mode.clone());
            draft.operation = operation;
            self.drafts.insert(key.clone(), draft);
        }
        match phase {
            EditPhase::Begin => {}
            EditPhase::Cancel => {
                self.retire_gesture(owner);
            }
            EditPhase::Live | EditPhase::Commit => {
                if let Some(draft) = self.drafts.get_mut(&key) {
                    draft.draft.mode = mode.clone();
                    draft.draft.issue = None;
                }
                if phase == EditPhase::Live {
                    self.live_preview = Some(key);
                } else {
                    self.live_preview = None;
                    if channel.is_some() {
                        return self.commit_axes(path, channel, owner, sink);
                    }
                    return self.commit_field_draft(path, channel, sink).map(Some);
                }
            }
        }
        Ok(None)
    }

    fn retire_gesture(&mut self, owner: EditOrigin) {
        self.drafts
            .retain(|_, d| !d.origin.is_some_and(|o| o.same_gesture(owner)));
    }

    // A group publishes one terminal per participating axis. Wait for every Begin,
    // resolve each component against the first baseline, then call the sink once.
    fn commit_axes(
        &mut self,
        path: &str,
        channel: Option<VectorChannel>,
        owner: EditOrigin,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        let key = (path.into(), channel);
        self.drafts
            .get_mut(&key)
            .ok_or_else(edit_conflict)?
            .committed = true;
        let mut axes = Vec::new();
        for ((p, c), draft) in &self.drafts {
            if p == path
                && let Some(axis) = c
                && draft.owner().is_some_and(|o| o.same_gesture(owner))
            {
                if !draft.committed {
                    return Ok(None);
                }
                axes.push((*axis, draft.draft.mode.clone()));
            }
        }
        let baseline = &self.drafts[&key].baseline;
        let result = self
            .vector_edit(path, baseline, &axes)
            .and_then(|edit| sink.apply(edit));
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(issue) => {
                for (axis, _) in axes {
                    self.drafts
                        .get_mut(&(key.0.clone(), Some(axis)))
                        .expect("participating axis has a draft")
                        .reject(&issue);
                }
                return Err(issue);
            }
        };
        self.retire_gesture(owner);
        self.observe_field_edit(path, &receipt);
        Ok(Some(receipt))
    }

    fn vector_edit(
        &self,
        path: &str,
        baseline: &FieldBaseline,
        axes: &[(VectorChannel, EditMode)],
    ) -> Result<DocumentEdit, WriteRejection> {
        let field = self.writable_field(path)?;
        if baseline.generation != self.row_generation(path)
            || baseline.samples.len() != field.samples.len()
        {
            return Err(edit_conflict());
        }
        let kind = payload_kind(field.meta.kind());
        let mut changes = Vec::with_capacity(field.samples.len());
        for (sample, start) in field.samples.iter().zip(&baseline.samples) {
            let current = sample_value(sample)?;
            if sample.id != start.target
                || !same_local_override(&sample.local_override, &start.local_override)
            {
                return Err(edit_conflict());
            }
            let mut value = current.clone();
            for (axis, mode) in axes {
                if !kind.channels().iter().any(|c| c.channel() == *axis) {
                    return Err(invalid_value());
                }
                let base = component(start.value.as_ref().ok_or_else(invalid_value)?, *axis)
                    .ok_or_else(invalid_value)?;
                if !same_opt_ui_value(component(current, *axis).as_ref(), Some(&base)) {
                    return Err(edit_conflict());
                }
                let next = mode.apply_to(&base).ok_or_else(invalid_value)?;
                value = merge_channel(&value, *axis, &next).ok_or_else(invalid_value)?;
            }
            let value = coerce_value(kind, current, value).ok_or_else(invalid_value)?;
            changes.push(value_change(sample, current, value));
        }
        Ok(document_edit(field, changes))
    }

    pub(crate) fn take_live_preview_edit(&mut self) -> Option<DocumentEdit> {
        let (path, channel) = self.live_preview.take()?;
        let draft = self.drafts.get(&(path.clone(), channel))?;
        self.field_edit(
            &path,
            channel,
            &draft.baseline,
            &draft.draft.mode,
            draft.operation,
        )
        .ok()
    }

    /// Advances reflected values between refreshes. List snapshots wait for refresh
    /// so it can detect index changes and retire the old row identities.
    fn observe_field_edit(&mut self, path: &str, receipt: &EditReceipt) {
        if !receipt.applied.is_multi_field() {
            self.observe_patch(path, &receipt.applied.changes);
            return;
        }
        for (patch_path, changes) in receipt.applied.field_edits() {
            self.observe_patch(patch_path, changes);
        }
    }

    fn observe_patch(&mut self, path: &str, changes: &[TargetEdit]) {
        if let Some(field) = self
            .fields
            .get_mut(path)
            .filter(|field| !matches!(payload_kind(field.meta.kind()), FieldKind::List(_)))
        {
            let accepted: HashMap<_, _> = changes
                .iter()
                .map(|change| (change.target, &change.after))
                .collect();
            for sample in &mut field.samples {
                match accepted.get(&sample.id).copied() {
                    Some(EditValue::Field(value)) => sample.value = Ok(value.clone()),
                    Some(EditValue::Override(Some(value))) => {
                        sample.local_override = Some(Some(value.clone()));
                        sample.value = Ok(value.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    fn new_draft(&self, path: &str, origin: Option<EditOrigin>, mode: EditMode) -> DraftSession {
        let shared = origin.and_then(|owner| {
            self.drafts.iter().find_map(|((field, channel), draft)| {
                (field == path
                    && channel.is_some()
                    && draft.owner().is_some_and(|peer| peer.same_gesture(owner)))
                .then(|| Arc::clone(&draft.baseline))
            })
        });
        DraftSession {
            baseline: shared.unwrap_or_else(|| Arc::new(self.field_baseline(path))),
            origin,
            operation: ColorOperation::Replace,
            committed: false,
            draft: FieldDraft { mode, issue: None },
        }
    }

    fn field_baseline(&self, path: &str) -> FieldBaseline {
        FieldBaseline {
            generation: self.row_generation(path),
            samples: self
                .fields
                .get(path)
                .into_iter()
                .flat_map(|field| &field.samples)
                .map(|sample| DraftSample {
                    target: sample.id,
                    value: sample.value.as_ref().ok().cloned(),
                    local_override: sample.local_override.clone(),
                })
                .collect(),
        }
    }

    fn field_edit(
        &self,
        path: &str,
        channel: Option<VectorChannel>,
        baseline: &FieldBaseline,
        mode: &EditMode,
        operation: ColorOperation,
    ) -> Result<DocumentEdit, WriteRejection> {
        let field = self.writable_field(path)?;
        if baseline.generation != self.row_generation(path)
            || baseline.samples.len() != field.samples.len()
        {
            return Err(edit_conflict());
        }
        let kind = payload_kind(field.meta.kind());
        if let Some(channel) = channel
            && !kind.channels().iter().any(|meta| meta.channel() == channel)
        {
            return Err(rejection("field.channel", "The channel is unavailable"));
        }
        let changes = field
            .samples
            .iter()
            .zip(&baseline.samples)
            .map(|(sample, baseline)| {
                let current = sample_value(sample)?;
                if baseline.target != sample.id
                    || !same_local_override(&baseline.local_override, &sample.local_override)
                {
                    return Err(edit_conflict());
                }
                let next = match mode {
                    EditMode::Absolute(value) => {
                        let unchanged = match channel {
                            Some(channel) => same_opt_ui_value(
                                baseline
                                    .value
                                    .as_ref()
                                    .and_then(|value| component(value, channel))
                                    .as_ref(),
                                component(current, channel).as_ref(),
                            ),
                            None => baseline
                                .value
                                .as_ref()
                                .is_some_and(|base| same_ui_value(base, current)),
                        };
                        if !unchanged {
                            return Err(edit_conflict());
                        }
                        #[cfg(not(feature = "color"))]
                        let _ = operation;
                        #[cfg(feature = "color")]
                        if let ColorOperation::Map(gamut) = operation
                            && sample.id != field.samples[0].id
                        {
                            let mut picker = crate::color::ColorPicker::new_oklch(
                                current.as_color().ok_or_else(invalid_value)?,
                            )
                            .map_err(|_| invalid_value())?;
                            picker.map_gamut(gamut).map_err(|_| invalid_value())?;
                            picker.linear().into()
                        } else if operation == ColorOperation::PreserveAlpha
                            && matches!(kind, FieldKind::Color)
                        {
                            let alpha = current.as_color().ok_or_else(invalid_value)?.a;
                            let rgb = value.as_color().ok_or_else(invalid_value)?;
                            UiValue::Color(fret_render::Color { a: alpha, ..rgb })
                        } else {
                            value.clone()
                        }
                        #[cfg(not(feature = "color"))]
                        {
                            value.clone()
                        }
                    }
                    mode @ (EditMode::RelativeDelta(_) | EditMode::ScaleRatio(_)) => {
                        let base = baseline.value.as_ref().ok_or_else(invalid_value)?;
                        let back = channel
                            .map_or_else(|| Some(base.clone()), |channel| component(base, channel));
                        match channel {
                            Some(channel)
                                if !same_opt_ui_value(
                                    back.as_ref(),
                                    component(current, channel).as_ref(),
                                ) =>
                            {
                                return Err(edit_conflict());
                            }
                            None if !same_ui_value(base, current) => return Err(edit_conflict()),
                            _ => {}
                        }
                        let back = back.ok_or_else(invalid_value)?;
                        if channel.is_none() && matches!(kind, FieldKind::Color | FieldKind::Rgb) {
                            apply_color_exposure(mode, &back).ok_or_else(invalid_value)?
                        } else {
                            mode.apply_to(&back).ok_or_else(invalid_value)?
                        }
                    }
                };
                let value = match channel {
                    Some(channel) => {
                        merge_channel(current, channel, &next).ok_or_else(invalid_value)?
                    }
                    None => {
                        coerce_value(field.meta.kind(), current, next).ok_or_else(invalid_value)?
                    }
                };
                Ok(value_change(sample, current, value))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(document_edit(field, changes))
    }

    /// Captures the selected field baseline for a host-driven widget gesture
    /// (`FieldWidgetKind::Custom`, `Angle`, `LayerMask`, or canvas widgets).
    /// Keep the returned credential through [`Self::commit_widget_edit`] or [`Self::cancel_widget_edit`].
    pub fn begin_widget_edit(&mut self, path: &str) -> Result<WidgetGesture, WriteRejection> {
        self.writable_field(path)?;
        if self.widget_edits.contains_key(path) {
            return Err(widget_gesture_conflict());
        }
        let gesture = WidgetGesture::allocate();
        self.widget_edits.insert(
            path.into(),
            WidgetEditSession {
                gesture,
                #[cfg(feature = "canvas")]
                canvas: None,
                baseline: self.field_baseline(path),
            },
        );
        Ok(gesture)
    }

    /// Builds a transient preview [`DocumentEdit`] for an active widget gesture without
    /// committing history or retiring the gesture. Pass the result to [`crate::InspectorDocument::preview_edit`].
    pub fn preview_widget_edit(
        &self,
        path: &str,
        gesture: WidgetGesture,
        value: UiValue,
    ) -> Result<DocumentEdit, WriteRejection> {
        let session = self
            .widget_edits
            .get(path)
            .filter(|active| active.gesture == gesture)
            .ok_or_else(widget_gesture_conflict)?;
        self.field_edit(
            path,
            None,
            &session.baseline,
            &EditMode::Absolute(value),
            ColorOperation::Replace,
        )
    }

    /// Submits a gesture started by [`Self::begin_widget_edit`]. Rejection leaves the gesture
    /// active so the widget can retry or call [`Self::cancel_widget_edit`].
    pub fn commit_widget_edit(
        &mut self,
        path: &str,
        gesture: WidgetGesture,
        value: UiValue,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let edit = self.preview_widget_edit(path, gesture, value)?;
        let receipt = sink.apply(edit)?;
        self.widget_edits.remove(path);
        self.observe_field_edit(path, &receipt);
        Ok(receipt)
    }

    /// Discards an active widget gesture and its captured baseline.
    pub fn cancel_widget_edit(&mut self, path: &str, gesture: WidgetGesture) -> bool {
        if self
            .widget_edits
            .get(path)
            .is_none_or(|active| active.gesture != gesture)
        {
            return false;
        }
        self.widget_edits.remove(path);
        true
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn begin_canvas_widget_edit(
        &mut self,
        path: &str,
        begin: impl FnOnce() -> Option<CanvasGesture>,
    ) -> Result<Option<CanvasGesture>, WriteRejection> {
        if self.widget_edits.contains_key(path) {
            return Ok(None);
        }
        let Some(canvas) = begin() else {
            return Ok(None);
        };
        self.begin_widget_edit(path)?;
        if let Some(session) = self.widget_edits.get_mut(path) {
            session.canvas = Some(canvas);
        }
        Ok(Some(canvas))
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn canvas_widget_gesture(
        &self,
        path: &str,
        gesture: CanvasGesture,
    ) -> Option<WidgetGesture> {
        self.widget_edits
            .get(path)
            .filter(|active| active.canvas == Some(gesture))
            .map(|active| active.gesture)
    }

    /// Clears local overrides on all selected targets in a single document edit.
    pub fn revert_override(
        &self,
        path: &str,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let field = self.writable_field(path)?;
        let changes = field
            .samples
            .iter()
            .map(|sample| {
                let current = sample.local_override.clone().ok_or_else(|| {
                    rejection("override.unsupported", "The field has no override")
                })?;
                Ok(TargetEdit {
                    target: sample.id,
                    before: EditValue::Override(current),
                    after: EditValue::Override(None),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        sink.apply(document_edit(field, changes))
    }

    /// Removes keys if every target is keyed, otherwise fills missing keys at the playhead.
    pub fn toggle_keyframe(
        &self,
        path: &str,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let field = self.writable_field(path)?;
        let remove = field
            .samples
            .iter()
            .all(|sample| matches!(sample.keyframe, Some((_, Some(_)))));
        let changes = field
            .samples
            .iter()
            .map(|sample| {
                let (address, current) = sample.keyframe.clone().ok_or_else(|| {
                    rejection(
                        "keyframe.unsupported",
                        "The field does not support keyframes",
                    )
                })?;
                let next = if remove {
                    None
                } else {
                    Some(current.clone().unwrap_or(sample_value(sample)?.clone()))
                };
                Ok(TargetEdit {
                    target: sample.id,
                    before: EditValue::Keyframe {
                        address,
                        value: current,
                    },
                    after: EditValue::Keyframe {
                        address,
                        value: next,
                    },
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        sink.apply(document_edit(field, changes))
    }

    fn writable_field(&self, path: &str) -> Result<&FieldSnapshot, WriteRejection> {
        let field = self
            .fields
            .get(path)
            .ok_or_else(|| rejection("field.unavailable", "The field is unavailable"))?;
        if self.driven.contains(path) || field.read_only() {
            return Err(rejection(
                "field.read_only",
                field
                    .samples
                    .iter()
                    .find_map(|sample| sample.read_only.clone())
                    .unwrap_or_else(|| "The field is unavailable or read-only".into()),
            ));
        }
        Ok(field)
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn require_widget(
        &self,
        path: &str,
        kind: FieldWidgetKind,
    ) -> Result<(), WriteRejection> {
        let field = self.writable_field(path)?;
        self.schema
            .as_ref()
            .and_then(|schema| self.widgets.resolve(schema, path, field.meta.kind()))
            .filter(|widget| widget.kind == kind)
            .map(drop)
            .ok_or_else(|| rejection("field.widget", "The field has a different widget"))
    }

    pub(crate) fn retire_dead_input(
        &mut self,
        tree: &UiTree,
        is_live: impl Fn(NodeId) -> bool,
    ) -> bool {
        let previous = self.drafts.len();
        self.drafts.retain(|(path, _), draft| {
            draft.baseline.generation == row_generation(self.generation, &self.list_revisions, path)
                && draft.origin.is_none_or(|origin| {
                    origin.source.is_live_in(tree) && is_live(origin.source.node())
                })
        });
        previous != self.drafts.len()
    }

    pub(crate) fn cancel_published_edit(&mut self, published: &PublishedAction) -> bool {
        if published.edit_phase() != Some(EditPhase::Cancel) {
            return false;
        }
        self.retire_published_gesture(published)
    }

    /// A sibling axis still owns this gesture. Defer acknowledgment until all axes settle.
    pub fn waiting_for_axes(&self, published: &PublishedAction) -> bool {
        let (UiAction::SetPath {
            tx, seat, surface, ..
        }
        | UiAction::Trigger {
            tx, seat, surface, ..
        }) = published.action
        else {
            return false;
        };
        self.drafts.values().any(|draft| {
            draft.committed
                && draft.owner().is_some_and(|owner| {
                    Some(owner.source) == published.occupant
                        && owner.tx == tx
                        && owner.seat == seat
                        && owner.surface == surface
                })
        })
    }

    pub(crate) fn retire_published_gesture(&mut self, published: &PublishedAction) -> bool {
        let Some(source) = published.occupant else {
            return false;
        };
        let (UiAction::SetPath {
            surface, seat, tx, ..
        }
        | UiAction::Trigger {
            surface, seat, tx, ..
        }) = published.action
        else {
            return false;
        };
        let origin = EditOrigin {
            source,
            surface,
            seat,
            tx,
        };
        let previous = self.drafts.len();
        if self
            .drafts
            .values()
            .any(|draft| draft.origin == Some(origin))
        {
            self.retire_gesture(origin);
        }
        previous != self.drafts.len()
    }

    pub(crate) fn fields_presence(&self, path: &str) -> Option<Consensus<bool>> {
        let field = self.fields.get(path)?;
        Some(Consensus::agree(field.samples.iter().map(|sample| {
            sample
                .value
                .as_ref()
                .map(|value| *value != UiValue::Null)
                .map_err(Clone::clone)
        })))
    }

    pub(crate) fn row_generation(&self, path: &str) -> (u64, u64) {
        row_generation(self.generation, &self.list_revisions, path)
    }
}

fn collect_favorites<'a>(fields: &'a [FieldView], found: &mut HashMap<&'a str, &'a FieldView>) {
    for field in fields {
        if field.favorite {
            found.insert(field.meta.path().as_str(), field);
        }
        collect_favorites(&field.children, found);
    }
}

fn row_generation(
    generation: u64,
    list_revisions: &BTreeMap<SmolStr, u64>,
    path: &str,
) -> (u64, u64) {
    let structure = path
        .match_indices('[')
        .filter_map(|(index, _)| list_revisions.get(&path[..index]).copied())
        .max()
        .unwrap_or(0);
    (generation, structure)
}

fn valid_soft_bounds(bounds: [f64; 2]) -> bool {
    bounds[0].is_finite() && bounds[1].is_finite() && bounds[0] <= bounds[1]
}

fn tighten_bounds(existing: Option<[f64; 2]>, incoming: [f64; 2]) -> Option<[f64; 2]> {
    if !valid_soft_bounds(incoming) {
        return None;
    }
    match existing {
        Some([lo, hi]) => {
            let next_lo = lo.max(incoming[0]);
            let next_hi = hi.min(incoming[1]);
            (next_lo <= next_hi).then_some([next_lo, next_hi])
        }
        None => Some(incoming),
    }
}

fn same_local_override(a: &Option<Option<UiValue>>, b: &Option<Option<UiValue>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same_opt_ui_value(a.as_ref(), b.as_ref()),
        (None, None) => true,
        _ => false,
    }
}

fn coerce_value(kind: &FieldKind, current: &UiValue, next: UiValue) -> Option<UiValue> {
    use FieldKind as K;
    use UiValue as V;
    if matches!(kind, K::Optional(_)) && next == V::Null {
        return Some(next);
    }
    let kind = payload_kind(kind);
    let next = match (kind, next) {
        (K::Int { .. }, V::Str(text)) => V::I64(text.trim().parse().ok()?),
        (K::Int { .. }, V::F64(number)) if exact_integer(number) => V::I64(number as i64),
        (K::UInt { .. }, V::Str(text)) => V::U64(text.trim().parse().ok()?),
        (K::UInt { .. }, V::F64(number)) if exact_integer(number) && number >= 0.0 => {
            V::U64(number as u64)
        }
        (K::Float { .. }, V::Str(text)) => V::F64(text.trim().parse().ok()?),
        (K::Float { .. }, V::I64(number)) => V::F64(number as f64),
        (K::Float { .. }, V::U64(number)) => V::F64(number as f64),
        (K::Bool, V::Str(text)) => V::Bool(text.trim().parse().ok()?),
        (K::Rgb, V::Color(mut color)) => {
            color.a = current.as_color().map_or(color.a, |current| current.a);
            V::Color(color)
        }
        (_, value) => value,
    };
    let valid = match (kind, &next) {
        (K::Int { min, max }, V::I64(value)) => {
            min.is_none_or(|min| *value >= min) && max.is_none_or(|max| *value <= max)
        }
        (K::UInt { min, max }, V::U64(value)) => {
            min.is_none_or(|min| *value >= min) && max.is_none_or(|max| *value <= max)
        }
        (K::Float { min, max, .. }, V::F64(value)) => {
            value.is_finite()
                && min.is_none_or(|min| *value >= min)
                && max.is_none_or(|max| *value <= max)
        }
        (K::Color | K::Rgb, V::Color(color)) => {
            color.to_array().into_iter().all(f32::is_finite) && (0.0..=1.0).contains(&color.a)
        }
        (_, value) => {
            kind.accepts_value(value)
                && value
                    .as_vector()
                    .is_none_or(|v| v.iter().all(|f| f.is_finite()))
        }
    };
    valid.then_some(next)
}

fn merge_channel(current: &UiValue, channel: VectorChannel, value: &UiValue) -> Option<UiValue> {
    let parsed;
    let value = if let UiValue::Str(text) = value {
        parsed = UiValue::F64(text.trim().parse().ok()?);
        &parsed
    } else {
        value
    };
    match current {
        UiValue::Color(color) => {
            let scalar = value
                .as_f64()
                .or_else(|| value.as_i64().map(|n| n as f64))
                .or_else(|| value.as_u64().map(|n| n as f64))? as f32;
            if !scalar.is_finite()
                || (channel == VectorChannel::W && !(0.0..=1.0).contains(&scalar))
            {
                return None;
            }
            let mut rgba = color.to_array();
            rgba[channel.index()] = scalar;
            let [r, g, b, a] = rgba;
            Some(UiValue::Color(Color::from_linear(r, g, b, a)))
        }
        _ => channel.merge(current, value),
    }
}

fn sample_value(sample: &Sample) -> Result<&UiValue, WriteRejection> {
    sample
        .value
        .as_ref()
        .map_err(|reason| rejection(&reason.0, "The field value is unavailable"))
}

fn invalid_value() -> WriteRejection {
    rejection(
        "field.invalid_value",
        "The value does not match the field type or range",
    )
}

fn edit_conflict() -> WriteRejection {
    rejection("edit.conflict", "The field changed during the edit")
}

fn value_change(sample: &Sample, current: &UiValue, value: UiValue) -> TargetEdit {
    let (before, after) = match &sample.local_override {
        Some(local) => (
            EditValue::Override(local.clone()),
            EditValue::Override(if same_ui_value(current, &value) {
                local.clone()
            } else {
                Some(value)
            }),
        ),
        None => (EditValue::Field(current.clone()), EditValue::Field(value)),
    };
    TargetEdit {
        target: sample.id,
        before,
        after,
    }
}

fn document_edit(field: &FieldSnapshot, changes: Vec<TargetEdit>) -> DocumentEdit {
    DocumentEdit::new(
        field.meta.label().clone(),
        field.meta.path().clone(),
        changes,
    )
}

/// Subsequence case-insensitive match aligned with `ModelInspector::fuzzy_match_span`.
fn fuzzy_matches(haystack: &str, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let lower = haystack.to_lowercase();
    if lower.contains(query_lower) {
        return true;
    }
    let mut query_chars = query_lower.chars();
    let Some(mut target) = query_chars.next() else {
        return true;
    };
    for ch in lower.chars() {
        if ch == target {
            match query_chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

/// Applies relative exposure (`RelativeDelta` in EV stops) or linear scale (`ScaleRatio`)
/// to a linear RGBA color while preserving alpha.
pub(crate) fn apply_color_exposure(mode: &EditMode, value: &UiValue) -> Option<UiValue> {
    let color = value.as_color()?;
    let gain = match *mode {
        EditMode::RelativeDelta(ev) if ev.is_finite() => 2.0_f64.powf(ev),
        EditMode::ScaleRatio(ratio) if ratio.is_finite() && ratio >= 0.0 => ratio,
        _ => return None,
    };
    let [r, g, b] = if matches!(mode, EditMode::ScaleRatio(0.)) {
        [0.; 3]
    } else {
        checked_scale_rgb([color.r, color.g, color.b].map(f64::from), gain)?
    };
    Some(Color::from_linear(r, g, b, color.a).into())
}

fn checked_scale_rgb(rgb: [f64; 3], gain: f64) -> Option<[f32; 3]> {
    let scaled = rgb.map(|v| (v * gain) as f32);
    (gain > 0.
        && gain.is_finite()
        && scaled
            .iter()
            .zip(rgb)
            .all(|(&v, base)| v.is_finite() && (base == 0. || v != 0.)))
    .then_some(scaled)
}

#[cfg(test)]
mod unsigned_tests {
    use super::*;

    #[test]
    fn unsigned_fields_use_the_numeric_widget_and_preserve_bounds() {
        let kind = FieldKind::UInt {
            min: Some(1),
            max: Some(u64::MAX - 1),
        };
        assert_eq!(crate::FieldKindId::of(&kind), crate::FieldKindId::UInt);
        assert_eq!(
            coerce_value(
                &kind,
                &UiValue::Null,
                (u64::MAX - 1).to_string().as_str().into()
            ),
            Some(UiValue::U64(u64::MAX - 1))
        );
        for invalid in [
            "-1",
            "0",
            "1.5",
            "18446744073709551615",
            "18446744073709551616",
        ] {
            assert_eq!(coerce_value(&kind, &UiValue::Null, invalid.into()), None);
        }
    }
}
