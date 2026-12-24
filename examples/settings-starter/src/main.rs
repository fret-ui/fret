#![forbid(unsafe_code)]

use std::{
    error::Error,
    path::{Path, PathBuf},
};

use fret_base::{
    BackPolicy, BaseRuntime, PendingLeaveReceipt, RestorePolicy, RouteHost, RouteOutlet,
};
use fret_core::{
    ChangeSource, CommandDescriptor, EditPhase, EventKind, InputEvent, InputResponse, LeaveGuard,
    NavigationEntryId, NavigationIntent, NavigationOutcome, NodeId, PointerButton, PointerId,
    SeatId, UiAction, UiTree, text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore, IntoCanonical, SettleDispatch, WriteLens, WriteRejection,
    asset::AssetUri,
    frame::PublishedAction,
    patch::{EventRoute, MountedBlueprint},
};
use fret_host::{
    AppHost, ClipboardService, HostApp, HostBackend, HostCommand, HostConfig, LiveMount, SurfaceId,
    UiSurfaceRuntime, session::HostedSurface,
};

#[cfg(not(any(feature = "backend-cpu", feature = "backend-wgpu")))]
compile_error!("Enable backend-cpu or backend-wgpu to build the settings starter");

mod ui {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}
use ui::{
    Bindings, NetworkDraft, SettingsNavigation, SettingsRoute, WriteIntent,
    settings::{Action, Write},
};

impl HostApp for Settings {
    fn after_source_flush(
        &mut self,
        _id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
        mount: &mut MountedBlueprint,
    ) -> Result<(), BlueprintError> {
        if runtime.is_layout_feedback() {
            let root = mount.root();
            self.routes
                .restore_after_layout(runtime.frame.tree, root, root);
            return Ok(());
        }
        self.routes.begin_frame();
        self.after_flush(
            runtime.frame.tree,
            runtime.frame.store,
            runtime.controls,
            mount,
        )
    }

    fn intercept_input(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.mouse_back(ui, event)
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
        if let Err(error) = self.apply(ui, actions) {
            eprintln!("Navigation error: {error}");
        }
        Vec::new()
    }
}

