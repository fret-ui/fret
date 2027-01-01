//! Segmented civil-time editing and a bounded projection of available slots.

use std::{num::NonZeroU16, time::Duration};

use fret_base::WriteOutcome;
use fret_core::{
    EditSession, Modifiers, TransactionId,
    input::{KeyCode, NavDirection},
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;

use crate::{
    CalendarLocaleLabels, HourCycle, PickerEditKey, PickerUpdate, Time, TimeFormatSpec,
    edit::{PickerSession, key_digit},
    format::to_24_hour,
};

/// Independently focusable part of a formatted clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeSegment {
    /// Hour in the configured twelve- or twenty-four-hour cycle.
    Hour,
    /// Minute within the hour.
    Minute,
    /// Second within the minute, when seconds are shown.
    Second,
    /// Morning or afternoon selector for twelve-hour time.
    Meridiem,
}

impl TimeSegment {
    /// Returns the segment identifier used by clock skins.
    pub fn key(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::Meridiem => "meridiem",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Hour => "Hour",
            Self::Minute => "Minute",
            Self::Second => "Second",
            Self::Meridiem => "AM or PM",
        }
    }
}

/// Behavior when an adjustment crosses a clock limit.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TimeStepPolicy {
    /// Continue across midnight or wrap to the opposite configured bound.
    Wrap,
    /// Stop at the nearest allowed time.
    #[default]
    Clamp,
}

/// Display, stepping, suggestions and bounds for a civil clock editor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimePickerOptions {
    /// Selects the hour cycle and visible precision.
    pub format: TimeFormatSpec,
    /// Supplies localized AM and PM labels.
    pub labels: CalendarLocaleLabels,
    /// Step size for the minute segment. Zero is treated as one.
    pub step_minutes: u16,
    /// Step size for the second segment. Zero is treated as one.
    pub step_seconds: u16,
    /// Controls stepping past the permitted interval.
    pub step_policy: TimeStepPolicy,
    /// Earliest allowed time of day, inclusive.
    pub min_time: Option<Time>,
    /// Latest allowed time of day, inclusive.
    pub max_time: Option<Time>,
    /// Spacing of suggestions on a grid anchored at midnight.
    pub slot_interval_minutes: Option<NonZeroU16>,
}

impl TimePickerOptions {
    /// Applies overrides while retaining all other settings.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl Default for TimePickerOptions {
    fn default() -> Self {
        Self {
            format: TimeFormatSpec::default(),
            labels: CalendarLocaleLabels::default(),
            step_minutes: 1,
            step_seconds: 1,
            step_policy: TimeStepPolicy::Clamp,
            min_time: None,
            max_time: None,
            slot_interval_minutes: None,
        }
    }
}

/// Configuration failure when creating a clock editor.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum TimePickerError {
    /// The lower time bound is later than the upper bound.
    #[error("The minimum time must be at or before the maximum time.")]
    InvertedBounds,
}

/// Numeric domain and displayed text of one spinbutton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentValue {
    pub(crate) segment: TimeSegment,
    pub(crate) value: i8,
    pub(crate) min: i8,
    pub(crate) max: i8,
    pub(crate) step: u16,
    pub(crate) text: SmolStr,
}

impl SegmentValue {
    /// Describes the current value, bounds, step and display text of a time segment.
    pub const fn new(
        segment: TimeSegment,
        value: i8,
        min: i8,
        max: i8,
        step: u16,
        text: SmolStr,
    ) -> Self {
        Self {
            segment,
            value,
            min,
            max,
            step,
            text,
        }
    }

    /// Clock component described by these numeric limits.
    pub const fn segment(&self) -> TimeSegment {
        self.segment
    }

    /// Displayed number, with zero for AM and one for PM.
    pub const fn value(&self) -> i8 {
        self.value
    }

    /// Lowest number for this segment, inclusive.
    pub const fn min(&self) -> i8 {
        self.min
    }

    /// Highest number for this segment, inclusive.
    pub const fn max(&self) -> i8 {
        self.max
    }

    /// Adjustment increment in units of this component.
    pub const fn step(&self) -> u16 {
        self.step
    }

