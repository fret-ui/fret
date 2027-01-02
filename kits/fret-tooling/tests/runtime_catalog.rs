#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use fret_data::{patch::CustomTagSpec, schema::TagDescriptor};
use fret_dockspace::DOCKSPACE_TAGS;
use fret_dopesheet::DOPESHEET_TAGS;
use fret_game::GAME_TAGS;
use fret_graph::GRAPH_CANVAS_TAG;
use fret_timeline::TIMELINE_TAGS;
use fret_tooling::catalog::ProjectCatalog;

#[test]
fn standard_catalog_matches_runtime_registrations_bidirectionally() {
    let runtime: &[(&str, &[CustomTagSpec])] = &[
        ("fret-base", fret_base::CONTROL_TAGS),
        ("fret-datetime", fret_datetime::mount::DATETIME_TAGS),
        ("fret-devtools", fret_devtools::DevToolsParts::TAGS),
        ("fret-dockspace", DOCKSPACE_TAGS),
        ("fret-dopesheet", DOPESHEET_TAGS),
        ("fret-game", GAME_TAGS),
        ("fret-graph", &[GRAPH_CANVAS_TAG]),
        ("fret-grid", &[fret_grid::DATA_GRID_TAG]),
        (
            "fret-inspector",
            &[
                fret_inspector::ModelInspectorParts::TAG_SPEC,
                fret_inspector::color::ColorPickerParts::STUDIO_TAG,
                fret_inspector::color::ColorPickerParts::tag("hdr_color_picker"),
                fret_inspector::asset::ASSET_PICKER_TAG,
            ],
        ),
        ("fret-table", &[fret_table::DATA_TABLE_TAG]),
        ("fret-timeline", TIMELINE_TAGS),
    ];
    let expected = index(runtime.iter().flat_map(|&(package, specs)| {
        specs.iter().map(move |spec| {
            let descriptor = spec.authoring_descriptor().unwrap_or_else(|| {
                spec.try_descriptor(package, 1, &format!("{package}.{}", spec.tag))
                    .unwrap()
            });
            assert_eq!(descriptor.package, package);
            assert_eq!(descriptor.key, spec.tag);
            descriptor
        })
    }));
    let actual = index(
        ProjectCatalog::default()
            .descriptors()
            .iter()
            .filter(|descriptor| descriptor.package != "fret-data")
            .cloned(),
    );
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (key, runtime) in &expected {
        assert_eq!(&actual[key], runtime, "{key:?}");
    }
}

fn index(
    descriptors: impl IntoIterator<Item = TagDescriptor>,
) -> BTreeMap<(String, String), TagDescriptor> {
    let mut indexed = BTreeMap::new();
    for descriptor in descriptors {
        let key = (descriptor.package.clone(), descriptor.key.clone());
        assert!(indexed.insert(key.clone(), descriptor).is_none(), "{key:?}");
    }
    indexed
}
