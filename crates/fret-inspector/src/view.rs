use std::{borrow::Cow, collections::BTreeSet};

use fret_core::{EditMode, value::VectorChannel};
use fret_data::{FieldKind, FieldMeta, UiReflect, UiSchema, UiValue, reflect::KeyframeAddress};
use smol_str::SmolStr;

use crate::{DraftId, FieldWidget, TargetRef, WriteRejection, collections::payload_kind};

/// Identity of a reflected schema used to scope editor preferences.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaId(pub SmolStr);

/// Section identity within a reflected schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub SmolStr);

/// Machine-readable explanation for an unavailable selection value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasonId(pub SmolStr);

/// Agreement over every selected target. Uniform null is represented by `SameNull`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Consensus<T> {
    /// All sampled targets agree on this value.
    Same(T),
    /// All reflected values are explicitly null.
    SameNull,
    /// At least two targets have different values.
    Mixed,
    /// A required sample is unavailable or the selection is empty.
    Unavailable(ReasonId),
}

impl<T: PartialEq> Consensus<T> {
    /// Compares all samples, giving the first read failure precedence over disagreement.
    pub fn agree(values: impl IntoIterator<Item = Result<T, ReasonId>>) -> Self {
        let mut values = values.into_iter();
        let first = match values.next() {
            Some(Ok(value)) => value,
            Some(Err(reason)) => return Self::Unavailable(reason),
            None => return Self::Unavailable(ReasonId("selection.empty".into())),
        };
        let mut mixed = false;
        for value in values {
            match value {
                Ok(value) => mixed |= value != first,
                Err(reason) => return Self::Unavailable(reason),
            }
        }
        if mixed {
            Self::Mixed
        } else {
            Self::Same(first)
        }
    }
}

impl Consensus<UiValue> {
    fn reflect(values: impl IntoIterator<Item = Result<UiValue, ReasonId>>) -> Self {
        match Self::agree(values) {
            Self::Same(UiValue::Null) => Self::SameNull,
            consensus => consensus,
        }
    }
}

/// Animation state of a reflected field at the current playhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyframeMark {
    /// The field cannot be animated through reflection.
    Unsupported,
    /// The field has no active animation.
    Unanimated,
    /// The field is animated but has no key at the current time.
    AnimatedUnkeyed,
    /// A key exists at the current playhead position.
    KeyedAtPlayhead,
}

/// Origin of a field value in a document with inheritance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OverrideState {
    /// The field has no override mechanism.
    Unsupported,
    /// The field uses the inherited value.
    Inherited,
    /// A local value takes precedence over the inherited one.
    Overridden,
}

/// Persist this value with the pane's settings. Group identity comes from `FieldMeta::category`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SectionFolds(BTreeSet<(SchemaId, GroupId)>);

impl SectionFolds {
    /// Checks the saved fold preference for a section within one schema.
    pub fn is_folded(&self, schema: &SchemaId, group: &GroupId) -> bool {
        self.0.contains(&(schema.clone(), group.clone()))
    }

    /// Records or removes a collapsed-section preference.
    pub fn set(&mut self, schema: SchemaId, group: GroupId, folded: bool) {
        if folded {
            self.0.insert((schema, group));
        } else {
            self.0.remove(&(schema, group));
        }
    }

    /// Iterates saved schema and group pairs for persistence.
    pub fn folded(&self) -> impl Iterator<Item = (&SchemaId, &GroupId)> {
        self.0.iter().map(|(schema, group)| (schema, group))
    }
}

/// Pending field input retained independently of the last accepted value.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDraft {
    pub(crate) mode: EditMode,
    pub(crate) issue: Option<WriteRejection>,
}

impl FieldDraft {
    /// Operation to apply to the captured field values.
    pub fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Last write failure available to the field editor.
    pub fn issue(&self) -> Option<&WriteRejection> {
        self.issue.as_ref()
    }
}

/// Projection of one independently editable vector component.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelView {
    pub(crate) channel: VectorChannel,
    pub(crate) label: &'static str,
    pub(crate) value: Consensus<UiValue>,
    pub(crate) draft: Option<FieldDraft>,
}

impl ChannelView {
    /// Component addressed by edits from this row.
    pub fn channel(&self) -> VectorChannel {
        self.channel
    }

    /// Display label for the component.
    pub fn label(&self) -> &'static str {
        self.label
    }

    /// Agreement on this component across the selection.
    pub fn value(&self) -> &Consensus<UiValue> {
        &self.value
    }

    /// Pending component edit, independent of a whole-vector draft.
    pub fn draft(&self) -> Option<&FieldDraft> {
        self.draft.as_ref()
    }
}

