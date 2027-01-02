mod capture;
#[path = "../support/package.rs"]
mod package;
mod state;
#[cfg(test)]
mod tests;

pub use capture::capture;
use fret_base::{
    BackPolicy, BaseRuntime, CONTROL_TAGS, RouteHost, RouteOutlet, UiSurfaceRuntime, WriteOutcome,
};
use fret_core::{
    CommandDescriptor, EditMode, EditPhase, InputEvent, InputResponse, LeaveGuard,
    NavigationIntent, NavigationOutcome, NodeId, UiAction, UiTree, UiValue, text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore,
    patch::{MountOptions, VirtualAdapters},
    runtime::MountedBundle,
};
use fret_host::{
    AppHost, ClipboardService, HostApp, HostBackend, HostCommand, HostConfig, SurfaceId,
    session::HostedSurface,
};
use state::{ADAPTER, NAVIGATION_TARGETS, Settings, Tasks, get, publish_command_pages, put};
pub type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const SIZE: [u32; 2] = [1280, 800];
const SOURCE: &str = include_str!("dashboard.fret");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Tasks,
    Analytics,
    Settings,
}

impl Page {
    fn label(self) -> &'static str {
        match self {
            Self::Tasks => "Tasks",
            Self::Analytics => "Analytics",
            Self::Settings => "Settings",
        }
    }

    fn tab_id(self) -> u64 {
        match self {
            Self::Tasks => 1,
            Self::Analytics => 2,
            Self::Settings => 3,
        }
    }

    fn from_tab_id(id: u64) -> Option<&'static str> {
        match id {
            1 => Some("Tasks"),
            2 => Some("Analytics"),
            3 => Some("Settings"),
            _ => None,
        }
    }

    fn project(self, store: &mut DataStore) -> Result<(), BlueprintError> {
        let path = store.path("nav.page");
        store.try_set(path, self.label().into())?;
        let tab = store.path("nav.tab");
        store.try_set(tab, self.tab_id().into())?;
        Ok(())
    }
}
// Button forwards its public key to the press target. Consent is bound to
// that exact occupant and a single opening of the modal.
fn discard_button(tree: &UiTree, root: NodeId) -> Option<NodeId> {
    tree.find_unique_by_key(root, "discard")
}

struct Dashboard {
    mount: MountedBundle,
    routes: RouteHost<Page>,
    saved: Settings,
    tasks: Tasks,
    command_pages: Vec<&'static str>,
    pending_team: Option<u64>,
    prompt: Option<fret_base::PendingLeaveReceipt>,
}

impl Dashboard {
    fn new() -> Result<(Self, HostedSurface, TextLayoutCache)> {
        let blueprint = package::compile(
            package::Entry {
                path: "dashboard.fret",
                deny: &["no_raw_color", "no_raw_radius"],
                allow: &[],
            },
            &[("dashboard.fret", SOURCE)],
            &[("app", "fret-ui-app"), ("icons", "fret-ui-icons")],
            CONTROL_TAGS,
        )?;
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let routes = RouteHost::new(Page::Tasks)
            .with_back_policy(BackPolicy::History)
            .with_guard_on_push(true);
        Page::Tasks.project(&mut store)?;
        for key in [
            "nav.pending",
            "nav.back",
            "nav.forward",
            "view.rtl",
            "commands.open",
        ] {
            put(&mut store, key, false);
        }
        put(&mut store, "view.palette", 0i64);
        put(
            &mut store,
            "view.shortcut",
            if cfg!(target_os = "macos") {
                "Cmd+K"
            } else {
                "Ctrl+K"
            },
        );
        put(&mut store, "commands.query", "");
        publish_command_pages(&mut store, &[]);
        let saved = Settings::new();
        saved.publish(&mut store);
        let mut tasks = Tasks::new(&mut store);
        let command = store.action_interner_mut().intern("commands");
        tree.commands_mut()
            .register(CommandDescriptor::new(command, "Workspace commands"));
        let mut adapters = VirtualAdapters::default();
        adapters.insert(
            ADAPTER,
            tasks.window(&tree, None)?.ok_or("missing initial window")?,
        )?;
        let mount = controls.mount(
            &mut tree,
            &mut store,
            blueprint,
            "Dashboard",
            MountOptions::default().with(|options| options.virtual_adapters = Some(adapters)),
        )?;
        let ui = HostedSurface::new(tree, store, controls, mount.root());
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(include_bytes!(
            "../../../../registries/fret-ui-app/fonts/InterVariable.ttf"
        ));
        Ok((
            Self {
                mount,
                routes,
                saved,
                tasks,
                command_pages: Vec::new(),
                pending_team: None,
                prompt: None,
            },
            ui,
            text,
        ))
    }