impl ui::Paths {
    fn project(
        &self,
        store: &mut DataStore,
        entry: NavigationEntryId,
        route: &SettingsRoute,
        can_back: bool,
        reason: Option<&str>,
    ) -> Result<(), BlueprintError> {
        let nav = SettingsNavigation {
            entry: entry.raw(),
            route: route.clone(),
            can_back,
            pending: reason.is_some(),
            pending_reason: reason.unwrap_or_default().into(),
        };
        store.try_set(self.settings_nav.id(), nav.into_canonical())?;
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
    bindings: Bindings,
    network: NetworkDraft,
    prompt: Option<Prompt>,
}

impl Settings {
    fn mount(
        parts: (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        create: impl FnOnce(
            (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        ) -> Result<LiveMount, Box<dyn Error>>,
    ) -> Result<(Self, LiveMount), Box<dyn Error>> {
        let (tree, store, controls) = parts;
        let routes = RouteHost::new(SettingsRoute::Home)
            .with_back_policy(BackPolicy::Pop)
            .with_restore(
                RestorePolicy::default()
                    .focus_by_key()
                    .scroll("home-scroll"),
            );
        // Seed required externs before the first keyed page is evaluated.
        let paths = ui::Paths::intern(store);
        let network = NetworkDraft { proxy: false };
        store.try_set(paths.settings_network.id(), network.into_canonical())?;
        store.try_set(paths.settings_show_details.id(), false.into())?;
        paths.project(
            store,
            routes.view().entry(),
            routes.view().route(),
            false,
            None,
        )?;
        let mount = create((tree, store, controls))?;
        let bindings = Bindings::bind_mount(&mount, tree, store)?;
        tree.commands_mut().register(CommandDescriptor::new(
            bindings.actions.settings_back,
            "Back",
        ));
        Ok((
            Self {
                routes,
                bindings,
                network,
                prompt: None,
            },
            mount,
        ))
    }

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
                    let back = self.bindings.actions.settings_back;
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

    fn mark_network_dirty(&mut self) {
        let revision = self.routes.stack().current().draft_revision().next();
        self.routes
            .update_guard(LeaveGuard::dirty("Discard proxy changes?"), revision);
    }

    fn write(&mut self, ui: &mut HostedSurface, action: &PublishedAction) {
        let mut committed = false;
        let (tree, store, controls, mount) = ui.source_parts_mut().expect("settings source mount");
        let mut backend = fret_data::MountSettleContext::new(
            mount,
            tree,
            store,
            |tree, store, action, receipt| {
                if let Some(key) = controls.edit_key_for_action(action) {
                    let outcome = match receipt {
                        Ok((canonical, revision)) => fret_base::WriteOutcome::Accepted {
                            canonical,
                            revision,
                        },
                        Err(WriteRejection { code, message }) => {
                            fret_base::WriteOutcome::Rejected(fret_base::WriteRejection {
                                code,
                                message,
                            })
                        }
                    };
                    controls.acknowledge_write(tree, store, key, outcome);
                }
            },
        );
        let dispatch = self.bindings.settle_published_write(
            &mut backend,
            action,
            |ctx, WriteIntent::Settings(write)| match write {
                Write::ShowDetails(edit) => Ok(edit.commit_only(Ok)),
                Write::Network(edit) => {
                    let settled = edit.settle_commit_only(&mut self.network, ctx, |_| {
                        if self.routes.view().route() != &SettingsRoute::Network {
                            return Err(WriteRejection {
                                code: "stale_page".into(),
                                message: "Network page closed".into(),
                            });
                        }
                        Ok(())
                    })?;
                    committed = ctx.phase() == EditPhase::Commit;
                    Ok(settled)
                }
            },
        );
        if committed {
            self.mark_network_dirty();
        } else if dispatch == SettleDispatch::UnmatchedMount {
            eprintln!("Settings write did not match the mounted UI");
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
            self.bindings
                .paths
                .project(store, view.entry(), view.route(), view.can_back(), None)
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
            let UiAction::Trigger { source, .. } = &published.action else {
                self.write(ui, &published);
                continue;
            };
            let Some(ui::Action::Settings(action)) = self.bindings.decode_action(&published.action)
            else {
                continue;
            };
            let root = ui.root;
            let (tree, store, controls, mount) =
                ui.source_parts_mut().expect("settings source mount");
            let view = self.routes.view();
            let can_back_after_pop = view.cursor() > 1;
            let pending = view.pending();
            let paths = &self.bindings.paths;
            let outcome = match action {
                Action::CancelLeave if pending => {
                    self.publish_prompt(ui, None)?;
                    self.routes.cancel_pending();
                    self.prompt = None;
                    self.routes.queue_restore(&ui.tree, root, root);
                    continue;
                }
                Action::ConfirmLeave if pending => {
                    let Some(prompt) = displayed else { continue };
                    let preserved = prompt.button == *source
                        && mount.event_route(tree, *source, &EventKind::Click)
                            == Some(prompt.route);
                    let reset = NetworkDraft { proxy: false };
                    let outcome = self.routes.confirm_pending_and_publish(
                        RouteOutlet::new(tree, store, controls, [&mut *mount], root, root),
                        prompt.receipt,
                        live,
                        preserved,
                        |store, id, route| {
                            paths.project(store, id, route, can_back_after_pop, None)?;
                            store.try_set(paths.settings_network.id(), reset.into_canonical())?;
                            Ok(())
                        },
                    )?;
                    if matches!(outcome, NavigationOutcome::Committed { .. }) {
                        self.network = reset;
                    }
                    outcome
                }
                action if !pending => {
                    let (intent, can_back) = match action {
                        Action::Back => (NavigationIntent::Pop, can_back_after_pop),
                        Action::Push(
                            route @ (SettingsRoute::Network | SettingsRoute::Profile(_)),
                        ) => (NavigationIntent::Push(route), true),
                        _ => continue,
                    };
                    self.routes.request_and_publish(
                        RouteOutlet::new(tree, store, controls, [&mut *mount], root, root),
                        intent,
                        size_of::<SettingsRoute>(),
                        |store, id, route| paths.project(store, id, route, can_back, None),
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
                        self.publish_prompt(ui, None)?;
                    }
                    if let Err(error) = self.publish_prompt(ui, self.routes.view().pending_reason())
                    {
                        self.routes.cancel_pending();
                        return Err(error);
                    }
                }
                NavigationOutcome::Committed { .. } => {
                    self.prompt = None;
                    // A new page can introduce fresh field projections.
                    self.bindings = Bindings::bind_mount(mount, tree, store).map_err(|error| {
                        BlueprintError::new(Default::default(), error.to_string())
                    })?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn publish_prompt(
        &self,
        ui: &mut HostedSurface,
        reason: Option<&str>,
    ) -> Result<(), BlueprintError> {
        let view = self.routes.view();
        let root = ui.root;
        let (tree, store, controls, mount) = ui.source_parts_mut().expect("settings source mount");
        RouteOutlet::new(tree, store, controls, [mount], root, root).flush(|store| {
            self.bindings
                .paths
                .project(store, view.entry(), view.route(), view.can_back(), reason)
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

fn watch_settings(
    parts: (&mut UiTree, &mut DataStore, &mut BaseRuntime),
    directory: &Path,
) -> Result<LiveMount, Box<dyn Error>> {
    Ok(LiveMount::watch_source(
        parts,
        directory,
        AssetUri::new("settings.fret")?,
        ui::Entries::SETTINGSPAGE,
        Default::default(),
    )?
    .with_expected_host_schema_hash(ui::HOST_SCHEMA_HASH))
}

fn build_host(directory: &Path) -> Result<(AppHost, Settings), Box<dyn Error>> {
    let mut config = HostConfig::new("Fret Settings", 420, 260);
    config.min_size = Some([320, 200]);
    config.backend = if cfg!(feature = "backend-wgpu") {
        HostBackend::Wgpu
    } else {
        HostBackend::Cpu
    };
    let mut app = None;
    let host = AppHost::with_mount(config, |parts| {
        let (settings, mount) = Settings::mount(parts, |parts| watch_settings(parts, directory))?;
        app = Some(settings);
        Ok::<_, Box<dyn Error>>(mount)
    })?;
    Ok((host, app.expect("builder initialized settings")))
}

fn main() -> Result<(), Box<dyn Error>> {
    let (host, settings) = build_host(&ui_directory())?;
    host.run(settings)?;
    Ok(())
}

#[cfg(test)]
#[path = "../tests/settings/mod.rs"]
mod tests;
