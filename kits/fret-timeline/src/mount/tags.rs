use fret_data::patch::CustomTagSpec;

/// Tag contract for the projected row and key pane.
pub const DOPE_SHEET_TAG: CustomTagSpec =
    CustomTagSpec::new("timeline_dope_sheet", &[]).with_projected_contract("fret-timeline", 1);
/// Tag contract for the projected numeric curve pane.
pub const CURVE_EDITOR_TAG: CustomTagSpec =
    CustomTagSpec::new("timeline_curve_editor", &[]).with_projected_contract("fret-timeline", 1);
/// Both pane contracts for registration in the host's tag catalog.
pub const TIMELINE_TAGS: &[CustomTagSpec] = &[DOPE_SHEET_TAG, CURVE_EDITOR_TAG];
