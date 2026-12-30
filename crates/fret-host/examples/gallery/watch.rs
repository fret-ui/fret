//! Native dev mode. Watch the gallery and its registry dependencies and refresh each tab on its next frame.
use super::*;
use fret_data::asset::{AssetDirectory, AssetProvider, AssetStatus};
use fret_host::{HostEventProxy, hot_reload::FsAssetProvider, session::HostEvent};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

struct Sources {
    root: PathBuf,
    assets: FsAssetProvider,
    changed_on_load: bool,
}

impl Sources {
    fn new(root: PathBuf, wake: impl Fn() + Send + 'static) -> Result<Self> {
        Ok(Self {
            assets: FsAssetProvider::with_atomic_save_wakeup(&root, wake)?,
            root,
            changed_on_load: false,
        })
    }

    fn changed(&mut self) -> bool {
        let changes = self.assets.poll_changes();
        for error in changes.errors {
            eprintln!("gallery watcher: {error}");
        }
        std::mem::take(&mut self.changed_on_load)
            || !changes.changed.is_empty()
            || !changes.directories.is_empty()
    }

    fn load(&mut self, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
        let mut pending = vec![String::new()];
        while let Some(dir) = pending.pop() {
            // Directory subscriptions also catch new imports and rename-on-save editors.
            let directory = AssetDirectory::new(self.assets.package_roots(), &dir)?;
            self.assets.discover(&directory);
            for entry in fs::read_dir(self.root.join(&dir))? {
                let entry = entry?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "non-UTF8 source path")?;
                let path = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file()
                    && (path.ends_with(".fret") || prefix.starts_with("registries/"))
                {
                    // Navigation may precede the asynchronous refresh. Refetch the file
                    // and preserve any change we observe for the other mounted tabs.
                    let previous = self
                        .assets
                        .revision(&path)
                        .map(|_| self.assets.fetch(&path));
                    if previous.is_some() {
                        let uri = self.assets.package_roots().resolve(&path)?;
                        self.assets.evict(&uri);
                    }
                    let AssetStatus::Ready { bytes, .. } = self.assets.fetch(&path) else {
                        return Err(format!(
                            "source unavailable: {}",
                            self.root.join(path).display()
                        )
                        .into());
                    };
                    if let Some(AssetStatus::Ready { bytes: old, .. }) = previous {
                        self.changed_on_load |= old.as_ref() != bytes.as_ref();
                    }
                    files.push((format!("{prefix}/{path}"), bytes.as_ref().to_vec()));
                }
            }
        }
        Ok(())
    }

    fn prime(&mut self, prefix: &str) -> Result<()> {
        let mut discarded = Vec::new();
        self.load(prefix, &mut discarded)
    }
}

pub(super) struct Watch {
    gallery: Sources,
    registries: BTreeMap<&'static str, Sources>,
    catalog: StoryCatalog,
    pending: BTreeSet<SurfaceId>,
}

impl Watch {
    pub(super) fn new(proxy: HostEventProxy, ids: Vec<SurfaceId>) -> Result<Self> {
        let pending = ids.iter().copied().collect();
        let wake = move || {
            let commands = ids.iter().copied().map(HostCommand::Redraw).collect();
            let _ = proxy.send_event(HostEvent::Commands(commands));
        };
        Self::open(wake, pending)
    }

    fn open(
        wake: impl Fn() + Clone + Send + 'static,
        pending: BTreeSet<SurfaceId>,
    ) -> Result<Self> {
        Self::open_with_roots(
            package::repository().join("crates/fret-host/examples/gallery"),
            package::registries_dir().join("fret-ui-app"),
            package::registries_dir().join("stories"),
            wake,
            pending,
        )
    }