    /// Zero-padded digits or a localized AM or PM label.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// One selectable suggestion on the clock's midnight-based grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeSlot {
    pub(crate) time: Time,
    pub(crate) label: SmolStr,
}

impl TimeSlot {
    /// Pairs a selectable time with its localized label.
    pub const fn new(time: Time, label: SmolStr) -> Self {
        Self { time, label }
    }

    /// Civil time at a whole-minute grid point.
    pub const fn time(&self) -> Time {
        self.time
    }

    /// Suggestion text in the configured clock format.
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// Retains segment focus, pending keystrokes and the current time transaction.
#[derive(Debug)]
pub struct TimePickerState {
    options: TimePickerOptions,
    active: TimeSegment,
    first_digit: Option<(u8, Time)>,
    // An ambiguous prefix is shared by both labels, so its length suffices.
    meridiem_prefix: usize,
    edit: PickerSession<Time>,
}

impl TimePickerState {
    /// Rejects inverted bounds, clamps the initial value and raises zero steps to one.
    pub fn new(value: Time, mut options: TimePickerOptions) -> Result<Self, TimePickerError> {
        let min = options.min_time.unwrap_or(Time::MIN);
        let max = options.max_time.unwrap_or(Time::MAX);
        if min > max {
            return Err(TimePickerError::InvertedBounds);
        }
        options.step_minutes = options.step_minutes.max(1);
        options.step_seconds = options.step_seconds.max(1);
        Ok(Self {
            options,
            active: TimeSegment::Hour,
            first_digit: None,
            meridiem_prefix: 0,
            edit: PickerSession::new(value.clamp(min, max)),
        })
    }

    pub(crate) fn embed(&mut self) {
        self.edit.embed();
    }

    /// Borrows the normalized options used for clock editing.
    pub fn options(&self) -> &TimePickerOptions {
        &self.options
    }

    /// Returns the accepted clock value before pending edits.
    pub fn value(&self) -> Time {
        self.edit.accepted()
    }

    /// Returns the time currently shown, including staged changes.
    pub fn displayed(&self) -> Time {
        self.edit.displayed()
    }

    /// Borrows the edit transaction shared by all clock segments.
    pub fn edit_session(&self) -> &EditSession<Time, Time> {
        self.edit.session()
    }

    /// Identifies the segment receiving keyboard input.
    pub fn active_segment(&self) -> TimeSegment {
        self.active
    }

    /// Lists visible segments in reading order for the active format.
    pub fn segments(&self) -> &'static [TimeSegment] {
        use TimeSegment::{Hour, Meridiem, Minute, Second};
        match (
            self.options.format.hour_cycle,
            self.options.format.show_seconds,
        ) {
            (HourCycle::Hour24, false) => &[Hour, Minute],
            (HourCycle::Hour24, true) => &[Hour, Minute, Second],
            (HourCycle::Hour12, false) => &[Hour, Minute, Meridiem],
            (HourCycle::Hour12, true) => &[Hour, Minute, Second, Meridiem],
        }
    }

    /// Moves focus to a visible segment and returns false for hidden segments.
    pub fn set_active_segment(&mut self, segment: TimeSegment) -> bool {
        if !self.segments().contains(&segment) {
            return false;
        }
        if self.active != segment {
            self.reset_digits();
            self.active = segment;
        }
        true
    }

    /// Returns display text and stepping limits, or `None` for a hidden component.
    pub fn segment_value(&self, segment: TimeSegment) -> Option<SegmentValue> {
        if !self.segments().contains(&segment) {
            return None;
        }
        let time = self.displayed();
        let (min, max) = self.segment_limits(segment);
        let value = self.segment_number(time, segment);
        let step = match segment {
            TimeSegment::Hour | TimeSegment::Meridiem => 1,
            TimeSegment::Minute => self.options.step_minutes,
            TimeSegment::Second => self.options.step_seconds,
        };
        let text = if segment == TimeSegment::Meridiem {
            SmolStr::new(self.options.labels.meridiem(value == 1))
        } else {
            format_smolstr!("{value:02}")
        };
        Some(SegmentValue {
            segment,
            value,
            min,
            max,
            step,
            text,
        })
    }

