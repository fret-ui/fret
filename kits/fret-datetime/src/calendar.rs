//! Gregorian month projection and selection over injected civil dates.

use std::{
    collections::BTreeSet,
    fmt,
    iter::successors,
    sync::{Arc, OnceLock},
    time::Duration,
};

use fret_core::{
    Modifiers, TransactionId,
    input::{KeyCode, NavDirection},
};

use crate::{
    CalendarLocaleLabels, Date, DateTimeParseError, Weekday, calendar_snapshot::CalendarSnapshot,
};
use thiserror::Error;

const COLUMNS: usize = 7;
pub(crate) const MAX_WEEKS_PER_MONTH: usize = 6;
const MAX_CELLS: usize = COLUMNS * MAX_WEEKS_PER_MONTH;

/// A day view can display up to one year of consecutive months.
pub const MAX_VISIBLE_MONTHS: usize = 12;
const MAX_FOCUS_STEPS: usize = 366;
// Page availability also runs during projection. Bound searches even for an opaque
// predicate that rejects every date and supplies no civil bounds.
const MAX_PAGE_PROBES: usize = 24;
const SECONDS_PER_DAY: u64 = 86_400;

/// Weekday assigned to the first column of each calendar row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekStart(Weekday);

impl WeekStart {
    /// Starts the calendar week on the specified weekday.
    pub const fn new(day: Weekday) -> Self {
        Self(day)
    }

    /// Returns the leading weekday of the grid.
    pub const fn weekday(self) -> Weekday {
        self.0
    }
}

impl Default for WeekStart {
    fn default() -> Self {
        Self(Weekday::Monday)
    }
}

impl WeekStart {
    /// Yields all seven headings in display order, starting with this weekday.
    pub fn weekdays(self) -> impl ExactSizeIterator<Item = Weekday> {
        (0..7).map(move |offset| self.0.wrapping_add(offset))
    }

    fn column(self, date: Date) -> i32 {
        i32::from(date.weekday().since(self.0))
    }
}

/// A normalized, inclusive range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateRange {
    start: Date,
    end: Date,
}

impl DateRange {
    /// Orders the two endpoints chronologically, allowing a one-day range.
    pub fn new(a: Date, b: Date) -> Self {
        Self {
            start: a.min(b),
            end: a.max(b),
        }
    }

    /// First civil date included in the range.
    pub fn start(self) -> Date {
        self.start
    }

    /// Last civil date included in the range.
    pub fn end(self) -> Date {
        self.end
    }

    /// Number of nights between the endpoints. A same-day range has a span of zero.
    pub fn span(self) -> u32 {
        (self.end.duration_since(self.start).as_secs() / SECONDS_PER_DAY as i64) as u32
    }

    /// Tests membership including both endpoints.
    pub fn contains(self, date: Date) -> bool {
        (self.start..=self.end).contains(&date)
    }
}

/// Determines how many endpoints complete a selection.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CalendarSelectionMode {
    /// Choose one civil date per activation.
    #[default]
    Single,
    /// Choose an anchor and then a second endpoint.
    Range,
}

/// Current choice, including a range still awaiting its second endpoint.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CalendarSelection {
    /// No date has been chosen.
    #[default]
    Empty,
    /// One date chosen in single-selection mode.
    Single(Date),
    /// First activation of a range, which may become either endpoint.
    RangePending(Date),
    /// Completed interval with chronologically ordered endpoints.
    Range(DateRange),
}

impl CalendarSelection {
    fn anchor(self) -> Option<Date> {
        match self {
            Self::Empty => None,
            Self::Single(date) | Self::RangePending(date) => Some(date),
            Self::Range(range) => Some(range.start()),
        }
    }
}

/// Disabled dates. Callbacks should be deterministic for the life of the filter.
#[derive(Clone)]
pub enum DateFilter {
    /// Disable exactly the listed civil dates.
    Set(BTreeSet<Date>),
    /// Returns true when the date is disabled. Range checks may scan individual dates.
    Predicate(Arc<dyn Fn(Date) -> bool + Send + Sync>),
    /// Returns true when any date in the inclusive interval is disabled.
    /// Single-date checks pass a one-day interval. A host can use an index for long ranges.
    Interval(Arc<dyn Fn(DateRange) -> bool + Send + Sync>),
}

impl fmt::Debug for DateFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Set(dates) => f.debug_tuple("Set").field(dates).finish(),
            Self::Predicate(_) => f.debug_struct("Predicate").finish_non_exhaustive(),
            Self::Interval(_) => f.debug_struct("Interval").finish_non_exhaustive(),
        }
    }
}

/// Reason a date or interval cannot be accepted.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum DateValidationError {
    /// The draft could not be parsed with the configured format.
    #[error("{0}")]
    InvalidFormat(#[from] DateTimeParseError),
    /// An endpoint lies outside the inclusive date bounds.
    #[error("The date is outside the allowed bounds.")]
    OutOfRange,
    /// The filter excludes a date required for this selection.
    #[error("The selection includes an unavailable date.")]
    DisabledDate,
    /// The number of nights falls outside the allowed span.
    #[error("The range length is outside the allowed span.")]
    InvalidRangeSpan,
    /// The range still needs its second endpoint.
    #[error("Choose an end date.")]
    IncompleteRange,
    /// The selection shape conflicts with the configured mode.
    #[error("The date selection does not match the picker mode.")]
    SelectionMode,
}

/// Inclusive civil bounds, exclusions and span limits for calendar selections.
#[derive(Debug, Default, Clone)]
#[non_exhaustive]
pub struct DateConstraint {
    /// Earliest selectable date, if bounded below.
    pub min_date: Option<Date>,
    /// Latest selectable date, if bounded above.
    pub max_date: Option<Date>,
    /// Additional exclusions within the date bounds.
    pub filter: Option<DateFilter>,
    /// Minimum number of nights between range endpoints.
    pub min_span: Option<u32>,
    /// Maximum number of nights between range endpoints.
    pub max_span: Option<u32>,
    /// Require every day in the inclusive range to be enabled.
    pub exclude_disabled: bool,
}