    fn open_with_roots(
        gallery_root: PathBuf,
        app_root: PathBuf,
        stories_root: PathBuf,
        wake: impl Fn() + Clone + Send + 'static,
        pending: BTreeSet<SurfaceId>,
    ) -> Result<Self> {
        let mut registries = BTreeMap::new();
        for dir in package::registry_directories(REGISTRIES) {
            let root = match dir {
                "fret-ui-app" => app_root.clone(),
                "stories" => stories_root.clone(),
                _ => package::registries_dir().join(dir),
            };
            let mut sources = Sources::new(root, wake.clone())?;
            sources.prime(&format!("registries/{dir}"))?;
            registries.insert(dir, sources);
        }
        Ok(Self {
            gallery: Sources::new(gallery_root, wake)?,
            registries,
            catalog: StoryCatalog::discover()?,
            pending,
        })
    }

    fn story_rel_path(&self, id: SurfaceId) -> Option<&str> {
        self.catalog
            .iter()
            .enumerate()
            .find(|(index, _)| story_surface_id(*index) == Some(id))
            .map(|(_, story)| story.uri.rel_path())
    }

    pub(super) fn compile(&mut self, id: SurfaceId) -> Result<(UiBlueprint, Option<String>)> {
        let mut files = Vec::new();
        self.gallery.load("host-example/src", &mut files)?;
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let entry = match id {
            APP_SURFACE => "app_showcase.fret",
            STUDIO_SURFACE | DUAL_SURFACE => "showcase.fret",
            CATALOG_SURFACE => {
                files.push((
                    "host-example/src/catalog.fret".into(),
                    catalog_source(&self.catalog)?.into_bytes(),
                ));
                "catalog.fret"
            }
            _ => {
                let story = self
                    .catalog
                    .iter()
                    .enumerate()
                    .find(|(index, _)| story_surface_id(*index) == Some(id))
                    .ok_or("unknown story surface")?
                    .1;
                files.push((
                    "host-example/src/story.fret".into(),
                    story_source(story).into_bytes(),
                ));
                "story.fret"
            }
        };
        let mut manifest = format!(
            "[package]\nname = \"host_example\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/{entry}\"\n\n[dependencies]\n"
        );
        let app_registries = [("app", "fret-ui-app"), ("icons", "fret-ui-icons")];
        let registries: &[(&str, &str)] = if id == APP_SURFACE {
            &app_registries
        } else {
            REGISTRIES
        };
        for (name, dir) in registries {
            writeln!(
                manifest,
                "\"@fret_ui/{name}\" = {{ path = \"../registries/{dir}\" }}"
            )?;
        }
        files.push(("host-example/fret.toml".into(), manifest.into_bytes()));
        let mut package = package::cache::Package::new(files);
        let story_path = self
            .story_rel_path(id)
            .map(|rel| format!("registries/stories/src/{rel}"));
        let mut story_raw = None;
        for dir in package::registry_directories(registries) {
            let prefix = format!("registries/{dir}");
            let mut files = Vec::new();
            self.registries
                .get_mut(dir)
                .expect("watched registry")
                .load(&prefix, &mut files)?;
            if dir == "stories"
                && let Some(key) = &story_path
            {
                story_raw = files
                    .iter()
                    .find(|(path, _)| path == key)
                    .and_then(|(_, bytes)| String::from_utf8(bytes.clone()).ok());
            }
            package.add_registry(package::cache::Registry::snapshot(prefix, files));
        }
        let blueprint = package.compile_live(&custom_tags())?;
        Ok((blueprint, story_raw))
    }
}