/// Reflected field row with selection state and nested editors for a skin.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldView {
    pub(crate) meta: FieldMeta,
    pub(crate) value: Consensus<UiValue>,
    pub(crate) channels: Vec<ChannelView>,
    pub(crate) presence: Option<Consensus<bool>>,
    pub(crate) keyframe: Consensus<KeyframeMark>,
    pub(crate) override_state: Consensus<OverrideState>,
    pub(crate) read_only: bool,
    pub(crate) read_only_reason: Option<SmolStr>,
    pub(crate) driven: bool,
    pub(crate) favorite: bool,
    pub(crate) draft: Option<FieldDraft>,
    pub(crate) widget: Option<FieldWidget>,
    pub(crate) children: Vec<FieldView>,
    pub(crate) map_key: Option<DraftId>,
    pub(crate) list_index: Option<usize>,
    pub(crate) asset_status: Option<&'static str>,
    pub(crate) missing_count: usize,
    pub(crate) incompatible_count: usize,
}

impl FieldView {
    /// Schema descriptor used for labels, validation, and editor selection.
    pub fn meta(&self) -> &FieldMeta {
        &self.meta
    }

    /// Agreement on the entire field across the selected objects.
    pub fn value(&self) -> &Consensus<UiValue> {
        &self.value
    }

    /// Independently editable components for vector fields.
    pub fn channels(&self) -> &[ChannelView] {
        &self.channels
    }

    /// Whether optional values are present across targets, when applicable.
    pub fn presence(&self) -> Option<&Consensus<bool>> {
        self.presence.as_ref()
    }

    /// Agreement on animation status at the playhead.
    pub fn keyframe(&self) -> &Consensus<KeyframeMark> {
        &self.keyframe
    }

    /// Agreement on local versus inherited values.
    pub fn override_state(&self) -> &Consensus<OverrideState> {
        &self.override_state
    }

    /// Whether writes from this row are disabled.
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Explanation to show when the field cannot be edited.
    pub fn read_only_reason(&self) -> Option<&str> {
        self.read_only_reason.as_deref()
    }

    /// Whether a driver controls the field's value.
    pub fn driven(&self) -> bool {
        self.driven
    }

    /// Whether the host marked this path as a favorite.
    pub fn favorite(&self) -> bool {
        self.favorite
    }

    /// Pending whole-field edit and its validation feedback.
    pub fn draft(&self) -> Option<&FieldDraft> {
        self.draft.as_ref()
    }

    /// Specialized editor chosen by the widget registry, if any.
    pub fn widget(&self) -> Option<&FieldWidget> {
        self.widget.as_ref()
    }

    /// Nested rows for structured or collection values.
    pub fn children(&self) -> &[FieldView] {
        &self.children
    }

    /// Stable key draft identity for a map entry.
    pub fn map_key(&self) -> Option<DraftId> {
        self.map_key
    }

    /// Zero-based position for a list element.
    pub fn list_index(&self) -> Option<usize> {
        self.list_index
    }

    /// Structured inventory status for an asset field (`"ok"`, `"missing"`, or `"incompatible"`),
    /// populated when an asset catalog is synced.
    pub fn asset_status(&self) -> Option<&str> {
        self.asset_status
    }

    /// Number of selected targets whose asset reference is missing from the catalog.
    pub fn missing_count(&self) -> usize {
        self.missing_count
    }

    /// Number of selected targets whose asset reference is incompatible with the field's types.
    pub fn incompatible_count(&self) -> usize {
        self.incompatible_count
    }
}

/// Group of matching fields with its effective expansion state.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionView {
    pub(crate) id: GroupId,
    pub(crate) expanded: bool,
    pub(crate) fields: Vec<FieldView>,
}

impl SectionView {
    /// Takes ownership of the projected rows without cloning nested field data.
    pub fn into_fields(self) -> Vec<FieldView> {
        self.fields
    }

    /// Schema-local key used for fold preferences.
    pub fn id(&self) -> &GroupId {
        &self.id
    }

    /// Whether the skin should display the matching rows.
    pub fn expanded(&self) -> bool {
        self.expanded
    }

    /// Field rows retained by the current filter.
    pub fn fields(&self) -> &[FieldView] {
        &self.fields
    }
}

/// Snapshot of the inspector projection for a skin to render.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct InspectorView {
    /// Reflected schema in effect, if one is available.
    pub schema: Option<SchemaId>,
    /// Search text used to compute the visible field groups.
    pub filter: SmolStr,
    /// Matching fields in host preference order, independent of section folds.
    pub favorites: Vec<FieldView>,
    /// Nonempty groups of matching fields in presentation order.
    pub sections: Vec<SectionView>,
}

impl InspectorView {
    /// Borrows matching favorites in host preference order.
    pub fn favorites(&self) -> &[FieldView] {
        &self.favorites
    }
}

pub(crate) struct ReadTarget<'a> {
    pub(crate) id: TargetRef,
    pub(crate) object: Option<&'a dyn UiReflect>,
    pub(crate) schema: Option<Cow<'static, UiSchema>>,
}

#[derive(Debug)]
pub(crate) struct Sample {
    pub(crate) id: TargetRef,
    pub(crate) value: Result<UiValue, ReasonId>,
    pub(crate) local_override: Option<Option<UiValue>>,
    pub(crate) keyframe: Option<(KeyframeAddress, Option<UiValue>)>,
    pub(crate) animated: bool,
    pub(crate) read_only: Option<SmolStr>,
}

