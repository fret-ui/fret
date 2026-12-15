use std::{
    error::Error,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use fret_base::{BaseRuntime, WriteOutcome};
use fret_core::{
    EditMode, EditPhase, InputEvent, InputResponse, UiAction, UiTree, UiValue,
    text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore, PathKey,
    asset::{AssetUri, LoadOutcome, load_blueprint},
    frame::PublishedAction,
    patch::MountedBlueprint,
};
use fret_host::{
    ClipboardService, HostApp, HostBackend, HostCommand, HostConfig, HostSession, SurfaceId,
    UiSurfaceRuntime,
    hot_reload::{FsAssetProvider, LiveBlueprint},
    session::{HostEvent, HostEventProxy, HostedSurface},
};

#[cfg(not(any(feature = "backend-cpu", feature = "backend-wgpu")))]
compile_error!("Enable backend-cpu or backend-wgpu to build the settings starter");

struct SettingsApp {
    mount: MountedBlueprint,
    show_details: PathKey<bool>,
    assets: FsAssetProvider,
    live: LiveBlueprint,
    proxy: Arc<OnceLock<HostEventProxy>>,
}

impl SettingsApp {
    fn load(ui_dir: &Path) -> Result<(Self, HostedSurface), Box<dyn Error>> {
        let proxy = Arc::<OnceLock<HostEventProxy>>::default();
        let redraw = Arc::clone(&proxy);
        let mut assets = FsAssetProvider::with_wakeup(ui_dir, move || {
            if let Some(proxy) = redraw.get() {
                let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Redraw(
                    SurfaceId::ROOT,
                )]));
            }
        })?;
        let uri = AssetUri::new("settings.fret")?;
        let LoadOutcome::Ready(blueprint) = load_blueprint(&mut assets, &uri)? else {
            return Err(io::Error::other("settings.fret is not ready").into());
        };
        let live = LiveBlueprint::new(uri, &blueprint);

        let (mount, show_details, surface) = mount_settings(blueprint)?;
        let app = Self {
            mount,
            show_details,
            assets,
            live,
            proxy,
        };
        Ok((app, surface))
    }
}

impl HostApp for SettingsApp {
    fn ready(&mut self, proxy: HostEventProxy) {
        let _ = self.proxy.set(proxy);
    }

    fn frame_mounts(&mut self, _id: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        std::iter::once(&mut self.mount)
    }

    fn flush_surface_mounts(
        &mut self,
        _id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> Result<(), BlueprintError> {
        let changes = self.assets.poll_changes();
        let rescan = !changes.errors.is_empty() || !changes.directories.is_empty();
        for error in changes.errors {
            eprintln!("Asset watcher error: {error}");
        }
        if rescan || changes.changed.iter().any(|uri| self.live.watches(uri)) {
            let root = self.mount.root();
            let controls = &mut *runtime.controls;
            if let Err(error) = self.live.reload_with(
                &mut self.assets,
                runtime.frame.tree,
                root,
                runtime.frame.store,
                &mut self.mount,
                |tree, store, mount, replacement| controls.reload(tree, store, mount, replacement),
            ) {
                eprintln!("Reload error: {error}");
            }
            self.assets.retain_active(self.live.watched_uris());
        }
        runtime.flush([&mut self.mount])
    }

    fn on_actions(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        _event: Option<&InputEvent>,
        _response: &mut InputResponse,
        _clipboard: &mut ClipboardService,
        _text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let actions = ui.take_published_actions();
        apply_settings_actions(self.show_details, ui, actions);
        Vec::new()
    }
}

fn mount_settings(
    blueprint: fret_data::UiBlueprint,
) -> Result<(MountedBlueprint, PathKey<bool>, HostedSurface), BlueprintError> {
    let mut store = DataStore::new();
    let show_details = store.key::<bool>("settings.show_details");
    let _ = store.set_typed(show_details, false);
    let mut tree = UiTree::new();
    let mut controls = BaseRuntime::default();
    let mount = controls.mount(
        &mut tree,
        &mut store,
        blueprint,
        "Settings",
        Default::default(),
    )?;
    let surface = HostedSurface::new(tree, store, controls, mount.root());
    Ok((mount, show_details, surface))
}

fn apply_settings_actions(
    show_details: PathKey<bool>,
    ui: &mut HostedSurface,
    actions: Vec<PublishedAction>,
) {
    for published in actions {
        if !published.is_deliverable_in(&ui.tree) {
            continue;
        }
        let action = published.action;
        let UiAction::SetPath {
            path,
            mode: EditMode::Absolute(UiValue::Bool(value)),
            phase: EditPhase::Commit,
            channel: None,
            ..
        } = action
        else {
            continue;
        };
        if path != show_details.id() {
            continue;
        }
        let Some(key) = ui.controls.edit_key_for_action(&action) else {
            continue;
        };
        let _ = ui.store.set_typed(show_details, value);
        if let Some(revision) = ui.store.revision(path) {
            ui.controls.acknowledge_write(
                &mut ui.tree,
                &mut ui.store,
                key,
                WriteOutcome::Accepted {
                    canonical: UiValue::Bool(value),
                    revision,
                },
            );
        }
    }
}

fn ui_directory() -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    if source.join("settings.fret").is_file() {
        return source;
    }
    std::env::current_exe()
        .ok()
        .and_then(|file| file.parent().map(|dir| dir.join("ui")))
        .unwrap_or(source)
}

