mod app;
mod app_surfaces;
mod data_views;
mod studio;

use fret_core::{KeyCode, NodeId, UiValue};
use fret_data::DataStore;
use fret_test::FretTester;

use crate::{craft_harness::record, fixtures::mount_registry_fixture};

fn mount(
    registry: &'static str,
    theme: &str,
    imports: &str,
    body: &str,
    store: DataStore,
) -> FretTester {
    let imports = imports
        .trim_start()
        .strip_prefix("@fret(1)")
        .unwrap_or(imports);
    let theme = theme.replace('-', "_");
    let theme_name = match (registry, theme.as_str()) {
        ("studio", "light") => "studio_light",
        ("studio", "dark") => "studio_dark",
        ("studio", "high_contrast") => "studio_high_contrast",
        _ => &theme,
    };
    let source = format!(
        r#"
        @fret(1)

        import {{ {theme_name} }} from "@fret_ui/{registry}/themes"
        {imports}
        export component Fixture() {{
            col(w: 360px, h: 420px, align_x: .start, pad: 8px, gap: 8px) @theme(apply: {theme_name}) {{
                {body}
            }}
        }}
        "#
    );
    mount_registry_fixture(registry, "Fixture", source, (360.0, 420.0), store)
}

#[track_caller]
fn key(tester: &mut FretTester, key: KeyCode) {
    let response = crate::craft_harness::modified_key_down(tester, key.clone(), Default::default());
    assert!(response.consumed, "{key:?}");
}

fn center(tester: &FretTester, node: NodeId) -> [f32; 2] {
    let bounds = tester.tree.bounds(node).unwrap();
    [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ]
}

fn ring_width(tester: &FretTester, node: NodeId) -> f32 {
    tester
        .tree
        .style(node)
        .unwrap()
        .decoration
        .map_or(0.0, |decoration| decoration.ring_width)
}

fn records(rows: &[(u64, &str)]) -> UiValue {
    UiValue::List(
        rows.iter()
            .map(|&(id, label)| record([("id", id.into()), ("label", label.into())]))
            .collect(),
    )
}

fn capture_projection(tester: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_REGISTRY_CAPTURE_DIR") {
        fret_test::golden::CpuGoldenRenderer::default()
            .capture(tester)
            .unwrap()
            .assert_golden(&std::path::Path::new(&dir).join(name))
            .unwrap();
    }
}
