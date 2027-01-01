//! Hostless Gregorian civil-date calendar, date picker, and time picker controllers for Fret.
//!
//! Callers supply the current civil date and the Fret skin.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod calendar;
pub mod date_field;
pub mod date_picker;
pub mod date_time_picker;
pub mod format;
pub mod mount;
pub mod semantics;
pub mod time_picker;

mod calendar_data;
mod calendar_snapshot;
mod edit;
mod locale;

pub use calendar::{
    CalendarCell, CalendarJump, CalendarKeyAction, CalendarOptions, CalendarPeriod,
    CalendarSelection, CalendarSelectionMode, CalendarState, CalendarView, DateConstraint,
    DateFilter, DateRange, DateValidationError, MonthGrid, WeekStart,
};
pub use calendar_data::CalendarData;
pub use date_field::{DateFieldOptions, DateFieldState, DateSegment, DateSegmentValue};
pub use date_picker::{DatePickerOpenRequest, DatePickerState, DatePickerValidation, DatePreset};
pub use date_time_picker::{DateTimePickerError, DateTimePickerState};
pub use edit::{PickerEdit, PickerEditKey, PickerUpdate};
pub use format::{
    CalendarLocaleLabels, DateFormatSpec, DateOrder, DateTimeParseError, HourCycle, TimeFormatSpec,
};
pub use jiff::civil::{Date, DateTime, Time, Weekday};
pub use time_picker::{
    SegmentValue, TimePickerError, TimePickerOptions, TimePickerState, TimeSegment, TimeSlot,
    TimeStepPolicy,
};
