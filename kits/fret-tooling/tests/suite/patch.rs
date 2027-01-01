use std::collections::BTreeMap;

use fret_core::UiTree;
use fret_data::{
    DataStore, UiBlueprint,
    asset::{AssetBytes, AssetUri, LoadOutcome, MemoryAssetProvider, load_blueprint},
};
use fret_tooling::patch::{
    PatchBatch, PatchContext, PatchError, PatchExpect, PatchOp, PatchPresence, PatchPreview,
    PatchRole, PatchSnapshot, PatchTarget, preview_patch_impact_with,
};
use fret_tooling::{
    Source, catalog::TagScope, plan_patch, plan_patch_checked, sha256, standard_descriptor_catalog,
};

const ENTRY: &str =
    "@fret(1)\nimport \"./panel.fret\" as ui\nexport component Main() { ui::Panel }\n";
const PANEL: &str = "@fret(1)\r\nimport \"./model.fret\"\r\nexport component Panel() { Model }\r\n";
const MODEL: &str = "@fret(1)\r\n// 状态\r\nexport component Model() {\r\n    state count: Int = 1 // keep\r\n    text(f\"{count}\")\r\n}\r\n";

fn snapshot(sources: [(&str, &str); 3]) -> PatchSnapshot {
    let snapshot = PatchSnapshot::new(
        sources[0].0.into(),
        sources
            .into_iter()
            .map(|(uri, text)| (uri.to_owned(), Source::new(uri, text)))
            .collect(),
        standard_descriptor_catalog(),
    );
    let uris = snapshot
        .sources()
        .keys()
        .map(|uri| (uri.clone(), sha256(uri.as_bytes())))
        .collect();
    snapshot.with_context(PatchContext::default().with_package_uris(uris))
}

fn local_snapshot() -> PatchSnapshot {
    snapshot([
        ("main.fret", ENTRY),
        ("panel.fret", PANEL),
        ("model.fret", MODEL),
    ])
    .with_tag_scopes(BTreeMap::from([(
        "main.fret".into(),
        TagScope::default().with_package("project".into()),
    )]))
}

fn change_count(snapshot: &PatchSnapshot, document: &str) -> PatchBatch {
    PatchBatch::new(
        1,
        snapshot.baseline(),
        vec![PatchOp::UpdateState {
            target: PatchTarget::new(document.into(), "Model".into(), PatchRole::Component),
            name: "count".into(),
            expect: PatchExpect::new(
                PatchPresence::Present,
                Some("state count: Int = 1".into()),
                None,
            ),
            replacement: "state count: Int = 7".into(),
        }],
    )
}

#[test]
fn checked_patch_changes_only_the_transitive_source_and_preserves_trivia() {
    let snapshot = local_snapshot();
    let batch = change_count(&snapshot, "model.fret");
    let plan = plan_patch_checked(&snapshot, &batch, &[]).unwrap();
    assert!(plan.approval().is_some());
    assert!(plan.edits().keys().map(String::as_str).eq(["model.fret"]));
    assert_eq!(
        plan.drafts()["model.fret"].text(),
        MODEL.replace("= 1", "= 7")
    );
    assert_eq!(snapshot.sources()["model.fret"].text(), MODEL);

    let mut provider = MemoryAssetProvider::default();
    for (uri, source) in snapshot.sources() {
        let source = plan.drafts().get(uri).unwrap_or(source);
        provider
            .insert(uri, AssetBytes::Shared(source.text().as_bytes().into()))
            .unwrap();
    }
    let uri = AssetUri::new(snapshot.entry()).unwrap();
    let LoadOutcome::Ready(blueprint) = load_blueprint(&mut provider, &uri).unwrap() else {
        panic!("patched source must load");
    };
    blueprint.compile(&[]).unwrap();
}

#[test]
fn a_transitive_trivia_edit_invalidates_the_patch_baseline() {
    let mut snapshot = local_snapshot();
    let batch = change_count(&snapshot, "model.fret");
    let uri = "model.fret";
    snapshot.insert_source(Source::new(uri, format!("{MODEL}// changed\r\n")));
    assert!(matches!(
        plan_patch(&snapshot, &batch, None),
        Err(PatchError::Stale)
    ));
}

