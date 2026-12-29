use std::{
    collections::BTreeMap,
    hash::{Hash, Hasher},
    iter::successors,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use fret_base::{ControlId, PartId};
use fret_core::input::{DropTarget, DropZone};
use fret_core::semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole};
use fret_core::text::TextLayoutCache;
use fret_core::{
    ActionId, CommandAvailability, CommandContext, CommandDescriptor, CommandProjection,
    InputEvent, InputResponse, KeyCode, MenuEntryKind, MenuPlacement, MenuRegistry,
    MenuSurfaceKind, NavDirection, NodeId, ProjectedMenu, ProjectedMenuItem, SeatId,
    ShortcutCatalog, ShortcutOwner, UiAction, UiTree, UiValue,
};
use fret_data::{
    DataStore, FieldKind, PathId, UiBlueprint, UiReflect,
    frame::PublishedAction,
    patch::{EnvironmentScope, MountOptions},
    reflect::SmolStr,
    runtime::FretBundle,
    runtime::MountedBundle,
};
use fret_host::services::{
    FileDialogKind, FileDialogOutcome, FileDialogRequest, FileDialogRequestId, FileFilter,
    PlatformServices,
};
use fret_host::session::{ClipboardService, HostedSurface};
use fret_inspector::{
    InspectorController,
    asset::{
        ASSET_DRAG, AssetAssignment, AssetCatalog, AssetId, AssetInfo, AssetPicker,
        AssetPickerConfig, AssetReference,
    },
};

use super::{HistoryDirection, Result, find, mount_surface, set_label, set_value};
use super::{
    inspector::compile_skin,
    model::{Document, MESH, PREVIEW_OBJECT},
};

pub(super) const STAGE: AssetId = AssetId(701);
pub(super) const OPTICS: AssetId = AssetId(502);
pub(super) const PROXY_MESH: AssetId = AssetId(903);

pub(super) struct Catalog {
    inventory: AssetCatalog,
    generation: u64,
}
impl std::ops::Deref for Catalog {
    type Target = AssetCatalog;
    fn deref(&self) -> &Self::Target {
        &self.inventory
    }
}
impl Catalog {
    pub fn stamp(&self) -> (u64, u64) {
        (self.generation, self.inventory.revision())
    }
}

impl super::Editor {
    pub(super) fn edit_catalog<T>(&mut self, edit: impl FnOnce(&mut AssetCatalog) -> T) -> T {
        let catalog = &mut self.workspace.studio.catalog;
        let result = edit(&mut catalog.inventory);
        // A replacement inventory may have the same numerical revision.
        catalog.generation += 1;
        let redraws = [super::SCENE, super::PREVIEW]
            .into_iter()
            .chain(self.workspace.panels.instances.keys().copied())
            .map(super::HostCommand::Redraw)
            .collect();
        if let Some(proxy) = &self.proxy {
            let _ = proxy.send_event(super::HostEvent::Commands(redraws));
        } else {
            self.workspace.pending_redraws = redraws;
        }
        result
    }
}

pub(super) struct Studio {
    pub services: Box<PlatformServices>,
    dialog: Option<(FileDialogRequestId, FileDialogKind)>,
    pub(super) native_context: Option<Arc<CommandContext>>,
    pub catalog: Catalog,
    pub commands: super::palette::CommandRegistry,
    inventory_revision: (u64, u64),
    folder: &'static str,
    context_panel: NodeId,
    menu_scope: NodeId,
    menus: MenuRegistry,
    snap: Arc<AtomicBool>,
    can_undo: Arc<AtomicBool>,
    can_redo: Arc<AtomicBool>,
    icons: CommandIcons,
}

pub(super) type CommandIcons = BTreeMap<&'static str, u64>;

#[derive(Clone, Copy)]
struct Command {
    name: &'static str,
    label: &'static str,
    icon: &'static str,
    category: &'static str,
    run: super::palette::Callback,
}

const OPEN_DOCUMENT: Command = Command::new(
    "editor.open_document",
    "Open document…",
    "",
    "File",
    document_dialog,
);
const SAVE_DOCUMENT: Command = Command::new(
    "editor.save_document_as",
    "Save document as…",
    "",
    "File",
    document_dialog,
);
const SAVE: Command = Command::new(
    "editor.mark_saved",
    "Set save point",
    "",
    "File",
    super::commands::mark_saved,
);
const FLOAT: Command = Command::new(
    "editor.show_preview",
    "Float Preview",
    "panel_right.svg",
    "View",
    super::commands::show_preview,
);
const UNDO: Command = Command::new(
    "editor.undo",
    "Undo",
    "undo.svg",
    "Edit",
    super::commands::history,
);
const REDO: Command = Command::new(
    "editor.redo",
    "Redo",
    "redo.svg",
    "Edit",
    super::commands::history,
);
const CONSOLE: Command = Command::new(
    "editor.show_console",
    "Log Console",
    "terminal.svg",
    "View",
    super::commands::show_console,
);
const RESET_CAMERA: Command = Command::new(
    "editor.reset_camera",
    "Reset camera",
    "rotate_ccw.svg",
    "Viewport",
    super::commands::reset_camera,
);
const INSPECT: Command = Command::new(
    "editor.visual_inspector",
    "Inspect UI",
    "inspect.svg",
    "View",
    super::commands::inspect,
);
const HELP: Command = Command::new(
    "editor.help",
    "Editor controls",
    "",
    "Help",
    super::commands::help,
);
const RENAME: Command = Command::new(
    "editor.rename",
    "Rename",
    "edit.svg",
    "Outliner",
    super::commands::rename,
);
const DELETE: Command = Command::new(
    "editor.delete",
    "Delete",
    "trash.svg",
    "Outliner",
    super::commands::delete,
);
const COPY_ASSET: Command = Command::new(
    "editor.copy_asset",
    "Copy asset name",
    "copy.svg",
    "Assets",
    super::commands::copy,
);
const COPY_FIELD: Command = Command::new(
    "editor.copy_field",
    "Copy property name",
    "copy.svg",
    "Inspector",
    super::commands::copy,
);
const SNAP: Command = Command::new(
    "editor.toggle_snap",
    "Snap orbit to 15°",
    "",
    "Viewport",
    super::commands::toggle_snap,
);
const CREATE: Command = Command::new(
    "editor.create",
    "Create object",
    "",
    "Outliner",
    super::commands::create,
);
const BUILTINS: [Command; 16] = [
    CREATE,
    SAVE,
    FLOAT,
    UNDO,
    REDO,
    CONSOLE,
    RESET_CAMERA,
    INSPECT,
    HELP,
    RENAME,
    DELETE,
    COPY_ASSET,
    COPY_FIELD,
    SNAP,
    OPEN_DOCUMENT,
    SAVE_DOCUMENT,
];
const TOOLBAR_COMMANDS: [(Command, &str); 4] = [
    (UNDO, "editor.undo_disabled"),
    (INSPECT, "editor.inspect_disabled"),
    (FLOAT, "editor.float_preview_disabled"),
    (RESET_CAMERA, "editor.reset_camera_disabled"),
];