impl GalleryApp {
    pub(super) fn reload_changed(&mut self, id: SurfaceId, ui: &mut HostedSurface) -> Result<()> {
        let Some(watch) = &mut self.watch else {
            return Ok(());
        };
        // Poll all watched providers unconditionally to rearm every native event stream.
        let mut changed = watch.gallery.changed();
        for registry in watch.registries.values_mut() {
            changed |= registry.changed();
        }
        if changed {
            watch.pending.extend(self.mounts.keys().copied());
            watch.pending.extend(self.pending_stories.keys().copied());
        }
        if !watch.pending.remove(&id) {
            return Ok(());
        }
        if self.pending_stories.contains_key(&id) {
            let _ = self.ensure_story_mounted(id, ui)?;
            return Ok(());
        }
        if !self.mounts.contains_key(&id) {
            return Ok(());
        }
        let (blueprint, updated_source) = watch.compile(id)?;
        let mount = self.mounts.get_mut(&id).ok_or("missing watched mount")?;
        let mount_source = updated_source
            .as_deref()
            .or_else(|| self.story_sources.get(&id).map(String::as_str));
        let mut result = Ok(());
        let mut editor_removed = false;
        ui.controls.reload_with_mount_deltas(
            &mut ui.tree,
            &mut ui.store,
            mount,
            blueprint,
            |tree, store, mount, delta| {
                if let Some(source) = mount_source
                    && code_inspector::sync_mount(
                        self.editors.entry(id),
                        self.parked_editors.entry(id),
                        tree,
                        delta,
                        source,
                        self.theme,
                    )
                {
                    editor_removed = true;
                }
                if let Some(schedule) = self.date_times.get_mut(&id) {
                    schedule.sync(tree, mount, delta);
                }
                if id == APP_SURFACE {
                    result = self.collections.apply_delta(tree, store, mount, delta);
                }
            },
        )?;
        // Commit canonical story source only after both compilation and reload succeed.
        if let Some(raw) = updated_source {
            self.story_sources.insert(id, raw);
        }
        if let Some(source) = self.story_sources.get(&id) {
            if let Some(editor) = self.editors.get_mut(&id) {
                editor.sync_canonical_source(source, &mut ui.tree, &mut ui.store);
                editor.publish(&mut ui.tree, &mut ui.store);
            } else if let Some(parked) = self.parked_editors.get_mut(&id) {
                parked.sync_canonical_source_detached(source);
            }
        }
        if editor_removed && !self.editors.contains_key(&id) {
            ui.set_custom_ime(None);
            set_bool(&mut ui.store, code_inspector::MODIFIED, false);
        }
        ui.root = mount.root();
        result?;
        super::install_palette_shortcuts(ui);
        let viewport = mount
            .live_nodes()
            .find(|&node| mount.tag(node) == Some("toast_viewport"))
            .and_then(|node| ui.controls.control(node));
        if id == APP_SURFACE {
            self.toast_viewport = viewport;
        } else if let Some(viewport) = viewport {
            self.story_viewports.insert(id, viewport);
        } else {
            self.story_viewports.remove(&id);
        }
        eprintln!("gallery reloaded {id:?}");
        Ok(())
    }
}

#[cfg(test)]
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

#[test]
fn disk_sources_follow_nested_edits_without_embedding_or_caching_them() -> Result<()> {
    let temp = tempfile::tempdir()?;
    fs::create_dir(temp.path().join("themes"))?;
    let theme = temp.path().join("themes/dark.fret");
    fs::write(&theme, "before")?;
    fs::write(temp.path().join("mod.rs"), "ignored")?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut sources = Sources::new(temp.path().to_owned(), move || {
        let _ = tx.send(());
    })?;
    let mut files = Vec::new();
    sources.load("src", &mut files)?;
    assert_eq!(files, [("src/themes/dark.fret".into(), b"before".to_vec())]);
    fs::write(theme, "after")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sources.changed() {
        assert!(Instant::now() < deadline, "missed filesystem change");
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
    }
    files.clear();
    sources.load("src", &mut files)?;
    assert_eq!(files[0].1, b"after");
    fs::write(temp.path().join("themes/dark.fret"), "again")?;
    files.clear();
    sources.load("src", &mut files)?;
    assert_eq!(files[0].1, b"again");
    assert!(sources.changed(), "navigation consumed another tab's edit");
    Ok(())
}

