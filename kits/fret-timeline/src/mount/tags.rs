use fret_data::patch::CustomTagSpec;

pub const DOPE_SHEET_TAG: CustomTagSpec =
    CustomTagSpec::new("timeline_dope_sheet", &[]).with_projected_contract("fret-timeline", 1);
pub const CURVE_EDITOR_TAG: CustomTagSpec =
    CustomTagSpec::new("timeline_curve_editor", &[]).with_projected_contract("fret-timeline", 1);
pub const TIMELINE_TAGS: &[CustomTagSpec] = &[DOPE_SHEET_TAG, CURVE_EDITOR_TAG];
