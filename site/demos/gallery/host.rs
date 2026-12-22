use fret_base::BaseRuntime;
use fret_core::UiTree;
use fret_data::{BlueprintError, DataStore, UiBlueprint, patch::MountedBlueprint};

// Keep the runtime, tree, store and mount alive across frames.
pub fn mount_story(
    source: &str,
    runtime: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
) -> Result<MountedBlueprint, BlueprintError> {
    let blueprint = UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml".into(), include_bytes!("story.toml").to_vec()),
            ("story.fret".into(), source.as_bytes().to_vec()),
            (
                "locales/en.ftl".into(),
                include_bytes!("stories/locales/en.ftl").to_vec(),
            ),
        ],
    )?;
    runtime.mount(tree, store, blueprint, "Demo", Default::default())
}
