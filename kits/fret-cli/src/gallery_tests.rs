use super::*;

#[test]
fn builtin_app_gallery_emits_its_reachable_actions() {
    assert_gallery_actions(
        "@fret_ui/app/gallery",
        "Gallery",
        &[
            "fret-ui-app.command.export-png",
            "fret-ui-app.command.export-jpeg",
            "gallery.apply",
            "gallery.confirm.open",
            "gallery.export",
            "gallery.export.cancel",
            "gallery.export.confirm",
            "gallery.menu.select",
            "gallery.motion.play",
            "showcase.palette.open",
            "showcase.palette.pick",
        ],
    );
}

#[test]
fn builtin_studio_workspace_emits_its_reachable_actions() {
    assert_gallery_actions(
        "@fret_ui/stories/studio/workspace.fret",
        "Story",
        &[
            "fret-ui-studio.asset.choose",
            "fret-ui-studio.assets.select",
            "fret-ui-studio.console.clear",
            "fret-ui-studio.dock.close",
            "fret-ui-studio.outliner.rename",
            "fret-ui-studio.property.copy",
            "fret-ui-studio.property.keyframe",
            "fret-ui-studio.property.reset",
            "fret-ui-studio.tools.activate",
            "studio.gallery.tint.open",
            "studio.gallery.tint.close",
            "studio.gallery.tint.channel",
            "studio.gallery.tint.save",
        ],
    );
}

fn assert_gallery_actions(input: &str, entry: &str, actions: &[&str]) {
    let temp = tempfile::tempdir().unwrap();
    let sources = Sources {
        root: Some(temp.path().to_owned()),
        builtin: true,
        ..Sources::default()
    };
    let (files, path) = sources.resolve(Path::new(input)).unwrap();
    let uri = files.project_uri(&path).unwrap();
    let project = files.compile_entry(&uri).unwrap().expect(input);
    let mut provider = files.provider().unwrap();
    let catalog = files.catalog();
    let options = Options::default().with(|options| {
        options.entry = Some(entry.into());
        options.custom_tags = catalog.tags().to_vec();
    });
    let bindings =
        generate_project_bindings(&*provider, &project, &uri, catalog, &options).unwrap();
    for action in actions {
        assert!(
            bindings.code().contains(&format!("{action:?}")),
            "missing {action} in {input}"
        );
    }
    // Check and bindgen inspect the same compiled package and requested entry.
    let report = check::inspect_package(
        &project,
        catalog,
        &mut *provider,
        &[uri],
        Some(entry),
        false,
        None,
    )
    .unwrap();
    assert!(
        report.successful(false),
        "{input}: {:?}",
        report.diagnostics
    );
}