impl DateConstraint {
    /// Applies overrides while retaining all other settings.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Checks one date against the bounds and filter without applying range span limits.
    pub fn validate_date(&self, date: Date) -> Result<(), DateValidationError> {
        self.validate_range(DateRange::new(date, date), false)
    }

    /// Reports whether a single date passes the bounds and filter.
    pub fn allows(&self, date: Date) -> bool {
        self.validate_date(date).is_ok()
    }

    /// Checks endpoints and span, including interior exclusions when `exclude_disabled` is set.
    pub fn validate_date_range(&self, range: DateRange) -> Result<(), DateValidationError> {
        self.validate_range(range, true)
    }

    fn validate_range(
        &self,
        range: DateRange,
        apply_range_rules: bool,
    ) -> Result<(), DateValidationError> {
        if !self.in_bounds(range.start) || !self.in_bounds(range.end) {
            return Err(DateValidationError::OutOfRange);
        }
        if apply_range_rules && !self.allows_span(range) {
            return Err(DateValidationError::InvalidRangeSpan);
        }
        let disabled = if apply_range_rules && self.exclude_disabled {
            self.has_disabled(range)
        } else {
            self.has_disabled(DateRange::new(range.start, range.start))
                || (range.start != range.end
                    && self.has_disabled(DateRange::new(range.end, range.end)))
        };
        if disabled {
            return Err(DateValidationError::DisabledDate);
        }
        Ok(())
    }

    fn allows_span(&self, range: DateRange) -> bool {
        let span = range.span();
        self.min_span.is_none_or(|min| span >= min) && self.max_span.is_none_or(|max| span <= max)
    }

    fn has_disabled(&self, range: DateRange) -> bool {
        match &self.filter {
            Some(DateFilter::Set(dates)) => dates.range(range.start..=range.end).next().is_some(),
            Some(DateFilter::Interval(has_disabled)) => has_disabled(range),
            Some(DateFilter::Predicate(disabled)) => successors(Some(range.start), |&date| {
                (date < range.end).then(|| date.tomorrow().ok()).flatten()
            })
            .any(|date| disabled(date)),
            None => false,
        }
    }

    fn in_bounds(&self, date: Date) -> bool {
        self.min_date.is_none_or(|min| date >= min) && self.max_date.is_none_or(|max| date <= max)
    }

    fn bound_date(&self, date: Date) -> Date {
        date.max(self.min_date.unwrap_or(Date::MIN))
            .min(self.max_date.unwrap_or(Date::MAX))
    }
}

/// Granularity of the active navigation grid.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CalendarView {
    /// Show dates in weekly rows.
    #[default]
    Day,
    /// Show the months of the focused year.
    Month,
    /// Show a decade with its neighboring years.
    Year,
}

impl CalendarView {
    /// Returns the lowercase view identifier used by skins.
    pub fn key(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    /// Returns the number of cells per row in this view.
    pub fn columns(self) -> usize {
        match self {
            Self::Day => COLUMNS,
            Self::Month | Self::Year => 4,
        }
    }
}

/// A calendar heading dropdown that jumps directly to days in the chosen period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarJump {
    /// Open the heading menu for choosing a month.
    Month,
    /// Open the heading menu for choosing a year.
    Year,
}

impl CalendarJump {
    const fn view(self) -> CalendarView {
        match self {
            Self::Month => CalendarView::Month,
            Self::Year => CalendarView::Year,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct JumpSession {
    kind: CalendarJump,
    origin: Date,
}

/// Calendar layout, navigation and date selection policy.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CalendarOptions {
    /// Weekday shown in the first column.
    pub week_start: WeekStart,
    /// Visible consecutive months, clamped to `1..=MAX_VISIBLE_MONTHS`.
    pub number_of_months: usize,
    /// Move by a visible page instead of a single month on Previous/Next and PageUp/PageDown.
    pub paged_navigation: bool,
    /// Reserve six rows even for months that fit in fewer weeks.
    pub fixed_weeks: bool,
    /// Choose between single dates and two-endpoint ranges.
    pub selection_mode: CalendarSelectionMode,
    /// Rules applied to candidate selections.
    pub constraint: DateConstraint,
    /// Host-supplied civil date to highlight, if known.
    pub today: Option<Date>,
}

impl CalendarOptions {
    /// Applies overrides while retaining all other settings.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Uses the locale's CLDR week start with the standard calendar options.
    pub fn for_locale(locale: &str) -> Self {
        Self {
            week_start: WeekStart(CalendarLocaleLabels::for_locale(locale).first_day_of_week),
            ..Self::default()
        }
    }
}

impl Default for CalendarOptions {
    fn default() -> Self {
        Self {
            week_start: WeekStart::default(),
            number_of_months: 1,
            paged_navigation: false,
            fixed_weeks: true,
            selection_mode: CalendarSelectionMode::Single,
            constraint: DateConstraint::default(),
            today: None,
        }
    }
}

/// One month or year in a drilldown grid. Dates identify the first day of the period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarPeriod {
    /// First day of the represented month or year.
    pub date: Date,
    /// Zero-based row in the period grid.
    pub row: usize,
    /// Zero-based column in the period grid.
    pub column: usize,
    /// Whether this period contains the focus date.
    pub is_focused: bool,
    /// Whether the period has no eligible focus target.
    pub is_disabled: bool,
}

/// Day and interaction flags projected into a particular month grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarCell {
    pub(crate) date: Date,
    pub(crate) in_current_month: bool,
    pub(crate) is_today: bool,
    pub(crate) is_disabled: bool,
    pub(crate) is_selected: bool,
    pub(crate) is_range_start: bool,
    pub(crate) is_range_end: bool,
    pub(crate) is_in_range: bool,
    pub(crate) is_in_preview_range: bool,
    pub(crate) is_focused: bool,
}