#[test]
fn first_navigation_compiles_the_watched_story_and_publishes_the_same_source() -> Result<()> {
    let (mut gallery, _) = HeadlessGallery::new()?;
    let catalog = StoryCatalog::discover()?;
    let (index, story) = catalog
        .iter()
        .enumerate()
        .find(|(_, s)| s.header.id == "app.controls")
        .unwrap();
    let id = story_surface_id(index).unwrap();
    let temp = tempfile::tempdir()?;
    let stories = temp.path().join("stories");
    copy_dir_recursive(&package::registries_dir().join("stories"), &stories)?;
    let path = stories.join("src").join(story.uri.rel_path());
    let source = fs::read_to_string(&path)?.replace("Project name", "Watched project");
    gallery.app.watch = Some(Box::new(Watch::open_with_roots(
        package::repository().join("crates/fret-host/examples/gallery"),
        package::registries_dir().join("fret-ui-app"),
        stories,
        || {},
        [id].into(),
    )?));
    // The provider already captured the old revision while priming subscriptions.
    fs::write(&path, &source)?;
    gallery.app.pending_stories.insert(id, story.clone());
    let mut ui = story_surface(story)?;
    gallery.app.reload_changed(id, &mut ui)?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    assert_eq!(gallery.app.story_sources[&id], source);
    verification::text_node(&ui, "Watched project")?;
    Ok(())
}

#[test]
fn app_registry_component_edit_refreshes_the_live_mount() -> Result<()> {
    let (mut gallery, [(id, mut ui), ..]) = HeadlessGallery::new()?;
    let temp = tempfile::tempdir()?;
    let app = temp.path().join("fret-ui-app");
    copy_dir_recursive(&package::registries_dir().join("fret-ui-app"), &app)?;
    let component = app.join("src/gallery.fret");
    let (tx, rx) = std::sync::mpsc::channel();
    gallery.app.watch = Some(Box::new(Watch::open_with_roots(
        package::repository().join("crates/fret-host/examples/gallery"),
        app,
        package::registries_dir().join("stories"),
        move || {
            let _ = tx.send(());
        },
        [id].into(),
    )?));
    gallery.app.reload_changed(id, &mut ui)?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    let original = "Configure the Atlas preview and review its recent exports.";
    let edited = "Review the latest exports from the watched app.";
    verification::text_node(&ui, original)?;
    let source = fs::read_to_string(&component)?;
    fs::write(&component, source.replacen(original, edited, 1))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        gallery.app.reload_changed(id, &mut ui)?;
        step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
        if verification::text_node(&ui, edited).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "app component edit was not applied"
        );
        let _ = rx.recv_timeout(Duration::from_millis(100));
    }
    assert!(verification::text_node(&ui, original).is_err());
    Ok(())
}

#[test]
fn reload_preserves_the_live_app_section_and_pooled_rows() -> Result<()> {
    let (mut gallery, [(id, mut ui), ..]) = HeadlessGallery::new()?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    select_page(&mut gallery, &mut ui, super::capture::SCREEN, "Collections")?;
    let root = ui.root;
    gallery.app.watch = Some(Box::new(Watch::open(|| {}, [id].into())?));
    gallery.app.reload_changed(id, &mut ui)?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    assert_eq!(ui.root, root);
    verification::text_node(&ui, "Review.png")?;
    Ok(())
}

