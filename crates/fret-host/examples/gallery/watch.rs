//! Native dev mode. Watch only the two editable roots and refresh each tab on its next frame.
use super::*;
use fret_data::asset::{AssetDirectory, AssetProvider, AssetStatus};
use fret_host::{HostEventProxy, hot_reload::FsAssetProvider, session::HostEvent};
use std::collections::BTreeSet;
use std::fmt::Write;

struct Sources {
    root: PathBuf,
    assets: FsAssetProvider,
}

impl Sources {
    fn new(root: PathBuf, wake: impl Fn() + Send + 'static) -> Result<Self> {
        Ok(Self {
            assets: FsAssetProvider::with_atomic_save_wakeup(&root, wake)?,
            root,
        })
    }

    fn changed(&mut self) -> bool {
        let changes = self.assets.poll_changes();
        for error in changes.errors {
            eprintln!("gallery watcher: {error}");
        }
        !changes.changed.is_empty() || !changes.directories.is_empty()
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
                    && (path.ends_with(".fret") || prefix == "registries/fret-ui-app")
                {
                    let AssetStatus::Ready { bytes, .. } = self.assets.fetch(&path) else {
                        return Err(format!(
                            "source unavailable: {}",
                            self.root.join(path).display()
                        )
                        .into());
                    };
                    files.push((format!("{prefix}/{path}"), bytes.as_ref().to_vec()));
                }
            }
        }
        Ok(())
    }
}

pub(super) struct Watch {
    gallery: Sources,
    app: Sources,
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
        Ok(Self {
            gallery: Sources::new(
                package::repository().join("crates/fret-host/examples/gallery"),
                wake.clone(),
            )?,
            app: Sources::new(package::registries_dir().join("fret-ui-app"), wake)?,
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

    fn compile(&mut self, id: SurfaceId) -> Result<UiBlueprint> {
        let mut files = Vec::new();
        self.gallery.load("host-example/src", &mut files)?;
        self.app.load("registries/fret-ui-app", &mut files)?;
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
        for dir in [
            "fret-ui-icons",
            "fret-ui-studio",
            "stories",
            "fret-ui-game",
            "recipes/hud",
        ] {
            if id != APP_SURFACE || dir == "fret-ui-icons" {
                package::read_package(
                    &package::registries_dir().join(dir),
                    &format!("registries/{dir}"),
                    &mut files,
                )?;
            }
        }
        Ok(UiBlueprint::from_package_files_with_tags(
            "host-example",
            files,
            &custom_tags(),
        )?)
    }
}

impl GalleryApp {
    pub(super) fn reload_changed(&mut self, id: SurfaceId, ui: &mut HostedSurface) -> Result<()> {
        let Some(watch) = &mut self.watch else {
            return Ok(());
        };
        // Poll both providers to rearm both native event streams, even on simultaneous saves.
        if watch.gallery.changed() | watch.app.changed() {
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
        if let Some(rel_path) = watch.story_rel_path(id)
            && let Some(raw) = code_highlight::load_story_source(rel_path)
        {
            self.story_sources.insert(id, raw);
        }
        let blueprint = watch.compile(id)?;
        let mount = self.mounts.get_mut(&id).ok_or("missing watched mount")?;
        let mut result = Ok(());
        let mut editor_removed = false;
        ui.controls.reload_with_mount_deltas(
            &mut ui.tree,
            &mut ui.store,
            mount,
            blueprint,
            |tree, store, mount, delta| {
                if let Some(source) = self.story_sources.get(&id)
                    && code_inspector::sync_mount(
                        self.editors.entry(id),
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
        if let (Some(source), Some(editor)) =
            (self.story_sources.get(&id), self.editors.get_mut(&id))
        {
            editor.sync_canonical_source(source, &mut ui.tree, &mut ui.store);
            editor.publish(&mut ui.tree, &mut ui.store);
        } else if editor_removed {
            set_bool(&mut ui.store, code_inspector::MODIFIED, false);
        }
        ui.root = mount.root();
        result?;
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