impl CalendarCell {
    /// Projects a day into a displayed month using the calendar's selection and focus.
    pub fn new(calendar: &CalendarState, month: Date, date: Date) -> Self {
        let anchor = calendar.selection == CalendarSelection::RangePending(date);
        let disabled = !anchor && !calendar.allows_endpoint(date);
        calendar.cell(month.first_of_month(), date, disabled)
    }

    /// Civil date represented by this cell.
    pub const fn date(&self) -> Date {
        self.date
    }

    /// Whether the date belongs to the grid's own month.
    pub const fn in_current_month(&self) -> bool {
        self.in_current_month
    }

    /// Whether the date matches the host's current date.
    pub const fn is_today(&self) -> bool {
        self.is_today
    }

    /// Whether the grid marks this day unavailable for selection.
    pub const fn is_disabled(&self) -> bool {
        self.is_disabled
    }

    /// Marks a single choice, pending anchor or any day in a completed range.
    pub const fn is_selected(&self) -> bool {
        self.is_selected
    }

    /// Marks the pending anchor or earlier endpoint of a completed range.
    pub const fn is_range_start(&self) -> bool {
        self.is_range_start
    }

    /// Marks the later endpoint of a completed range.
    pub const fn is_range_end(&self) -> bool {
        self.is_range_end
    }

    /// Includes both endpoints and all intervening days of a completed range.
    pub const fn is_in_range(&self) -> bool {
        self.is_in_range
    }

    /// Includes the anchor and hovered endpoint of a valid preview.
    pub const fn is_in_preview_range(&self) -> bool {
        self.is_in_preview_range
    }

    /// Marks the grid cell that owns keyboard focus for this date.
    pub const fn is_focused(&self) -> bool {
        self.is_focused
    }
}

/// Rows are in week-start order. Empty slots pad weeks at the limits of the civil date type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthGrid {
    month: Date,
    week_start: WeekStart,
    row_count: usize,
    cells: [Option<CalendarCell>; MAX_CELLS],
}

impl MonthGrid {
    /// Returns the first day of the month represented by this grid.
    pub fn month(&self) -> Date {
        self.month
    }

    /// Returns the weekday that begins each row.
    pub fn week_start(&self) -> WeekStart {
        self.week_start
    }

    /// Returns visible cells in row order, with gaps at civil date limits.
    pub fn cells(&self) -> &[Option<CalendarCell>] {
        &self.cells[..self.row_count * COLUMNS]
    }

    /// Iterates over visible weeks in groups of seven cells.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &[Option<CalendarCell>; COLUMNS]> {
        self.cells().as_chunks::<COLUMNS>().0.iter()
    }

    /// The focused date if visible and enabled, including a pending range start.
    pub fn active_date(&self) -> Option<Date> {
        self.cells()
            .iter()
            .flatten()
            .find(|cell| cell.is_focused && !cell.is_disabled)
            .map(|cell| cell.date)
    }
}

/// Outcome of navigating or activating the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarKeyAction {
    /// The input was outside the calendar's key bindings.
    Ignored,
    /// The action was recognized but left the calendar unchanged.
    Unchanged,
    /// The navigation cursor moved to this date.
    FocusMoved(Date),
    /// Activation produced a new choice or pending range anchor.
    SelectionChanged(CalendarSelection),
    /// Navigation switched to this grid granularity.
    ViewChanged(CalendarView),
}

/// Retains the visible months, focus, selection and provisional range for one calendar.
#[derive(Debug)]
pub struct CalendarState {
    options: CalendarOptions,
    month: Date,
    focused: Date,
    view: CalendarView,
    selection: CalendarSelection,
    preview: Option<DateRange>,
    jump: Option<JumpSession>,
    keyboard_reveal: Option<TransactionId>,
    // Contiguous dates already checked for the current range anchor.
    clear_range: Option<DateRange>,
    snapshot: OnceLock<CalendarSnapshot>,
}

impl CalendarState {
    /// Starts on the supplied day when enabled. Otherwise searches the month forward, then backward.
    pub fn new(date: Date, mut options: CalendarOptions) -> Self {
        options.number_of_months = options.number_of_months.clamp(1, MAX_VISIBLE_MONTHS);
        let date = options.constraint.bound_date(date);
        let mut state = Self {
            options,
            month: date.first_of_month(),
            focused: date,
            view: CalendarView::Day,
            selection: CalendarSelection::Empty,
            preview: None,
            jump: None,
            keyboard_reveal: None,
            clear_range: None,
            snapshot: OnceLock::new(),
        };
        state.month = state.clamp_viewport(state.month);
        state.focused = state
            .enabled_in_month(date, 1)
            .or_else(|| state.enabled_on_day_page(state.month, 1))
            .unwrap_or(date);
        state
    }

    /// Borrows the effective layout and selection policy.
    pub fn options(&self) -> &CalendarOptions {
        &self.options
    }

    /// Returns the first day of the leading visible month.
    pub fn month(&self) -> Date {
        self.month
    }

    /// Returns the civil date used for keyboard navigation.
    pub fn focused_date(&self) -> Date {
        self.focused
    }

    /// Returns the current choice, including any pending range anchor.
    pub fn selection(&self) -> CalendarSelection {
        self.selection
    }

    /// Updates or clears the host-supplied today marker.
    pub fn set_today(&mut self, today: Option<Date>) {
        if self.options.today != today {
            self.options.today = today;
            self.snapshot.take();
        }
    }

    /// Applies a choice only if its mode and constraints match, returning whether it was accepted.
    pub fn set_selection(&mut self, selection: CalendarSelection) -> bool {
        use CalendarSelection::{Empty, Range, RangePending, Single};
        let constraint = &self.options.constraint;
        let allowed = match (self.options.selection_mode, selection) {
            (_, Empty) => true,
            (CalendarSelectionMode::Single, Single(date))
            | (CalendarSelectionMode::Range, RangePending(date)) => constraint.allows(date),
            (CalendarSelectionMode::Range, Range(range)) => {
                constraint.validate_date_range(range).is_ok()
            }
            _ => false,
        };
        if allowed {
            self.restore_selection(selection);
        }
        allowed
    }

