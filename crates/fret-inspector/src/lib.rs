//! Hostless reflection inspector, color picker, and project-asset picker.
//!
//! Callers supply reflected targets, a transaction sink, and authored skins. Model-driven skins read
//! descriptor-backed outputs and send edit requests to the controller.
//!
//! The picker decodes project drag payloads when validating a drop.
//!
//! ```compile_fail,E0624
//! use fret_inspector::asset::{AssetId, asset_drag_payload};
//! let payload = asset_drag_payload(AssetId(12));
//! let _ = AssetId::from_drag_payload(&payload);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod asset;
mod collections;
pub mod color;
mod document;
mod inspector;
mod model;
mod session;
mod skin;
mod transaction;
mod view;
mod widgets;

pub use asset::AssetRefStatus;
pub use collections::{DraftId, ListEdit, MapKeyDraft};
pub use color::ColorPickerSession;
pub use document::{InspectorDocument, ReflectedDocument};
pub use fret_base::WriteRejection;
pub use inspector::{
    AssetResolution, AssetSummary, ColorEditTarget, InspectorController, InspectorPin,
};
pub use model::{InspectorModel, ModelInspectorParts};
pub use session::InspectorSession;
pub use skin::{InspectorAction, InspectorParts, InspectorSkinError};
pub use transaction::{
    DocumentEdit, DocumentEditSink, DocumentId, EditHistory, EditReceipt, EditValue,
    GestureEditCoalescer, HistoryEntry, HistorySink, InspectorTargets, MergeMode, ReflectedSink,
    TargetEdit, TargetId, TargetRef, TransactionSink,
};
pub use view::{
    ChannelView, Consensus, FieldDraft, FieldView, GroupId, InspectorView, KeyframeMark,
    OverrideState, ReasonId, SchemaId, SectionFolds, SectionView,
};
pub use widgets::{CanvasGesture, FieldKindId, FieldWidget, FieldWidgetKind, FieldWidgetRegistry};