fn main() -> Result<(), Box<dyn Error>> {
    let (app, surface) = SettingsApp::load(&ui_directory())?;
    let mut config = HostConfig::new("Fret Settings", 420, 260);
    config.min_size = Some([320, 200]);
    config.backend = if cfg!(feature = "backend-wgpu") {
        HostBackend::Wgpu
    } else {
        HostBackend::Cpu
    };
    HostSession::new(config, surface).run(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use fret_core::{KeyCode, KeyStroke, layout::ViewportMetrics, text::TextContent};
    use fret_data::{
        SurfaceEnvironment,
        asset::{AssetBytes, MemoryAssetProvider},
        frame::SurfaceFrameInput,
    };

    use super::*;

    #[test]
    fn settings_content_and_switch_hit_area_fit_at_window_and_text_scales() {
        let source = include_str!("../ui/settings.fret");
        let blueprint = fret_data::parse_blueprint(source).unwrap();
        let mut text = TextLayoutCache::with_bundled_fonts();
        for size in [[320.0, 200.0], [420.0, 260.0]] {
            for dpi in [1.0, 2.0] {
                for font_scale in [1.0, 2.0] {
                    let (mut mount, show_details, mut ui) =
                        mount_settings(blueprint.clone()).unwrap();
                    let viewport = ViewportMetrics::new(size);
                    let env =
                        SurfaceEnvironment::new(viewport, dpi, dpi).with_font_scale(font_scale);
                    ui.store.set_surface_environment(&ui.tree, ui.root, env);
                    let input = SurfaceFrameInput::new(ui.root, env.viewport, dpi, 0.0);
                    let node = |key| ui.tree.find_by_key(ui.root, key).unwrap();
                    let (heading, toggle, status) = (
                        node("settings-heading"),
                        node("details-toggle"),
                        node("details-status"),
                    );
                    let track = node("details-track");
                    let label = node("details-label");
                    let page = mount.named_node("settings_page").unwrap();

                    let thumb = ui.tree.children(track)[0];
                    for (locale, direction) in [
                        ("en", fret_core::Direction::Ltr),
                        ("ar", fret_core::Direction::Rtl),
                    ] {
                        ui.store.set_system_locale(Some(locale), direction);
                        for checked in [false, true] {
                            let _ = ui.store.set_typed(show_details, checked);
                            ui.step(input, &mut text, [&mut mount]).unwrap();
                            let bounds = |node| ui.tree.bounds(node).unwrap();
                            let page = ui.tree.layout_box_model(page).unwrap().content;
                            let heading = bounds(heading);
                            let trigger = bounds(toggle);
                            let status = bounds(status);
                            let label_box = ui.tree.layout_box_model(toggle).unwrap().content;
                            for (inner, outer) in [
                                (heading, page),
                                (trigger, page),
                                (status, page),
                                (bounds(track), label_box),
                                (bounds(thumb), bounds(track)),
                                (bounds(label), label_box),
                            ] {
                                assert!(
                                    inner.width > 0.0
                                        && inner.height > 0.0
                                        && inner.x >= outer.x
                                        && inner.y >= outer.y
                                        && inner.x + inner.width <= outer.x + outer.width + 0.01
                                        && inner.y + inner.height <= outer.y + outer.height + 0.01,
                                    "{inner:?} outside {outer:?} at {size:?}, dpi {dpi}, text {font_scale}, checked {checked}"
                                );
                            }
                            assert_eq!(ui.tree.root_direction(), direction);
                            let track_bounds = bounds(track);
                            let thumb_bounds = bounds(thumb);
                            assert_eq!(
                                thumb_bounds.x + thumb_bounds.width * 0.5
                                    > track_bounds.x + track_bounds.width * 0.5,
                                checked
                            );
                            assert!(heading.y + heading.height <= trigger.y);
                            assert!(trigger.y + trigger.height <= status.y);
                            assert!(trigger.height >= 44.0 && trigger.width >= 44.0);
                            let x = trigger.x + trigger.width * 0.5;
                            let y = trigger.y + trigger.height * 0.5;
                            for point in [
                                [x, y],
                                [trigger.x + 1.0, y],
                                [trigger.x + trigger.width - 1.0, y],
                                [x, trigger.y + 1.0],
                                [x, trigger.y + trigger.height - 1.0],
                            ] {
                                assert_eq!(
                                    ui.tree.hit_test(ui.root, point),
                                    Some(toggle),
                                    "{point:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_switch_writes_back_and_a_file_save_updates_the_same_mount() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.fret");
        let source = include_str!("../ui/settings.fret");
        fs::write(&path, source).unwrap();
        // Feed the saved file through the asset provider without starting an OS watcher.
        let mut assets = MemoryAssetProvider::default();
        let uri = AssetUri::new("settings.fret").unwrap();
        assets
            .insert(
                uri.as_str(),
                AssetBytes::Shared(fs::read(&path).unwrap().into()),
            )
            .unwrap();
        let LoadOutcome::Ready(blueprint) = load_blueprint(&mut assets, &uri).unwrap() else {
            panic!("settings is pending");
        };
        let mut live = LiveBlueprint::new(uri.clone(), &blueprint);
        let (mut mount, show_details, mut ui) = mount_settings(blueprint).unwrap();
        let mut text = TextLayoutCache::with_bundled_fonts();
        let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([420.0, 260.0]), 1.0, 0.0);
        ui.step(input, &mut text, [&mut mount]).unwrap();
        let toggle = ui.tree.find_by_key(ui.root, "details-toggle").unwrap();
        let heading = ui.tree.find_by_key(ui.root, "settings-heading").unwrap();
        let status = ui.tree.find_by_key(ui.root, "details-status").unwrap();
        assert!(ui.tree.set_focus_in(ui.root, toggle));
        let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
        for event in [
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
            InputEvent::KeyUp { stroke },
        ] {
            let response = ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                event,
                Default::default(),
            );
            assert!(response.consumed);
        }
        assert_eq!(ui.store.get_typed(show_details), Some(false));
        let batch = ui
            .publish_with_mount_deltas(&mut text, [&mut mount], |_, _, _, _| {})
            .unwrap();
        apply_settings_actions(show_details, &mut ui, batch.actions);
        assert_eq!(ui.store.get_typed(show_details), Some(true));
        ui.step(input, &mut text, [&mut mount]).unwrap();
        assert_eq!(
            ui.tree.text_content(status).map(TextContent::as_str),
            Some("Connection: online")
        );

        assets
            .insert(
                uri.as_str(),
                AssetBytes::Static(b"@fret(1)\nexport component Settings() {"),
            )
            .unwrap();
        let root = mount.root();
        assert!(
            live.reload_with(
                &mut assets,
                &mut ui.tree,
                root,
                &mut ui.store,
                &mut mount,
                |tree, store, mount, replacement| {
                    ui.controls.reload(tree, store, mount, replacement)
                },
            )
            .is_err()
        );
        assert!(live.banner_diagnostic().is_some());
        assert_eq!(ui.tree.focused(), Some(toggle));
        assert_eq!(
            ui.tree.text_content(heading).map(TextContent::as_str),
            Some("Settings")
        );
        assert_eq!(ui.store.get_typed(show_details), Some(true));

        fs::write(
            &path,
            source.replace("\"Settings\"", "\"Network settings\""),
        )
        .unwrap();
        assets
            .insert(
                uri.as_str(),
                AssetBytes::Shared(fs::read(&path).unwrap().into()),
            )
            .unwrap();
        live.reload_with(
            &mut assets,
            &mut ui.tree,
            root,
            &mut ui.store,
            &mut mount,
            |tree, store, mount, replacement| ui.controls.reload(tree, store, mount, replacement),
        )
        .unwrap();
        assert!(live.banner_diagnostic().is_none());
        ui.step(input, &mut text, [&mut mount]).unwrap();
        assert_eq!(
            ui.tree.text_content(heading).map(TextContent::as_str),
            Some("Network settings")
        );
        assert_eq!(ui.tree.focused(), Some(toggle));
        assert_eq!(ui.store.get_typed(show_details), Some(true));
        assert_eq!(
            ui.tree.text_content(status).map(TextContent::as_str),
            Some("Connection: online")
        );
    }
}