    /// Handles clock traversal, digit input and adjustment keys.
    pub fn handle_key(
        &mut self,
        key: &KeyCode,
        modifiers: Modifiers,
        rtl: bool,
    ) -> PickerUpdate<Time> {
        use KeyCode::{Arrow, Character, End, Enter, Escape, Home, NumpadEnter};
        use NavDirection::{Down, Left, Right, Up};
        if modifiers.alt || modifiers.ctrl || modifiers.meta {
            return PickerUpdate::ignored();
        }
        match key {
            Arrow(Left | Right) => {
                self.move_segment(*key == Arrow(Right), rtl);
                PickerUpdate::handled()
            }
            KeyCode::PageUp | KeyCode::PageDown => {
                self.step_by(self.active, *key == KeyCode::PageUp, true, false)
            }
            Arrow(Up | Down) => self.step(*key == Arrow(Up)),
            Home | End => self.jump_to_segment_edge(*key == End),
            Enter | NumpadEnter => self.commit(),
            Escape => self.cancel(),
            KeyCode::Backspace if let Some((_, original)) = self.first_digit.take() => {
                self.stage(original, false)
            }
            KeyCode::Backspace | KeyCode::Delete => {
                // Civil time is non-nullable. Clearing resets just this unit to its minimum.
                self.set_segment_value(self.active, self.segment_limits(self.active).0)
            }
            Character(text) if let Some(update) = self.input_meridiem(text) => update,
            _ => key_digit(key).map_or_else(PickerUpdate::ignored, |digit| self.input_digit(digit)),
        }
    }

    fn input_meridiem(&mut self, text: &str) -> Option<PickerUpdate<Time>> {
        if self.options.format.hour_cycle != HourCycle::Hour12 || text.is_empty() {
            return None;
        }
        let prefix = std::mem::take(&mut self.meridiem_prefix);
        let length = text.chars().flat_map(char::to_lowercase).count();
        // Retry from the beginning for a fresh label or a whole IME commit.
        for offset in [prefix, 0] {
            let matches = |label: &str| {
                label
                    .chars()
                    .flat_map(char::to_lowercase)
                    .skip(offset)
                    .take(length)
                    .eq(text.chars().flat_map(char::to_lowercase))
            };
            let value = match (
                matches(&self.options.labels.am),
                matches(&self.options.labels.pm),
            ) {
                (true, false) => 0,
                (false, true) => 1,
                (true, true) => {
                    self.first_digit = None;
                    self.meridiem_prefix = offset + length;
                    return Some(PickerUpdate::handled());
                }
                (false, false) if offset != 0 => continue,
                _ if text.eq_ignore_ascii_case("a") => 0,
                _ if text.eq_ignore_ascii_case("p") => 1,
                _ => return None,
            };
            return Some(self.set_segment_value(TimeSegment::Meridiem, value));
        }
        None
    }

    pub(crate) fn has_pending_input(&self) -> bool {
        self.first_digit.is_some() || self.meridiem_prefix != 0
    }

    /// Drops an incomplete digit pair or meridiem prefix. A host can also call this after an injected idle timeout.
    pub fn reset_digits(&mut self) {
        self.first_digit = None;
        self.meridiem_prefix = 0;
    }

    /// Feeds a decimal digit into the active numeric component.
    pub fn input_digit(&mut self, digit: u8) -> PickerUpdate<Time> {
        if digit > 9 || self.active == TimeSegment::Meridiem {
            return PickerUpdate::ignored();
        }
        self.meridiem_prefix = 0;
        let (min, max) = self.segment_limits(self.active);
        let range = min..=max;
        let mut baseline = self.displayed();
        if let Some((first, original)) = self.first_digit.take() {
            baseline = original;
            let pair = (first * 10 + digit) as i8;
            if range.contains(&pair) {
                return self.complete_digits(baseline, pair);
            }
        }
        if digit * 10 <= max as u8 {
            self.first_digit = Some((digit, baseline));
        } else {
            return self.complete_digits(baseline, digit as i8);
        }
        if range.contains(&(digit as i8)) {
            self.apply_segment(baseline, self.active, digit as i8, false)
        } else {
            PickerUpdate::handled()
        }
    }

