use std::{borrow::Cow, sync::Arc};

use fret_data::{FieldKind, FieldMeta, UiValue, reflect::map_entry_path};
use smol_str::{SmolStr, format_smolstr};

use super::{InspectorController, document_edit, invalid_value, sample_value, value_change};
use crate::{
    DocumentEditSink, DraftId, EditReceipt, GroupId, InspectorTargets, ListEdit, MapKeyDraft,
    SchemaId, WriteRejection,
    collections::{initial_value, map_key, payload_kind},
    transaction::rejection,
    view::{FieldSnapshot, ReadTarget},
};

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
            .map(|schema| SchemaId(schema.type_name.clone()));
        if self.schema != id {
            self.retire_selection();
            self.schema = id;
        }
        let Some(schema) = intersected else { return };
        self.refresh_revision = self.refresh_revision.wrapping_add(1);
        self.refresh_keys.clear();
        let mut group_count = 0;
        for meta in &schema.fields {
            let group = GroupId(meta.category.clone().unwrap_or_default());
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
            self.groups[index].1.push(meta.path.clone());
            self.read_field(meta.clone(), Member::Field, objects);
        }
        self.groups.truncate(group_count);
        self.fields
            .retain(|_, field| field.refresh_revision == self.refresh_revision);
        self.drafts
            .retain(|(path, _), _| self.fields.contains_key(path));
        self.map.rows.retain(|id, row| {
            self.refresh_keys.contains(id)
                || row.editing
                    && self.fields.get(&row.path).is_some_and(|field| {
                        matches!(payload_kind(&field.meta.kind), FieldKind::Map { .. })
                    })
        });
    }

    fn read_field(&mut self, meta: FieldMeta, member: Member, targets: &[ReadTarget<'_>]) {
        let path = meta.path.clone();
        let (mut samples, mut children, existed) = self.fields.remove(&path).map_or_else(
            || (Vec::new(), Vec::new(), false),
            |old| (old.samples, old.children, true),
        );
        let mut value_changed = samples.len() != targets.len();
        for (index, target) in targets.iter().enumerate() {
            let sample = target.read(&meta);
            if let Some(previous) = samples.get_mut(index) {
                value_changed |= previous.value != sample.value;
                *previous = sample;
            } else {
                samples.push(sample);
            }
        }
        samples.truncate(targets.len());
        // Reflection exposes positions and values but no item identities. Any changed list
        // snapshot can indicate that its indices now address different items.
        if existed && value_changed && matches!(payload_kind(&meta.kind), FieldKind::List(_)) {
            self.retire_list_rows(&path);
        }
        children.clear();
        let mut field = FieldSnapshot {
            refresh_revision: self.refresh_revision,
            meta,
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
        let locked = field.read_only();
        let mut members = self.member_scratch.pop().unwrap_or_default();
        self.members(&field, &mut members);
        for (mut child, member) in members.drain(..) {
            child.read_only |= locked;
            if let Member::Map(id) = member {
                self.refresh_keys.insert(id);
            }
            field.children.push(child.path.clone());
            self.read_field(child, member, targets);
        }
        self.member_scratch.push(members);
        self.fields.insert(path, field);
    }

    fn members(&mut self, field: &FieldSnapshot, members: &mut Vec<(FieldMeta, Member)>) {
        let path = &field.meta.path;
        if matches!(field.meta.kind, FieldKind::Optional(_))
            && field.samples.iter().any(|sample| {
                !sample
                    .value
                    .as_ref()
                    .is_ok_and(|value| *value != UiValue::Null)
            })
        {
            return;
        }
        match payload_kind(&field.meta.kind) {
            FieldKind::Record(schema) => {
                members.extend(schema.fields.iter().cloned().map(|mut meta| {
                    meta.path = format_smolstr!("{path}.{}", meta.path);
                    (meta, Member::Field)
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
        let FieldKind::Optional(inner) = &field.meta.kind else {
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
        let FieldKind::List(inner) = payload_kind(&field.meta.kind) else {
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
        let FieldKind::Map { key, value } = payload_kind(&field.meta.kind) else {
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
    FieldMeta {
        path,
        label,
        category: None,
        kind: kind.clone(),
        read_only: false,
        unit: None,
        precision: None,
        step: None,
        tooltip: None,
    }
}

fn wrong_collection() -> WriteRejection {
    rejection("collection.kind", "The requested collection is unavailable")
}

fn stale_draft() -> WriteRejection {
    rejection("map.stale_draft", "The map entry is no longer available")
}

/// Computes the compatible field intersection across all resolved target schemas.
///
/// Homogeneous selections pass through unchanged; heterogeneous selections (e.g. `Light` + `Mesh`)
/// expose every shared field path whose reflected `FieldKind` intersects cleanly, with conservative
/// bounds and read-only aggregation and a deterministic composite `type_name`.
fn intersect_schemas<'a>(
    mut schemas: impl Iterator<Item = &'a fret_data::UiSchema> + Clone,
) -> Option<Cow<'a, fret_data::UiSchema>> {
    let first = schemas.next()?;
    if schemas.clone().all(|schema| schema == first) {
        return Some(Cow::Borrowed(first));
    }
    let mut names: Vec<&str> = std::iter::once(first)
        .chain(schemas.clone())
        .map(|schema| schema.type_name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let type_name = SmolStr::from(names.join("+"));
    let mut fields = Vec::new();
    for field in &first.fields {
        let mut merged = field.clone();
        let mut present_in_all = true;
        for other in schemas.clone() {
            let Some(candidate) = other.fields.iter().find(|f| f.path == field.path) else {
                present_in_all = false;
                break;
            };
            let Some(next) = intersect_field(&merged, candidate) else {
                present_in_all = false;
                break;
            };
            merged = next;
        }
        if present_in_all {
            fields.push(merged);
        }
    }
    Some(Cow::Owned(fret_data::UiSchema { type_name, fields }))
}

fn intersect_field(a: &FieldMeta, b: &FieldMeta) -> Option<FieldMeta> {
    let kind = intersect_kind(&a.kind, &b.kind)?;
    let step = match (a.step, b.step) {
        (Some(sa), Some(sb)) => Some(sa.max(sb)),
        (Some(s), None) | (None, Some(s)) => Some(s),
        (None, None) => None,
    };
    Some(FieldMeta {
        path: a.path.clone(),
        label: if !a.label.is_empty() {
            a.label.clone()
        } else {
            b.label.clone()
        },
        category: if a.category == b.category {
            a.category.clone()
        } else {
            a.category.clone().or_else(|| b.category.clone())
        },
        kind,
        read_only: a.read_only || b.read_only,
        unit: (a.unit == b.unit).then(|| a.unit.clone()).flatten(),
        precision: match (a.precision, b.precision) {
            (Some(pa), Some(pb)) => Some(pa.min(pb)),
            (Some(p), None) | (None, Some(p)) => Some(p),
            (None, None) => None,
        },
        step,
        tooltip: a.tooltip.clone().or_else(|| b.tooltip.clone()),
    })
}

pub(crate) fn kinds_compatible(a: &FieldKind, b: &FieldKind) -> bool {
    intersect_kind(a, b).is_some()
}

fn intersect_kind(a: &FieldKind, b: &FieldKind) -> Option<FieldKind> {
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
        (FieldKind::Vec2 { drag_speed: a }, FieldKind::Vec2 { drag_speed: b }) => {
            Some(FieldKind::Vec2 {
                drag_speed: a.min(*b),
            })
        }
        (FieldKind::Vec3 { drag_speed: a }, FieldKind::Vec3 { drag_speed: b }) => {
            Some(FieldKind::Vec3 {
                drag_speed: a.min(*b),
            })
        }
        (FieldKind::Vec4 { drag_speed: a }, FieldKind::Vec4 { drag_speed: b }) => {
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
        (FieldKind::Optional(a), FieldKind::Optional(b)) => {
            Some(FieldKind::Optional(Box::new(intersect_kind(a, b)?)))
        }
        (FieldKind::List(a), FieldKind::List(b)) => {
            Some(FieldKind::List(Box::new(intersect_kind(a, b)?)))
        }
        (FieldKind::Map { key: ka, value: va }, FieldKind::Map { key: kb, value: vb }) => {
            Some(FieldKind::Map {
                key: Box::new(intersect_kind(ka, kb)?),
                value: Box::new(intersect_kind(va, vb)?),
            })
        }
        (FieldKind::Record(a), FieldKind::Record(b)) => {
            let schema = intersect_schemas([a, b].into_iter())?;
            (!schema.fields.is_empty()).then(|| FieldKind::Record(schema.into_owned()))
        }
        _ => None,
    }
}
