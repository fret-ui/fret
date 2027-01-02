use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(feature = "canvas")]
pub use fret_canvas::CanvasGesture;
#[cfg(feature = "canvas")]
use fret_canvas::{BezierCurve, GradientRamp};
use fret_data::FieldKind;
#[cfg(feature = "canvas")]
use fret_data::UiValue;
use smol_str::SmolStr;

#[cfg(feature = "canvas")]
use crate::{DocumentEditSink, EditReceipt, InspectorController};
use crate::{SchemaId, WriteRejection, transaction::rejection};

/// Opaque credential identifying one in-flight widget edit gesture captured by
/// [`crate::InspectorController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WidgetGesture(u64);

impl WidgetGesture {
    pub(crate) fn allocate() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The discriminant of a reflection kind, independent of ranges, units, and payload schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldKindId {
    /// Boolean toggle.
    Bool,
    /// Signed integer with optional inclusive bounds.
    Int,
    /// Unsigned integer with optional inclusive bounds.
    UInt,
    /// Floating-point scalar with configurable drag sensitivity.
    Float,
    /// Editable UTF-8 text.
    String,
    /// Choice among declared enum cases.
    Enum,
    /// Two-component vector editor.
    Vec2,
    /// Three-component vector editor.
    Vec3,
    /// Four-component vector editor.
    Vec4,
    /// Linear color with editable alpha.
    Color,
    /// Linear RGB edit preserving each target's alpha.
    Rgb,
    /// Project asset reference picker.
    Asset,
    /// Presence control with an inner value editor.
    Optional,
    /// Ordered collection with indexed elements.
    List,
    /// Collection addressed by editable keys.
    Map,
    /// Structured value with named fields.
    Record,
    /// Fallback category for remaining reflected kinds.
    Other,
}

impl FieldKindId {
    /// Classifies a reflected kind independently of its per-field metadata.
    pub fn of(kind: &FieldKind) -> Self {
        match kind {
            FieldKind::Bool => Self::Bool,
            FieldKind::Int { .. } => Self::Int,
            FieldKind::UInt { .. } => Self::UInt,
            FieldKind::Float { .. } => Self::Float,
            FieldKind::String => Self::String,
            FieldKind::Enum(_) => Self::Enum,
            FieldKind::Vec2 { .. } => Self::Vec2,
            FieldKind::Vec3 { .. } => Self::Vec3,
            FieldKind::Vec4 { .. } => Self::Vec4,
            FieldKind::Color => Self::Color,
            FieldKind::Rgb => Self::Rgb,
            FieldKind::Asset { .. } => Self::Asset,
            FieldKind::Optional(_) => Self::Optional,
            FieldKind::List(_) => Self::List,
            FieldKind::Map { .. } => Self::Map,
            FieldKind::Record(_) => Self::Record,
            _ => Self::Other,
        }
    }

    /// Returns the stable spelling exposed to authored skins.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::UInt => "uint",
            Self::Float => "float",
            Self::String => "string",
            Self::Enum => "enum",
            Self::Vec2 => "vec2",
            Self::Vec3 => "vec3",
            Self::Vec4 => "vec4",
            Self::Color => "color",
            Self::Rgb => "rgb",
            Self::Asset => "asset",
            Self::Optional => "optional",
            Self::List => "list",
            Self::Map => "map",
            Self::Record => "record",
            Self::Other => "other",
        }
    }
}

/// Specialized interaction offered by a registered field editor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldWidgetKind {
    /// Angular value control.
    Angle,
    /// Bit selection over named layers.
    LayerMask,
    /// One-dimensional curve editor.
    Curve1D,
    /// Color gradient editor with editable stops.
    Gradient,
    /// Interaction defined by the host.
    #[default]
    Custom,
}

/// Skin part and interaction used to present a specialized field editor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FieldWidget {
    /// Identifier projected into the skin's `widget` field.
    pub part: SmolStr,
    /// Interaction protocol implemented by this part.
    pub kind: FieldWidgetKind,
}

impl FieldWidget {
    /// Binds a skin part to its interaction protocol.
    pub fn new(part: impl Into<SmolStr>, kind: FieldWidgetKind) -> Self {
        Self {
            part: part.into(),
            kind,
        }
    }
}

/// Resolves schema-specific field tags before falling back to reflected kinds.
#[derive(Debug, Default)]
pub struct FieldWidgetRegistry {
    kinds: HashMap<FieldKindId, FieldWidget>,
    tags: HashMap<SmolStr, FieldWidget>,
    fields: HashMap<SchemaId, HashMap<SmolStr, SmolStr>>,
}

impl FieldWidgetRegistry {
    /// Sets the default editor for a kind and returns its previous mapping.
    pub fn register_kind(&mut self, kind: FieldKindId, widget: FieldWidget) -> Option<FieldWidget> {
        self.kinds.insert(kind, widget)
    }

    /// Associates an editor with a tag and returns the previous mapping.
    pub fn register_tag(
        &mut self,
        tag: impl Into<SmolStr>,
        widget: FieldWidget,
    ) -> Option<FieldWidget> {
        self.tags.insert(tag.into(), widget)
    }

