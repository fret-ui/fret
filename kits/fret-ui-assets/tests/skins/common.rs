#[cfg(not(target_arch = "wasm32"))]
use accesskit_consumer::{NodeRef, TreeChangeHandler};
use fret_core::UiValue;
use fret_test::FretTester;

#[cfg(not(target_arch = "wasm32"))]
pub(super) use crate::craft_harness::keyed as node;
pub(super) use crate::craft_harness::{key_down as key, only as unique, record};

#[track_caller]
pub(super) fn control_for_part(ui: &FretTester, node: fret_core::NodeId) -> fret_base::ControlId {
    ui.base
        .part_owner(node)
        .expect("part needs a controller")
        .control
}

pub(super) fn inspector_model_types() -> &'static str {
    include_str!("../../../../crates/fret-inspector/tests/fixtures/inspector_model.fret")
        .strip_prefix("@fret(1)")
        .unwrap()
}

pub(super) fn inspector_store(
    document: fret_inspector::DocumentId,
    targets: Vec<fret_inspector::TargetId>,
) -> fret_data::DataStore {
    let mut store = fret_data::DataStore::new();
    let selection = fret_inspector::InspectorModel { document, targets }.to_value();
    let mut studio_model = selection.as_object().unwrap().clone();
    studio_model.insert("groups".into(), UiValue::List([].into()));
    for (name, value) in [
        ("selection", selection),
        ("rows", UiValue::List([].into())),
        ("studio_model", studio_model.into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    store
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) struct IgnoreChanges;

#[cfg(not(target_arch = "wasm32"))]
impl TreeChangeHandler for IgnoreChanges {
    fn node_added(&mut self, _: &NodeRef<'_>) {}
    fn node_removed(&mut self, _: &NodeRef<'_>) {}
    fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
    fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
}

#[track_caller]
pub(super) fn mount_app_fixture(
    palette: &str,
    imports: &str,
    declarations: &str,
    body: &str,
    (width, height): (f32, f32),
    store: fret_data::DataStore,
) -> FretTester {
    let palette_module = palette.replace('-', "_");
    let source = format!(
        r#"@fret(1)
{imports}
import {{ AppTokens }} from "@fret_ui/app/themes/light.fret"
import {{ {palette_module} }} from "@fret_ui/app/themes/{palette_module}.fret"
{declarations}
export component Fixture() {{
    col(w: {width}px, pad: 8px, gap: 8px, bg: $AppTokens.surface.base)
        @theme(apply: {palette_module}) {{
        {body}
    }}
}}
"#
    );
    crate::package_fixtures::mount(
        &source,
        "Fixture",
        (width, height),
        fret_base::CONTROL_TAGS,
        store,
    )
}