impl Command {
    const fn new(
        name: &'static str,
        label: &'static str,
        icon: &'static str,
        category: &'static str,
        run: super::palette::Callback,
    ) -> Self {
        Self {
            name,
            label,
            icon,
            category,
            run,
        }
    }
}

impl Studio {
    pub fn menu_open(&self, ui: &HostedSurface) -> bool {
        self.context_menu_mounted(&ui.tree)
            || ui.tree.surface_layers(ui.root).any(|layer| {
                ui.tree.eligibility(layer.root).is_focus_eligible()
                    && successors(Some(layer.root), |&node| ui.tree.parent(node))
                        .any(|node| node == self.menu_scope)
            })
    }
    pub fn context_menu_mounted(&self, tree: &UiTree) -> bool {
        tree.layers().contains(self.context_panel)
    }

    pub fn seed(store: &mut DataStore, blueprint: &UiBlueprint) -> Result<CommandIcons> {
        for command in BUILTINS {
            store.action_interner_mut().intern(command.name);
        }
        let module = blueprint.clone().compile(fret_base::CONTROL_TAGS)?;
        let bundle = FretBundle::from_fretb(
            module.fretb_bytes().ok_or("Editor package has no bundle")?,
            &Default::default(),
        )?;
        let icons: CommandIcons = (0..bundle.asset_count())
            .filter_map(|id| {
                let path = bundle.string(bundle.asset(id)?.path_id)?;
                let filename = path.rsplit('/').next()?;
                BUILTINS
                    .iter()
                    .find(|command| command.icon == filename)
                    .map(|command| (command.icon, u64::from(id)))
            })
            .collect();
        for (path, value) in [
            ("editor.context_open", UiValue::Bool(false)),
            ("editor.rename_open", UiValue::Bool(false)),
            ("editor.sv_material", UiValue::I64(0)),
            ("editor.context_point", context_point([0.0; 2])),
            ("editor.context_items", list([])),
            ("editor.active_asset", UiValue::Null),
            ("editor.grid_selection", list([])),
            ("editor.status", "Scene ready".into()),
            ("editor.asset_kind", UiValue::I64(i64::from(ASSET_DRAG.0))),
        ] {
            set_value(store, path, value);
        }
        set_asset_folder(store, "all", project_assets());
        set_value(store, "editor.workbench_tools", list([]));
        set_value(store, "editor.menus", list([]));
        Ok(icons)
    }

