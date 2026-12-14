use std::{collections::BTreeMap, fs};

use super::docs_with_story_projects;
use crate::{check, files::Sources, preview};

fn check_skin_batch(batch: usize, batches: usize) {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("skin.fret");
    fs::write(
        &input,
        "@fret(1)\n\nexport component Skin() {\n    box\n}\n",
    )
    .unwrap();
    let sources = Sources {
        root: Some(temp.path().to_owned()),
        ..Sources::default()
    };
    let (files, path) = sources.resolve(&input).unwrap();
    let uri = files.project_uri(&path).unwrap();
    let uris = std::slice::from_ref(&uri);
    let report = check::inspect(
        &files,
        &mut *files.provider().unwrap(),
        uris,
        false,
        None,
        true,
        None,
    )
    .unwrap();
    assert!(report.successful(false), "{:?}", report.diagnostics);
    let schema = serde_json::to_value(report.schema.unwrap()).unwrap();
    let tags = schema["tags"].as_array().unwrap();
    assert!(tags.len() >= batches);

    let mut story_projects = BTreeMap::new();
    let options = preview::PreviewOptions {
        catalog: files.catalog().clone(),
        entry: Some("MinimalSkin".into()),
        size: [240, 180],
        ..Default::default()
    };
    // Stride through the full schema so new descriptors are covered automatically.
    for descriptor in tags.iter().skip(batch).step_by(batches) {
        let tag = descriptor["name"].as_str().unwrap();
        let docs = docs_with_story_projects(tag, None, None, &sources, Some(&mut story_projects))
            .unwrap_or_else(|error| panic!("{tag}: {error}"));
        let (_, block) = docs
            .split_once("## Minimal Skin\n\n```fret\n")
            .unwrap_or_else(|| panic!("{tag}: {docs}"));
        let (source, _) = block.split_once("```").unwrap();
        fs::write(&input, source).unwrap();

        let mut provider = files.provider().unwrap();
        let checked =
            check::inspect(&files, &mut *provider, uris, false, None, false, None).unwrap();
        assert!(
            checked.successful(false),
            "{tag}: {source}\n{:?}",
            checked.diagnostics
        );
        let result = preview::preview_uri(&mut *provider, &uri, &options).unwrap();
        let report = serde_json::to_value(result.report).unwrap();
        let phases = &report["phases"];
        assert_ne!(phases["static"], "failed", "{tag}: {source}\n{report}");
        assert_eq!(phases["mount"], "passed", "{tag}: {source}\n{report}");
        assert!(
            matches!(phases["pixels"].as_str(), Some("passed" | "limited")),
            "{tag}: {source}\n{report}"
        );
    }
}

macro_rules! skin_batches {
    ($($name:ident: $batch:literal),+ $(,)?) => {
        const SKIN_BATCHES: usize = [$(stringify!($name)),+].len();

        $(
            #[test]
            fn $name() {
                check_skin_batch($batch, SKIN_BATCHES);
            }
        )+
    };
}

skin_batches! {
    documented_skins_0: 0,
    documented_skins_1: 1,
    documented_skins_2: 2,
    documented_skins_3: 3,
    documented_skins_4: 4,
    documented_skins_5: 5,
    documented_skins_6: 6,
    documented_skins_7: 7,
}
