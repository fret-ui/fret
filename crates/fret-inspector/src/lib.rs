//! Hostless reflection inspector, color picker, and project-asset picker.
//!
//! Callers supply reflected targets, a transaction sink, and authored skins. Model-driven skins read
//! descriptor-backed outputs and send edit requests to the controller.
#![cfg_attr(
    feature = "asset",
    doc = r#"
The picker decodes project drag payloads when validating a drop.

```compile_fail,E0624
use fret_inspector::asset::{AssetId, asset_drag_payload};
let payload = asset_drag_payload(AssetId(12));
let _ = AssetId::from_drag_payload(&payload);
```
"#
)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(feature = "asset")]
pub mod asset;
mod collections;
#[cfg(feature = "color")]
pub mod color;
mod document;
mod inspector;
mod model;
mod session;
mod skin;
mod transaction;
mod view;
mod widgets;

#[cfg(feature = "asset")]
pub use asset::AssetRefStatus;
pub use collections::{DraftId, ListEdit, MapKeyDraft};
#[cfg(feature = "color")]
pub use color::ColorPickerSession;
pub use document::{InspectorDocument, ReflectedDocument};
pub use fret_base::WriteRejection;
#[cfg(feature = "color")]
pub use inspector::ColorEditTarget;
#[cfg(feature = "asset")]
pub use inspector::{AssetResolution, AssetSummary};
pub use inspector::{InspectorController, InspectorPin};
pub use model::{InspectorModel, ModelInspectorParts};
pub use session::InspectorSession;
pub use skin::{InspectorAction, InspectorParts, InspectorSkinError};
pub use transaction::{
    DocumentEdit, DocumentEditSink, DocumentId, EditHistory, EditReceipt, EditValue, FieldPatch,
    GestureEditCoalescer, HistoryEntry, HistorySink, InspectorTargets, MergeMode, ReflectedSink,
    TargetEdit, TargetId, TargetRef, TransactionSink,
};
pub use view::{
    ChannelView, Consensus, FieldDraft, FieldView, GroupId, InspectorView, KeyframeMark,
    OverrideState, ReasonId, SchemaId, SectionFolds, SectionView,
};
#[cfg(feature = "canvas")]
pub use widgets::CanvasGesture;
pub use widgets::{FieldKindId, FieldWidget, FieldWidgetKind, FieldWidgetRegistry, WidgetGesture};