    pub fn new(ui: &mut HostedSurface, document: &Document, icons: CommandIcons) -> Result<Self> {
        let mut registry = super::palette::CommandRegistry::new(document.targets.document);
        let snap = Arc::new(AtomicBool::new(false));
        let can_undo = Arc::new(AtomicBool::new(document.history.undo_len() != 0));
        let can_redo = Arc::new(AtomicBool::new(document.history.redo_len() != 0));
        for command in BUILTINS {
            let action = ui.store.action_interner_mut().intern(command.name);
            let mut descriptor = CommandDescriptor::new(action, command.label);
            // TreeView owns dispatch for these keys, including editing and locked rows.
            if command.name == RENAME.name {
                descriptor = descriptor.with_shortcut_hint("F2");
            } else if command.name == DELETE.name {
                descriptor = descriptor.with_shortcut_hint("Delete");
            }
            if !command.icon.is_empty() {
                descriptor = descriptor.with_icon(command.icon);
            }
            if command.name == SNAP.name {
                let snap = Arc::clone(&snap);
                descriptor = descriptor.with_checked(move |_, _, _| snap.load(Ordering::Relaxed));
            }
            let focus = registry.focus_reader();
            let descriptor = if command.name == COPY_ASSET.name {
                descriptor.with_availability(|tree, context, _| {
                    let target = context.target();
                    let browser = successors(Some(target), |&node| tree.parent(node))
                        .any(|node| tree.key(node) == Some("assets-listbox"));
                    availability(
                        browser && find_role(tree, target, SemanticsRole::Button).is_some(),
                        "Select an asset",
                    )
                })
            } else if command.name == COPY_FIELD.name {
                descriptor.with_availability(|tree, context, _| {
                    availability(
                        property_name(tree, context.target()).is_some(),
                        "Focus a property",
                    )
                })
            } else if command.category == "Outliner" && command.name != CREATE.name {
                descriptor.with_availability(move |tree, context, _| {
                    let row = find_role(tree, context.target(), SemanticsRole::TreeItem);
                    let available = row
                        .is_some_and(|row| tree.state_attr(row, command.name) == Some("enabled"));
                    availability(
                        available,
                        if row.is_none() {
                            "Select an object"
                        } else {
                            "Object is locked or unavailable"
                        },
                    )
                })
            } else if command.name == CREATE.name {
                descriptor.with_availability(move |_, _, _| {
                    availability(
                        matches!(
                            focus.read().unwrap().focus,
                            super::Focus::Outliner | super::Focus::Viewport
                        ),
                        "Focus the scene",
                    )
                })
            } else {
                descriptor
            };
            let descriptor = match command.name {
                "editor.undo" | "editor.redo" => {
                    let available = Arc::clone(if command.name == UNDO.name {
                        &can_undo
                    } else {
                        &can_redo
                    });
                    descriptor.with_availability(move |_, _, _| {
                        if available.load(Ordering::Relaxed) {
                            CommandAvailability::Enabled
                        } else {
                            CommandAvailability::Disabled {
                                reason: Some("History is empty".into()),
                            }
                        }
                    })
                }
                _ => descriptor,
            };
            registry.register(
                ui,
                descriptor,
                command.category,
                super::palette::Execution::Core(command.run),
            )?;
        }
        for (name, label, callback) in [
            (
                "editor.switch_document",
                "Switch document",
                super::Workspace::switch_document as super::palette::Callback,
            ),
            (
                "editor.close_document",
                "Close document",
                super::Workspace::close_document,
            ),
            (
                "editor.toggle_plugin",
                "Toggle asset dependencies plugin",
                super::Workspace::toggle_plugin,
            ),
            (
                "editor.save_workspace",
                "Save workspace",
                super::Workspace::save_workspace,
            ),
        ] {
            let id = ui.store.action_interner_mut().intern(name);
            registry.register(
                ui,
                CommandDescriptor::new(id, label),
                "Workspace",
                super::palette::Execution::Core(callback),
            )?;
        }
        let focus = registry.focus_reader();
        let id = ui
            .store
            .action_interner_mut()
            .intern("editor.toggle_visibility");
        let descriptor = CommandDescriptor::new(id, "Toggle inspected visibility")
            .with_availability(move |_, _, _| {
                availability(
                    !focus.read().unwrap().targets.is_empty(),
                    "No live inspected object",
                )
            });
        registry.register(
            ui,
            descriptor,
            "Inspector",
            super::palette::Execution::Core(super::commands::toggle_visibility),
        )?;
        super::palette::register(ui);
        if cfg!(debug_assertions) {
            let catalog = ShortcutCatalog::from_sources(
                ui.tree.shortcut_platform(),
                ui.tree.keymap(),
                ui.tree.commands(),
            );
            for conflict in startup_conflicts(&catalog) {
                eprintln!(
                    "Editor shortcut overlap between {} and {} on {:?}",
                    conflict.first().label(),
                    conflict.second().label(),
                    conflict.strokes()
                );
            }
        }
        let mut studio = Self {
            services: Box::default(),
            dialog: None,
            native_context: None,
            menus: editor_menus(&ui.store),
            snap,
            commands: registry,
            catalog: Catalog {
                inventory: AssetCatalog::new(project_assets())?,
                generation: 1,
            },
            inventory_revision: (0, 0),
            folder: "all",
            context_panel: find(ui, "context_panel")?,
            menu_scope: find(ui, "menu_bar")?,
            can_undo,
            can_redo,
            icons,
        };
        studio.refresh_menu_bar(ui, false);
        studio.refresh_toolbar(ui);
        Ok(studio)
    }

    pub fn sync_catalog(&mut self, store: &mut DataStore) {
        if self.inventory_revision != self.catalog.stamp() {
            self.publish_inventory(store);
        }
    }

    fn publish_inventory(&mut self, store: &mut DataStore) {
        let all = FieldKind::Asset { types: Vec::new() };
        let mut assets: Vec<_> = self.catalog.query(&all, "").cloned().collect();
        // Keep the scene's default mesh first across catalog changes.
        assets.sort_by_key(|a| a.id != STAGE);
        set_asset_folder(store, self.folder, assets.into_iter());
        self.inventory_revision = self.catalog.stamp();
    }

    pub fn update_history_availability(&self, document: &Document) -> bool {
        let undo = document.history.undo_len() != 0;
        let redo = document.history.redo_len() != 0;
        let undo_changed = self.can_undo.swap(undo, Ordering::Relaxed) != undo;
        let redo_changed = self.can_redo.swap(redo, Ordering::Relaxed) != redo;
        undo_changed || redo_changed
    }

    pub fn refresh_toolbar(&self, ui: &mut HostedSurface) {
        let Some(context) = toolbar_context(ui, self.commands.context().seat) else {
            return;
        };
        let mut buffers = self.commands.projections.borrow_mut();
        let rows = ui.tree.project_commands_into(&context, &mut buffers);
        let tools = list(TOOLBAR_COMMANDS.into_iter().filter_map(|(command, path)| {
            let row = projection(&ui.store, rows, command);
            set_value(
                &mut ui.store,
                path,
                row.is_none_or(|r| *r.availability() != CommandAvailability::Enabled)
                    .into(),
            );
            row.map(|r| record(fields(r, &self.icons)))
        }));
        set_value(&mut ui.store, "editor.workbench_tools", tools);
    }

    pub fn refresh_menu_bar(&mut self, ui: &mut HostedSurface, snap: bool) {
        let seat = self.commands.context().seat;
        let panel = ui
            .tree
            .surface_layers(ui.root)
            .rfind(|layer| {
                ui.tree.eligibility(layer.root).is_focus_eligible()
                    && successors(Some(layer.root), |&node| ui.tree.parent(node))
                        .any(|node| node == self.menu_scope)
            })
            .map(|layer| layer.root);
        let opening = panel
            .and_then(|panel| ui.tree.layer_command_context(panel, seat).cloned())
            .or_else(|| {
                ui.tree
                    .capture_command_context(ui.root, seat, None)
                    .map(Arc::new)
            });
        self.snap.store(snap, Ordering::Relaxed);
        let Some(context) = opening else {
            return;
        };
        let bar = if let Some(panel) = panel {
            self.menus.project_overlay(&ui.tree, panel, &context, "bar")
        } else {
            self.project_menu(&ui.tree, &context, "bar")
        };
        let editor_context = self.commands.context();
        let context_key =
            menu_context_key(&editor_context, context.target(), self.commands.revision);
        self.services
            .menu()
            .sync_menu_bar_for_context(context_key, &bar);
        set_value(&mut ui.store, "editor.menus", menu_bar(&bar, &self.icons));
    }