impl ReadTarget<'_> {
    pub(crate) fn read(&self, meta: &FieldMeta) -> Sample {
        let mut sample = Sample {
            id: self.id,
            value: Err(ReasonId("target.unavailable".into())),
            local_override: None,
            keyframe: None,
            animated: false,
            read_only: None,
        };
        let Some(object) = self.object else {
            return sample;
        };
        let path = meta.path().as_str();
        let Some(target_kind) = self
            .schema
            .as_ref()
            .and_then(|schema| schema.field_kind(path))
            .filter(|target_kind| crate::inspector::kinds_compatible(target_kind, meta.kind()))
        else {
            sample.value = Err(ReasonId("field.incompatible".into()));
            return sample;
        };
        sample.value = match object.get_field(path) {
            Some(value) if target_kind.accepts_value(&value) => Ok(value),
            Some(_) => Err(ReasonId("field.incompatible".into())),
            None => Err(ReasonId("field.unavailable".into())),
        };
        sample.local_override = object.field_override(path);
        sample.keyframe = object.field_keyframe_address(path).and_then(|address| {
            object
                .field_keyframe_at(path, address)
                .map(|value| (address, value))
        });
        sample.animated =
            matches!(sample.keyframe, Some((_, None))) && object.field_is_animated(path);
        sample.read_only = object.read_only_reason(path);
        sample
    }
}

#[derive(Debug)]
pub(crate) struct FieldSnapshot {
    pub(crate) refresh_revision: u64,
    pub(crate) meta: FieldMeta,
    pub(crate) samples: Vec<Sample>,
    pub(crate) children: Vec<SmolStr>,
    pub(crate) map_key: Option<DraftId>,
    pub(crate) list_index: Option<usize>,
}

impl FieldSnapshot {
    pub(crate) fn read_only(&self) -> bool {
        self.meta.read_only()
            || self
                .samples
                .iter()
                .any(|sample| sample.value.is_err() || sample.read_only.is_some())
    }

    pub(crate) fn view(
        &self,
        widget: Option<&FieldWidget>,
        driven: bool,
        favorite: bool,
        draft: impl Fn(Option<VectorChannel>) -> Option<FieldDraft>,
        children: Vec<FieldView>,
    ) -> FieldView {
        FieldView {
            meta: self.meta.clone(),
            read_only: driven || self.read_only(),
            driven,
            favorite,
            read_only_reason: self
                .samples
                .iter()
                .find_map(|sample| sample.read_only.clone()),
            value: Consensus::reflect(self.samples.iter().map(|sample| sample.value.clone())),
            channels: payload_kind(self.meta.kind())
                .channels()
                .iter()
                .map(|meta| ChannelView {
                    channel: meta.channel(),
                    label: meta.label(),
                    value: Consensus::reflect(self.samples.iter().map(|sample| {
                        let value = sample.value.as_ref().map_err(Clone::clone)?;
                        if *value == UiValue::Null {
                            Ok(UiValue::Null)
                        } else {
                            component(value, meta.channel())
                                .ok_or_else(|| ReasonId("channel.unavailable".into()))
                        }
                    })),
                    draft: draft(Some(meta.channel())),
                })
                .collect(),
            presence: matches!(self.meta.kind(), FieldKind::Optional(_))
                .then(|| self.consensus(|value| *value != UiValue::Null)),
            keyframe: Consensus::agree(self.samples.iter().map(|sample| {
                sample.value.as_ref().map_err(Clone::clone)?;
                Ok(match sample.keyframe {
                    None => KeyframeMark::Unsupported,
                    Some((_, Some(_))) => KeyframeMark::KeyedAtPlayhead,
                    Some((_, None)) if sample.animated => KeyframeMark::AnimatedUnkeyed,
                    Some((_, None)) => KeyframeMark::Unanimated,
                })
            })),
            override_state: Consensus::agree(self.samples.iter().map(|sample| {
                sample.value.as_ref().map_err(Clone::clone)?;
                Ok(match sample.local_override {
                    None => OverrideState::Unsupported,
                    Some(None) => OverrideState::Inherited,
                    Some(Some(_)) => OverrideState::Overridden,
                })
            })),
            draft: draft(None),
            widget: widget.cloned(),
            children,
            map_key: self.map_key,
            list_index: self.list_index,
            asset_status: None,
            missing_count: 0,
            incompatible_count: 0,
        }
    }

    fn consensus<T: PartialEq>(&self, project: impl Fn(&UiValue) -> T) -> Consensus<T> {
        Consensus::agree(
            self.samples
                .iter()
                .map(|sample| sample.value.as_ref().map(&project).map_err(Clone::clone)),
        )
    }
}

pub(crate) fn component(value: &UiValue, channel: VectorChannel) -> Option<UiValue> {
    match value {
        UiValue::Color(color) => {
            let scalar = color.to_array()[channel.index()];
            scalar.is_finite().then(|| UiValue::F64(f64::from(scalar)))
        }
        _ => channel.project(value),
    }
}
