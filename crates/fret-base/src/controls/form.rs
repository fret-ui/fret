//! Headless fields, form groups and PIN editors.

// The runtime loads this module via #[path = "controls/form.rs"].
#[path = "form/field.rs"]
mod field;
#[path = "form/input.rs"]
mod input;
#[path = "form/pin.rs"]
mod pin;
#[path = "form/projection.rs"]
mod projection;
#[path = "form/spec.rs"]
mod spec;
#[path = "form/submission.rs"]
mod submission;
#[path = "form/target.rs"]
mod target;
#[path = "form/validation.rs"]
mod validation;

pub(crate) use field::Field;
pub(super) use field::FieldFeedback;
pub(crate) use pin::PinInput;
pub(super) use pin::PinPasteSnapshot;
pub(crate) use projection::{FieldGroup, FormBehavior};
pub(crate) use spec::{FIELD, FIELDSET, FORM, PIN_INPUT};
pub(super) use target::control_focus_owner;
pub(super) use validation::FormValidation;
pub use validation::{
    CrossFieldRuleId, CrossFieldViolation, FieldValidationState, FormValidationContext,
    ValidationKey,
};
