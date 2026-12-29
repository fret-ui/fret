/// Read-only root projections, grouped by controller tag. Kinds use the
/// descriptor type grammar, including independent list and element nullability.
pub const CONTROLLER_OUTPUTS: &[(&str, &[(&str, &str)])] = &[
    ("toast_viewport", &[("slot_tones", "List<String>?")]),
    ("combobox", &[("selected_labels", "List<String?>?")]),
    (
        "carousel",
        &[
            ("page_count", "Int"),
            ("can_prev", "Bool"),
            ("can_next", "Bool"),
        ],
    ),
    (
        "radial_menu",
        &[("selected_item", "String?"), ("selected_index", "Int?")],
    ),
];