    pub(crate) fn restore_selection(&mut self, selection: CalendarSelection) {
        // Retire the old cursor before anchoring focus and viewport to the new value.
        self.cancel_jump();
        self.replace_selection(selection);
        if let Some(date) = selection.anchor() {
            self.keyboard_reveal = None;
            self.focused = date;
            self.month = self.viewport_for(date);
        }
    }

    pub(crate) fn replace_selection(&mut self, selection: CalendarSelection) {
        self.snapshot.take();
        self.selection = selection;
        self.preview = None;
        self.clear_range = self
            .crossing_anchor()
            .map(|anchor| DateRange::new(anchor, anchor));
    }

    pub(crate) fn keyboard_reveal(&self) -> Option<TransactionId> {
        self.keyboard_reveal
    }

    pub(crate) fn snapshot(&self) -> &CalendarSnapshot {
        self.snapshot.get_or_init(|| CalendarSnapshot::new(self))
    }

    /// Projects consecutive visible months from the leading pane onward.
    pub fn month_grids(&self) -> impl ExactSizeIterator<Item = MonthGrid> + '_ {
        (0..self.options.number_of_months).map(|index| {
            let month =
                add_months(self.month, 1, index as i32).unwrap_or(Date::MAX.first_of_month());
            self.month_grid(month)
        })
    }

    fn month_grid(&self, month: Date) -> MonthGrid {
        let week_start = self.options.week_start;
        let first_column = week_start.column(month);
        let row_count = self.row_count(month);
        let mut cells = [None; MAX_CELLS];
        let visible = &mut cells[..row_count * COLUMNS];
        let crossing_anchor = self.crossing_anchor();
        for (index, cell) in visible.iter_mut().enumerate() {
            *cell = add_days(month, index as i32 - first_column).map(|date| {
                let disabled = crossing_anchor.is_none() && !self.options.constraint.allows(date);
                self.cell(month, date, disabled)
            });
        }
        if let Some(anchor) = crossing_anchor {
            // Each reachable endpoint shares the interval already checked closer to the anchor.
            let clear = self
                .clear_range
                .unwrap_or_else(|| DateRange::new(anchor, anchor));
            let split = grid_index(month, week_start, anchor).clamp(0, visible.len() as i64);
            let (before, after) = visible.split_at_mut(split as usize);
            self.project_range_endpoints(
                anchor,
                clear.start(),
                before.iter_mut().rev().flatten(),
                true,
            );
            self.project_range_endpoints(anchor, clear.end(), after.iter_mut().flatten(), false);
        }
        if let CalendarSelection::RangePending(anchor) = self.selection {
            for cell in visible.iter_mut().flatten() {
                // The selected start remains the focus owner even when a zero-night
                // range is invalid. Activation still goes through allows_endpoint.
                cell.is_disabled |= !cell.is_range_start
                    && !self
                        .options
                        .constraint
                        .allows_span(DateRange::new(anchor, cell.date));
            }
        }
        MonthGrid {
            month,
            week_start,
            row_count,
            cells,
        }
    }

    fn cell(&self, month: Date, date: Date, is_disabled: bool) -> CalendarCell {
        let (is_selected, is_range_start, is_range_end, is_in_range) = match self.selection {
            CalendarSelection::Empty => (false, false, false, false),
            CalendarSelection::Single(selected) => (date == selected, false, false, false),
            CalendarSelection::RangePending(start) => (date == start, date == start, false, false),
            CalendarSelection::Range(range) => {
                let contains = range.contains(date);
                (contains, date == range.start, date == range.end, contains)
            }
        };
        CalendarCell {
            date,
            in_current_month: date.first_of_month() == month,
            is_today: self.options.today == Some(date),
            is_disabled,
            is_selected,
            is_range_start,
            is_range_end,
            is_in_range,
            is_in_preview_range: self.preview.is_some_and(|range| range.contains(date)),
            is_focused: self.focused == date && self.focus_month() == month,
        }
    }

    fn crossing_anchor(&self) -> Option<Date> {
        match self.selection {
            CalendarSelection::RangePending(anchor) if self.options.constraint.exclude_disabled => {
                Some(anchor)
            }
            _ => None,
        }
    }

    fn project_range_endpoints<'a>(
        &self,
        anchor: Date,
        mut checked: Date,
        cells: impl Iterator<Item = &'a mut CalendarCell>,
        backwards: bool,
    ) {
        let mut reachable = true;
        for cell in cells {
            let extends_checked = if backwards {
                cell.date < checked
            } else {
                cell.date > checked
            };
            if extends_checked {
                reachable = reachable
                    && self.options.constraint.in_bounds(cell.date)
                    && self
                        .options
                        .constraint
                        .max_span
                        .is_none_or(|max| DateRange::new(anchor, cell.date).span() <= max)
                    && !self
                        .options
                        .constraint
                        .has_disabled(DateRange::new(checked, cell.date));
                checked = cell.date;
            }
            cell.is_disabled = !reachable;
        }
    }

    fn allows_endpoint(&self, date: Date) -> bool {
        let constraint = &self.options.constraint;
        if let CalendarSelection::RangePending(anchor) = self.selection {
            if let Some(clear) = self.clear_range {
                let edge = date.clamp(clear.start(), clear.end());
                return constraint.in_bounds(date)
                    && constraint.allows_span(DateRange::new(anchor, date))
                    && (edge == date || !constraint.has_disabled(DateRange::new(edge, date)));
            }
            constraint
                .validate_date_range(DateRange::new(anchor, date))
                .is_ok()
        } else {
            constraint.allows(date)
        }
    }

    fn row_count(&self, month: Date) -> usize {
        if self.options.fixed_weeks {
            MAX_WEEKS_PER_MONTH
        } else {
            let column = self.options.week_start.column(month) as usize;
            (column + month.days_in_month() as usize).div_ceil(COLUMNS)
        }
    }

    fn clamp_viewport(&self, month: Date) -> Date {
        let last_start =
            add_months(Date::MAX, 1, 1 - self.options.number_of_months as i32).unwrap_or(Date::MIN);
        month.min(last_start)
    }

    /// Returns the first day of the trailing visible month.
    pub fn last_month(&self) -> Date {
        self.last_month_from(self.month)
    }

    fn last_month_from(&self, month: Date) -> Date {
        add_months(month, 1, self.options.number_of_months as i32 - 1)
            .unwrap_or(Date::MAX.first_of_month())
    }

    pub(crate) fn owner_month(&self, date: Date) -> Date {
        date.first_of_month().clamp(self.month, self.last_month())
    }

    fn focus_month(&self) -> Date {
        self.owner_month(self.focused)
    }

    fn viewport_for(&self, date: Date) -> Date {
        let month = date.first_of_month();
        if month < self.month {
            let step = if self.options.paged_navigation {
                self.options.number_of_months as i32
            } else {
                1
            };
            let distance = month_number(self.month) - month_number(month);
            add_months(self.month, 1, -((distance - 1) / step + 1) * step).unwrap_or(Date::MIN)
        } else if month > self.last_month() {
            let step = if self.options.paged_navigation {
                self.options.number_of_months as i32
            } else {
                1
            };
            let distance = month_number(month) - month_number(self.last_month());
            self.clamp_viewport(
                add_months(self.month, 1, ((distance - 1) / step + 1) * step).unwrap_or(month),
            )
        } else {
            self.month
        }
    }

    pub(crate) fn shows_date(&self, date: Date) -> bool {
        self.view == CalendarView::Day && self.date_on_page(date, self.month)
    }

    fn date_on_page(&self, date: Date, first: Date) -> bool {
        let owner = date
            .first_of_month()
            .clamp(first, self.last_month_from(first));
        let index = grid_index(owner, self.options.week_start, date);
        (0..(self.row_count(owner) * COLUMNS) as i64).contains(&index)
    }

    /// Previews a valid second endpoint for a pending range, or clears the preview.
    pub fn hover_date(&mut self, date: Option<Date>) {
        let preview = match (self.selection, date) {
            (CalendarSelection::RangePending(start), Some(end)) if self.allows_endpoint(end) => {
                if let Some(clear) = &mut self.clear_range {
                    *clear = DateRange::new(clear.start().min(end), clear.end().max(end));
                }
                Some(DateRange::new(start, end))
            }
            _ => None,
        };
        if self.preview != preview {
            self.preview = preview;
            self.snapshot.take();
        }
    }

    /// Activates an allowed day in day view, starting or completing a range as needed.
    pub fn click_date(&mut self, date: Date) -> CalendarKeyAction {
        if self.view != CalendarView::Day {
            return CalendarKeyAction::Unchanged;
        }
        self.select_date(date, self.viewport_for(date))
    }

    fn select_date(&mut self, date: Date, month: Date) -> CalendarKeyAction {
        if !self.allows_endpoint(date) {
            return CalendarKeyAction::Unchanged;
        }
        let selection = match (self.options.selection_mode, self.selection) {
            (CalendarSelectionMode::Single, _) => CalendarSelection::Single(date),
            (CalendarSelectionMode::Range, CalendarSelection::RangePending(start)) => {
                CalendarSelection::Range(DateRange::new(start, date))
            }
            (CalendarSelectionMode::Range, _) => CalendarSelection::RangePending(date),
        };
        self.month = month;
        self.focused = date;
        self.keyboard_reveal = None;
        self.replace_selection(selection);
        CalendarKeyAction::SelectionChanged(selection)
    }

    /// Reveals and focuses an eligible date without selecting it.
    pub fn focus_date(&mut self, date: Date) -> CalendarKeyAction {
        if !self.allows_endpoint(date) {
            return CalendarKeyAction::Unchanged;
        }
        self.move_focus(date, self.viewport_for(date))
    }

    /// Moves the day viewport by civil months, stopping at the first or last allowed page.
    pub fn navigate_months(&mut self, months: i32) -> CalendarKeyAction {
        if self.view != CalendarView::Day || months == 0 {
            return CalendarKeyAction::Unchanged;
        }
        self.apply_page(months)
    }

    fn day_page_focus(&self, month: Date, months: i32) -> Option<Date> {
        // Shift the day before clamping the viewport so a year jump past a bound
        // lands on the bound itself, even when its month has earlier valid days.
        let date = add_months(self.focus_month(), self.focused.day(), months)
            .unwrap_or(if months < 0 { Date::MIN } else { Date::MAX });
        let direction = months.signum();
        if matches!(self.selection, CalendarSelection::RangePending(_))
            && !self.options.constraint.in_bounds(date)
            && self.date_on_page(self.focused, month)
            && self.allows_endpoint(self.focused)
        {
            return Some(self.focused);
        }
        let date = self.options.constraint.bound_date(date);
        self.enabled_in_month(date, direction).or_else(|| {
            if self.date_on_page(self.focused, month) && self.allows_endpoint(self.focused) {
                return Some(self.focused);
            }
            self.enabled_on_day_page(month, direction)
        })
    }

    fn enabled_on_day_page(&self, month: Date, direction: i32) -> Option<Date> {
        let last = self.last_month_from(month);
        let first_offset = -self.options.week_start.column(month);
        let last_offset =
            self.row_count(last) as i32 * COLUMNS as i32 - self.options.week_start.column(last) - 1;
        let first = add_days(month, first_offset).unwrap_or(Date::MIN);
        let last = add_days(last, last_offset).unwrap_or(Date::MAX);
        let length = DateRange::new(first, last).span() as usize + 1;
        self.find_enabled(if direction > 0 { first } else { last }, direction, length)
    }

    fn shifted_viewport(&self, months: i32) -> Option<Date> {
        let constraint = &self.options.constraint;
        let first = constraint.min_date.unwrap_or(Date::MIN).first_of_month();
        let last = constraint.max_date.unwrap_or(Date::MAX).first_of_month();
        if (months < 0 && self.month <= first) || (months > 0 && self.last_month() >= last) {
            return None;
        }
        let target = if months < 0 {
            let target = add_months(self.month, 1, months).unwrap_or(Date::MIN);
            // Keep aligned multi-month pages when the final partial page still intersects.
            if self.last_month_from(target) < first {
                first
            } else {
                target
            }
        } else {
            add_months(self.month, 1, months).unwrap_or(last).min(last)
        };
        let month = self.clamp_viewport(target);
        (month != self.month).then_some(month)
    }

    /// Returns the granularity currently used for navigation.
    pub fn view(&self) -> CalendarView {
        self.view
    }

    /// Switches grids and clears transient jump and preview state on change.
    pub fn set_view(&mut self, view: CalendarView) -> CalendarKeyAction {
        if self.view == view {
            return CalendarKeyAction::Unchanged;
        }
        self.snapshot.take();
        self.view = view;
        self.jump = None;
        self.keyboard_reveal = None;
        self.preview = None;
        if view == CalendarView::Day {
            self.month = self.viewport_for(self.focused);
        }
        CalendarKeyAction::ViewChanged(view)
    }

    /// Identifies the active heading dropdown, if any.
    pub fn jump(&self) -> Option<CalendarJump> {
        self.jump.map(|jump| jump.kind)
    }

    /// Opens a heading dropdown or cancels it and restores the original focus.
    pub fn toggle_jump(&mut self, kind: CalendarJump) -> CalendarKeyAction {
        if self.jump() == Some(kind) {
            return self.cancel_jump();
        }
        let origin = self.jump.map_or(self.focused, |jump| jump.origin);
        // The headings describe the leading month even when the day cursor is in a later pane.
        let day = origin.day().min(self.month.days_in_month());
        self.focused = self.month.with().day(day).build().unwrap_or(self.month);
        self.set_view(kind.view());
        self.jump = Some(JumpSession { kind, origin });
        self.snapshot.take();
        CalendarKeyAction::ViewChanged(self.view)
    }

    pub(crate) fn cancel_jump(&mut self) -> CalendarKeyAction {
        let Some(jump) = self.jump else {
            return CalendarKeyAction::Unchanged;
        };
        let month = self.month;
        self.focused = jump.origin;
        let action = self.set_view(CalendarView::Day);
        self.month = month;
        action
    }

    /// Opens the next broader grid. Enter or a period click drills back down.
    pub fn drill_up(&mut self) -> CalendarKeyAction {
        match self.view {
            CalendarView::Day => self.set_view(CalendarView::Month),
            CalendarView::Month => self.set_view(CalendarView::Year),
            CalendarView::Year => CalendarKeyAction::Unchanged,
        }
    }

    /// Returns the first year of the decade containing the focus date.
    pub fn decade(&self) -> i16 {
        self.focused.year().div_euclid(10) * 10
    }

    /// Projects month or year cells in row order and yields nothing in day view.
    pub fn periods(&self) -> impl Iterator<Item = CalendarPeriod> + '_ {
        let view = self.view;
        let columns = view.columns();
        let year = self.focused.year();
        (0..12).filter_map(move |index| {
            let date = match view {
                CalendarView::Day => return None,
                CalendarView::Month => Date::new(year, index as i8 + 1, 1),
                CalendarView::Year => Date::new(self.decade() - 1 + index as i16, 1, 1),
            }
            .ok()?;
            Some(CalendarPeriod {
                date,
                row: index / columns,
                column: index % columns,
                is_focused: date == self.period_start(self.focused),
                is_disabled: self.enabled_in_period(date).is_none(),
            })
        })
    }

    fn period_start(&self, date: Date) -> Date {
        match self.view {
            CalendarView::Year => date.first_of_year(),
            CalendarView::Month => date.first_of_month(),
            CalendarView::Day => date,
        }
    }

    fn enabled_in_period(&self, start: Date) -> Option<Date> {
        let end = match self.view {
            CalendarView::Year => start.last_of_year(),
            CalendarView::Month => start.last_of_month(),
            CalendarView::Day => start,
        }
        .min(self.options.constraint.max_date.unwrap_or(Date::MAX));
        let start = start.max(self.options.constraint.min_date.unwrap_or(Date::MIN));
        let preferred = if self.view == CalendarView::Year {
            add_months(
                start.first_of_year(),
                self.focused.day(),
                i32::from(self.focused.month()) - 1,
            )
        } else {
            add_months(start.first_of_month(), self.focused.day(), 0)
        };
        if start > end {
            return None;
        }
        if let Some(preferred) =
            preferred.filter(|date| (start..=end).contains(date) && self.allows_endpoint(*date))
        {
            return Some(preferred);
        }
        successors(Some(start), |date| date.tomorrow().ok())
            .take_while(|date| *date <= end)
            .find(|date| self.allows_endpoint(*date))
    }

    /// Drills into an enabled period, returning directly to days for a heading jump.
    pub fn click_period(&mut self, date: Date) -> CalendarKeyAction {
        let next = match self.view {
            CalendarView::Month if date.year() == self.focused.year() => CalendarView::Day,
            CalendarView::Year
                if (self.decade() - 1..=self.decade() + 10).contains(&date.year()) =>
            {
                CalendarView::Month
            }
            _ => return CalendarKeyAction::Unchanged,
        };
        let Some(focus) = self.enabled_in_period(self.period_start(date)) else {
            return CalendarKeyAction::Unchanged;
        };
        self.focused = focus;
        if self.jump.is_some() {
            self.month = self.clamp_viewport(focus.first_of_month());
            return self.set_view(CalendarView::Day);
        }
        self.set_view(next)
    }

    /// Previous/Next navigation for the active grid. A larger step advances one year in day view.
    pub fn navigate_page(&mut self, forward: bool, larger: bool) -> CalendarKeyAction {
        let step = self.page_step(larger) * if forward { 1 } else { -1 };
        self.apply_page(step)
    }

    /// Tests whether the requested page step can reach an eligible focus target.
    pub fn can_navigate_page(&self, forward: bool, larger: bool) -> bool {
        let step = self.page_step(larger) * if forward { 1 } else { -1 };
        self.resolve_page(step).is_some()
    }

    fn apply_page(&mut self, step: i32) -> CalendarKeyAction {
        let Some((date, month)) = self.resolve_page(step) else {
            return CalendarKeyAction::Unchanged;
        };
        self.move_focus(date, month)
    }

    fn resolve_page(&self, mut step: i32) -> Option<(Date, Date)> {
        let stride = self.page_step(false) * step.signum();
        let mut previous = None;
        for _ in 0..MAX_PAGE_PROBES {
            let day_view = self.view == CalendarView::Day;
            let target = if day_view {
                self.shifted_viewport(step)?
            } else {
                self.period_page_target(step)?
            };
            // Clamping to the same boundary twice exhausts this direction.
            if previous == Some(target) {
                break;
            }
            previous = Some(target);
            if day_view {
                if let Some(date) = self.day_page_focus(target, step) {
                    return Some((date, target));
                }
            } else if let Some(date) = self.enabled_on_period_page(target) {
                return Some((date, self.month));
            }
            step = step.checked_add(stride)?;
        }
        None
    }

    fn period_page_target(&self, step: i32) -> Option<Date> {
        let edge = if step > 0 { Date::MAX } else { Date::MIN };
        let target = add_months(self.focused, self.focused.day(), step).unwrap_or(edge);
        let target = self.options.constraint.bound_date(target);
        let page = |date: Date| {
            if self.view == CalendarView::Year {
                date.year().div_euclid(10)
            } else {
                date.year()
            }
        };
        (page(target) != page(self.focused)).then_some(target)
    }

    fn enabled_on_period_page(&self, target: Date) -> Option<Date> {
        self.enabled_in_period(self.period_start(target))
            .or_else(|| {
                let (first, unit, count) = if self.view == CalendarView::Month {
                    (target.first_of_year(), 1, 12)
                } else {
                    let year = (target.year().div_euclid(10) * 10).max(Date::MIN.year());
                    (Date::new(year, 1, 1).ok()?, 12, 10)
                };
                let target_decade = target.year().div_euclid(10);
                (0..count)
                    .filter_map(|index| add_months(first, 1, index * unit))
                    .take_while(|date| {
                        self.view == CalendarView::Month
                            || date.year().div_euclid(10) == target_decade
                    })
                    .find_map(|date| self.enabled_in_period(date))
            })
    }

    fn page_step(&self, larger: bool) -> i32 {
        match self.view {
            CalendarView::Day if larger => 12,
            CalendarView::Day if self.options.paged_navigation => {
                self.options.number_of_months as i32
            }
            CalendarView::Day => 1,
            CalendarView::Month => 12,
            CalendarView::Year => 120,
        }
    }

    fn move_periods(&mut self, offset: i32, step: i32, limit: usize) -> CalendarKeyAction {
        let period = add_months(self.focused, 1, offset).map(|date| self.period_start(date));
        let next = successors(period, |&date| add_months(date, 1, step))
            .take(limit)
            .take_while(|&date| {
                let edge = if step > 0 {
                    self.options.constraint.max_date.unwrap_or(Date::MAX)
                } else {
                    self.options.constraint.min_date.unwrap_or(Date::MIN)
                };
                if step > 0 {
                    date <= edge
                } else {
                    date >= self.period_start(edge)
                }
            })
            .find_map(|date| self.enabled_in_period(date));
        next.map_or(CalendarKeyAction::Unchanged, |date| {
            self.move_focus(date, self.month)
        })
    }

    fn handle_period_key(&mut self, key: &KeyCode, horizontal: i32) -> CalendarKeyAction {
        use KeyCode::{Arrow, End, Enter, Home, NumpadEnter, Space};
        use NavDirection::{Down, Left, Right, Up};
        let unit = if self.view == CalendarView::Month {
            1
        } else {
            12
        };
        let columns = self.view.columns() as i32;
        let step = match key {
            KeyCode::Escape if self.jump.is_some() => return self.cancel_jump(),
            KeyCode::Escape => {
                return self.set_view(if self.view == CalendarView::Year {
                    CalendarView::Month
                } else {
                    CalendarView::Day
                });
            }
            Arrow(Left) => -horizontal,
            Arrow(Right) => horizontal,
            Arrow(Up) => -columns,
            Arrow(Down) => columns,
            Home | End => {
                let index = if self.view == CalendarView::Month {
                    i32::from(self.focused.month()) - 1
                } else {
                    i32::from(self.focused.year() - self.decade()) + 1
                };
                let column = index % columns;
                let start = *key == Home;
                let offset = if start { -column } else { columns - 1 - column };
                let current = month_number(self.period_start(self.focused));
                let edge = (current + offset * unit)
                    .clamp(month_number(Date::MIN), month_number(Date::MAX));
                let edge = if self.view == CalendarView::Year {
                    edge.div_euclid(12) * 12
                } else {
                    edge
                };
                let remaining = (edge - current).unsigned_abs() as usize / unit as usize;
                let row_length = if start {
                    remaining + (columns - column) as usize
                } else {
                    remaining + column as usize + 1
                };
                return self.move_periods(
                    edge - current,
                    if start { unit } else { -unit },
                    row_length,
                );
            }
            Enter | NumpadEnter | Space => return self.click_period(self.focused),
            _ => return CalendarKeyAction::Ignored,
        };
        self.move_periods(step * unit, step * unit, MAX_FOCUS_STEPS)
    }

    /// Routes a key and its modifiers through the active grid's navigation and selection rules.
    pub fn handle_key(
        &mut self,
        key: &KeyCode,
        modifiers: Modifiers,
        rtl: bool,
    ) -> CalendarKeyAction {
        if modifiers.ctrl || modifiers.meta || modifiers.alt {
            return CalendarKeyAction::Ignored;
        }
        let action = self.step_key(key, modifiers.shift, rtl);
        if matches!(
            action,
            CalendarKeyAction::FocusMoved(_) | CalendarKeyAction::ViewChanged(_)
        ) {
            self.keyboard_reveal = Some(TransactionId::allocate());
        }
        action
    }

    fn step_key(&mut self, key: &KeyCode, shift: bool, rtl: bool) -> CalendarKeyAction {
        use KeyCode::{Arrow, End, Enter, Home, NumpadEnter, PageDown, PageUp, Space};
        use NavDirection::{Down, Left, Right, Up};

        let horizontal = if rtl { -1 } else { 1 };
        if matches!(key, PageUp | PageDown) {
            return self.navigate_page(*key == PageDown, shift);
        }
        if self.view != CalendarView::Day {
            return self.handle_period_key(key, horizontal);
        }
        let day_step = match key {
            Arrow(Left) => -horizontal,
            Arrow(Right) => horizontal,
            Arrow(Up) => -7,
            Arrow(Down) => 7,
            Home | End => return self.focus_row_edge(*key == Home),
            Enter | NumpadEnter | Space => return self.activate_focused(),
            _ => return CalendarKeyAction::Ignored,
        };
        let next = successors(self.next_arrow_date(self.focused, day_step), |&date| {
            self.next_arrow_date(date, day_step)
        })
        .take(MAX_FOCUS_STEPS)
        .find(|&date| self.allows_endpoint(date));
        next.map_or(CalendarKeyAction::Unchanged, |date| {
            self.move_focus(date, self.viewport_for(date))
        })
    }

    fn next_arrow_date(&self, date: Date, step: i32) -> Option<Date> {
        let next = add_days(date, step)?;
        if !self.options.constraint.in_bounds(next) {
            return None;
        }
        let (CalendarSelection::RangePending(anchor), Some(min_span)) =
            (self.selection, self.options.constraint.min_span)
        else {
            return Some(next);
        };
        let nights = next.duration_since(anchor).as_secs() / SECONDS_PER_DAY as i64;
        let minimum = i64::from(min_span);
        if nights.abs() >= minimum {
            return Some(next);
        }
        // Skip the entire invalid span while preserving the weekly stride of Up and Down.
        let direction = step.signum();
        let remaining = minimum - nights * i64::from(direction);
        let skip = remaining
            .unsigned_abs()
            .next_multiple_of(u64::from(step.unsigned_abs()));
        add_days(next, i32::try_from(skip).ok()? * direction)
            .filter(|&date| self.options.constraint.in_bounds(date))
    }

    fn activate_focused(&mut self) -> CalendarKeyAction {
        if self.shows_date(self.focused) {
            self.select_date(self.focused, self.month)
        } else {
            CalendarKeyAction::Unchanged
        }
    }

    fn focus_row_edge(&mut self, start: bool) -> CalendarKeyAction {
        let column = self.options.week_start.column(self.focused);
        let offsets: [i32; COLUMNS] = if start {
            std::array::from_fn(|index| index as i32 - column)
        } else {
            std::array::from_fn(|index| 6 - index as i32 - column)
        };
        let next = offsets
            .into_iter()
            .filter_map(|offset| add_days(self.focused, offset))
            .find(|&date| self.allows_endpoint(date));
        next.map_or(CalendarKeyAction::Unchanged, |date| {
            self.move_focus(date, self.month)
        })
    }

    fn move_focus(&mut self, date: Date, month: Date) -> CalendarKeyAction {
        if self.view == CalendarView::Day {
            self.hover_date(Some(date));
        }
        if self.focused == date && self.month == month {
            return CalendarKeyAction::Unchanged;
        }
        self.month = month;
        self.focused = date;
        self.keyboard_reveal = None;
        self.snapshot.take();
        CalendarKeyAction::FocusMoved(date)
    }

    fn enabled_in_month(&self, date: Date, direction: i32) -> Option<Date> {
        let forward = i32::from(date.days_in_month() - date.day()) + 1;
        let backward = i32::from(date.day());
        let search = |step, limit| self.find_enabled(date, step, limit as usize);
        if direction < 0 {
            search(-1, backward).or_else(|| search(1, forward))
        } else {
            search(1, forward).or_else(|| search(-1, backward))
        }
    }

    fn find_enabled(&self, start: Date, step: i32, limit: usize) -> Option<Date> {
        successors(Some(start), |&date| add_days(date, step))
            .take(limit)
            .find(|&date| self.allows_endpoint(date))
    }
}

fn grid_index(month: Date, week_start: WeekStart, date: Date) -> i64 {
    let days = date.duration_since(month).as_secs() / SECONDS_PER_DAY as i64;
    days + i64::from(week_start.column(month))
}

pub(crate) fn add_days(date: Date, days: i32) -> Option<Date> {
    let duration = Duration::from_secs(u64::from(days.unsigned_abs()) * SECONDS_PER_DAY);
    if days < 0 {
        date.checked_sub(duration).ok()
    } else {
        date.checked_add(duration).ok()
    }
}

fn add_months(date: Date, day: i8, months: i32) -> Option<Date> {
    let month = month_number(date).checked_add(months)?;
    let year = i16::try_from(month.div_euclid(12)).ok()?;
    let month = month.rem_euclid(12) as i8 + 1;
    let first = Date::new(year, month, 1).ok()?;
    Date::new(year, month, day.min(first.days_in_month())).ok()
}

pub(crate) fn month_number(date: Date) -> i32 {
    i32::from(date.year()) * 12 + i32::from(date.month()) - 1
}
