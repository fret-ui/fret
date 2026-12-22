#![forbid(unsafe_code)]

use std::{
    error::Error,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use fret_base::{
    BackPolicy, BaseRuntime, PendingLeaveReceipt, RestorePolicy, RouteHost, RouteOutlet,
    WriteOutcome,
};
use fret_core::{
    ChangeSource, CommandDescriptor, EditMode, EditPhase, EventKind, InputEvent, InputResponse,
    LeaveGuard, NavigationEntryId, NavigationIntent, NavigationOutcome, NodeId, PointerButton,
    PointerId, SeatId, UiAction, UiTree, UiValue, text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore, PathKey,
    asset::{AssetUri, LoadOutcome, load_blueprint},
    frame::PublishedAction,
    patch::{EventRoute, MountedBlueprint},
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
    settings: Settings,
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

        let (mount, settings, surface) = mount_settings(blueprint)?;
        let app = Self {
            mount,
            settings,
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
        if runtime.is_layout_feedback() {
            runtime.flush([&mut self.mount])?;
            let root = self.mount.root();
            self.settings
                .routes
                .restore_after_layout(runtime.frame.tree, root, root);
            return Ok(());
        }
        self.settings.routes.begin_frame();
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
        runtime.flush([&mut self.mount])?;
        self.settings.after_flush(
            runtime.frame.tree,
            runtime.frame.store,
            runtime.controls,
            &mut self.mount,
        )?;
        Ok(())
    }

    fn intercept_input(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.settings.mouse_back(ui, event)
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
        if let Err(error) = self.settings.apply(&mut self.mount, ui, actions) {
            eprintln!("Navigation error: {error}");
        }
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsRoute {
    Home,
    Network,
    Profile(u64),
}

// v1 represents a unit variant by its ordinal and a payload by [ordinal, value].
impl SettingsRoute {
    fn from_push(value: &UiValue) -> Option<Self> {
        match value {
            UiValue::U64(1) => Some(Self::Network),
            UiValue::List(parts) => match parts.as_ref() {
                [UiValue::U64(2), UiValue::U64(id)] => Some(Self::Profile(*id)),
                _ => None,
            },
            _ => None,
        }
    }

    fn project(
        self,
        store: &mut DataStore,
        entry: NavigationEntryId,
        can_back: bool,
        reason: Option<&str>,
    ) -> Result<(), BlueprintError> {
        let route = match self {
            Self::Home => UiValue::U64(0),
            Self::Network => UiValue::U64(1),
            Self::Profile(id) => UiValue::List([UiValue::U64(2), UiValue::U64(id)].into()),
        };
        let path = store.path("settings.nav");
        store.try_set(
            path,
            UiValue::Object(Arc::new(
                [
                    ("entry".into(), UiValue::U64(entry.raw())),
                    ("route".into(), route),
                    ("can_back".into(), can_back.into()),
                    ("pending".into(), reason.is_some().into()),
                    ("pending_reason".into(), reason.unwrap_or_default().into()),
                ]
                .into(),
            )),
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Prompt {
    receipt: PendingLeaveReceipt,
    button: NodeId,
    route: EventRoute,
}

struct Settings {
    routes: RouteHost<SettingsRoute>,
    show_details: PathKey<bool>,
    proxy: PathKey<bool>,
    prompt: Option<Prompt>,
}

fn mount_settings(
    blueprint: fret_data::UiBlueprint,
) -> Result<(MountedBlueprint, Settings, HostedSurface), BlueprintError> {
    let mut store = DataStore::new();
    let settings = Settings {
        routes: RouteHost::new(SettingsRoute::Home)
            .with_back_policy(BackPolicy::Pop)
            .with_restore(
                RestorePolicy::default()
                    .focus_by_key()
                    .scroll("home-scroll"),
            ),
        show_details: store.key("settings.show_details"),
        proxy: store.key("settings.proxy"),
        prompt: None,
    };
    let _ = store.set_typed(settings.show_details, false);
    let _ = store.set_typed(settings.proxy, false);
    SettingsRoute::Home.project(&mut store, settings.routes.view().entry(), false, None)?;
    let mut tree = UiTree::new();
    let back = store.action_interner_mut().intern("settings.back");
    tree.commands_mut()
        .register(CommandDescriptor::new(back, "Back"));
    let mut controls = BaseRuntime::default();
    let mount = controls.mount(
        &mut tree,
        &mut store,
        blueprint,
        "Settings",
        Default::default(),
    )?;
    let surface = HostedSurface::new(tree, store, controls, mount.root());
    Ok((mount, settings, surface))
}

impl Settings {
    fn mouse_back(&self, ui: &mut HostedSurface, event: &InputEvent) -> bool {
        // Own both edges, but queue the same command as Alt+Left only on press.
        match event {
            InputEvent::PointerDown {
                id: PointerId::Mouse,
                button: PointerButton::Back,
                ..
            } => {
                let view = self.routes.view();
                if view.can_back()
                    && !view.pending()
                    && ui.tree.accepts_back_command(ui.root, SeatId::PRIMARY)
                    && let Some(context) =
                        ui.tree
                            .capture_command_context(ui.root, SeatId::PRIMARY, None)
                {
                    let back = ui.store.action_interner_mut().intern("settings.back");
                    let _ = ui
                        .tree
                        .execute_command(back, &context, None, ChangeSource::Mouse);
                }
                true
            }
            InputEvent::PointerUp {
                id: PointerId::Mouse,
                button: PointerButton::Back,
                ..
            } => true,
            _ => false,
        }
    }

    fn edit_proxy(&mut self, store: &mut DataStore, value: bool) {
        let _ = store.set_typed(self.proxy, value);
        let revision = self.routes.stack().current().draft_revision().next();
        self.routes
            .update_guard(LeaveGuard::dirty("Discard proxy changes?"), revision);
    }

    fn write(&mut self, ui: &mut HostedSurface, action: &UiAction) {
        let UiAction::SetPath {
            path,
            mode: EditMode::Absolute(UiValue::Bool(value)),
            phase: EditPhase::Commit,
            channel: None,
            ..
        } = *action
        else {
            return;
        };
        let Some(key) = ui.controls.edit_key_for_action(action) else {
            return;
        };
        if path == self.show_details.id() {
            let _ = ui.store.set_typed(self.show_details, value);
        } else if path == self.proxy.id() && *self.routes.view().route() == SettingsRoute::Network {
            self.edit_proxy(&mut ui.store, value);
        } else {
            return;
        }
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

    fn after_flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        controls: &mut BaseRuntime,
        mount: &mut MountedBlueprint,
    ) -> Result<(), BlueprintError> {
        if !self.routes.view().pending() {
            self.prompt = None;
            return Ok(());
        }
        if let Some(prompt) = self.prompt {
            let preserved =
                mount.event_route(tree, prompt.button, &EventKind::Click) == Some(prompt.route);
            if self.routes.pending_receipt() == Some(&prompt.receipt)
                && self.routes.validate_confirmation(tree, true, preserved)
            {
                return Ok(());
            }
        } else if let Some(prompt) = self.bind_prompt(tree, mount) {
            self.prompt = Some(prompt);
            return Ok(());
        }
        // Never reinterpret an old click as consent after a reload. Keep the draft.
        let root = mount.root();
        let view = self.routes.view();
        RouteOutlet::new(tree, store, controls, [mount], root, root).flush(|store| {
            view.route()
                .project(store, view.entry(), view.can_back(), None)
        })?;
        self.routes.cancel_pending();
        self.prompt = None;
        self.routes.queue_restore(tree, root, root);
        Ok(())
    }

    fn bind_prompt(&mut self, tree: &UiTree, mount: &MountedBlueprint) -> Option<Prompt> {
        let button = tree.find_unique_by_key(mount.root(), "discard")?;
        let route = mount.event_route(tree, button, &EventKind::Click)?;
        let opening = tree.containing_opening(mount.root(), button)?;
        let receipt = *self
            .routes
            .pending_receipt_mut()?
            .bind_modal_opening(opening.root().node, opening.generation())
            .bind_confirm_occupant(tree.occupant_id(button)?);
        Some(Prompt {
            receipt,
            button,
            route,
        })
    }

    fn apply(
        &mut self,
        mount: &mut MountedBlueprint,
        ui: &mut HostedSurface,
        actions: Vec<PublishedAction>,
    ) -> Result<(), BlueprintError> {
        // A second click in the same batch cannot approve a refreshed prompt.
        let displayed = self.prompt;
        for published in actions {
            let live = published.is_deliverable_in(&ui.tree);
            if !live {
                continue;
            }
            let UiAction::Trigger {
                source,
                action,
                payload,
                ..
            } = &published.action
            else {
                self.write(ui, &published.action);
                continue;
            };
            let view = self.routes.view();
            let can_back_after_pop = view.cursor() > 1;
            let pending = view.pending();
            let root = ui.root;
            let outcome = match (ui.store.action_interner().resolve(*action), payload) {
                (Some("settings.cancel_leave"), None) if pending => {
                    self.publish_prompt(mount, ui, None)?;
                    self.routes.cancel_pending();
                    self.prompt = None;
                    self.routes.queue_restore(&ui.tree, root, root);
                    continue;
                }
                (Some("settings.confirm_leave"), None) if pending => {
                    let Some(prompt) = displayed else { continue };
                    let preserved = prompt.button == *source
                        && mount.event_route(&ui.tree, *source, &EventKind::Click)
                            == Some(prompt.route);
                    self.routes.confirm_pending_and_publish(
                        RouteOutlet::new(
                            &mut ui.tree,
                            &mut ui.store,
                            &mut ui.controls,
                            [&mut *mount],
                            root,
                            root,
                        ),
                        prompt.receipt,
                        live,
                        preserved,
                        |store, id, route| {
                            route.project(store, id, can_back_after_pop, None)?;
                            store.try_set(self.proxy.id(), false.into())?;
                            Ok(())
                        },
                    )?
                }
                (Some(name), payload) if !pending => {
                    let (intent, can_back) = match (name, payload) {
                        ("settings.back", None) => (NavigationIntent::Pop, can_back_after_pop),
                        ("settings.push", Some(value)) => {
                            let Some(route) = SettingsRoute::from_push(value) else {
                                continue;
                            };
                            (NavigationIntent::Push(route), true)
                        }
                        _ => continue,
                    };
                    self.routes.request_and_publish(
                        RouteOutlet::new(
                            &mut ui.tree,
                            &mut ui.store,
                            &mut ui.controls,
                            [&mut *mount],
                            root,
                            root,
                        ),
                        intent,
                        size_of::<SettingsRoute>(),
                        |store, id, route| route.project(store, id, can_back, None),
                    )?
                }
                _ => continue,
            };
            match outcome {
                NavigationOutcome::AwaitingConfirmation { .. } => {
                    // A refreshed receipt needs a new button occupant too. Otherwise a
                    // delayed click from the first opening could authorize the next one.
                    self.prompt = None;
                    if pending {
                        self.publish_prompt(mount, ui, None)?;
                    }
                    if let Err(error) =
                        self.publish_prompt(mount, ui, self.routes.view().pending_reason())
                    {
                        self.routes.cancel_pending();
                        return Err(error);
                    }
                }
                NavigationOutcome::Committed { .. } => self.prompt = None,
                _ => {}
            }
        }
        Ok(())
    }

    fn publish_prompt(
        &self,
        mount: &mut MountedBlueprint,
        ui: &mut HostedSurface,
        reason: Option<&str>,
    ) -> Result<(), BlueprintError> {
        let view = self.routes.view();
        let root = ui.root;
        RouteOutlet::new(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            [mount],
            root,
            root,
        )
        .flush(|store| {
            view.route()
                .project(store, view.entry(), view.can_back(), reason)
        })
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
#[path = "../tests/settings/mod.rs"]
mod tests;