    fn update_guard(&mut self, store: &mut DataStore) {
        let dirty = Settings::draft(store) != self.saved;
        put(store, "settings.dirty", dirty);
        let revision = self.routes.stack().current().draft_revision().next();
        self.routes.update_guard(
            if dirty {
                LeaveGuard::dirty("Discard workspace changes?")
            } else {
                LeaveGuard::clean()
            },
            revision,
        );
    }

    fn filter(&mut self, ui: &mut HostedSurface) {
        if let Some(viewport) = ui.tree.find_by_key(ui.root, "task-list") {
            let _ = ui.tree.set_scroll_offset(viewport, [0.; 2]);
        }
        self.tasks.filter(&mut ui.store);
    }

    fn navigate(&mut self, ui: &mut HostedSurface, target: &str, team: Option<u64>) -> Result<()> {
        let view = self.routes.view();
        if view.pending() {
            return Ok(());
        }
        let intent = match target {
            "Back" if view.can_back() => NavigationIntent::GoBack,
            "Forward" if view.can_forward() => NavigationIntent::GoForward,
            "Tasks" => NavigationIntent::Push(Page::Tasks),
            "Analytics" => NavigationIntent::Push(Page::Analytics),
            "Settings" => NavigationIntent::Push(Page::Settings),
            _ => return Ok(()),
        };
        self.pending_team = team;
        if !matches!(&intent,NavigationIntent::Push(page) if page==view.route()) {
            let outlet = RouteOutlet::new(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                [&mut self.mount],
                ui.root,
                ui.root,
            );
            self.routes.request_and_publish(
                outlet,
                intent,
                size_of::<Page>(),
                |store, _, page| page.project(store),
            )?;
        }
        self.sync_navigation(ui);
        Ok(())
    }

    fn sync_navigation(&mut self, ui: &mut HostedSurface) {
        self.prompt = None;
        let view = self.routes.view();
        put(&mut ui.store, "nav.back", view.can_back());
        put(&mut ui.store, "nav.forward", view.can_forward());
        put(&mut ui.store, "nav.pending", view.pending());
        if !view.pending()
            && let Some(team) = self.pending_team.take()
            && *view.route() == Page::Tasks
        {
            self.tasks.reset(&mut ui.store, team);
            self.filter(ui);
        }
    }

    fn confirm(&mut self, ui: &mut HostedSurface, source: NodeId) -> Result<()> {
        let Some(receipt) = self.prompt else {
            return Ok(());
        };
        let revision = self.routes.stack().current().draft_revision().next();
        let preserved = discard_button(&ui.tree, ui.root) == Some(source);
        let outlet = RouteOutlet::new(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            [&mut self.mount],
            ui.root,
            ui.root,
        );
        let result = self.routes.confirm_pending_and_publish(
            outlet,
            receipt,
            true,
            preserved,
            |store, _, page| {
                self.saved.publish(store);
                put(store, "nav.pending", false);
                page.project(store)
            },
        )?;
        if matches!(result, NavigationOutcome::Committed { .. }) {
            // History keeps the previous entry alive, including its guard.
            self.routes
                .update_guard_for(receipt.source_entry(), LeaveGuard::clean(), revision);
            self.sync_navigation(ui);
        }
        Ok(())
    }

