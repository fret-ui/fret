use std::{borrow::Cow, cmp::Ordering, sync::Arc};

use fret_data::{FieldKind, FieldMeta, UiValue, reflect::map_entry_path};
use smol_str::{SmolStr, format_smolstr};

use super::{InspectorController, document_edit, invalid_value, sample_value, value_change};
use crate::{
    DocumentEditSink, DraftId, EditReceipt, GroupId, InspectorTargets, ListEdit, MapKeyDraft,
    SchemaId, WriteRejection,
    collections::{initial_value, map_key, payload_kind},
    transaction::{rejection, same_ui_value},
    view::{FieldSnapshot, ReadTarget},
};

pub(crate) const MAX_INSPECT_DEPTH: usize = 32;

impl InspectorController {
    /// Imports a fresh set of reflected fields and metadata. Drafts and folds live on the pane.
    pub fn refresh(&mut self, targets: &dyn InspectorTargets) {
        let read = |id| {
            let object = targets.resolve(id);
            ReadTarget {
                id,
                object,
                schema: object.map(|object| object.schema()),
            }
        };
        match self.targets() {
            [] => self.refresh_fields(&[]),
            [id] => self.refresh_fields(&[read(*id)]),
            ids => {
                let objects: Vec<_> = ids.iter().copied().map(read).collect();
                self.refresh_fields(&objects);
            }
        }
    }

