use fret_data::{UiValue, patch::MountOptions};
use smol_str::SmolStr;

pub(super) fn track_changes() -> MountOptions {
    MountOptions::default().with(|options| options.track_changes = true)
}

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