    fn complete_digits(&mut self, baseline: Time, value: i8) -> PickerUpdate<Time> {
        let update = self.apply_segment(baseline, self.active, value, false);
        // Typing follows logical clock order, including the trailing meridiem.
        self.move_segment(true, false);
        update
    }

    /// Applies an absolute segment edit, including edits from assistive technology.
    pub fn set_segment_value(&mut self, segment: TimeSegment, value: i8) -> PickerUpdate<Time> {
        self.edit_segment_value(segment, value, false)
    }

    pub(crate) fn edit_segment_value(
        &mut self,
        segment: TimeSegment,
        value: i8,
        commit: bool,
    ) -> PickerUpdate<Time> {
        let (min, max) = self.segment_limits(segment);
        if !self.segments().contains(&segment) || !(min..=max).contains(&value) {
            return PickerUpdate::ignored();
        }
        self.reset_digits();
        self.apply_segment(self.displayed(), segment, value, commit)
    }

    /// Steps the active segment. Minute and second steps carry across clock fields.
    /// A bounded wrap goes to the opposite inclusive bound when the step crosses a limit.
    /// A clamped step first brings an out-of-range draft to the nearest bound.
    pub fn step(&mut self, forward: bool) -> PickerUpdate<Time> {
        self.step_segment(self.active, forward, false)
    }

    pub(crate) fn step_segment(
        &mut self,
        segment: TimeSegment,
        forward: bool,
        commit: bool,
    ) -> PickerUpdate<Time> {
        self.step_by(segment, forward, false, commit)
    }

    fn step_by(
        &mut self,
        segment: TimeSegment,
        forward: bool,
        page: bool,
        commit: bool,
    ) -> PickerUpdate<Time> {
        if !self.set_active_segment(segment) {
            return PickerUpdate::ignored();
        }
        self.reset_digits();
        let time = self.displayed();
        let wrap = self.options.step_policy == TimeStepPolicy::Wrap;
        let (min, max) = self.editing_bounds(time);
        if !wrap && !(min..=max).contains(&time) {
            return self.stage(time.clamp(min, max), commit);
        }
        // Round the nominal 15-unit page up to a whole number of ticks.
        let ticks = |step: u16| {
            let step = u64::from(step);
            if page {
                15_u64.div_ceil(step) * step
            } else {
                step
            }
        };
        let seconds = match segment {
            TimeSegment::Hour if page => 7_200,
            TimeSegment::Hour => 3_600,
            TimeSegment::Minute => 60 * ticks(self.options.step_minutes),
            TimeSegment::Second => ticks(self.options.step_seconds),
            TimeSegment::Meridiem => {
                if wrap {
                    return self.apply_segment(time, segment, i8::from(time.hour() < 12), commit);
                }
                let Some(candidate) = self.with_segment(time, segment, i8::from(forward)) else {
                    return PickerUpdate::ignored();
                };
                return self.stage(candidate.clamp(min, max), commit);
            }
        };
        let duration = Duration::from_secs(seconds);
        if wrap && self.options.min_time.is_none() && self.options.max_time.is_none() {
            let next = if forward {
                time.wrapping_add(duration)
            } else {
                time.wrapping_sub(duration)
            };
            return self.stage(next, commit);
        }
        let next = if forward {
            time.checked_add(duration)
        } else {
            time.checked_sub(duration)
        };
        let next = if wrap {
            next.ok()
                .filter(|value| (min..=max).contains(value))
                .unwrap_or(if forward { min } else { max })
        } else {
            next.map_or(if forward { max } else { min }, |value| {
                value.clamp(min, max)
            })
        };
        self.stage(next, commit)
    }

