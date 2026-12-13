use std::sync::LazyLock;

pub(super) static SPEC: LazyLock<String> =
    LazyLock::new(|| include_str!("../../../../docs/fret-language-spec.md").replace("\r\n", "\n"));