    pub fn cancel_pending(&mut self) {
        self.dialog = None;
        self.native_context = None;
        self.services.cancel_pending();
        self.services.menu().retire_surfaces();
        self.commands.invalidate();
    }

    pub fn poll_platform(&mut self, ui: &mut HostedSurface) {
        for selection in self.services.menu().poll_selections() {
            let context = if selection.surface() == "bar" {
                ui.tree
                    .capture_command_context(ui.root, self.commands.context().seat, None)
                    .map(Arc::new)
            } else {
                self.native_context.take()
            };
            // Publish through the usual action batch so command eligibility, focus,
            // clipboard access and host commands follow the same route as shortcuts.
            if let Some(context) = context {
                let _ = ui.tree.execute_command(
                    selection.command(),
                    &context,
                    None,
                    fret_core::ChangeSource::Mouse,
                );
            }
        }
        if self.services.menu().take_context_dismissed() {
            self.native_context = None;
        }
        for (id, outcome) in self.services.file_dialog().poll_outcomes() {
            let Some((pending, kind)) = self.dialog else {
                continue;
            };
            if pending != id {
                continue;
            }
            self.dialog = None;
            let status = match outcome {
                FileDialogOutcome::Selected(paths) => {
                    let purpose = if kind == FileDialogKind::Save {
                        "Save destination"
                    } else {
                        "Selected document"
                    };
                    format!("{purpose}: {}", paths[0].display())
                }
                FileDialogOutcome::Cancelled => "File dialog cancelled".into(),
                FileDialogOutcome::Unavailable => "File dialog unavailable".into(),
                FileDialogOutcome::Error(message) => message,
            };
            set_label(&mut ui.store, "editor.status", status);
        }
    }

    pub(super) fn project_menu(
        &self,
        tree: &UiTree,
        context: &CommandContext,
        surface: &str,
    ) -> ProjectedMenu {
        self.menus.project(
            tree.commands(),
            tree,
            context,
            surface,
            Some(tree.keymap()),
            tree.shortcut_platform(),
        )
    }

