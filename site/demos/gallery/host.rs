use fret_base::UiSession;
use fret_data::{BlueprintError, UiBlueprint, patch::MountedBlueprint};

// Keep the session and mount alive across frames.
pub fn mount_story(source: &str, ui: &mut UiSession) -> Result<MountedBlueprint, BlueprintError> {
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
    ui.mount_blueprint(blueprint, "Demo", Default::default())
}