    /// Yields in-bounds suggestions at the configured minute interval from midnight.
    pub fn slots(&self) -> impl Iterator<Item = TimeSlot> + '_ {
        self.options
            .slot_interval_minutes
            .into_iter()
            .flat_map(|interval| {
                (0..1_440u16)
                    .step_by(usize::from(interval.get()))
                    .filter_map(|minute| {
                        let time =
                            Time::new((minute / 60) as i8, (minute % 60) as i8, 0, 0).ok()?;
                        self.slot_allowed(time).then(|| TimeSlot {
                            time,
                            label: self.options.format.format(time, &self.options.labels),
                        })
                    })
            })
    }

    /// Commits a whole-minute suggestion only if it lies on the enabled grid and within bounds.
    pub fn select_slot(&mut self, time: Time) -> PickerUpdate<Time> {
        let minutes = u16::from(time.hour() as u8) * 60 + u16::from(time.minute() as u8);
        if self
            .options
            .slot_interval_minutes
            .is_none_or(|interval| !minutes.is_multiple_of(interval.get()))
            || time.second() != 0
            || time.subsec_nanosecond() != 0
            || !self.slot_allowed(time)
        {
            return PickerUpdate::ignored();
        }
        self.reset_digits();
        let mut update = PickerUpdate::handled();
        self.edit.begin(&mut update);
        self.edit.commit(time, &mut update);
        update
    }

    /// Finishes digit entry and submits the displayed time.
    pub fn commit(&mut self) -> PickerUpdate<Time> {
        let mut update = PickerUpdate::handled();
        self.edit.commit(self.displayed(), &mut update);
        self.reset_digits();
        update
    }

    /// Attempts to commit when focus leaves the clock editor.
    pub fn blur(&mut self) -> PickerUpdate<Time> {
        self.commit()
    }

    /// Cancels the active edit and clears pending digit or meridiem input.
    pub fn cancel(&mut self) -> PickerUpdate<Time> {
        let mut update = PickerUpdate::ignored();
        let editing = self.edit.cancel(&mut update);
        update.handled = editing || self.has_pending_input();
        self.reset_digits();
        update
    }

    /// Replaces the baseline and retires active edits and pending commits.
    pub fn sync_external(&mut self, time: Time) -> PickerUpdate<Time> {
        let mut update = PickerUpdate::handled();
        self.reset_digits();
        let (min, max) = self.bounds();
        self.edit.replace(time.clamp(min, max), &mut update);
        update
    }

    /// Observes a revision of the current binding while preserving newer local edits.
    pub(crate) fn observe_external(&mut self, time: Time, revision: u64) -> bool {
        let (min, max) = self.bounds();
        self.edit.observe(time.clamp(min, max), revision)
    }

    pub(crate) fn bind_edits(&mut self, binding: TransactionId) -> PickerUpdate<Time> {
        let mut update = PickerUpdate::handled();
        if self.edit.bind(binding, &mut update) {
            self.reset_digits();
        }
        update
    }

    pub(crate) fn edit_binding(&self) -> Option<TransactionId> {
        self.edit.binding()
    }

    pub(crate) fn settle_edit(
        &mut self,
        key: PickerEditKey,
        mut outcome: WriteOutcome<Time>,
    ) -> bool {
        let (min, max) = self.bounds();
        match &mut outcome {
            WriteOutcome::Accepted { canonical, .. }
            | WriteOutcome::Conflict {
                current: canonical, ..
            } => {
                *canonical = (*canonical).clamp(min, max);
            }
            WriteOutcome::Rejected(_) => {}
        }
        self.edit.settle(key, outcome)
    }

    fn segment_limits(&self, segment: TimeSegment) -> (i8, i8) {
        match segment {
            TimeSegment::Hour if self.options.format.hour_cycle == HourCycle::Hour12 => (1, 12),
            TimeSegment::Hour => (0, 23),
            TimeSegment::Minute | TimeSegment::Second => (0, 59),
            TimeSegment::Meridiem => (0, 1),
        }
    }

    fn segment_number(&self, time: Time, segment: TimeSegment) -> i8 {
        match segment {
            TimeSegment::Hour => self.options.format.display_hour(time),
            TimeSegment::Minute => time.minute(),
            TimeSegment::Second => time.second(),
            TimeSegment::Meridiem => i8::from(time.hour() >= 12),
        }
    }

    fn jump_to_segment_edge(&mut self, end: bool) -> PickerUpdate<Time> {
        self.reset_digits();
        let segment = self.active;
        let time = self.displayed();
        let (first, last) = self.segment_limits(segment);
        let (min, max) = self.editing_bounds(time);
        // Search the segment in display order. At a time bound, smaller units
        // may need to move while the chosen value and larger units stay fixed.
        let next = (first..=last)
            .map(|value| if end { first + last - value } else { value })
            .find_map(|value| {
                let candidate = self.with_segment(time, segment, value)?;
                let bounded = candidate.clamp(min, max);
                let same_larger_units = match segment {
                    TimeSegment::Hour if self.options.format.hour_cycle == HourCycle::Hour12 => {
                        bounded.hour() / 12 == candidate.hour() / 12
                    }
                    TimeSegment::Minute => bounded.hour() == candidate.hour(),
                    TimeSegment::Second => {
                        bounded.hour() == candidate.hour() && bounded.minute() == candidate.minute()
                    }
                    _ => true,
                };
                (same_larger_units && self.segment_number(bounded, segment) == value)
                    .then_some(bounded)
            })
            .unwrap_or_else(|| time.clamp(min, max));
        self.stage(next, false)
    }

    fn bounds(&self) -> (Time, Time) {
        (
            self.options.min_time.unwrap_or(Time::MIN),
            self.options.max_time.unwrap_or(Time::MAX),
        )
    }

    fn editing_bounds(&self, displayed: Time) -> (Time, Time) {
        let (min, _) = self.bounds();
        let max = self
            .options
            .max_time
            .unwrap_or_else(|| self.options.format.last_editable_time(displayed).max(min));
        (min, max)
    }

    pub(crate) fn slot_allowed(&self, time: Time) -> bool {
        let (min, max) = self.bounds();
        (min..=max).contains(&time)
    }

    fn move_segment(&mut self, move_right: bool, rtl: bool) {
        self.reset_digits();
        let source = self.segments();
        let mut ordered = [TimeSegment::Hour; 4];
        let segments = &mut ordered[..source.len()];
        segments.copy_from_slice(source);
        // Numeric clock digits (HH:MM[:SS]) stay left-to-right even in RTL locales; only the
        // meridiem flips to the leading edge (AM 09:30), so arrows follow that visual order.
        if rtl && segments.last() == Some(&TimeSegment::Meridiem) {
            segments.rotate_right(1);
        }
        if let Some(index) = segments.iter().position(|&segment| segment == self.active)
            && let Some(next) = index.checked_add_signed(if move_right { 1 } else { -1 })
            && let Some(&segment) = segments.get(next)
        {
            self.active = segment;
        }
    }

    fn apply_segment(
        &mut self,
        time: Time,
        segment: TimeSegment,
        value: i8,
        commit: bool,
    ) -> PickerUpdate<Time> {
        let Some(candidate) = self.with_segment(time, segment, value) else {
            return PickerUpdate::ignored();
        };
        let (min, max) = self.editing_bounds(time);
        // The composite owns validation and can present an out-of-range draft
        // on its time segments before accepting a new civil date and time.
        let draft = if self.edit.is_embedded() {
            candidate
        } else {
            candidate.clamp(min, max)
        };
        self.stage(draft, commit)
    }

    fn with_segment(&self, time: Time, segment: TimeSegment, value: i8) -> Option<Time> {
        let edit = time.with();
        let edit = match segment {
            TimeSegment::Hour if self.options.format.hour_cycle == HourCycle::Hour12 => {
                edit.hour(to_24_hour(value, time.hour() >= 12))
            }
            TimeSegment::Hour => edit.hour(value),
            TimeSegment::Minute => edit.minute(value),
            TimeSegment::Second => edit.second(value),
            TimeSegment::Meridiem => edit.hour(to_24_hour(time.hour(), value == 1)),
        };
        edit.build().ok()
    }

    fn stage(&mut self, time: Time, commit: bool) -> PickerUpdate<Time> {
        let mut update = PickerUpdate::handled();
        if time != self.displayed() {
            self.edit.begin(&mut update);
        }
        if commit {
            self.edit.commit(time, &mut update);
        } else {
            self.edit.live(time, &mut update);
        }
        update
    }
}