    fn refresh_fields(&mut self, objects: &[ReadTarget<'_>]) {
        let intersected =
            intersect_schemas(objects.iter().filter_map(|target| target.schema.as_deref()));
        let id = intersected
            .as_ref()
            .map(|schema| SchemaId(schema.type_name().clone()));
        if self.schema != id {
            self.retire_selection();
            self.schema = id;
        }
        let Some(schema) = intersected else { return };
        self.refresh_revision = self.refresh_revision.wrapping_add(1);
        self.refresh_keys.clear();
        let mut group_count = 0;
        for meta in schema.fields() {
            let group = GroupId(meta.category().cloned().unwrap_or_default());
            let index = self
                .groups
                .iter()
                .position(|(id, _)| *id == group)
                .unwrap_or_else(|| {
                    let index = self.groups.len();
                    self.groups.push((group, Vec::new()));
                    index
                });
            let index = if index >= group_count {
                self.groups.swap(index, group_count);
                self.groups[group_count].1.clear();
                group_count += 1;
                group_count - 1
            } else {
                index
            };
            self.groups[index].1.push(meta.path().clone());
            self.read_field(Cow::Borrowed(meta), Member::Field, objects, 0);
        }
        self.groups.truncate(group_count);
        self.fields
            .retain(|_, field| field.refresh_revision == self.refresh_revision);
        self.drafts
            .retain(|(path, _), _| self.fields.contains_key(path));
        self.widget_edits
            .retain(|path, _| self.fields.contains_key(path));
        self.map.rows.retain(|id, row| {
            self.refresh_keys.contains(id)
                || row.editing
                    && self.fields.get(&row.path).is_some_and(|field| {
                        matches!(payload_kind(field.meta.kind()), FieldKind::Map { .. })
                    })
        });
    }

    fn read_field(
        &mut self,
        meta: Cow<'_, FieldMeta>,
        member: Member,
        targets: &[ReadTarget<'_>],
        depth: usize,
    ) {
        let path = meta.path().clone();
        let (owned_meta, mut samples, mut children, existed) = match self.fields.remove(&path) {
            Some(old) => {
                let owned_meta = if old.meta == *meta {
                    old.meta
                } else {
                    meta.into_owned()
                };
                (owned_meta, old.samples, old.children, true)
            }
            None => (meta.into_owned(), Vec::new(), Vec::new(), false),
        };
        let mut value_changed = samples.len() != targets.len();
        for (index, target) in targets.iter().enumerate() {
            let sample = target.read(&owned_meta);
            if let Some(previous) = samples.get_mut(index) {
                value_changed |= !same_sample_value(&previous.value, &sample.value);
                *previous = sample;
            } else {
                samples.push(sample);
            }
        }
        samples.truncate(targets.len());
        // Reflection exposes positions and values but no item identities. Any changed list
        // snapshot can indicate that its indices now address different items.
        if existed && value_changed && matches!(payload_kind(owned_meta.kind()), FieldKind::List(_))
        {
            self.retire_list_rows(&path);
        }
        children.clear();
        let mut field = FieldSnapshot {
            refresh_revision: self.refresh_revision,
            meta: owned_meta,
            samples,
            map_key: if let Member::Map(id) = member {
                Some(id)
            } else {
                None
            },
            list_index: if let Member::List(index) = member {
                Some(index)
            } else {
                None
            },
            children,
        };
        if depth < MAX_INSPECT_DEPTH {
            let locked = field.read_only();
            let mut members = self.member_scratch.pop().unwrap_or_default();
            self.members(&field, &mut members, depth);
            for (mut child, member) in members.drain(..) {
                if locked {
                    child.set_read_only(true);
                }
                if let Member::Map(id) = member {
                    self.refresh_keys.insert(id);
                }
                field.children.push(child.path().clone());
                self.read_field(Cow::Owned(child), member, targets, depth + 1);
            }
            self.member_scratch.push(members);
        }
        self.fields.insert(path, field);
    }

    fn members(
        &mut self,
        field: &FieldSnapshot,
        members: &mut Vec<(FieldMeta, Member)>,
        depth: usize,
    ) {
        if depth >= MAX_INSPECT_DEPTH {
            return;
        }
        let path = field.meta.path();
        if matches!(field.meta.kind(), FieldKind::Optional(_))
            && field.samples.iter().any(|sample| {
                !sample
                    .value
                    .as_ref()
                    .is_ok_and(|value| *value != UiValue::Null)
            })
        {
            return;
        }
        match payload_kind(field.meta.kind()) {
            FieldKind::Record(schema) => {
                members.extend(schema.fields().iter().cloned().map(|meta| {
                    let path = format_smolstr!("{path}.{}", meta.path());
                    (meta.with_path(path), Member::Field)
                }))
            }
            FieldKind::List(kind) => {
                let common_len = field
                    .samples
                    .iter()
                    .map(|sample| {
                        sample
                            .value
                            .as_ref()
                            .ok()
                            .and_then(UiValue::as_list)
                            .map_or(0, <[UiValue]>::len)
                    })
                    .min()
                    .unwrap_or(0);
                members.extend((0..common_len).map(|index| {
                    let child = entry(
                        format_smolstr!("{path}[{index}]"),
                        format_smolstr!("{index}"),
                        kind,
                    );
                    (child, Member::List(index))
                }));
            }
            FieldKind::Map { value, .. } => {
                let mut maps = field
                    .samples
                    .iter()
                    .map(|sample| sample.value.as_ref().ok()?.as_object());
                let Some(Some(first)) = maps.next() else {
                    return;
                };
                let existing: std::collections::HashMap<_, _> = self
                    .map
                    .rows
                    .values()
                    .filter(|draft| draft.path == *path)
                    .filter_map(|draft| Some((draft.original.clone()?, draft.id)))
                    .collect();
                members.extend(
                    first
                        .keys()
                        .filter(|key| {
                            maps.clone()
                                .all(|map| map.is_some_and(|map| map.contains_key(key.as_str())))
                        })
                        .map(|key| {
                            let draft = existing
                                .get(key)
                                .copied()
                                .unwrap_or_else(|| self.map.add(path, Some(key.clone())));
                            (
                                entry(map_entry_path(path, key), key.clone(), value),
                                Member::Map(draft),
                            )
                        }),
                );
            }
            _ => {}
        }
    }

    /// Sets optional presence. Provide the host's preferred payload when its type has a domain default.
    pub fn set_optional(
        &self,
        path: &str,
        present: bool,
        payload: Option<UiValue>,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let field = self.writable_field(path)?;
        let FieldKind::Optional(inner) = field.meta.kind() else {
            return Err(wrong_collection());
        };
        let changes = field
            .samples
            .iter()
            .map(|sample| {
                let current = sample_value(sample)?;
                let value = if !present {
                    UiValue::Null
                } else if *current == UiValue::Null {
                    payload
                        .clone()
                        .or_else(|| initial_value(payload_kind(inner)))
                        .filter(|value| inner.accepts_value(value))
                        .ok_or_else(invalid_value)?
                } else {
                    current.clone()
                };
                Ok(value_change(sample, current, value))
            })
            .collect::<Result<Vec<_>, _>>()?;
        sink.apply(document_edit(field, changes))
    }

    /// Validates a structural list operation across the selection before submitting one edit.
    pub fn edit_list(
        &mut self,
        path: &str,
        edit: ListEdit,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let field = self.writable_field(path)?;
        let FieldKind::List(inner) = payload_kind(field.meta.kind()) else {
            return Err(wrong_collection());
        };
        let changes = field
            .samples
            .iter()
            .map(|sample| {
                let current = sample_value(sample)?;
                let mut list = current.as_list().ok_or_else(wrong_collection)?.to_vec();
                match &edit {
                    ListEdit::Add(value) if inner.accepts_value(value) => list.push(value.clone()),
                    ListEdit::AddDefault => {
                        list.push(initial_value(inner).ok_or_else(invalid_value)?)
                    }
                    ListEdit::Remove(index) if *index < list.len() => {
                        list.remove(*index);
                    }
                    ListEdit::Move { from, to } if *from < list.len() && *to < list.len() => {
                        let item = list.remove(*from);
                        list.insert(*to, item);
                    }
                    _ => return Err(rejection("list.invalid_edit", "Invalid list item or index")),
                }
                Ok(value_change(sample, current, UiValue::List(list.into())))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let receipt = sink.apply(document_edit(field, changes))?;
        if !receipt.applied.changes.is_empty() {
            self.retire_list_rows(path);
        }
        Ok(receipt)
    }

    fn retire_list_rows(&mut self, path: &str) {
        let belongs = |field: &str| {
            field
                .strip_prefix(path)
                .is_some_and(|tail| tail.starts_with('['))
        };
        self.drafts.retain(|(field, _), _| !belongs(field));
        self.field_transactions
            .retain(|(field, _), _| !belongs(field));
        self.widget_edits.retain(|field, _| !belongs(field));
        #[cfg(feature = "color")]
        if self
            .active_color_picker
            .as_ref()
            .is_some_and(|picker| belongs(&picker.path))
        {
            self.active_color_picker = None;
        }
        self.map.rows.retain(|_, row| !belongs(&row.path));
        self.structure_revision += 1;
        self.list_revisions.retain(|list, _| !belongs(list));
        self.list_revisions
            .insert(path.into(), self.structure_revision);
    }

    /// Looks up a map row by its stable draft identity.
    pub fn map_draft(&self, id: DraftId) -> Option<&MapKeyDraft> {
        self.map.rows.get(&id)
    }

    /// Iterates key drafts belonging to the specified map field.
    pub fn map_drafts(&self, path: &str) -> impl Iterator<Item = &MapKeyDraft> {
        self.map
            .rows
            .values()
            .filter(move |draft| draft.path == path)
    }

    /// Reserves a blank key draft without writing to the document.
    pub fn begin_map_insert(&mut self, path: &str) -> Result<DraftId, WriteRejection> {
        self.map_field(path)?;
        Ok(self.map.add(path, None))
    }

    /// Replaces a draft's pending key text and reports whether the draft exists.
    pub fn edit_map_key(&mut self, id: DraftId, text: impl Into<SmolStr>) -> bool {
        let Some(draft) = self.map.rows.get_mut(&id) else {
            return false;
        };
        draft.editing = true;
        draft.text = text.into();
        draft.issue = None;
        true
    }

    /// Cancels an insertion or restores the original spelling of a renamed key.
    pub fn cancel_map_key(&mut self, id: DraftId) -> bool {
        let Some(draft) = self.map.rows.get_mut(&id) else {
            return false;
        };
        if let Some(key) = &draft.original {
            draft.text.clone_from(key);
            draft.issue = None;
            draft.editing = false;
        } else {
            self.map.rows.remove(&id);
        }
        true
    }

    /// The existing input node is keyed by `id`. On rejection neither its raw text nor its identity changes.
    pub fn commit_map_key(
        &mut self,
        id: DraftId,
        initial: Option<UiValue>,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<EditReceipt, WriteRejection> {
        let result = self
            .map_draft(id)
            .ok_or_else(stale_draft)
            .and_then(|draft| {
                let (field, key, value) = self.map_field(&draft.path)?;
                let name = map_key(key, &draft.text)?;
                let edit = Self::map_edit(
                    field,
                    draft.original.as_deref(),
                    Some(&name),
                    value,
                    initial.as_ref(),
                )?;
                sink.apply(edit).map(|receipt| (name, receipt))
            });
        match result {
            Ok((name, receipt)) => {
                if let Some(draft) = self.map.rows.get_mut(&id) {
                    draft.original = Some(name.clone());
                    draft.text = name;
                    draft.issue = None;
                    draft.editing = false;
                }
                Ok(receipt)
            }
            Err(issue) => {
                if let Some(draft) = self.map.rows.get_mut(&id) {
                    draft.editing = true;
                    draft.issue = Some(issue.clone());
                }
                Err(issue)
            }
        }
    }

    /// Removes an existing key across targets or discards an uncommitted insertion with `Ok(None)`.
    pub fn remove_map_key(
        &mut self,
        id: DraftId,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        let draft = self.map_draft(id).ok_or_else(stale_draft)?;
        let receipt = if let Some(original) = &draft.original {
            let (field, _, kind) = self.map_field(&draft.path)?;
            Some(sink.apply(Self::map_edit(field, Some(original), None, kind, None)?)?)
        } else {
            None
        };
        self.map.rows.remove(&id);
        Ok(receipt)
    }

    fn map_field(
        &self,
        path: &str,
    ) -> Result<(&FieldSnapshot, &FieldKind, &FieldKind), WriteRejection> {
        let field = self.writable_field(path)?;
        let FieldKind::Map { key, value } = payload_kind(field.meta.kind()) else {
            return Err(wrong_collection());
        };
        if field
            .samples
            .iter()
            .any(|sample| !matches!(&sample.value, Ok(UiValue::Object(_))))
        {
            return Err(wrong_collection());
        }
        Ok((field, key, value))
    }

    fn map_edit(
        field: &FieldSnapshot,
        original: Option<&str>,
        name: Option<&str>,
        kind: &FieldKind,
        initial: Option<&UiValue>,
    ) -> Result<crate::DocumentEdit, WriteRejection> {
        let changes = field
            .samples
            .iter()
            .map(|sample| {
                let current = sample_value(sample)?;
                let UiValue::Object(entries) = current else {
                    return Err(wrong_collection());
                };
                if original.is_some_and(|key| !entries.contains_key(key)) {
                    return Err(stale_draft());
                }
                if let Some(name) = name
                    && Some(name) != original
                    && entries.contains_key(name)
                {
                    return Err(rejection(
                        "map.duplicate_key",
                        "The map already contains this key",
                    ));
                }
                let mut changed = Arc::clone(entries);
                if original != name {
                    let entries = Arc::make_mut(&mut changed);
                    let value = match original {
                        Some(key) => entries.remove(key).ok_or_else(stale_draft)?,
                        None => initial
                            .cloned()
                            .or_else(|| initial_value(kind))
                            .filter(|value| kind.accepts_value(value))
                            .ok_or_else(invalid_value)?,
                    };
                    if let Some(name) = name {
                        entries.insert(name.into(), value);
                    }
                }
                Ok(value_change(sample, current, UiValue::Object(changed)))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(document_edit(field, changes))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Member {
    Field,
    List(usize),
    Map(DraftId),
}

fn entry(path: SmolStr, label: SmolStr, kind: &FieldKind) -> FieldMeta {
    FieldMeta::new(path, label, kind.clone())
}

fn wrong_collection() -> WriteRejection {
    rejection("collection.kind", "The requested collection is unavailable")
}

fn stale_draft() -> WriteRejection {
    rejection("map.stale_draft", "The map entry is no longer available")
}

fn same_sample_value(
    a: &Result<UiValue, crate::ReasonId>,
    b: &Result<UiValue, crate::ReasonId>,
) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => same_ui_value(a, b),
        (Err(a), Err(b)) => a == b,
        _ => false,
    }
}

/// Computes the compatible field intersection across all resolved target schemas.
///
/// Homogeneous selections pass through unchanged; heterogeneous selections (e.g. `Light` + `Mesh`)
/// expose every shared field path whose reflected `FieldKind` intersects cleanly, with conservative
/// bounds and read-only aggregation and a deterministic composite `type_name`.
fn intersect_schemas<'a>(
    schemas: impl Iterator<Item = &'a fret_data::UiSchema> + Clone,
) -> Option<Cow<'a, fret_data::UiSchema>> {
    intersect_schemas_at(schemas, 0)
}

fn intersect_schemas_at<'a>(
    mut schemas: impl Iterator<Item = &'a fret_data::UiSchema> + Clone,
    depth: usize,
) -> Option<Cow<'a, fret_data::UiSchema>> {
    if depth > MAX_INSPECT_DEPTH {
        return None;
    }
    let first = schemas.next()?;
    if schemas.clone().all(|schema| schema == first) {
        return Some(Cow::Borrowed(first));
    }
    let mut ordered: Vec<&'a fret_data::UiSchema> = std::iter::once(first).chain(schemas).collect();
    ordered.sort_by(|a, b| cmp_schema(a, b));
    ordered.dedup();
    let mut names: Vec<&str> = ordered
        .iter()
        .map(|schema| schema.type_name().as_str())
        .collect();
    names.dedup();
    let type_name = SmolStr::from(names.join("+"));
    let first = ordered[0];
    let rest = &ordered[1..];
    let mut fields = Vec::new();
    for field in first.fields() {
        let mut merged = field.clone();
        let mut present_in_all = true;
        for other in rest {
            let Some(candidate) = other.fields().iter().find(|f| f.path() == field.path()) else {
                present_in_all = false;
                break;
            };
            let Some(next) = intersect_field(&merged, candidate, depth) else {
                present_in_all = false;
                break;
            };
            merged = next;
        }
        if present_in_all {
            fields.push(merged);
        }
    }
    Some(Cow::Owned(fret_data::UiSchema::new(type_name, fields)))
}

fn cmp_schema(a: &fret_data::UiSchema, b: &fret_data::UiSchema) -> Ordering {
    a.type_name()
        .cmp(b.type_name())
        .then_with(|| a.fields().len().cmp(&b.fields().len()))
        .then_with(|| {
            for (fa, fb) in a.fields().iter().zip(b.fields()) {
                let ord = fa
                    .path()
                    .cmp(fb.path())
                    .then_with(|| fa.label().cmp(fb.label()))
                    .then_with(|| fa.category().cmp(&fb.category()))
                    .then_with(|| fa.tooltip().cmp(&fb.tooltip()))
                    .then_with(|| fa.read_only().cmp(&fb.read_only()))
                    .then_with(|| fa.unit().cmp(&fb.unit()))
                    .then_with(|| fa.precision().cmp(&fb.precision()))
                    .then_with(|| {
                        fa.step()
                            .map(f64::to_bits)
                            .cmp(&fb.step().map(f64::to_bits))
                    });
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            Ordering::Equal
        })
}

fn intersect_field(a: &FieldMeta, b: &FieldMeta, depth: usize) -> Option<FieldMeta> {
    let kind = intersect_kind_at(a.kind(), b.kind(), depth)?;
    let step = match (
        a.step().filter(|s| s.is_finite()),
        b.step().filter(|s| s.is_finite()),
    ) {
        (Some(sa), Some(sb)) => Some(sa.max(sb)),
        (Some(s), None) | (None, Some(s)) => Some(s),
        (None, None) => None,
    };
    Some(
        FieldMeta::new(
            a.path().clone(),
            if !a.label().is_empty() {
                a.label().clone()
            } else {
                b.label().clone()
            },
            kind,
        )
        .with_category(a.category().or(b.category()).cloned())
        .with_read_only(a.read_only() || b.read_only())
        .with_unit((a.unit() == b.unit()).then(|| a.unit().cloned()).flatten())
        .with_precision(match (a.precision(), b.precision()) {
            (Some(pa), Some(pb)) => Some(pa.min(pb)),
            (Some(p), None) | (None, Some(p)) => Some(p),
            (None, None) => None,
        })
        .with_step(step)
        .with_tooltip(a.tooltip().or(b.tooltip()).cloned()),
    )
}

pub(crate) fn kinds_compatible(a: &FieldKind, b: &FieldKind) -> bool {
    kinds_compatible_at(a, b, 0)
}

fn kinds_compatible_at(a: &FieldKind, b: &FieldKind, depth: usize) -> bool {
    if depth > MAX_INSPECT_DEPTH {
        return false;
    }
    match (a, b) {
        (FieldKind::Bool, FieldKind::Bool)
        | (FieldKind::String, FieldKind::String)
        | (FieldKind::Color, FieldKind::Color)
        | (FieldKind::Rgb, FieldKind::Rgb) => true,
        (
            FieldKind::Int {
                min: a_min,
                max: a_max,
            },
            FieldKind::Int {
                min: b_min,
                max: b_max,
            },
        ) => {
            let min = match (*a_min, *b_min) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            let max = match (*a_max, *b_max) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
            min.zip(max).is_none_or(|(lo, hi)| lo <= hi)
        }
        (
            FieldKind::UInt {
                min: a_min,
                max: a_max,
            },
            FieldKind::UInt {
                min: b_min,
                max: b_max,
            },
        ) => {
            let min = match (*a_min, *b_min) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            let max = match (*a_max, *b_max) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
            min.zip(max).is_none_or(|(lo, hi)| lo <= hi)
        }
        (
            FieldKind::Float {
                min: a_min,
                max: a_max,
                drag_speed: a_speed,
            },
            FieldKind::Float {
                min: b_min,
                max: b_max,
                drag_speed: b_speed,
            },
        ) => {
            if a_min.is_some_and(|v| !v.is_finite())
                || a_max.is_some_and(|v| !v.is_finite())
                || b_min.is_some_and(|v| !v.is_finite())
                || b_max.is_some_and(|v| !v.is_finite())
                || !a_speed.is_finite()
                || !b_speed.is_finite()
            {
                return false;
            }
            let min = match (*a_min, *b_min) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            let max = match (*a_max, *b_max) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
            min.zip(max).is_none_or(|(lo, hi)| lo <= hi)
        }
        (FieldKind::Vec2 { drag_speed: a }, FieldKind::Vec2 { drag_speed: b })
        | (FieldKind::Vec3 { drag_speed: a }, FieldKind::Vec3 { drag_speed: b })
        | (FieldKind::Vec4 { drag_speed: a }, FieldKind::Vec4 { drag_speed: b }) => {
            a.is_finite() && b.is_finite()
        }
        (FieldKind::Enum(a), FieldKind::Enum(b)) => {
            a.iter().any(|choice| b.iter().any(|other| other == choice))
        }
        (FieldKind::Asset { types: a }, FieldKind::Asset { types: b }) => {
            a.is_empty() || b.is_empty() || a.iter().any(|kind| b.iter().any(|other| other == kind))
        }
        (FieldKind::Optional(a), FieldKind::Optional(b))
        | (FieldKind::List(a), FieldKind::List(b)) => kinds_compatible_at(a, b, depth + 1),
        (FieldKind::Map { key: ka, value: va }, FieldKind::Map { key: kb, value: vb }) => {
            kinds_compatible_at(ka, kb, depth + 1) && kinds_compatible_at(va, vb, depth + 1)
        }
        (FieldKind::Record(a), FieldKind::Record(b)) => {
            depth < MAX_INSPECT_DEPTH
                && a.fields().iter().any(|fa| {
                    b.fields()
                        .iter()
                        .find(|fb| fb.path() == fa.path())
                        .is_some_and(|fb| kinds_compatible_at(fa.kind(), fb.kind(), depth + 1))
                })
        }
        _ => false,
    }
}

fn intersect_kind_at(a: &FieldKind, b: &FieldKind, depth: usize) -> Option<FieldKind> {
    if depth > MAX_INSPECT_DEPTH {
        return None;
    }
    match (a, b) {
        (FieldKind::Bool, FieldKind::Bool) => Some(FieldKind::Bool),
        (FieldKind::String, FieldKind::String) => Some(FieldKind::String),
        (FieldKind::Color, FieldKind::Color) => Some(FieldKind::Color),
        (FieldKind::Rgb, FieldKind::Rgb) => Some(FieldKind::Rgb),
        (
            FieldKind::Int {
                min: a_min,
                max: a_max,
            },
            FieldKind::Int {
                min: b_min,
                max: b_max,
            },
        ) => {
            let min = match (*a_min, *b_min) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            let max = match (*a_max, *b_max) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
            if min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
                return None;
            }
            Some(FieldKind::Int { min, max })
        }
        (
            FieldKind::UInt {
                min: a_min,
                max: a_max,
            },
            FieldKind::UInt {
                min: b_min,
                max: b_max,
            },
        ) => {
            let min = match (*a_min, *b_min) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            let max = match (*a_max, *b_max) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
            if min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
                return None;
            }
            Some(FieldKind::UInt { min, max })
        }
        (
            FieldKind::Float {
                min: a_min,
                max: a_max,
                drag_speed: a_speed,
            },
            FieldKind::Float {
                min: b_min,
                max: b_max,
                drag_speed: b_speed,
            },
        ) => {
            if a_min.is_some_and(|v| !v.is_finite())
                || a_max.is_some_and(|v| !v.is_finite())
                || b_min.is_some_and(|v| !v.is_finite())
                || b_max.is_some_and(|v| !v.is_finite())
                || !a_speed.is_finite()
                || !b_speed.is_finite()
            {
                return None;
            }
            let min = match (*a_min, *b_min) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            let max = match (*a_max, *b_max) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
            if min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
                return None;
            }
            Some(FieldKind::Float {
                min,
                max,
                drag_speed: a_speed.min(*b_speed),
            })
        }
        (FieldKind::Vec2 { drag_speed: a }, FieldKind::Vec2 { drag_speed: b })
            if a.is_finite() && b.is_finite() =>
        {
            Some(FieldKind::Vec2 {
                drag_speed: a.min(*b),
            })
        }
        (FieldKind::Vec3 { drag_speed: a }, FieldKind::Vec3 { drag_speed: b })
            if a.is_finite() && b.is_finite() =>
        {
            Some(FieldKind::Vec3 {
                drag_speed: a.min(*b),
            })
        }
        (FieldKind::Vec4 { drag_speed: a }, FieldKind::Vec4 { drag_speed: b })
            if a.is_finite() && b.is_finite() =>
        {
            Some(FieldKind::Vec4 {
                drag_speed: a.min(*b),
            })
        }
        (FieldKind::Enum(a), FieldKind::Enum(b)) => {
            let shared: Vec<SmolStr> = a
                .iter()
                .filter(|choice| b.iter().any(|other| other == *choice))
                .cloned()
                .collect();
            (!shared.is_empty()).then_some(FieldKind::Enum(shared))
        }
        (FieldKind::Asset { types: a }, FieldKind::Asset { types: b }) => {
            if a.is_empty() {
                Some(FieldKind::Asset { types: b.clone() })
            } else if b.is_empty() {
                Some(FieldKind::Asset { types: a.clone() })
            } else {
                let shared: Vec<SmolStr> = a
                    .iter()
                    .filter(|kind| b.iter().any(|other| other == *kind))
                    .cloned()
                    .collect();
                (!shared.is_empty()).then_some(FieldKind::Asset { types: shared })
            }
        }
        (FieldKind::Optional(a), FieldKind::Optional(b)) => Some(FieldKind::Optional(Box::new(
            intersect_kind_at(a, b, depth + 1)?,
        ))),
        (FieldKind::List(a), FieldKind::List(b)) => Some(FieldKind::List(Box::new(
            intersect_kind_at(a, b, depth + 1)?,
        ))),
        (FieldKind::Map { key: ka, value: va }, FieldKind::Map { key: kb, value: vb }) => {
            Some(FieldKind::Map {
                key: Box::new(intersect_kind_at(ka, kb, depth + 1)?),
                value: Box::new(intersect_kind_at(va, vb, depth + 1)?),
            })
        }
        (FieldKind::Record(a), FieldKind::Record(b)) => {
            let schema = intersect_schemas_at([a, b].into_iter(), depth + 1)?;
            (!schema.fields().is_empty()).then(|| FieldKind::Record(schema.into_owned()))
        }
        _ => None,
    }
}
