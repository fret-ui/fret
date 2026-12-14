use fret_data::{UiValue, patch::MountOptions};
use smol_str::SmolStr;

pub(super) const TRACK_CHANGES: MountOptions = MountOptions {
    namespace: None,
    track_changes: true,
    allow_incomplete_parameters: false,
    environment: fret_data::patch::EnvironmentScope::Surface,
    presentation_seat: fret_core::SeatId::PRIMARY,
    input_roles: Vec::new(),
    virtual_adapters: None,
};

pub(super) fn row(id: i64, label: &str) -> UiValue {
    UiValue::Object(
        [
            (SmolStr::new("id"), UiValue::I64(id)),
            ("label".into(), UiValue::Str(label.into())),
        ]
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>()
        .into(),
    )
}