#[test]
fn saving_only_a_story_file_triggers_hot_reload_updates_clean_preserves_dirty_and_resets_to_disk()
-> Result<()> {
    let (mut gallery, id, mut ui) = super::tests::headless_story("app.workspace")?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    let tabs = verification::by_role_label(&ui, SemanticsRole::RadioGroup, "Story inspector")?;
    let code_tab = verification::descendant_with_label(&ui, tabs, "Code")?;
    click_node(&mut gallery, id, &mut ui, code_tab, super::capture::SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;

    let temp = tempfile::tempdir()?;
    let stories_copy = temp.path().join("stories");
    copy_dir_recursive(&package::registries_dir().join("stories"), &stories_copy)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = Watch::open_with_roots(
        package::repository().join("crates/fret-host/examples/gallery"),
        package::registries_dir().join("fret-ui-app"),
        stories_copy.clone(),
        move || {
            let _ = tx.send(());
        },
        BTreeSet::new(),
    )?;
    let rel = watch
        .story_rel_path(id)
        .ok_or("missing story rel path")?
        .to_owned();
    let story_file = stories_copy.join("src").join(&rel);
    gallery.app.watch = Some(Box::new(watch));

    // 1. Modify ONLY the story file on disk -> clean buffer updates live!
    let original_disk = fs::read_to_string(&story_file)?;
    let rev1 = original_disk.replacen("@fret(1)", "@fret(1)\n// watch-story-rev-1", 1);
    fs::write(&story_file, &rev1)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        gallery.app.reload_changed(id, &mut ui)?;
        if gallery.app.story_sources[&id].contains("// watch-story-rev-1") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "modifying only a story file did not trigger hot-reload"
        );
        let _ = rx.recv_timeout(Duration::from_millis(100));
    }
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("// watch-story-rev-1")
    );
    assert_eq!(
        ui.store
            .find_path(code_inspector::MODIFIED)
            .and_then(|p| ui.store.get(p))
            .and_then(UiValue::as_bool),
        Some(false)
    );

    // 2. Edit the sandbox buffer so it becomes dirty, then save a second disk revision.
    let editor_rect = gallery.app.editors[&id].surface.layout_regions().code_rect;
    let pt = [editor_rect.x + 8.0, editor_rect.y + 8.0];
    let _ = dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
    );
    let _ = dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
    );
    let _ = dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::TextCommit("// user-unsaved-draft\n".into()),
    );
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("// user-unsaved-draft")
    );

    let rev2 = original_disk.replacen("@fret(1)", "@fret(1)\n// watch-story-rev-2", 1);
    fs::write(&story_file, &rev2)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        gallery.app.reload_changed(id, &mut ui)?;
        if gallery.app.story_sources[&id].contains("// watch-story-rev-2") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "second story file save did not trigger hot-reload"
        );
        let _ = rx.recv_timeout(Duration::from_millis(100));
    }
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    // Dirty buffer preserves user edits!
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("// user-unsaved-draft")
    );
    // Clicking Reset restores the latest updated disk revision (`rev2`)!
    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, super::capture::SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("// watch-story-rev-2")
    );
    assert!(
        !gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("// user-unsaved-draft")
    );
    Ok(())
}

#[test]
fn failed_story_reload_compile_preserves_canonical_source_and_live_editor() -> Result<()> {
    let (mut gallery, id, mut ui) = super::tests::headless_story("app.workspace")?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;
    let tabs = verification::by_role_label(&ui, SemanticsRole::RadioGroup, "Story inspector")?;
    let code_tab = verification::descendant_with_label(&ui, tabs, "Code")?;
    click_node(&mut gallery, id, &mut ui, code_tab, super::capture::SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, super::capture::SCREEN)?;

    let before_source = gallery.app.story_sources[&id].clone();
    let before_rope = gallery.app.editors[&id].surface.rope().to_string();

    let temp = tempfile::tempdir()?;
    let stories_copy = temp.path().join("stories");
    copy_dir_recursive(&package::registries_dir().join("stories"), &stories_copy)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = Watch::open_with_roots(
        package::repository().join("crates/fret-host/examples/gallery"),
        package::registries_dir().join("fret-ui-app"),
        stories_copy.clone(),
        move || {
            let _ = tx.send(());
        },
        BTreeSet::new(),
    )?;
    let rel = watch
        .story_rel_path(id)
        .ok_or("missing story rel path")?
        .to_owned();
    let story_file = stories_copy.join("src").join(&rel);
    gallery.app.watch = Some(Box::new(watch));

    fs::write(&story_file, "@fret(1)\nexport component Broken( { !!!")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_error = false;
    while Instant::now() < deadline {
        match gallery.app.reload_changed(id, &mut ui) {
            Err(_) => {
                saw_error = true;
                break;
            }
            Ok(()) => {
                let _ = rx.recv_timeout(Duration::from_millis(100));
            }
        }
    }
    assert!(saw_error, "invalid story syntax must fail reload compile");
    assert_eq!(
        gallery.app.story_sources[&id], before_source,
        "failed compile must not commit broken source into story_sources"
    );
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        before_rope
    );
    Ok(())
}