#[test]
fn checked_patches_resolve_relative_imports_from_a_scoped_entry() {
    let prefix = "@demo/skin/";
    let mut snapshot = snapshot([
        ("@demo/skin/main.fret", ENTRY),
        ("@demo/skin/panel.fret", PANEL),
        ("@demo/skin/model.fret", MODEL),
    ]);

    let model = format!("{prefix}model.fret");
    let batch = change_count(&snapshot, &model);
    let plan = plan_patch_checked(&snapshot, &batch, &[]).unwrap();
    assert_eq!(plan.drafts()[&model].text(), MODEL.replace("= 1", "= 7"));

    snapshot.pin_package_uri(model, sha256(b"remapped"));
    assert!(matches!(
        plan_patch_checked(&snapshot, &batch, &[]),
        Err(PatchError::Stale)
    ));
}

#[test]
fn checked_package_patch_and_impact_use_manifest_exports() {
    const APP: &str = "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[dependencies]\n'@demo/skin' = { path = '../skin' }\n";
    const SKIN: &str = "[package]\nname = '@demo/skin'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'./panel' = 'src/panel.fret'\n";
    let entry = ENTRY.replace("./panel.fret", "@demo/skin/panel");
    let model = "skin/src/model.fret";
    let snapshot = snapshot([
        ("app/src/main.fret", &entry),
        ("skin/src/panel.fret", PANEL),
        (model, MODEL),
    ]);

    let sources: BTreeMap<_, _> = snapshot
        .sources()
        .iter()
        .map(|(uri, source)| (uri.clone(), source.text().to_owned()))
        .collect();
    let load = |sources: &BTreeMap<String, String>, skin_manifest: &str| {
        let manifests = [("app/fret.toml", APP), ("skin/fret.toml", skin_manifest)];
        UiBlueprint::from_package_files(
            "app",
            manifests
                .into_iter()
                .map(|(path, text)| (path.into(), text.as_bytes().to_vec()))
                .chain(
                    sources
                        .iter()
                        .map(|(path, text)| (path.clone(), text.as_bytes().to_vec())),
                ),
        )
        .map_err(|error| error.to_string())
    };
    let batch = change_count(&snapshot, model);
    let plan = plan_patch(
        &snapshot,
        &batch,
        Some(&mut |candidate| load(candidate, SKIN).map(|_| sha256(SKIN.as_bytes()))),
    )
    .unwrap();
    assert!(plan.approval().is_some());
    assert!(plan.drafts().keys().map(String::as_str).eq([model]));
    assert_eq!(plan.drafts()[model].text(), MODEL.replace("= 1", "= 7"));

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = load(&sources, SKIN)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let report = preview_patch_impact_with(
        &snapshot,
        &plan,
        PatchPreview::new(tree, store, mount),
        |drafts| {
            let mut sources = sources.clone();
            if let Some(drafts) = drafts {
                sources.extend(
                    drafts
                        .iter()
                        .map(|(uri, draft)| (uri.clone(), draft.text().to_owned())),
                );
            }
            load(&sources, SKIN)
        },
        |_| Ok(BTreeMap::new()),
    )
    .unwrap();
    assert_ne!(report.bundle_hash().before(), report.bundle_hash().after());

    let private = SKIN.replace("'./panel'", "'./other'");
    assert!(matches!(
        plan_patch(&snapshot, &batch, Some(&mut |candidate| load(candidate, &private).map(|_| sha256(private.as_bytes())))),
        Err(PatchError::Conflict(message)) if message.contains("E603")
    ));
}

#[test]
fn rejects_unsupported_patch_protocol_version() {
    let snapshot = local_snapshot();
    let valid = change_count(&snapshot, "model.fret");
    let batch = PatchBatch::new(2, snapshot.baseline(), valid.into_ops());
    assert!(matches!(
        plan_patch(&snapshot, &batch, None),
        Err(PatchError::Conflict(message)) if message.contains("expected PatchOp protocol 1")
    ));
}