    fn push_command_page(&mut self, store: &mut DataStore, page: &'static str) {
        self.command_pages.push(page);
        put(store, "commands.query", "");
        publish_command_pages(store, &self.command_pages);
    }

    fn pop_command_page(&mut self, store: &mut DataStore) {
        if self.command_pages.pop().is_some() {
            put(store, "commands.query", "");
            publish_command_pages(store, &self.command_pages);
        }
    }

    fn reset_commands(&mut self, store: &mut DataStore) {
        self.command_pages.clear();
        put(store, "commands.query", "");
        publish_command_pages(store, &self.command_pages);
    }

    fn execute(&mut self, ui: &mut HostedSurface, id: u64) -> Result<()> {
        match id {
            10 => {
                self.push_command_page(&mut ui.store, "Theme");
                return Ok(());
            }
            11 => {
                self.push_command_page(&mut ui.store, "Team");
                return Ok(());
            }
            _ => {}
        }
        let active_query = get(&ui.store, "commands.query")
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned();
        put(&mut ui.store, "commands.open", false);
        self.reset_commands(&mut ui.store);
        match id {
            1..=3 => self.navigate(ui, NAVIGATION_TARGETS[id as usize - 1], None)?,
            4..=6 => put(&mut ui.store, "view.palette", id as i64 - 4),
            7 => {
                let rtl = get(&ui.store, "view.rtl").as_bool() == Some(true);
                put(&mut ui.store, "view.rtl", !rtl);
            }
            8 => self.tasks.edit(&mut ui.store),
            21..=24 => self.navigate(ui, "Tasks", Some(id - 20))?,
            99 => {
                self.navigate(ui, "Tasks", None)?;
                put(&mut ui.store, "tasks.search", active_query.as_str());
                self.filter(ui);
            }
            _ => {}
        }
        Ok(())
    }