    pub fn handle_action(
        &mut self,
        ui: &mut HostedSurface,
        action: &UiAction,
        clipboard: &mut ClipboardService,
    ) -> Result<bool> {
        let UiAction::Trigger {
            action,
            payload,
            source_kind,
            seat,
            point,
            command_context,
            ..
        } = action
        else {
            return Ok(false);
        };
        let arg = payload.as_ref().and_then(UiValue::as_str);
        let key = payload.as_ref().and_then(UiValue::as_u64);
        let command = key.and_then(|key| u32::try_from(key).ok()).map(ActionId);
        match ui.store.action_interner().resolve(*action) {
            Some("editor.context") => {
                let Some((context, point)) = command_context.as_ref().zip(*point) else {
                    return Ok(true);
                };
                let Some(surface @ ("outliner" | "assets" | "properties")) = arg else {
                    return Ok(true);
                };
                let menu = self.project_menu(&ui.tree, context, surface);
                self.native_context = None;
                if self
                    .services
                    .menu()
                    .show_context_menu(point, &menu)
                    .is_some()
                {
                    self.native_context = Some(Arc::clone(context));
                    return Ok(true);
                }
                if !ui
                    .tree
                    .set_next_layer_command_context(self.context_panel, Arc::clone(context))
                {
                    return Ok(true);
                }
                set_value(
                    &mut ui.store,
                    "editor.context_items",
                    menu_items(&menu, &self.icons),
                );
                set_value(&mut ui.store, "editor.context_point", context_point(point));
                set_value(&mut ui.store, "editor.context_open", UiValue::Bool(true));
            }
            Some("editor.context_close") => {
                self.services.menu().dismiss_context_menu();
                self.native_context = None;
                set_value(&mut ui.store, "editor.context_open", UiValue::Bool(false));
            }
            Some("editor.context_command") => {
                if let Some((id, context)) = command.zip(command_context.as_deref())
                    && ui.tree.execute_overlay_command(
                        self.context_panel,
                        id,
                        context,
                        None,
                        *source_kind,
                    )
                {
                    set_value(&mut ui.store, "editor.context_open", UiValue::Bool(false));
                }
            }
            Some("editor.menu_command") => {
                // Base closes the menu before delivery, expiring the layer's opening context.
                if let Some((id, context)) = command.zip(command_context.as_deref())
                    && Some(id) != action_id(ui, SNAP.name)
                    && context.surface_origin() == ui.surface_origin()
                    && let Some(context) =
                        ui.tree
                            .capture_command_context(ui.root, *seat, Some(context.target()))
                {
                    let _ = ui.tree.execute_command(id, &context, None, *source_kind);
                }
            }
            Some("editor.toolbar_command") => {
                if let Some(id) = command
                    && let Some(context) = toolbar_context(ui, *seat)
                {
                    let _ = ui.tree.execute_command(id, &context, None, *source_kind);
                }
            }
            Some("editor.copy_field") => {
                if let Some(name) = command_context
                    .as_ref()
                    .and_then(|context| property_name(&ui.tree, context.target()))
                {
                    clipboard.set_text(&name)?;
                }
            }
            Some("editor.copy_asset") => {
                if let Some(name) = command_context
                    .as_ref()
                    .and_then(|context| {
                        find_role(&ui.tree, context.target(), SemanticsRole::Button)
                    })
                    .and_then(|node| ui.tree.authored_semantics(node)?.label.clone())
                {
                    clipboard.set_text(name.as_str())?;
                }
            }
            Some("editor.asset_folder") => {
                if let Some(folder) = key
                    .and_then(|key| usize::try_from(key).ok())
                    .and_then(|index| ASSET_FOLDERS.get(index))
                {
                    self.folder = folder;
                    self.publish_inventory(&mut ui.store);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn menu_context_key(context: &super::panels::CommandContext, target: NodeId, revision: u64) -> u64 {
    use super::panels::{DocumentBinding, Focus};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    context.document.hash(&mut hasher);
    context.surface.hash(&mut hasher);
    context.seat.hash(&mut hasher);
    target.hash(&mut hasher);
    revision.hash(&mut hasher);
    context
        .targets
        .iter()
        .for_each(|target| target.hash(&mut hasher));
    match context.focus {
        Focus::Scene => 0_u8.hash(&mut hasher),
        Focus::Outliner => 1_u8.hash(&mut hasher),
        Focus::Viewport => 2_u8.hash(&mut hasher),
        Focus::Inspector(binding) => {
            3_u8.hash(&mut hasher);
            match binding {
                DocumentBinding::FollowActive => 0_u8.hash(&mut hasher),
                DocumentBinding::Pinned(document) => {
                    1_u8.hash(&mut hasher);
                    document.hash(&mut hasher);
                }
            }
        }
        Focus::Panel(surface) => {
            4_u8.hash(&mut hasher);
            surface.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn document_dialog(
    workspace: &mut super::Workspace,
    ui: &mut HostedSurface,
    action: UiAction,
    _: &mut ClipboardService,
    commands: &mut Vec<super::HostCommand>,
) -> Result<()> {
    let UiAction::Trigger { action, .. } = action else {
        return Ok(());
    };
    let request = if ui.store.action_interner().resolve(action) == Some(SAVE_DOCUMENT.name) {
        FileDialogRequest::save_file()
            .with_title("Save document as")?
            .with_default_name("scene.fret")?
    } else {
        FileDialogRequest::open_file().with_title("Open document")?
    }
    .with_filter(FileFilter::new("Fret documents", ["fret", "json"])?);
    let studio = &mut workspace.studio;
    let dialogs = studio.services.file_dialog();
    if let Some((id, _)) = studio.dialog.take() {
        dialogs.cancel(id);
    }
    studio.dialog = Some((dialogs.open(&request)?, request.kind()));
    commands.push(super::HostCommand::Redraw(super::SCENE));
    Ok(())
}

fn availability(enabled: bool, reason: &'static str) -> CommandAvailability {
    if enabled {
        CommandAvailability::Enabled
    } else {
        CommandAvailability::Disabled {
            reason: Some(reason.into()),
        }
    }
}

fn toolbar_context(ui: &HostedSurface, seat: SeatId) -> Option<CommandContext> {
    ui.tree
        .capture_command_context(ui.root, seat, Some(ui.root))
}

pub(super) fn snap_action(ui: &HostedSurface) -> Option<ActionId> {
    action_id(ui, SNAP.name)
}

fn action_id(ui: &HostedSurface, name: &str) -> Option<ActionId> {
    let action = ui.store.action_interner().lookup(name)?;
    ui.tree.commands().get(action).map(|_| action)
}

fn find_role(tree: &UiTree, node: NodeId, role: SemanticsRole) -> Option<NodeId> {
    successors(Some(node), |&node| tree.parent(node)).find(|&node| {
        tree.semantic_node(node)
            .is_some_and(|semantics| semantics.role == role)
    })
}

fn property_name(tree: &UiTree, node: NodeId) -> Option<String> {
    let row = successors(Some(node), |&node| tree.parent(node))
        .find(|&node| tree.key(node) == Some("property"))?;
    let label = tree.find_by_key(row, "field-name")?;
    Some(tree.text_content(label)?.as_str().to_owned())
}

fn projection<'a>(
    store: &DataStore,
    rows: &'a [CommandProjection],
    command: Command,
) -> Option<&'a CommandProjection> {
    let action = store.action_interner().lookup(command.name)?;
    rows.iter()
        .find(|row| row.action() == action && *row.availability() != CommandAvailability::Hidden)
}

fn fields(row: &CommandProjection, icons: &CommandIcons) -> [(&'static str, UiValue); 6] {
    [
        ("id", u64::from(row.action().0).into()),
        ("label", row.label().into()),
        (
            "shortcut",
            row.declared_shortcut().map_or(UiValue::Null, UiValue::from),
        ),
        (
            "disabled",
            (*row.availability() != CommandAvailability::Enabled).into(),
        ),
        (
            "checked",
            row.checked().map_or(UiValue::Null, UiValue::Bool),
        ),
        (
            "icon",
            row.icon()
                .and_then(|icon| icons.get(icon))
                .copied()
                .map_or(UiValue::Null, UiValue::U64),
        ),
    ]
}

const MENU_BAR: [(u64, &str, &[Command]); 4] = [
    (
        1,
        "File",
        &[SAVE, FLOAT, CREATE, OPEN_DOCUMENT, SAVE_DOCUMENT],
    ),
    (2, "Edit", &[UNDO, REDO]),
    (3, "View", &[CONSOLE, RESET_CAMERA, SNAP, INSPECT]),
    (4, "Help", &[HELP]),
];

fn editor_menus(store: &DataStore) -> MenuRegistry {
    let mut menus = MenuRegistry::new();
    menus.register_surface("bar", MenuSurfaceKind::MenuBar);
    for (_, label, commands) in MENU_BAR {
        menus.register_surface(label, MenuSurfaceKind::Submenu);
        menus.place(MenuPlacement::new(
            "bar",
            "main",
            0,
            MenuEntryKind::Submenu {
                id: label.into(),
                label: label.into(),
                icon: None,
            },
        ));
        for command in commands {
            if let Some(action) = store.action_interner().lookup(command.name) {
                menus.place(MenuPlacement::new(
                    label,
                    "main",
                    0,
                    MenuEntryKind::Command(action),
                ));
            }
        }
    }
    for (surface, commands) in [
        ("outliner", &[RENAME, DELETE][..]),
        ("assets", &[COPY_ASSET][..]),
        ("properties", &[COPY_FIELD, UNDO][..]),
    ] {
        menus.register_surface(surface, MenuSurfaceKind::ContextMenu);
        for command in commands {
            if let Some(action) = store.action_interner().lookup(command.name) {
                menus.place(MenuPlacement::new(
                    surface,
                    command.name,
                    0,
                    MenuEntryKind::Command(action),
                ));
            }
        }
    }
    menus
}

fn menu_bar(bar: &ProjectedMenu, icons: &CommandIcons) -> UiValue {
    list(bar.items().iter().filter_map(|item| {
        let ProjectedMenuItem::Submenu { label, menu, .. } = item else {
            return None;
        };
        let (id, _, _) = MENU_BAR
            .into_iter()
            .find(|(_, name, _)| *name == menu.id())?;
        Some(record([
            ("id", id.into()),
            ("label", label.as_str().into()),
            ("icon", UiValue::Null),
            ("shortcut", UiValue::Null),
            ("disabled", false.into()),
            ("close_on_select", UiValue::Null),
            ("items", menu_items(menu, icons)),
        ]))
    }))
}

fn menu_items(menu: &ProjectedMenu, icons: &CommandIcons) -> UiValue {
    list(menu.items().iter().enumerate().filter_map(|(index, item)| {
        let (fields, separator, kind) = match item {
            ProjectedMenuItem::Command(node) => (
                fields(node.command(), icons),
                false,
                u64::from(node.command().checked().is_some()),
            ),
            ProjectedMenuItem::Submenu { .. } => return None,
            ProjectedMenuItem::Separator => (
                [
                    ("id", (u64::MAX - index as u64).into()),
                    ("label", "".into()),
                    ("shortcut", UiValue::Null),
                    ("disabled", false.into()),
                    ("checked", UiValue::Null),
                    ("icon", UiValue::Null),
                ],
                true,
                0,
            ),
        };
        Some(record(fields.into_iter().chain([
            ("separator", separator.into()),
            ("destructive", false.into()),
            ("kind", kind.into()),
            ("group", "".into()),
            ("default_checked", false.into()),
            ("close_on_select", UiValue::Null),
            ("items", list([])),
        ])))
    }))
}

fn context_point(point: [f32; 2]) -> UiValue {
    list(point.map(|coordinate| UiValue::F64(f64::from(coordinate))))
}

const ASSET_FOLDERS: [&str; 6] = ["all", "Mesh", "Texture", "Material", "Layout", "Shader"];

fn set_asset_folder(store: &mut DataStore, name: &str, assets: impl Iterator<Item = AssetInfo>) {
    let mut path = vec![record([("id", 0_u64.into()), ("label", "Project".into())])];
    if let Some(index) = ASSET_FOLDERS
        .iter()
        .position(|folder| *folder == name)
        .filter(|index| *index != 0)
    {
        path.push(record([
            ("id", (index as u64).into()),
            ("label", name.into()),
        ]));
    }
    set_value(store, "editor.asset_path", list(path));
    set_value(
        store,
        "editor.asset_inventory",
        list(
            assets
                .filter(|asset| name == "all" || name == asset.asset_type)
                .map(|asset| {
                    record([
                        ("id", asset.id.0.into()),
                        ("label", asset.name.as_str().into()),
                        ("kind", asset.asset_type.as_str().into()),
                    ])
                }),
        ),
    );
}

pub(super) fn project_assets() -> impl Iterator<Item = AssetInfo> {
    [
        (STAGE, "stage", "Stage", "Mesh"),
        (OPTICS, "optics", "Optics", "Material"),
        (AssetId(803), "sky", "Studio Sky", "Texture"),
        (PROXY_MESH, "proxy", "Proxy", "Mesh"),
        (
            AssetId(1_001),
            "examples/hud_assets/hud_atlas.png",
            "HUD Atlas",
            "Texture",
        ),
        (
            AssetId(1_002),
            "examples/hud_glow.wgsl",
            "HUD Glow",
            "Shader",
        ),
        (
            AssetId(1_003),
            "examples/hud_particles.wgsl",
            "HUD Particles",
            "Shader",
        ),
        (AssetId(1_004), "examples/hud.fret", "Flight HUD", "Layout"),
        (
            AssetId(1_005),
            "examples/phantom_hud.fret",
            "Phantom HUD",
            "Layout",
        ),
        (
            AssetId(1_006),
            "examples/editor.fret",
            "Editor Workbench",
            "Layout",
        ),
        (
            AssetId(1_007),
            "registries/fret-ui-studio/themes/dark.fret",
            "Studio Dark",
            "Theme",
        ),
        (
            AssetId(1_008),
            "registries/fret-ui-studio/themes/light.fret",
            "Studio Light",
            "Theme",
        ),
        (
            AssetId(1_009),
            "registries/fret-ui-studio/themes/high_contrast.fret",
            "Studio High Contrast",
            "Theme",
        ),
        (
            AssetId(1_010),
            "registries/fret-ui-icons/index.fret",
            "Fret Icons",
            "Icon Set",
        ),
        (
            AssetId(1_011),
            "crates/fret-host/examples/editor/color_picker.wgsl",
            "Color Plane",
            "Shader",
        ),
        (
            AssetId(1_012),
            "kits/fret-test/tests/fixtures/curve_editor.wgsl",
            "Curve Editor",
            "Shader",
        ),
    ]
    .into_iter()
    .map(|(id, reference, name, kind)| AssetInfo {
        id,
        reference: reference.into(),
        name: name.into(),
        asset_type: kind.into(),
    })
}

fn record<'a>(fields: impl IntoIterator<Item = (&'a str, UiValue)>) -> UiValue {
    UiValue::Object(Arc::new(
        fields
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
    ))
}

fn list(items: impl IntoIterator<Item = UiValue>) -> UiValue {
    UiValue::List(items.into_iter().collect())
}

pub(super) struct Preview {
    document: fret_inspector::DocumentId,
    catalog_revision: (u64, u64),
    pub mount: MountedBundle,
    skin: MountedBundle,
    inspector: InspectorController,
    pub(super) picker: AssetPicker,
    browser_row_height: f32,
    field: FieldKind,
    pub(super) trigger: NodeId,
    panel: NodeId,
    suggestions: NodeId,
    search: ControlId,
    open: PathId,
    reference: SmolStr,
    query: SmolStr,
    revision: u64,
}

impl Preview {
    pub fn new(
        blueprint: UiBlueprint,
        skin: UiBlueprint,
        catalog: &Catalog,
        document: &Document,
        text: &mut TextLayoutCache,
    ) -> Result<(Self, Box<HostedSurface>)> {
        let (mut ui, mount) = mount_surface(blueprint, "EditorPreview", DataStore::new(), text)?;
        super::palette::install_shortcuts(&mut ui, []);
        let fields = find(&ui, "preview_fields")?;
        let module = compile_skin(skin)?;
        let skin = module.mount(
            &mut ui.tree,
            &mut ui.store,
            "PreviewInspector",
            MountOptions {
                track_changes: true,
                environment: EnvironmentScope::Shared(ui.root),
                ..Default::default()
            },
        )?;
        ui.tree.node_mut(skin.root())?.edit_style(|style| {
            style.width = fret_core::layout::Length::Percent(100.0);
            style.min_width = fret_core::layout::Length::Px(0.0);
        })?;
        ui.tree.append_child(fields, skin.root())?;
        let panel = find(&ui, "asset-picker-panel")?;
        let trigger = find(&ui, "preview-mesh")?;
        ui.tree.set_drop_target(
            trigger,
            Some(DropTarget {
                accepts: [ASSET_DRAG].into_iter().collect(),
                ..Default::default()
            }),
        );
        ui.controls.attach(&mut ui.tree, &mut ui.store, &skin)?;
        let browser_row_height = preview_browser_row_height(&ui);
        let mut picker_config = AssetPickerConfig::default();
        picker_config.browser_row_height = browser_row_height;
        let picker = AssetPicker::attach(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            &skin,
            panel,
            picker_config,
        )?;
        let search = ui
            .controls
            .control(picker.parts().search)
            .ok_or("Missing asset search control")?;
        let suggestions = ui
            .controls
            .state(search)
            .and_then(|state| state.part(PartId("content")))
            .ok_or("Missing asset suggestions")?;
        let open = skin
            .local_path(skin.root_instance(), "open")
            .ok_or("Missing asset picker open state")?;
        let field = document
            .targets
            .preview
            .schema()
            .field_kind(MESH)
            .cloned()
            .ok_or("Missing Preview Mesh schema")?;
        let mut inspector = InspectorController::default();
        inspector.set_selection(document.targets.document, [PREVIEW_OBJECT]);
        let mut preview = Self {
            document: document.targets.document,
            mount,
            skin,
            inspector,
            picker,
            browser_row_height,
            field,
            trigger,
            panel,
            suggestions,
            search,
            open,
            reference: SmolStr::default(),
            query: SmolStr::default(),
            revision: 0,
            catalog_revision: catalog.stamp(),
        };
        preview.refresh_reference(&mut ui, catalog, document)?;
        ui.layout(super::screen([432, 400]), text)?;
        Ok((preview, ui))
    }

    pub fn mounts(&mut self) -> [&mut MountedBundle; 2] {
        [&mut self.mount, &mut self.skin]
    }

    // The picker owns base dispatch too. Intercept navigation before the host dispatches it.
    pub fn route_input(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &Catalog,
        event: &InputEvent,
    ) -> Result<bool> {
        if !ui.tree.layers().contains(self.panel)
            || !matches!(event, InputEvent::KeyDown { stroke, .. }
                if !stroke.modifiers.shortcut() && matches!(stroke.key,
                    KeyCode::Arrow(NavDirection::Down | NavDirection::Up) | KeyCode::Enter | KeyCode::Escape))
        {
            return Ok(false);
        }
        self.picker.dispatch(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            &mut self.skin,
            catalog,
            event.clone(),
            Default::default(),
        )?;
        Ok(true)
    }

    pub fn settle_input(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &Catalog,
        response: &mut InputResponse,
    ) -> Result<()> {
        for attempt in ui
            .tree
            .take_matching_dismiss_attempts(|attempt| attempt.root == self.suggestions)
        {
            response.consumed |=
                ui.controls
                    .resolve_collection_dismissal(&mut ui.tree, &ui.store, attempt, true);
        }
        if ui
            .controls
            .collection(self.search)
            .is_some_and(|state| state.filter_query() != self.query)
        {
            self.refresh_assets(ui, catalog)?;
        }
        if ui.tree.layers().contains(self.panel) {
            self.picker.refresh_layout(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                &mut self.skin,
            )?;
        }
        Ok(())
    }

    pub fn semantic(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &Catalog,
        request: SemanticActionRequest,
    ) -> bool {
        ui.tree.layers().contains(self.panel)
            && self.picker.dispatch_semantic(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                catalog,
                SeatId::PRIMARY,
                request,
            )
    }

    pub fn prepare(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &Catalog,
        document: &Document,
    ) -> Result<()> {
        if self.document != document.targets.document {
            self.close_picker(ui);
            self.feedback(ui, "");
            self.inspector
                .set_selection(document.targets.document, [PREVIEW_OBJECT]);
            self.refresh_reference(ui, catalog, document)?;
            self.document = document.targets.document;
        }
        let browser_row_height = preview_browser_row_height(ui);
        if browser_row_height != self.browser_row_height {
            self.close_picker(ui);
            let mut picker_config = AssetPickerConfig::default();
            picker_config.browser_row_height = browser_row_height;
            self.picker = AssetPicker::attach(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                &self.skin,
                self.panel,
                picker_config,
            )?;
            self.browser_row_height = browser_row_height;
            self.refresh_assets(ui, catalog)?;
        }
        if self.catalog_revision != catalog.stamp()
            || self.revision != document.targets.preview.mesh_revision
        {
            self.refresh_reference(ui, catalog, document)?;
        }
        if ui.tree.layers().contains(self.panel) {
            self.picker.refresh_layout(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                &mut self.skin,
            )?;
        }
        Ok(())
    }

    pub fn actions(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &Catalog,
        document: &mut Document,
        actions: Vec<PublishedAction>,
    ) -> Result<bool> {
        let mut changed = false;

        for published in actions {
            if !published.is_deliverable_in(&ui.tree) {
                continue;
            }
            let action = published.action;
            if let UiAction::Trigger {
                source, action: id, ..
            } = &action
            {
                match ui.store.action_interner().resolve(*id) {
                    Some("editor.preview_asset_open") if *source == self.trigger => {
                        let open = !ui.tree.layers().contains(self.panel);
                        if open {
                            self.feedback(ui, "");
                            self.refresh_assets(ui, catalog)?;
                            let _ = ui.store.set(self.open, true.into());
                        } else {
                            self.close_picker(ui);
                        }
                        continue;
                    }
                    Some("editor.preview_asset_dismissed") if *source == self.panel => {
                        self.close_picker(ui);
                        continue;
                    }
                    _ => {}
                }
            }
            let mut request = self.picker.request(&ui.tree, &ui.controls, &action);
            let assignment = match &action {
                UiAction::DragDrop {
                    target,
                    payload,
                    zone: DropZone::Inside,
                    ..
                } if *target == self.trigger && payload.kind == ASSET_DRAG => {
                    let [handle] = payload.handles.as_slice() else {
                        self.feedback(ui, "Drop one available Mesh asset");
                        continue;
                    };
                    Some(AssetAssignment::Set(AssetId(*handle)))
                }
                UiAction::Trigger {
                    source,
                    action,
                    seat,
                    ..
                } if ui.store.action_interner().resolve(*action)
                    == Some("editor.preview_result") =>
                {
                    let semantics_id = ui.tree.semantics_id(*source);
                    let start = ui.tree.pending_actions().len();
                    self.picker.dispatch_semantic(
                        &mut ui.tree,
                        &mut ui.store,
                        &mut ui.controls,
                        catalog,
                        *seat,
                        SemanticActionRequest {
                            target: *source,
                            semantics_id,
                            action: SemanticsActions::ACTIVATE,
                            numeric: None,
                        },
                    );
                    request = super::take_new_trigger(&mut ui.tree, start, |action| {
                        matches!(action, UiAction::Trigger { source, .. } if *source == self.picker.parts().results)
                    }).and_then(|pick| self.picker.request(&ui.tree, &ui.controls, &pick));
                    request.map(|request| request.assignment)
                }
                _ => request.map(|request| request.assignment),
            };
            let Some(assignment) = assignment else {
                if let Some(direction) = HistoryDirection::from_action(&ui.store, &action) {
                    changed |= document.replay(direction)?;
                }
                continue;
            };
            self.inspector.refresh(&document.targets);
            match document.edit(|sink| self.inspector.assign_asset(MESH, catalog, assignment, sink))
            {
                Ok(receipt) => {
                    changed |= !receipt.applied.changes.is_empty();
                    if let Some(request) = request {
                        request.acknowledge(
                            &mut ui.tree,
                            &mut ui.store,
                            &mut ui.controls,
                            Ok(document.targets.preview.mesh_revision),
                        );
                    }
                    self.close_picker(ui);
                    self.feedback(ui, "");
                    self.refresh_reference(ui, catalog, document)?;
                }
                Err(issue) => {
                    self.feedback(ui, issue.message.as_str());
                    if let Some(request) = request {
                        request.acknowledge(
                            &mut ui.tree,
                            &mut ui.store,
                            &mut ui.controls,
                            Err(issue),
                        );
                    }
                }
            }
        }
        Ok(changed)
    }

    fn close_picker(&mut self, ui: &mut HostedSurface) {
        let _ = ui.tree.close_layer(self.suggestions);
        let _ = ui.store.set(self.open, false.into());
    }

    pub(super) fn feedback(&self, ui: &mut HostedSurface, message: &str) {
        let _ = self.skin.set_local(
            &mut ui.store,
            self.skin.root_instance(),
            "feedback",
            message.into(),
        );
    }

    fn refresh_reference(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &Catalog,
        document: &Document,
    ) -> Result<()> {
        let preview = &document.targets.preview;
        self.reference = preview.mesh.as_str().into();
        self.revision = preview.mesh_revision;
        let status = match catalog.reference_state(&self.field, &self.reference) {
            AssetReference::Empty => "Drop a Mesh from the Asset Browser".to_owned(),
            AssetReference::Resolved(asset) => asset.name.to_string(),
            AssetReference::Missing(reference) => format!("Missing: {reference}"),
            AssetReference::Incompatible(asset) => format!("Incompatible: {}", asset.reference),
            _ => "Unavailable asset".to_owned(),
        };
        set_label(&mut ui.store, "editor.preview_status", status);
        self.refresh_assets(ui, catalog)?;
        self.catalog_revision = catalog.stamp();
        Ok(())
    }

    fn refresh_assets(&mut self, ui: &mut HostedSurface, catalog: &Catalog) -> Result<()> {
        self.picker.refresh(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            &mut self.skin,
            catalog,
            &self.field,
            &self.reference,
        )?;
        self.query = ui
            .controls
            .collection(self.search)
            .ok_or("Missing asset search state")?
            .filter_query()
            .into();
        Ok(())
    }
}

fn preview_browser_row_height(ui: &HostedSurface) -> f32 {
    let read = |name, fallback: f32| {
        ui.store
            .surface_environment_path(ui.tree.id(), ui.root, name)
            .and_then(|path| ui.store.get(path))
            .and_then(UiValue::as_f64)
            .map(|value| value as f32)
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(fallback)
    };
    let text_scale = read("$env.font-scale", 1.0);
    let hud_scale = ui.store.surface_hud_scale(ui.tree.id(), ui.root);
    24.0 * text_scale * hud_scale
}

pub(super) fn startup_conflicts(
    catalog: &ShortcutCatalog,
) -> impl Iterator<Item = fret_core::ShortcutConflict<'_>> {
    catalog.conflicts().into_iter().filter(|conflict| {
        let (a, b) = (conflict.first(), conflict.second());
        (a.owner() == ShortcutOwner::KeymapBinding || b.owner() == ShortcutOwner::KeymapBinding)
            && (a.action().is_none()
                || a.action() != b.action()
                || a.binding().and_then(|k| k.args.as_ref())
                    != b.binding().and_then(|k| k.args.as_ref()))
    })
}