    /// Assigns an editor tag to one field in a specific schema.
    pub fn tag_field(
        &mut self,
        schema: SchemaId,
        field: impl Into<SmolStr>,
        tag: impl Into<SmolStr>,
    ) {
        self.fields
            .entry(schema)
            .or_default()
            .insert(field.into(), tag.into());
    }

    /// Looks up a registered field tag first, then the default editor for the kind.
    pub fn resolve(
        &self,
        schema: &SchemaId,
        field: &str,
        kind: &FieldKind,
    ) -> Option<&FieldWidget> {
        self.fields
            .get(schema)
            .and_then(|fields| fields.get(field))
            .and_then(|tag| self.tags.get(tag))
            .or_else(|| self.kinds.get(&FieldKindId::of(kind)))
    }
}

pub(crate) fn widget_gesture_conflict() -> WriteRejection {
    rejection(
        "widget.gesture",
        "The widget does not own this edit gesture",
    )
}

#[cfg(feature = "canvas")]
impl InspectorController {
    /// Captures the curve and selected fields. Keep the returned credential through settlement.
    pub fn begin_curve(
        &mut self,
        path: &str,
        curve: &mut BezierCurve,
    ) -> Result<Option<CanvasGesture>, WriteRejection> {
        self.require_widget(path, FieldWidgetKind::Curve1D)?;
        self.begin_canvas_widget_edit(path, || {
            curve
                .begin_gesture()
                .then(|| curve.active_gesture())
                .flatten()
        })
    }

    /// Submits a gesture started by [`Self::begin_curve`]. Rejection keeps it available for retry or cancel.
    pub fn commit_curve(
        &mut self,
        path: &str,
        curve: &mut BezierCurve,
        gesture: CanvasGesture,
        encode: impl FnOnce(&BezierCurve) -> UiValue,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        if curve.active_gesture() != Some(gesture) {
            return Err(widget_gesture_conflict());
        }
        self.require_widget(path, FieldWidgetKind::Curve1D)?;
        let widget_gesture = self
            .canvas_widget_gesture(path, gesture)
            .ok_or_else(widget_gesture_conflict)?;
        let receipt = if curve.gesture_changed() {
            Some(self.commit_widget_edit(path, widget_gesture, encode(curve), sink)?)
        } else {
            self.cancel_widget_edit(path, widget_gesture);
            None
        };
        curve.finalize_gesture();
        Ok(receipt)
    }

    /// Cancels the curve gesture and discards its Inspector baseline.
    pub fn cancel_curve(
        &mut self,
        path: &str,
        curve: &mut BezierCurve,
        gesture: CanvasGesture,
    ) -> bool {
        if curve.active_gesture() != Some(gesture) {
            return false;
        }
        let Some(widget_gesture) = self.canvas_widget_gesture(path, gesture) else {
            return false;
        };
        self.cancel_widget_edit(path, widget_gesture) && curve.cancel_gesture()
    }

    /// Captures the ramp and selected fields. Keep the returned credential through settlement.
    pub fn begin_gradient(
        &mut self,
        path: &str,
        gradient: &mut GradientRamp,
    ) -> Result<Option<CanvasGesture>, WriteRejection> {
        self.require_widget(path, FieldWidgetKind::Gradient)?;
        self.begin_canvas_widget_edit(path, || {
            gradient
                .begin_gesture()
                .then(|| gradient.active_gesture())
                .flatten()
        })
    }

    /// Submits a gesture started by [`Self::begin_gradient`]. Rejection keeps it available for retry or cancel.
    pub fn commit_gradient(
        &mut self,
        path: &str,
        gradient: &mut GradientRamp,
        gesture: CanvasGesture,
        encode: impl FnOnce(&GradientRamp) -> UiValue,
        sink: &mut DocumentEditSink<'_>,
    ) -> Result<Option<EditReceipt>, WriteRejection> {
        if gradient.active_gesture() != Some(gesture) {
            return Err(widget_gesture_conflict());
        }
        self.require_widget(path, FieldWidgetKind::Gradient)?;
        let widget_gesture = self
            .canvas_widget_gesture(path, gesture)
            .ok_or_else(widget_gesture_conflict)?;
        let receipt = if gradient.gesture_changed() {
            Some(self.commit_widget_edit(path, widget_gesture, encode(gradient), sink)?)
        } else {
            self.cancel_widget_edit(path, widget_gesture);
            None
        };
        gradient.finalize_gesture();
        Ok(receipt)
    }

    /// Cancels the ramp gesture and discards its Inspector baseline.
    pub fn cancel_gradient(
        &mut self,
        path: &str,
        gradient: &mut GradientRamp,
        gesture: CanvasGesture,
    ) -> bool {
        if gradient.active_gesture() != Some(gesture) {
            return false;
        }
        let Some(widget_gesture) = self.canvas_widget_gesture(path, gesture) else {
            return false;
        };
        self.cancel_widget_edit(path, widget_gesture) && gradient.cancel_gesture()
    }
}
