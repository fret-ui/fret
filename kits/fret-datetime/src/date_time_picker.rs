//! Coordinates calendar, date segments, and time segments as one civil DateTime edit.

use fret_base::{EditProposal, WriteOutcome};
use fret_core::{ChangeReason, EditSession, Modifiers, TransactionId, input::KeyCode};
use thiserror::Error;

use crate::{
    CalendarKeyAction, CalendarOptions, CalendarSelection, CalendarSelectionMode, CalendarState,
    CalendarView, Date, DateFieldOptions, DateFieldState, DateSegment, DateTime,
    DateTimeParseError, DateValidationError, PickerEdit, PickerEditKey, PickerUpdate, Time,
    TimePickerError, TimePickerOptions, TimePickerState, TimeSegment, edit::PickerSession,
};

/// Reason the combined civil date and time cannot be accepted.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum DateTimePickerError {
    /// The date component failed validation.
    #[error(transparent)]
    Date(#[from] DateValidationError),
    /// The time component failed validation.
    #[error(transparent)]
    Time(#[from] TimePickerError),
    /// The clock value falls outside the allowed time slots.
    #[error("The time is outside the allowed bounds.")]
    TimeOutOfRange,
}

impl PickerEdit<DateTime> {
    /// Encodes the entire civil value as one absolute host proposal using ISO date-time text.
    /// The typed edit carries the transaction and receipt identifiers for the same proposal.
    pub fn proposal(self, reason: ChangeReason) -> EditProposal {
        EditProposal::absolute(self.value.to_string().into(), self.phase, reason)
    }
}

/// Coordinates date segments, calendar and clock as one civil edit transaction.
#[derive(Debug)]
pub struct DateTimePickerState {
    date: DateFieldState,
    calendar: CalendarState,
    time: TimePickerState,
    validation: Option<DateTimePickerError>,
    edit: PickerSession<DateTime>,
}

impl DateTimePickerState {
    /// The calendar uses the date field's constraints and single-date selection mode.
    pub fn new(
        value: DateTime,
        date_options: DateFieldOptions,
        mut calendar_options: CalendarOptions,
        time_options: TimePickerOptions,
    ) -> Result<Self, DateTimePickerError> {
        calendar_options.selection_mode = CalendarSelectionMode::Single;
        calendar_options.constraint = date_options.constraint.clone();
        let mut date = DateFieldState::new(Some(value.date()), value.date(), date_options)?;
        let mut calendar = CalendarState::new(value.date(), calendar_options);
        calendar.restore_selection(CalendarSelection::Single(value.date()));
        let mut time = TimePickerState::new(value.time(), time_options)?;
        date.embed();
        time.embed();
        let state = Self {
            date,
            calendar,
            time,
            validation: None,
            edit: PickerSession::new(value),
        };
        state.validate(value)?;
        Ok(state)
    }

    /// Returns the accepted civil date and time.
    pub fn value(&self) -> DateTime {
        self.edit.accepted()
    }

    /// Combines the visible drafts when the date segments form a civil date.
    pub fn displayed(&self) -> Option<DateTime> {
        Some(self.date.displayed()?.to_datetime(self.time.displayed()))
    }

    /// Reports the current error while deferring date bounds feedback during digit entry.
    pub fn validation(&self) -> Option<DateTimePickerError> {
        self.validation.filter(|error| {
            *error != DateTimePickerError::Date(DateValidationError::OutOfRange)
                || !self.date.has_pending_digits()
        })
    }

    /// Borrows the transaction covering both components.
    pub fn edit_session(&self) -> &EditSession<DateTime, DateTime> {
        self.edit.session()
    }

    /// Borrows the segmented editor for the date component.
    pub fn date_field(&self) -> &DateFieldState {
        &self.date
    }

    /// Borrows the calendar used to choose a date.
    pub fn calendar(&self) -> &CalendarState {
        &self.calendar
    }

    /// Borrows the clock editor and its available time slots.
    pub fn time_picker(&self) -> &TimePickerState {
        &self.time
    }

    /// Updates or clears the calendar's host-supplied today marker.
    pub fn set_today(&mut self, today: Option<Date>) {
        self.calendar.set_today(today);
    }

    /// Routes subsequent date input to the chosen segment.
    pub fn set_active_date_segment(&mut self, segment: DateSegment) {
        self.time.reset_digits();
        self.date.set_active_segment(segment);
    }

    /// Attempts to direct time input to an available clock segment.
    pub fn set_active_time_segment(&mut self, segment: TimeSegment) -> bool {
        if !self.time.set_active_segment(segment) {
            return false;
        }
        self.date.reset_digits();
        true
    }

    /// Routes a key through the date editor and updates the combined draft.
    pub fn handle_date_key(
        &mut self,
        key: &KeyCode,
        modifiers: Modifiers,
        rtl: bool,
    ) -> PickerUpdate<DateTime> {
        if let Some(update) = self.terminal_key(key, modifiers) {
            return update;
        }
        self.time.reset_digits();
        self.apply_date_segment(|date| date.handle_key(key, modifiers, rtl), false)
    }

    /// Routes a key through the time editor and updates the combined draft.
    pub fn handle_time_key(
        &mut self,
        key: &KeyCode,
        modifiers: Modifiers,
        rtl: bool,
    ) -> PickerUpdate<DateTime> {
        if let Some(update) = self.terminal_key(key, modifiers) {
            return update;
        }
        self.date.reset_digits();
        self.apply_time_segment(|time| time.handle_key(key, modifiers, rtl), false)
    }

    /// Handles calendar navigation and folds date changes into the composite edit.
    pub fn handle_calendar_key(
        &mut self,
        key: &KeyCode,
        modifiers: Modifiers,
        rtl: bool,
    ) -> PickerUpdate<DateTime> {
        if *key == KeyCode::Escape && plain(modifiers) && self.calendar.view() == CalendarView::Day
        {
            return self.revert();
        }
        self.apply_calendar(|calendar| calendar.handle_key(key, modifiers, rtl), false)
    }

    /// Applies a calendar day choice while retaining the clock component.
    pub fn click_date(&mut self, date: Date) -> PickerUpdate<DateTime> {
        self.apply_calendar(|calendar| calendar.click_date(date), false)
    }

    /// Changes calendar granularity without editing the clock.
    pub fn set_calendar_view(&mut self, view: CalendarView) -> CalendarKeyAction {
        self.calendar.set_view(view)
    }

    /// Routes a slot choice through the clock's selection policy.
    pub fn select_time_slot(&mut self, time: Time) -> PickerUpdate<DateTime> {
        self.apply_time_segment(|picker| picker.select_slot(time), false)
    }

    /// Attempts to accept the date and time together.
    pub fn commit(&mut self) -> PickerUpdate<DateTime> {
        let mut update = PickerUpdate::handled();
        self.finish(&mut update);
        update
    }

    /// Reports focus leaving the entire composite.
    pub fn blur(&mut self) -> PickerUpdate<DateTime> {
        self.commit()
    }

    /// Cancels pending changes and restores both accepted components.
    pub fn revert(&mut self) -> PickerUpdate<DateTime> {
        let mut update = PickerUpdate::ignored();
        update.handled = self.edit.cancel(&mut update)
            || self.date.has_pending_digits()
            || self.time.has_pending_input();
        self.restore();
        update
    }

    /// Validates a host value before replacing both components and their drafts.
    pub fn sync_external(
        &mut self,
        value: DateTime,
    ) -> Result<PickerUpdate<DateTime>, DateTimePickerError> {
        self.validate(value)?;
        let mut update = PickerUpdate::handled();
        self.edit.replace(value, &mut update);
        self.restore();
        Ok(update)
    }

    pub(crate) fn apply_calendar(
        &mut self,
        activate: impl FnOnce(&mut CalendarState) -> CalendarKeyAction,
        commit: bool,
    ) -> PickerUpdate<DateTime> {
        match activate(&mut self.calendar) {
            CalendarKeyAction::SelectionChanged(CalendarSelection::Single(date)) => {
                let changed = self.date.displayed() != Some(date);
                self.date.replace(Some(date));
                self.stage(changed, commit)
            }
            CalendarKeyAction::Ignored => PickerUpdate::ignored(),
            _ => PickerUpdate::handled(),
        }
    }

    pub(crate) fn apply_date_segment(
        &mut self,
        edit: impl FnOnce(&mut DateFieldState) -> PickerUpdate<Option<Date>>,
        commit: bool,
    ) -> PickerUpdate<DateTime> {
        let previous = self.date.draft_segments();
        if !edit(&mut self.date).handled {
            return PickerUpdate::ignored();
        }
        let selection = self
            .date
            .displayed()
            .filter(|&date| self.date.options().constraint.allows(date))
            .map_or(CalendarSelection::Empty, CalendarSelection::Single);
        if self.calendar.selection() != selection {
            self.calendar.restore_selection(selection);
        }
        self.stage(previous != self.date.draft_segments(), commit)
    }

    pub(crate) fn apply_time_segment(
        &mut self,
        edit: impl FnOnce(&mut TimePickerState) -> PickerUpdate<Time>,
        commit: bool,
    ) -> PickerUpdate<DateTime> {
        let previous = self.time.displayed();
        if !edit(&mut self.time).handled {
            return PickerUpdate::ignored();
        }
        self.stage(previous != self.time.displayed(), commit)
    }

    pub(crate) fn bind_edits(&mut self, binding: TransactionId) -> PickerUpdate<DateTime> {
        let mut update = PickerUpdate::handled();
        if self.edit.bind(binding, &mut update) {
            self.restore();
        }
        update
    }

    pub(crate) fn edit_binding(&self) -> Option<TransactionId> {
        self.edit.binding()
    }

    pub(crate) fn observe_external(
        &mut self,
        value: DateTime,
        revision: u64,
    ) -> Result<bool, DateTimePickerError> {
        if revision < self.edit.revision() {
            return Ok(false);
        }
        self.validate(value)?;
        let observed = self.edit.observe(value, revision);
        if observed && !self.edit.session().is_active() {
            self.restore();
        }
        Ok(observed)
    }

    pub(crate) fn settle_edit(
        &mut self,
        key: PickerEditKey,
        outcome: WriteOutcome<DateTime>,
    ) -> Result<bool, DateTimePickerError> {
        if !self.edit.awaits_receipt(key) {
            return Ok(false);
        }
        if let WriteOutcome::Accepted {
            canonical,
            revision,
        }
        | WriteOutcome::Conflict {
            current: canonical,
            revision,
        } = &outcome
            && *revision >= self.edit.revision()
        {
            self.validate(*canonical)?;
        }
        let settled = self.edit.settle(key, outcome);
        if settled && !self.edit.session().is_active() {
            self.restore();
        }
        Ok(settled)
    }

    fn terminal_key(
        &mut self,
        key: &KeyCode,
        modifiers: Modifiers,
    ) -> Option<PickerUpdate<DateTime>> {
        if !plain(modifiers) {
            return None;
        }
        match key {
            KeyCode::Enter | KeyCode::NumpadEnter => Some(self.commit()),
            KeyCode::Escape => Some(self.revert()),
            _ => None,
        }
    }

    fn stage(&mut self, changed: bool, commit: bool) -> PickerUpdate<DateTime> {
        let mut update = PickerUpdate::handled();
        if changed {
            self.edit.begin(&mut update);
        }
        if commit {
            self.finish(&mut update);
        } else if let Some(value) = self.displayed() {
            self.validation = self.validate(value).err();
            if self.validation.is_none() {
                self.edit.live(value, &mut update);
            }
        } else if changed {
            self.validation = None;
        }
        update
    }

    fn finish(&mut self, update: &mut PickerUpdate<DateTime>) {
        self.date.reset_digits();
        self.time.reset_digits();
        let candidate = self
            .displayed()
            .ok_or_else(|| {
                let error = if self.date.draft_segments() == [None; 3] {
                    DateTimeParseError::Empty
                } else {
                    DateTimeParseError::InvalidDate
                };
                DateTimePickerError::Date(DateValidationError::InvalidFormat(error))
            })
            .and_then(|value| self.validate(value).map(|()| value));
        match candidate {
            Ok(value) => {
                self.edit.commit(value, update);
                self.restore();
            }
            Err(error) => self.validation = Some(error),
        }
    }

    fn validate(&self, value: DateTime) -> Result<(), DateTimePickerError> {
        self.date.options().constraint.validate_date(value.date())?;
        if !self.time.slot_allowed(value.time()) {
            return Err(DateTimePickerError::TimeOutOfRange);
        }
        Ok(())
    }

    fn restore(&mut self) {
        let value = self.edit.displayed();
        self.date.replace(Some(value.date()));
        self.time.sync_external(value.time());
        let selection = CalendarSelection::Single(value.date());
        if self.calendar.selection() != selection {
            self.calendar.restore_selection(selection);
        }
        self.validation = None;
    }
}

fn plain(modifiers: Modifiers) -> bool {
    !(modifiers.alt || modifiers.ctrl || modifiers.meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::EditPhase;

    #[test]
    fn an_hour_step_recovers_the_nearest_bound_of_an_invalid_time_draft() {
        let date = Date::new(2024, 2, 29).unwrap();
        let clock = |minute| Time::new(9, minute, 0, 0).unwrap();
        let baseline = date.to_datetime(clock(30));
        for (draft, forward, bound) in [(10, true, 15), (50, false, 45)] {
            let mut picker = DateTimePickerState::new(
                baseline,
                DateFieldOptions::default(),
                CalendarOptions::default(),
                TimePickerOptions {
                    min_time: Some(clock(15)),
                    max_time: Some(clock(45)),
                    ..Default::default()
                },
            )
            .unwrap();
            picker.apply_time_segment(
                |time| time.set_segment_value(TimeSegment::Minute, draft),
                false,
            );
            assert_eq!(picker.displayed(), Some(date.to_datetime(clock(draft))));
            assert_eq!(
                picker.validation(),
                Some(DateTimePickerError::TimeOutOfRange)
            );

            let update = picker.apply_time_segment(
                |time| time.step_segment(TimeSegment::Hour, forward, false),
                false,
            );
            let expected = date.to_datetime(clock(bound));
            let edits = update
                .edits()
                .map(|edit| (edit.phase, edit.value))
                .collect::<Vec<_>>();
            assert_eq!(edits, [(EditPhase::Live, expected)]);
            assert_eq!(picker.displayed(), Some(expected));
            assert_eq!(picker.validation(), None);
        }
    }
}