    fn apply(&mut self, ui: &mut HostedSurface, action: UiAction) -> Result<()> {
        match action {
            UiAction::SetPath {
                path,
                mode: EditMode::Absolute(ref value),
                phase: EditPhase::Commit,
                channel: None,
                ..
            } => {
                let key = ui.controls.edit_key_for_action(&action);
                if ui.store.resolve_path(path) == Some("nav.tab") {
                    if let UiValue::U64(id) = *value
                        && let Some(target) = Page::from_tab_id(id)
                    {
                        self.navigate(ui, target, None)?;
                    }
                    let canonical = UiValue::U64(self.routes.view().route().tab_id());
                    ui.store.try_set(path, canonical.clone())?;
                    if let (Some(key), Some(revision)) = (key, ui.store.revision(path)) {
                        ui.controls.acknowledge_write(
                            &mut ui.tree,
                            &mut ui.store,
                            key,
                            WriteOutcome::Accepted {
                                canonical,
                                revision,
                            },
                        );
                    }
                    return Ok(());
                }
                ui.store.try_set(path, value.clone())?;
                if let (Some(key), Some(revision)) = (key, ui.store.revision(path)) {
                    ui.controls.acknowledge_write(
                        &mut ui.tree,
                        &mut ui.store,
                        key,
                        WriteOutcome::Accepted {
                            canonical: value.clone(),
                            revision,
                        },
                    );
                }
                match ui.store.resolve_path(path) {
                    Some("tasks.status" | "tasks.search" | "tasks.team" | "tasks.priority") => {
                        self.filter(ui)
                    }
                    Some("settings.name" | "settings.notifications" | "settings.channel") => {
                        self.update_guard(&mut ui.store)
                    }
                    Some("commands.open") if value == &UiValue::Bool(false) => {
                        self.reset_commands(&mut ui.store)
                    }
                    _ => {}
                }
            }
            UiAction::Trigger {
                action,
                payload,
                source,
                ..
            } => {
                let name = ui.store.action_interner().resolve(action);
                if self.routes.view().pending() {
                    match name {
                        Some("discard") => self.confirm(ui, source)?,
                        Some("cancel_leave") => {
                            self.routes.cancel_pending();
                            self.pending_team = None;
                            self.sync_navigation(ui);
                        }
                        _ => {}
                    }
                    return Ok(());
                }
                match (name, payload) {
                    (Some("navigate"), Some(UiValue::Str(target))) => {
                        self.navigate(ui, &target, None)?
                    }
                    (Some("team"), Some(UiValue::U64(id))) => {
                        self.navigate(ui, "Tasks", Some(id))?
                    }
                    (Some("pick"), Some(UiValue::U64(id))) => {
                        self.tasks.select(&mut ui.store, Some(id))
                    }
                    (Some("edit"), _) => self.tasks.edit(&mut ui.store),
                    (Some("save_task"), _) => self.tasks.save(&mut ui.store),
                    (Some("save_settings"), _) => {
                        self.saved = Settings::draft(&ui.store);
                        self.saved.publish(&mut ui.store);
                        self.update_guard(&mut ui.store);
                    }
                    (Some("theme_next"), _) => {
                        let next =
                            (get(&ui.store, "view.palette").as_i64().unwrap_or_default() + 1) % 3;
                        put(&mut ui.store, "view.palette", next);
                    }
                    (Some("commands"), _)
                        if get(&ui.store, "edit.open").as_bool() != Some(true) =>
                    {
                        self.reset_commands(&mut ui.store);
                        put(&mut ui.store, "commands.open", true);
                    }
                    (Some("commands_back"), _) => self.pop_command_page(&mut ui.store),
                    (Some("execute"), Some(UiValue::U64(id))) => self.execute(ui, id)?,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl HostApp for Dashboard {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.mount)
    }

    fn flush_surface_mounts(
        &mut self,
        _: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> Result<(), BlueprintError> {
        if !runtime.is_layout_feedback() {
            self.routes.begin_frame();
            let viewport = runtime
                .frame
                .tree_mut()
                .find_by_key(self.mount.root(), "task-list");
            if *self.routes.view().route() == Page::Tasks
                && let Some(snapshot) = self
                    .tasks
                    .window(runtime.frame.tree_mut(), viewport)
                    .map_err(|e| BlueprintError::new(Default::default(), e.to_string()))?
            {
                self.mount
                    .stage_virtual_adapter(ADAPTER, snapshot)
                    .map_err(|e| BlueprintError::new(Default::default(), e.to_string()))?;
            }
        }
        runtime.flush([&mut self.mount])?;
        let tree = runtime.frame.tree();
        let root = self.mount.root();
        if self.prompt.is_none()
            && let Some(receipt) = self.routes.pending_receipt_mut()
            && let Some(button) = discard_button(tree, root)
            && let Some(opening) = tree.containing_opening(root, button)
            && let Some(occupant) = tree.occupant_id(button)
        {
            receipt
                .bind_modal_opening(opening.root().node(), opening.generation())
                .bind_confirm_occupant(occupant);
            self.prompt = Some(*receipt);
        }
        Ok(())
    }

    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: Option<&InputEvent>,
        _: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let actions = ui.take_published_actions();
        if actions.is_empty() {
            return Vec::new();
        }
        for published in actions {
            if published.is_deliverable_in(&ui.tree)
                && let Err(error) = self.apply(ui, published.action)
            {
                eprintln!("dashboard action: {error}");
            }
        }
        vec![HostCommand::Redraw(SurfaceId::ROOT)]
    }
}

pub fn run(backend: HostBackend) -> Result<()> {
    let (app, ui, text) = Dashboard::new()?;
    let mut config = HostConfig::new("Orbit Labs · Workspace", SIZE[0], SIZE[1]);
    config.min_size = Some([1160, 660]);
    config.backend = backend;
    AppHost::new(config, ui).with_text_cache(text).run(app)?;
    Ok(())
}
