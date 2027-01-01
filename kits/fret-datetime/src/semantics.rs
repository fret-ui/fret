//! Controller-owned semantics shared by mounted skins and directly constructed trees.

use smol_str::SmolStr;

use fret_core::{
    NodeId, PseudoState,
    semantics::{
        AriaCurrent, ControlSemantics, HasPopup, SemanticsActions, SemanticsNumeric, SemanticsRole,
    },
};

use crate::{
    CalendarCell, CalendarLocaleLabels, CalendarPeriod, DatePickerState, DatePickerValidation,
    DateSegmentValue, SegmentValue,
};

pub(crate) const CELL_STATES: PseudoState = PseudoState::SELECTED.union(PseudoState::DISABLED);
pub(crate) const DATE_INPUT_STATES: PseudoState = PseudoState::OPEN.union(PseudoState::INVALID);

/// Describes grid dimensions, selection mode and the active descendant for accessibility.
pub fn calendar_grid(
    label: SmolStr,
    rows: usize,
    columns: usize,
    focused: Option<NodeId>,
    multiselectable: bool,
) -> ControlSemantics {
    let mut semantics = ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::Grid;
        semantics.label = Some(label);
        semantics.size_of_set = Some(rows);
        semantics.active_descendant = focused;
        semantics.multiselectable = multiselectable;
    });
    semantics.properties_mut().column_count = Some(columns);
    semantics
}

/// `row` is the zero-based visual row.
pub fn calendar_row(row: usize) -> ControlSemantics {
    ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::Row;
        semantics.position_in_set = row.checked_add(1);
    })
}

/// `column` is the zero-based column in week-start order.
pub fn calendar_cell(
    cell: &CalendarCell,
    column: usize,
    labels: &CalendarLocaleLabels,
) -> ControlSemantics {
    calendar_cell_with_access(cell, column, labels, false)
}

pub(crate) fn calendar_cell_with_access(
    cell: &CalendarCell,
    column: usize,
    labels: &CalendarLocaleLabels,
    read_only: bool,
) -> ControlSemantics {
    let mut state = PseudoState::empty();
    state.set(PseudoState::SELECTED, cell.is_selected);
    state.set(PseudoState::DISABLED, cell.is_disabled);
    let mut semantics = ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::GridCell;
        semantics.label = Some(labels.date_label(cell.date));
        semantics.position_in_set = column.checked_add(1);
        semantics.owned = CELL_STATES;
        semantics.state = state;
        semantics.actions = if cell.is_disabled || read_only {
            SemanticsActions::empty()
        } else {
            SemanticsActions::ACTIVATE
        };
    });
    if cell.is_today {
        semantics.properties_mut().current = Some(AriaCurrent::Date);
    }
    semantics
}

/// Describes a labeled month or year cell and its availability.
pub fn calendar_period(period: &CalendarPeriod, label: SmolStr) -> ControlSemantics {
    let mut state = PseudoState::empty();
    state.set(PseudoState::DISABLED, period.is_disabled);
    ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::GridCell;
        semantics.label = Some(label);
        semantics.position_in_set = period.column.checked_add(1);
        semantics.owned = CELL_STATES;
        semantics.state = state;
        semantics.actions = if period.is_disabled {
            SemanticsActions::empty()
        } else {
            SemanticsActions::ACTIVATE
        };
    })
}

/// Exposes the date draft, validation and popup relationship to assistive technology.
pub fn date_picker_input(state: &DatePickerState, dialog: Option<NodeId>) -> ControlSemantics {
    let open = state.is_open();
    let mut pseudo = PseudoState::empty();
    pseudo.set(PseudoState::OPEN, open);
    pseudo.set(
        PseudoState::INVALID,
        matches!(state.validation(), DatePickerValidation::Invalid(_)),
    );
    let popup_action = if open {
        SemanticsActions::COLLAPSE
    } else {
        SemanticsActions::EXPAND
    };
    ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::ComboBox;
        semantics.owned = DATE_INPUT_STATES;
        semantics.state = pseudo;
        semantics.actions =
            SemanticsActions::EDIT_TEXT | SemanticsActions::SET_VALUE | popup_action;
        semantics.has_popup = Some(HasPopup::Dialog);
        semantics.controls = dialog.into_iter().collect();
    })
}

/// Assigns the dialog role to the calendar popup.
pub fn date_picker_dialog() -> ControlSemantics {
    ControlSemantics::default().with(|semantics| semantics.role = SemanticsRole::Dialog)
}

/// Exposes a clock segment as a spin button with numeric step and localized text.
pub fn time_segment(value: &SegmentValue) -> ControlSemantics {
    spin_button(
        f64::from(value.value),
        f64::from(value.min),
        f64::from(value.max),
        f64::from(value.step),
        value.text.clone(),
    )
}

/// Exposes a date spin button using the placeholder seed when no digits are present.
pub fn date_segment(value: &DateSegmentValue, placeholder_value: i16) -> ControlSemantics {
    // Core exposes numeric limits and value as one record. Empty segments expose the
    // stepping seed numerically and announce their placeholder through value text.
    spin_button(
        f64::from(value.value.unwrap_or(placeholder_value)),
        f64::from(value.min),
        f64::from(value.max),
        1.0,
        value.text.clone(),
    )
}

pub(crate) fn set_segment_error(semantics: &mut ControlSemantics, error: Option<NodeId>) {
    semantics.state.insert(PseudoState::INVALID);
    semantics.properties_mut().error_message = error;
}

fn spin_button(value: f64, min: f64, max: f64, step: f64, text: SmolStr) -> ControlSemantics {
    let mut semantics = ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::SpinButton;
        semantics.actions =
            SemanticsActions::SET_VALUE | SemanticsActions::INCREMENT | SemanticsActions::DECREMENT;
        semantics.numeric = Some(SemanticsNumeric::new(value, min, max, step));
    });
    semantics.properties_mut().valuetext = Some(text);
    semantics
}
