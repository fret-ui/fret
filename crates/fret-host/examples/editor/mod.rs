#![forbid(unsafe_code)]

mod assets;
mod commands;
mod console;
mod diagnostics;
mod docking;
mod headless;
mod inspector;
mod lists;
mod model;
#[path = "../support/package.rs"]
mod package;
mod palette;
mod panels;
mod plugins;
use panels::{CommandContext, Focus, Route};
mod scene;
#[cfg(test)]
mod stack_gate;
mod studio;
mod vector;

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use dockspace::{DragSource, DropZone, SolvedOverlay, TabKey};
use fret_base::{CONTROL_TAGS, RowKey, UiSurfaceRuntime};
use fret_core::behaviors::{KeepLifecycle, Placement};
use fret_core::input::CaptureRequest;
use fret_core::layout::Length;
use fret_core::layout::ViewportMetrics;
use fret_core::paint::{PaintOverlay, PaintOverlayContext};
use fret_core::semantics::SemanticActionRequest;
use fret_core::text::{Blob, TextLayoutCache};
use fret_core::{
    ChangeSource, EditMode, EditPhase, InputDeviceId, InputEvent, InputResponse, KeyCode, NodeId,
    NodeKind, NodeStyle, OccupantId, PointerButton, PointerId, SeatStamp, TextureResolution,
    TextureResource, TransactionId, UiAction, UiCue, UiTree, UiValue, behaviors::Interaction,
    input::PointerCapture,
};
use fret_data::frame::SurfaceFrameInput;
use fret_data::{BlueprintError, DataStore, UiBlueprint};
use fret_data::{
    patch::{CompiledModule, MountOptions},
    runtime::MountedBundle,
};
use fret_dockspace::SolvedSurface;
use fret_host::session::{
    ClipboardService, HostApp, HostCommand, HostConfig, HostEvent, HostEventProxy, HostedSurface,
    NativePopup, SharedGpuContext,
};
use fret_host::{
    AppHost, CloseDecision, ClosePlan, CloseReason, HostWindowId, SurfaceId, SurfaceRole,
};

use fret_inspector::TargetId;
use fret_render::{Color, DrawList, Rect, UiSurface};
use fret_wgpu::{BatchBreak, FrameStats, WgpuUiRenderer};

use assets::AssetBrowser;
use console::{Console, LOG_COUNT};
use diagnostics::Diagnostics;
use inspector::WorkbenchInspector;
use lists::Hierarchy;
use model::Document;
use scene::{Camera, SceneGpu};
use studio::{Preview, Studio};
use vector::CanvasEditors;

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[cfg(test)]
fn ignored_escape_presses() -> [InputEvent; 2] {
    use fret_core::{KeyStroke, Modifiers};

    [
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: true,
        },
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Escape,
                Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        },
    ]
}

const SCENE: SurfaceId = SurfaceId::ROOT;
const CONSOLE: SurfaceId = SurfaceId(2);
const OVERFLOW: SurfaceId = SurfaceId(3);
const PREVIEW: SurfaceId = SurfaceId(4);
const PRIMARY: HostWindowId = HostWindowId::PRIMARY;
const SIZE: [u32; 2] = [1280, 760];
const SCENE_TEXTURES: u32 = 1;

#[derive(Clone, Copy)]
struct CapturedPointer {
    device: InputDeviceId,
    id: PointerId,
    owner: OccupantId,
    seat: SeatStamp,
    token: TransactionId,
}

impl CapturedPointer {
    fn begin(
        tree: &mut UiTree,
        device: InputDeviceId,
        id: PointerId,
        target: NodeId,
    ) -> Option<Self> {
        let owner = tree.occupant_id(target)?;
        let seat = tree.seat_stamp(tree.pointer_device_seat(device));
        if tree
            .controller_capture_token_for_device(device, id)
            .is_some()
            || !tree.capture_pointer(
                CaptureRequest::controller_pointer(
                    PointerCapture::new(id, PointerButton::Primary, target)
                        .with_cancel_on_escape(true),
                )
                .with_device(device),
            )
        {
            return None;
        }
        let token = tree.controller_capture_token_for_device(device, id)?;
        Some(Self {
            device,
            id,
            owner,
            seat,
            token,
        })
    }

    fn owns(self, device: InputDeviceId, id: PointerId) -> bool {
        (self.device, self.id) == (device, id)
    }

    fn is_captured(self, tree: &UiTree) -> bool {
        self.is_live(tree)
            && self.has_token(tree)
            && tree
                .pointer_capture_for_device(self.device, self.id)
                .is_some_and(|capture| {
                    capture.target() == self.owner.node()
                        && capture.button() == PointerButton::Primary
                })
    }

    fn is_live(self, tree: &UiTree) -> bool {
        let root = tree.interaction_root(self.owner.node());
        self.owner.is_live_in(tree)
            && tree.is_seat_stamp_live(self.seat)
            && tree.pointer_device_seat(self.device) == self.seat.seat
            && tree.window_has_focus(root)
            && tree.can_interact_for_seat(
                root,
                self.seat.seat,
                self.owner.node(),
                Interaction::Pointer,
            )
    }

    fn has_token(self, tree: &UiTree) -> bool {
        tree.controller_capture_token_for_device(self.device, self.id) == Some(self.token)
    }

    fn released_to_owner(self, tree: &UiTree, response: &InputResponse) -> bool {
        // Core retires capture before returning a successful primary release.
        self.is_live(tree)
            && !response.suppressed
            && response.target == Some(self.owner.node())
            && tree
                .pointer_capture_for_device(self.device, self.id)
                .is_none()
    }

    fn cancelled(self, event: &InputEvent, response: &InputResponse) -> bool {
        match event {
            InputEvent::WindowFocus(false) => true,
            InputEvent::PointerCancel { id } => self.owns(response.pointer_device, *id),
            InputEvent::Cancel { seat, .. } => *seat == self.seat.seat,
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } => {
                response.seat == self.seat.seat
                    && !response.ime_owned
                    && !response.suppressed
                    && stroke.key == KeyCode::Escape
                    && !stroke.modifiers.shortcut()
            }
            _ => false,
        }
    }

    fn release(self, tree: &mut UiTree) {
        if self.has_token(tree) {
            let _ =
                tree.release_pointer_capture_for_device(self.device, self.id, self.owner.node());
        }
    }
}

#[derive(Clone, Copy)]
enum HistoryDirection {
    Undo,
    Redo,
}

impl HistoryDirection {
    fn from_action(store: &DataStore, action: &UiAction) -> Option<Self> {
        let UiAction::Trigger { action, .. } = action else {
            return None;
        };
        match store.action_interner().resolve(*action)? {
            "editor.undo" => Some(Self::Undo),
            "editor.redo" => Some(Self::Redo),
            _ => None,
        }
    }
}

struct Workspace {
    pending_redraws: Vec<HostCommand>,
    pending_palette: Option<CommandContext>,
    origin: Option<CommandContext>,
    toggle_requested: bool,
    retired: Vec<SurfaceId>,
    replacements: std::collections::BTreeMap<SurfaceId, Box<HostedSurface>>,
    panels: panels::PanelRegistry,
    panel_sources: Box<panels::PanelSources>,
    mount: MountedBundle,
    hierarchy: Hierarchy,
    inspector: WorkbenchInspector,
    document: model::DocumentStore,
    selected: Vec<TargetId>,
    chrome_revision: (u64, u64, u64),
    pending_inspect: bool,
    active: usize,
    pending_rename: Option<RowKey>,
    close_decision: Option<CloseDecision>,
    scene_revision: u64,
    palette_results: NodeId,
    studio: Studio,
    viewport: NodeId,
    camera: Camera,
    scene_dirty: bool,
    gpu: Option<SceneGpu>,
    diagnostics: Diagnostics,
    canvas: CanvasEditors,
    assets: AssetBrowser,
}

impl Workspace {
    // Finish mounting the main pane before the console and preview take their own setup frames.
    #[inline(never)]
    fn mount(
        blueprint: UiBlueprint,
        outliner: Arc<CompiledModule>,
        inspector: UiBlueprint,
        mut document: Document,
        text: &mut TextLayoutCache,
    ) -> Result<(Box<Self>, Box<HostedSurface>)> {
        let panel_sources = Box::new(panels::PanelSources {
            workbench: blueprint.clone(),
            inspector: inspector.clone(),
        });
        let active = document.targets.roots.first().copied();
        let selected: Vec<_> = active.map(|id| TargetId(id as u64)).into_iter().collect();
        let mut store = DataStore::new();
        let command_icons = Studio::seed(&mut store, &blueprint)?;
        palette::seed(&mut store);
        AssetBrowser::seed(&mut store);
        set_value(&mut store, "editor.devtools_open", false.into());
        set_label(
            &mut store,
            "editor.selection_label",
            format!("{} selected", selected.len()),
        );
        let (mut primary, mut mount) = mount_surface(blueprint, "EditorWorkspace", store, text)?;
        let viewport = find(&primary, "viewport")?;
        primary.tree.set_texture_resource(
            viewport,
            TextureResource::default().with(|resource| {
                resource.resolution = Some(TextureResolution::Ready(scene::TEXTURE))
            }),
        )?;
        let outliner_parent = find(&primary, "outliner_mount")?;
        let hierarchy = Hierarchy::mount(&mut primary, outliner_parent, outliner, &mut document)?;
        let fields = find(&primary, "inspector_fields")?;
        let inspector =
            WorkbenchInspector::new(&mut primary, fields, inspector, &document, &selected)?;
        let studio = Studio::new(&mut primary, &document, command_icons)?;
        let palette_results = palette::control(&primary)
            .and_then(|c| c.part(fret_base::PartId("results")))
            .ok_or("Missing command results")?;
        let diagnostics = Diagnostics::new(find(&primary, "devtools_mount")?);
        let canvas = CanvasEditors::new(
            find(&primary, "curve-plot")?,
            find(&primary, "gradient-ramp")?,
            &document,
        );
        let assets = AssetBrowser::new(
            find(&primary, "assets-scroll")?,
            find(&primary, "assets-listbox")?,
            primary.root,
        )?;
        primary.flush_with_mount_deltas(text, [&mut mount], |_, _, _, _| {})?;
        primary.layout(screen(SIZE), text)?;
        let scene_revision = document.revision;
        let workspace = Box::new(Self {
            pending_redraws: Vec::new(),
            pending_palette: None,
            origin: None,
            toggle_requested: false,
            retired: Vec::new(),
            replacements: Default::default(),
            panels: panels::PanelRegistry::default(),
            panel_sources,
            mount,
            hierarchy,
            inspector,
            document: model::DocumentStore::new(document),
            selected,
            chrome_revision: (0, 0, 0),
            pending_inspect: false,
            active: active.unwrap_or_default(),
            pending_rename: None,
            close_decision: None,
            scene_revision,
            palette_results,
            studio,
            viewport,
            camera: Camera::default(),
            scene_dirty: true,
            gpu: None,
            diagnostics,
            canvas,
            assets,
        });
        Ok((workspace, primary))
    }

    fn actions(
        &mut self,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> Result<Vec<HostCommand>> {
        let mut commands = Vec::new();
        self.sync_document(ui)?;
        let mut published = ui.take_published_actions();
        if let Some(event) = event {
            self.diagnostics.route_input(ui, event, response)?;
            self.assets.input(ui, event, response)?;
            let pending = (
                ui.tree.queued_authored_input().0.len(),
                ui.tree.pending_actions().len(),
            );
            // The host has drained the native queue. Restore the validated drop for
            // TreeView to translate its captured drag keys into the authored event.
            if matches!(event, InputEvent::PointerUp { .. })
                && let Some(index) = published.iter().position(|item| {
                    item.is_deliverable_in(&ui.tree)
                        && matches!(&item.action,
                        UiAction::DragDrop { payload, .. } if payload.kind().0 == 1_179_796_820)
                })
            {
                ui.tree.emit_action(published.remove(index).action);
            }
            self.hierarchy.input(ui, event, response, &self.document);
            // The independent TreeView routes after native dispatch. Settle its authored
            // intents here, before another surface can observe or replay the document.
            if ui.tree.queued_authored_input().0.len() > pending.0
                || ui.tree.pending_actions().len() > pending.1
            {
                let batch = ui.publish_with_controller_mount(
                    text,
                    [&mut self.mount, self.inspector.skin_mount()],
                    self.hierarchy.controller_mount(),
                )?;
                published.extend(batch.into_published_actions());
            }
            self.diagnostics.record_input(ui, event, response);
        }
        self.scene_dirty |= self
            .camera
            .input(&mut ui.tree, self.viewport, event, response);
        if let Some(event) = event {
            self.inspector.route_input(ui, event, response)?;
        }
        for item in &published {
            self.diagnostics.record_action(&ui.store, &item.action);
        }
        self.scene_dirty |= self.inspector.apply_color_events(ui, &mut self.document)?;
        let batch_document = self.document.targets.document;
        for item in published {
            if batch_document != self.document.targets.document {
                break;
            }
            let (changed, action) = self.inspector.apply_action(ui, &mut self.document, item)?;
            self.scene_dirty |= changed;
            if let Some(action) = action {
                let start = ui.tree.pending_actions().len();
                self.dispatch_action(ui, action, clipboard, &mut commands)?;
                // Core validates the command and restores focus before emitting its trigger.
                // Consume just that invocation, preserving unrelated queued effects.
                if let Some(command) = take_new_trigger(&mut ui.tree, start, |action| {
                    matches!(action, UiAction::Trigger { command_context: Some(_), action, .. }
                        if self.studio.commands.execution(*action).is_some())
                }) {
                    self.diagnostics.record_action(&ui.store, &command);
                    self.dispatch_action(ui, command, clipboard, &mut commands)?;
                }
            }
        }
        self.hierarchy.sync_document(ui, &mut self.document)?;
        self.scene_revision = self.document.revision;
        self.sync_outliner_selection(ui)?;
        self.inspector
            .sync_eyedropper(self.studio.services.eyedropper());
        self.update_history_label(ui);
        if self.scene_dirty
            && !commands
                .iter()
                .any(|command| matches!(command, HostCommand::Redraw(SCENE)))
        {
            commands.push(HostCommand::Redraw(SCENE));
        }
        Ok(commands)
    }

    fn dispatch_action(
        &mut self,
        ui: &mut HostedSurface,
        action: UiAction,
        clipboard: &mut ClipboardService,
        commands: &mut Vec<HostCommand>,
    ) -> Result<()> {
        if let UiAction::Trigger {
            action: id, seat, ..
        } = &action
            && let Some(execution) = self.studio.commands.execution(*id)
        {
            let context = self.studio.commands.context();
            if context.seat != *seat
                || !self.valid_context(&context)
                || self
                    .origin
                    .as_ref()
                    .is_some_and(|origin| !self.valid_context(origin) || *origin != context)
            {
                return Ok(());
            }
            return match execution {
                palette::Execution::Core(callback) => {
                    callback(self, ui, action, clipboard, commands)
                }
                palette::Execution::Plugin(surface, name) => {
                    self.run_plugin(surface, name, commands);
                    Ok(())
                }
            };
        }
        self.scene_action(ui, action, clipboard)
    }

    fn save_workspace(
        &mut self,
        _: &mut HostedSurface,
        _: UiAction,
        _: &mut ClipboardService,
        commands: &mut Vec<HostCommand>,
    ) -> Result<()> {
        commands.push(HostCommand::SnapshotWorkspace);
        Ok(())
    }

    fn switch_document(
        &mut self,
        ui: &mut HostedSurface,
        _: UiAction,
        _: &mut ClipboardService,
        commands: &mut Vec<HostCommand>,
    ) -> Result<()> {
        let Some(next) = self.document.other() else {
            return Ok(());
        };
        self.activate(ui, next)?;
        commands.push(HostCommand::Redraw(PREVIEW));
        Ok(())
    }

    fn toggle_plugin(
        &mut self,
        _: &mut HostedSurface,
        _: UiAction,
        _: &mut ClipboardService,
        _: &mut Vec<HostCommand>,
    ) -> Result<()> {
        self.toggle_requested = true;
        Ok(())
    }

    fn close_document(
        &mut self,
        ui: &mut HostedSurface,
        _: UiAction,
        _: &mut ClipboardService,
        commands: &mut Vec<HostCommand>,
    ) -> Result<()> {
        let id = self.studio.commands.context().document;
        if self
            .document
            .get(id)
            .is_none_or(|doc| doc.history.is_dirty())
        {
            set_label(
                &mut ui.store,
                "editor.status",
                "Save changes before closing",
            );
            return Ok(());
        }
        if id == self.document.targets.document {
            let Some(next) = self.document.other() else {
                return Ok(());
            };
            self.activate(ui, next)?;
        }
        if self.document.close_document(id) {
            self.focus(Focus::Scene);
            self.studio.commands.invalidate();
            self.pending_palette = None;
            commands.extend(
                self.panels
                    .instances
                    .keys()
                    .copied()
                    .chain([SCENE, PREVIEW])
                    .map(HostCommand::Redraw),
            );
        }
        Ok(())
    }

    fn activate(&mut self, ui: &mut HostedSurface, id: fret_inspector::DocumentId) -> Result<()> {
        if id == self.document.targets.document {
            return Ok(());
        }
        if self.document.get(id).is_none() {
            return Err("Unknown document".into());
        }
        self.canvas.end_drag(&mut ui.tree, false);
        self.studio.cancel_pending();
        self.inspector.cancel_color(ui)?;
        self.hierarchy.leave_document(ui, &mut self.document);
        self.document.activate(id)?;
        self.pending_rename = None;
        self.hierarchy.select_document(ui, &mut self.document)?;
        self.selected.clone_from(&self.document.selection);
        self.active = self.selected.first().map_or(0, |id| id.0 as usize);
        self.inspector
            .set_selection(ui, &self.document, &self.selected)?;
        self.canvas = CanvasEditors::new(
            find(ui, "curve-plot")?,
            find(ui, "gradient-ramp")?,
            &self.document,
        );
        self.scene_dirty = true;
        self.scene_revision = self.document.revision;
        let context = self.studio.commands.context();
        self.set_focus(context.surface, context.focus, context.seat);
        self.update_history_label(ui);
        set_label(
            &mut ui.store,
            "editor.selection_label",
            format!("{} selected", self.selected.len()),
        );
        set_label(&mut ui.store, "editor.status", self.document.title);
        Ok(())
    }

    fn focus(&mut self, focus: Focus) {
        let surface = match focus {
            Focus::Panel(id) => id,
            Focus::Inspector(panels::DocumentBinding::Pinned(_)) => {
                self.panels.id(panels::PINNED).unwrap_or(SCENE)
            }
            _ => SCENE,
        };
        self.set_focus(surface, focus, fret_core::SeatId::PRIMARY);
    }

    fn context_for(
        &self,
        surface: SurfaceId,
        focus: Focus,
        seat: fret_core::SeatId,
    ) -> CommandContext {
        let active = self.document.targets.document;
        let current = self.studio.commands.context();
        let mut targets = if current.targets.is_empty() {
            current.targets.clone()
        } else {
            Arc::default()
        };
        let mut document = active;
        if let Focus::Inspector(binding) = focus {
            document = binding.resolve(active);
            let inspector = if surface == SCENE {
                Some(&self.inspector)
            } else {
                self.panels
                    .instances
                    .get(&surface)
                    .and_then(|p| match &p.content {
                        panels::Content::Inspector(inspector)
                            if p.binding == binding && p.status == panels::Status::Ready =>
                        {
                            Some(inspector.as_ref())
                        }
                        _ => None,
                    })
            };
            if let Some((doc, inspector)) = self.document.get(document).zip(inspector) {
                let refs = inspector.target_refs();
                if refs
                    .iter()
                    .all(|r| r.document == document && doc.live(r.target))
                {
                    targets = if refs
                        .iter()
                        .map(|r| r.target)
                        .eq(current.targets.iter().copied())
                    {
                        current.targets
                    } else {
                        refs.iter().map(|r| r.target).collect()
                    };
                }
            }
        }
        CommandContext {
            instance: self.panels.instances.get(&surface).map(|panel| panel.tree),
            focus,
            document,
            targets,
            surface,
            seat,
        }
    }

    fn retire_focus(&mut self, id: SurfaceId) {
        self.replacements.remove(&id);
        if self.studio.commands.context().surface == id {
            self.focus(Focus::Scene);
        }
        if self
            .pending_palette
            .as_ref()
            .is_some_and(|ctx| ctx.surface == id)
        {
            self.pending_palette = None;
        }
        self.studio.commands.invalidate();
    }

    fn flush_retired(&mut self, scene: &mut HostedSurface) {
        for surface in self.retired.drain(..) {
            self.studio.commands.unregister(scene, surface);
        }
    }

    fn set_focus(&mut self, surface: SurfaceId, focus: Focus, seat: fret_core::SeatId) {
        let ctx = self.context_for(surface, focus, seat);
        self.studio.commands.focus(ctx);
    }

    fn valid_context(&self, ctx: &CommandContext) -> bool {
        self.document.get(ctx.document).is_some()
            && self.panels.route(ctx.surface).is_some()
            && self
                .panels
                .instances
                .get(&ctx.surface)
                .is_none_or(|p| p.parked.is_none() && p.focus(ctx.surface) == ctx.focus)
            && *ctx == self.context_for(ctx.surface, ctx.focus, ctx.seat)
    }

    fn scene_focus(&self, ui: &HostedSurface, target: Option<NodeId>) -> Focus {
        let tree = &ui.tree;
        let classify = |node| {
            std::iter::successors(Some(node), |&n| tree.parent(n)).find_map(|n| {
                if n == self.hierarchy.outline {
                    Some(Focus::Outliner)
                } else if n == self.viewport {
                    Some(Focus::Viewport)
                } else if tree.key(n) == Some("inspector_fields") {
                    Some(Focus::Inspector(panels::DocumentBinding::FollowActive))
                } else {
                    None
                }
            })
        };
        target
            .and_then(|node| {
                classify(node).or_else(|| {
                    std::iter::successors(tree.nearest_scope(node), |&scope| {
                        tree.scope_record(scope)?.logical_parent
                    })
                    .filter_map(|scope| tree.scope_record(scope)?.logical_opener)
                    .filter(|opener| opener.is_live_in(tree))
                    .find_map(|opener| classify(opener.node()))
                })
            })
            .unwrap_or(Focus::Scene)
    }

    fn run_plugin(&mut self, surface: SurfaceId, name: &str, commands: &mut Vec<HostCommand>) {
        let ctx = self.studio.commands.context();
        if !self.valid_context(&ctx) {
            return;
        }
        if let Some(panel) = self.panels.instances.get_mut(&surface)
            && let Some(kind) = panel.plugin_kind
            && let Some(cmd) = self
                .panels
                .plugins
                .get(kind)
                .and_then(|plugin| plugin.commands.iter().find(|cmd| cmd.id == name))
            && (cmd.available)(ctx, surface) == fret_core::CommandAvailability::Enabled
        {
            if panel.run(cmd.run) {
                self.panels.mark_archive_changed();
            }
            commands.push(HostCommand::Redraw(surface));
        }
    }

    fn scene_action(
        &mut self,
        ui: &mut HostedSurface,
        action: UiAction,
        clipboard: &mut ClipboardService,
    ) -> Result<()> {
        if self.diagnostics.handle_action(
            ui,
            &mut [
                &mut self.mount,
                &mut self.hierarchy.mount,
                self.inspector.skin_mount(),
            ],
            &action,
        )? {
            return Ok(());
        }
        if self.hierarchy.apply_drop(ui, &action, &mut self.document)? {
            set_label(&mut ui.store, "editor.status", "Objects moved");
            return Ok(());
        }
        if matches!(&action, UiAction::Trigger{action,..} if ui.store.action_interner().resolve(*action)==Some(palette::OPEN))
        {
            self.origin = Some(self.studio.commands.context());
        }
        if palette::handle(ui, &action, &self.studio.commands) {
            return Ok(());
        }
        let action = match action {
            action @ UiAction::SetPath { .. } => {
                if let Some(path) =
                    route_editor_binding(ui, action, Some(self.hierarchy.controls()))
                {
                    self.hierarchy.set_query(ui, path)?;
                    if Some(path) == ui.store.find_path("editor.palette_query") {
                        palette::refresh(ui, &self.studio.commands);
                    }
                    self.update_snap(ui);
                }
                return Ok(());
            }
            action => action,
        };
        if self.studio.handle_action(ui, &action, clipboard)? {
            return Ok(());
        }
        let edit_key = ui.controls.edit_key_for_action(&action);
        let UiAction::Trigger {
            action,
            payload,
            source,
            source_kind,
            seat,
            ..
        } = action
        else {
            return Ok(());
        };
        let outliner_key = || RowKey::from_focus_key(payload.as_ref()?.as_str()?);
        match ui.store.action_interner().resolve(action) {
            Some("editor.outliner_commit") => {
                if let Some(fields) = payload.as_ref().and_then(UiValue::as_object)
                    && let Some(key) = fields.get("key").and_then(RowKey::from_value)
                    && let Some(label) =
                        fields.get("label").and_then(UiValue::as_str).map(str::trim)
                    && let Some(index) = lists::object_index(&key)
                {
                    if !self.document.can_rename(index) {
                        lists::unavailable(ui);
                    } else if self.document.rename(index, label)? {
                        self.refresh_inspector(ui)?;
                    }
                }
            }
            Some("editor.outliner_eye") => {
                if let Some(index) = outliner_key().as_ref().and_then(lists::object_index)
                    && self.document.toggle_visibility(index)?
                {
                    self.refresh_inspector(ui)?;
                    self.scene_dirty = true;
                }
            }
            Some("editor.outliner_lock") => {
                if let Some(index) = outliner_key().as_ref().and_then(lists::object_index) {
                    self.document.toggle_lock(index)?;
                }
            }
            Some("editor.outliner_layer") => {
                if let Some(id) = outliner_key().as_ref().and_then(lists::object_index)
                    && let Some(layer) = self.document.next_layer(id)?
                {
                    set_label(
                        &mut ui.store,
                        "editor.status",
                        format!("Object moved to layer {layer}"),
                    );
                } else {
                    lists::unavailable(ui);
                }
            }
            Some("editor.menu_check") => {
                if let Some(fields) = payload.as_ref().and_then(UiValue::as_object)
                    && let Some(id) = studio::snap_action(ui)
                    && fields.get("key").and_then(UiValue::as_u64) == Some(u64::from(id.0))
                    && let Some(checked) = fields.get("checked").and_then(UiValue::as_bool)
                    && let Some(path) = self
                        .mount
                        .local_path(self.mount.root_instance(), "editor_snap")
                {
                    let canonical = UiValue::Bool(checked);
                    let _ = ui.store.set(path, canonical.clone());
                    self.update_snap(ui);
                    if let Some(key) = edit_key
                        && let Some(revision) = ui.store.revision(path)
                    {
                        ui.controls.acknowledge_write(
                            &mut ui.tree,
                            &mut ui.store,
                            key,
                            fret_base::WriteOutcome::Accepted {
                                canonical,
                                revision,
                            },
                        );
                    }
                }
            }
            Some("editor.asset_zoom_in") => self.assets.zoom_by(1)?,
            Some("editor.asset_zoom_out") => self.assets.zoom_by(-1)?,
            Some("editor.select_asset") => {
                if let Some(key) = payload.as_ref().and_then(UiValue::as_u64) {
                    self.assets.select(
                        seat,
                        &RowKey::Uint(key),
                        ui.tree.input_modifiers_for_seat(ui.root, seat),
                    );
                    self.assets.publish_selection(seat, &mut ui.store);
                }
            }
            Some("editor.select_assets") => {
                if let Some(keys) = payload.as_ref().and_then(UiValue::as_list) {
                    if matches!(
                        source_kind,
                        ChangeSource::Mouse
                            | ChangeSource::Touch
                            | ChangeSource::Pen
                            | ChangeSource::Ray3D
                    ) && let Some(key) = ui
                        .controls
                        .control(source)
                        .and_then(|id| ui.controls.collection(id))
                        .and_then(fret_base::Collection::highlighted_row_key)
                    {
                        self.assets.select(
                            seat,
                            key,
                            ui.tree.input_modifiers_for_seat(ui.root, seat),
                        );
                    } else {
                        self.assets.merge_visible_selection(seat, keys);
                    }
                    let canonical = self.assets.publish_selection(seat, &mut ui.store);
                    let path = ui.store.path("editor.grid_selection");
                    if let Some(key) = edit_key
                        && let Some(revision) = ui.store.revision(path)
                    {
                        ui.controls.acknowledge_write(
                            &mut ui.tree,
                            &mut ui.store,
                            key,
                            fret_base::WriteOutcome::Accepted {
                                canonical,
                                revision,
                            },
                        );
                    }
                }
            }
            Some("editor.resolve_close")
                if ui
                    .store
                    .find_path("editor.close_pending")
                    .and_then(|path| ui.store.get(path))
                    .and_then(UiValue::as_bool)
                    == Some(true) =>
            {
                self.close_decision = match payload.as_ref().and_then(UiValue::as_str) {
                    Some("discard") => Some(CloseDecision::Allow),
                    Some("cancel") => Some(CloseDecision::Cancel),
                    _ => None,
                };
                if self.close_decision.is_some() {
                    set_value(&mut ui.store, "editor.close_pending", false.into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn sync_outliner_selection(&mut self, ui: &mut HostedSurface) -> Result<()> {
        self.hierarchy.sync_settled_navigation(ui);
        if let Some(ids) = self
            .hierarchy
            .selection_change(&self.selected, &self.document)
        {
            self.set_selection(ui, ids)?;
        } else if let Some(active) = self.hierarchy.active_id(&ui.tree) {
            self.set_active(active);
        }
        Ok(())
    }

    fn set_active(&mut self, active: usize) {
        if self.active != active
            && self
                .document
                .targets
                .objects
                .get(active)
                .is_some_and(|o| o.alive)
        {
            self.active = active;
            self.scene_dirty = true;
        }
    }

    fn set_selection(&mut self, ui: &mut HostedSurface, selection: Vec<TargetId>) -> Result<()> {
        if let Some(active) = self
            .hierarchy
            .active_id(&ui.tree)
            .or_else(|| selection.first().map(|id| id.0 as usize))
        {
            self.set_active(active);
        }
        if selection != self.selected {
            self.inspector
                .set_selection(ui, &self.document, &selection)?;
            self.document.selection.clone_from(&selection);
            self.document.selection_revision += 1;
            self.studio.commands.invalidate();
            self.selected = selection;
            set_label(
                &mut ui.store,
                "editor.selection_label",
                format!("{} selected", self.selected.len()),
            );
            self.scene_dirty = true;
        }
        Ok(())
    }

    fn replay(&mut self, ui: &mut HostedSurface, direction: HistoryDirection) -> Result<bool> {
        self.inspector.cancel_color(ui)?;
        let changed = self.document.replay(direction)?;
        self.sync_document(ui)?;
        Ok(changed)
    }

    fn sync_document(&mut self, ui: &mut HostedSurface) -> Result<()> {
        if self.scene_revision == self.document.revision {
            return Ok(());
        }
        self.hierarchy.sync_document(ui, &mut self.document)?;
        self.canvas.sync_curve(&mut ui.tree, &self.document);
        self.sync_outliner_selection(ui)?;
        self.refresh_inspector(ui)?;
        self.scene_dirty = true;
        self.scene_revision = self.document.revision;
        Ok(())
    }

    fn delete(&mut self, ui: &mut HostedSurface, keys: &[UiValue]) -> Result<()> {
        if let Some(ids) = keys
            .iter()
            .map(|key| usize::try_from(key.as_u64()?).ok())
            .collect::<Option<Vec<_>>>()
            && self.document.delete(&ids)?
        {
            self.sync_document(ui)?;
        } else {
            lists::unavailable(ui);
        }
        Ok(())
    }

    fn refresh_inspector(&mut self, ui: &mut HostedSurface) -> Result<()> {
        self.inspector.refresh(ui, &self.document)
    }

    fn snap(&self, ui: &HostedSurface) -> bool {
        self.mount
            .get_local(&ui.store, self.mount.root_instance(), "editor_snap")
            .and_then(UiValue::as_bool)
            .unwrap_or_default()
    }

    fn update_snap(&mut self, ui: &mut HostedSurface) {
        let snap = self.snap(ui);
        if snap != self.camera.snap {
            self.camera.snap = snap;
            self.scene_dirty = true;
            self.studio.commands.invalidate();
        }
    }

    fn update_history_label(&mut self, ui: &mut HostedSurface) {
        let ctx = self.studio.commands.context();
        let focused = self.document.get(ctx.document).unwrap_or(&self.document);
        // Menu, toolbar and palette use the same invalidation boundary. A pinned
        // document can change history without advancing the Scene revision.
        let revisions = (
            self.studio.commands.revision,
            self.document.revision,
            focused.revision,
        );
        let changed = self.studio.update_history_availability(focused);
        if changed || self.chrome_revision != revisions {
            if matches!(ctx.focus, Focus::Inspector(_)) && !self.valid_context(&ctx) {
                let mut live = self.context_for(ctx.surface, ctx.focus, ctx.seat);
                if self.origin.is_some() {
                    live.targets = Default::default();
                }
                self.studio.commands.focus(live);
            }
            self.chrome_revision = (self.studio.commands.revision, revisions.1, revisions.2);
            if palette::panel(ui).is_some_and(|panel| palette::is_open(ui, panel)) {
                palette::refresh(ui, &self.studio.commands);
            }
            self.studio.refresh_menu_bar(ui, self.camera.snap);
            self.studio.refresh_toolbar(ui);
        }
    }

    fn draw_scene(
        &mut self,
        ui: &mut HostedSurface,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let material = renderer
            .material_id(fret_wgpu::studio_materials::SV_MATERIAL)
            .unwrap_or(fret_render::MaterialId(0));
        report(self.inspector.publish_material(&mut ui.store, material));
        let Some(bounds) = ui.tree.visual_bounds(self.viewport) else {
            return;
        };
        let extent = [bounds.width, bounds.height]
            .map(|n| (n.ceil() as u32).clamp(1, device.limits().max_texture_dimension_2d));
        let scene = self
            .gpu
            .get_or_insert_with(|| SceneGpu::new(device, renderer, extent));
        if scene.extent != extent {
            scene.resize(device, renderer, extent);
            self.scene_dirty = true;
        }
        if self.scene_dirty {
            if let Ok(mut node) = ui.tree.node_mut(self.viewport) {
                let _ = node.set_viewport_content_size(Some(extent.map(|n| n as f32)));
            }
            scene.draw(
                queue,
                encoder,
                &self.camera,
                &self.document.targets.objects,
                self.active,
                &self.selected,
            );
            renderer.mark_texture_updated(scene::TEXTURE);
            self.scene_dirty = false;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Smoke {
    Scene,
    Docked,
    Floating { offset: f64 },
    OpeningPopup { offset: f64 },
    Returning { offset: f64 },
    Complete,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SmokeMode {
    Commands,
    Drag,
}

#[derive(Clone)]
struct SmokeRun {
    mode: SmokeMode,
    step: Rc<Cell<Smoke>>,
    timer_error: Rc<Cell<Option<std::io::Error>>>,
    popup_fallback: Option<NodeId>,
    console_root: NodeId,
    console_glyphs: bool,
    saw_drag_preview: bool,
}

struct SmokeTimer {
    cancel: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl SmokeTimer {
    fn start(delay: Duration, on_timeout: impl FnOnce() + Send + 'static) -> std::io::Result<Self> {
        let (cancel, wait) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("editor-smoke-timer".into())
            .spawn(move || {
                if wait.recv_timeout(delay) == Err(mpsc::RecvTimeoutError::Timeout) {
                    on_timeout();
                }
            })?;
        Ok(Self {
            cancel,
            thread: Some(thread),
        })
    }
}

impl Drop for SmokeTimer {
    fn drop(&mut self) {
        let _ = self.cancel.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn dropping_smoke_timer_cancels_and_joins_it() -> Result<()> {
    let (expired, events) = mpsc::channel();
    let timer = SmokeTimer::start(Duration::from_secs(90), move || {
        let _ = expired.send(());
    })?;
    drop(timer);
    assert_eq!(events.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    Ok(())
}

#[test]
fn smoke_timer_start_failure_requests_exit_and_keeps_the_spawn_error() {
    let smoke = SmokeRun::new(SmokeMode::Commands, NodeId::default(), None);
    let observer = smoke.clone();
    let exit_requested = Cell::new(false);
    let timer = smoke.handle_timer_start(Err(std::io::Error::other("thread unavailable")), || {
        exit_requested.set(true);
    });
    assert!(timer.is_none());
    assert!(exit_requested.get());
    assert_eq!(observer.step.get(), Smoke::Failed);
    assert_eq!(
        observer.timer_error.take().unwrap().to_string(),
        "thread unavailable"
    );
}

impl SmokeRun {
    fn new(mode: SmokeMode, console_root: NodeId, popup_fallback: Option<NodeId>) -> Self {
        Self {
            mode,
            step: Rc::new(Cell::new(Smoke::Scene)),
            timer_error: Rc::new(Cell::new(None)),
            popup_fallback,
            console_root,
            console_glyphs: false,
            saw_drag_preview: false,
        }
    }

    fn handle_timer_start(
        &self,
        timer: std::io::Result<SmokeTimer>,
        request_exit: impl FnOnce(),
    ) -> Option<SmokeTimer> {
        match timer {
            Ok(timer) => Some(timer),
            Err(error) => {
                self.step.set(Smoke::Failed);
                self.timer_error.set(Some(error));
                request_exit();
                None
            }
        }
    }

    fn finished_drag_preview(
        &mut self,
        surface: &SolvedSurface,
        matches_drag: impl FnOnce(DragSource, &SolvedOverlay) -> bool,
    ) -> Option<bool> {
        let overlay = surface.layout().overlay.as_ref();
        if let Some(source) = surface.active_drag_source() {
            self.saw_drag_preview = overlay.is_some_and(|overlay| matches_drag(source, overlay));
            return None;
        }
        overlay
            .is_none()
            .then(|| std::mem::take(&mut self.saw_drag_preview))
    }
}

fn smoke_popup_content(tree: &mut UiTree) -> NodeId {
    tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(920.0);
            style.height = Length::Px(72.0);
            style.background = Color::from_srgb8(40, 82, 100, 255);
        }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WorkspaceVersion {
    dock: u64,
    panels: u64,
}

struct Editor {
    theme: &'static str,
    dock_metrics: fret_host::session::DockMetrics,
    workspace: Box<Workspace>,
    console: Console,
    console_mount: MountedBundle,
    preview: Preview,
    paint_surface: SurfaceId,
    parked_console: Option<Box<HostedSurface>>,
    parked_preview: Option<Box<HostedSurface>>,
    console_floating: bool,
    preview_floating: bool,
    dock_items: Option<docking::PaneItems>,
    layout: Option<Box<docking::DockWorkspace>>,
    archive_path: PathBuf,
    autosave_version: Option<WorkspaceVersion>,
    pending_autosave: Option<WorkspaceVersion>,
    proxy: Option<HostEventProxy>,
    pending_close: Option<ClosePlan>,
    #[cfg(test)]
    close_events: Vec<HostEvent>,
    smoke: Option<SmokeRun>,
    smoke_timer: Option<SmokeTimer>,
    popup_in_owner: bool,
    picker_target: Option<fret_wgpu::PassTargetKey>,
    frame_started: Option<Instant>,
    frames: u64,
}

type EditorBundle<T> = (
    Box<T>,
    Box<HostedSurface>,
    Box<HostedSurface>,
    Box<HostedSurface>,
);

impl Editor {
    fn workspace_version(&self, dock: u64) -> WorkspaceVersion {
        WorkspaceVersion {
            dock,
            panels: self.workspace.panels.archive_revision(),
        }
    }

    fn enable_autosave(&mut self, path: PathBuf, dock: u64) {
        self.archive_path = path;
        self.autosave_version = Some(self.workspace_version(dock));
    }

    fn new(text: &mut TextLayoutCache) -> Result<EditorBundle<Self>> {
        let EditorSources {
            workbench: blueprint,
            outliner,
            inspector,
            preview,
        } = load_editor_sources()?;
        let (workspace, mut primary) = Workspace::mount(
            blueprint.clone(),
            outliner,
            inspector,
            Document::default(),
            text,
        )?;

        let mut store = DataStore::new();
        Console::seed(&mut store);
        set_label(&mut store, "editor.log_count", "100000 entries");
        set_label(&mut store, "editor.row_mode", "Uniform rows");
        set_label(&mut store, "editor.window_action", "Float Pane");
        let (mut console_ui, console_mount) =
            mount_surface(blueprint.clone(), "EditorConsole", store, text)?;
        palette::install_shortcuts(&mut console_ui, []);
        let console = Console::new(
            &console_ui,
            &console_mount,
            find(&console_ui, "console_list")?,
        )?;
        console_ui.layout(screen(SIZE), text)?;
        let (preview, mut preview_ui) = Preview::new(
            blueprint,
            preview,
            &workspace.studio.catalog,
            &workspace.document,
            text,
        )?;
        set_label(
            &mut preview_ui.store,
            "editor.preview_window_action",
            "Float Pane",
        );

        let mut editor = Box::new(Self {
            theme: "dark",
            dock_metrics: Default::default(),
            workspace,
            console,
            console_mount,
            preview,
            paint_surface: SCENE,
            parked_console: None,
            parked_preview: None,
            console_floating: false,
            preview_floating: false,
            dock_items: None,
            layout: None,
            archive_path: "editor-workspace.json".into(),
            autosave_version: None,
            pending_autosave: None,
            proxy: None,
            pending_close: None,
            #[cfg(test)]
            close_events: Vec::new(),
            smoke: None,
            smoke_timer: None,
            popup_in_owner: false,
            picker_target: None,
            frame_started: None,
            frames: 0,
        });
        let input = frame_input(primary.root, SIZE);
        editor.prepare_scene(&mut primary, input, text)?;
        primary.step_with_app(SCENE, input, text, editor.as_mut())?;
        editor.prepare_console(&mut console_ui)?;
        let input = frame_input(console_ui.root, SIZE);
        console_ui.step_with_app(CONSOLE, input, text, editor.as_mut())?;
        Ok((editor, primary, console_ui, preview_ui))
    }

    fn console_actions(
        &mut self,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        commands: &mut Vec<HostCommand>,
    ) -> Result<()> {
        self.console.input(ui, event, response);
        for published in ui.take_published_actions() {
            if !published.is_deliverable_in(&ui.tree) {
                continue;
            }
            let action = published.action;
            if let Some(direction) = HistoryDirection::from_action(&ui.store, &action) {
                if self.workspace.document.replay(direction)? {
                    commands.extend([HostCommand::Redraw(SCENE), HostCommand::Redraw(PREVIEW)]);
                }
                continue;
            }
            let name = match &action {
                UiAction::Trigger { action, .. } => ui.store.action_interner().resolve(*action),
                _ => None,
            };
            match name {
                Some("editor.window") => {
                    commands.push(toggle_floating(CONSOLE, self.console_floating))
                }
                Some("editor.latest") => self.console.latest(),
                Some("editor.append") => self.console.append(ui),
                Some("editor.row_mode") => self.console.toggle_mode(ui),
                Some("editor.clear_log") => self.console.clear(ui),
                _ => {
                    route_editor_binding(ui, action, None);
                }
            }
        }
        self.console.sync(ui)?;
        Ok(())
    }

    fn prepare_instance(&mut self, id: SurfaceId, ui: &mut HostedSurface) -> Result<()> {
        let workspace = &mut self.workspace;
        if let Some(mut next) = workspace.replacements.remove(&id) {
            std::mem::swap(ui, &mut next);
        }
        if let Some(panel) = workspace.panels.instances.get_mut(&id) {
            panel.prepare(ui, &workspace.document, &workspace.studio.catalog)?;
        }
        Ok(())
    }

    fn poll_instance_eyedropper(&mut self, id: SurfaceId, ui: &mut HostedSurface) -> Result<()> {
        let Workspace {
            panels,
            document,
            studio,
            ..
        } = self.workspace.as_mut();
        let Some(panel) = panels.instances.get_mut(&id) else {
            return Ok(());
        };
        let document_id = panel.binding.resolve(document.targets.document);
        let Some(inspector) = panel.inspector() else {
            return Ok(());
        };
        let Some(document) = document.get_mut(document_id) else {
            inspector.cancel_eyedropper(studio.services.eyedropper());
            return Ok(());
        };
        let _ = inspector.poll_eyedropper_for(ui, document, studio.services.eyedropper(), id)?;
        Ok(())
    }

    fn prepare_scene(
        &mut self,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> Result<()> {
        set_value(
            &mut ui.store,
            "editor.close_pending",
            self.pending_close.is_some().into(),
        );
        let ws = self.workspace.as_mut();
        ws.sync_document(ui)?;
        if ws
            .inspector
            .poll_eyedropper(ui, &mut ws.document, ws.studio.services.eyedropper())?
        {
            ws.sync_document(ui)?;
        }
        ws.flush_retired(ui);
        if std::mem::take(&mut self.workspace.pending_inspect) {
            let ws = &mut self.workspace;
            ws.diagnostics.toggle(
                ui,
                &mut [
                    &mut ws.mount,
                    &mut ws.hierarchy.mount,
                    ws.inspector.skin_mount(),
                ],
            )?;
        }
        if let Some(ctx) = self.workspace.pending_palette.take()
            && self.workspace.valid_context(&ctx)
        {
            self.workspace.origin = Some(ctx.clone());
            self.workspace.studio.commands.focus(ctx);
            self.workspace.update_history_label(ui);
            palette::open_from_panel(ui, &self.workspace.studio.commands);
        }
        self.workspace.studio.sync_catalog(&mut ui.store);
        if self
            .workspace
            .inspector
            .needs_catalog(&self.workspace.studio.catalog)
        {
            self.workspace
                .inspector
                .publish_catalog(ui, &self.workspace.studio.catalog)?;
        }
        self.on_native_menu(SCENE, ui);
        if ui.tree.bounds(ui.root).is_none_or(|bounds| {
            (bounds.width, bounds.height) != input.render_surface().logical_size()
        }) {
            ui.layout_with_app(SCENE, input, text, self)?;
        }
        self.workspace.assets.cancel_lost_marquee(&mut ui.tree);
        let elapsed = Duration::from_secs_f32(input.delta_seconds.max(0.0));
        self.workspace.hierarchy.prepare(ui, elapsed)?;
        if !self.workspace.studio.context_menu_mounted(&ui.tree)
            && let Some(key) = self.workspace.pending_rename.take()
        {
            self.workspace
                .hierarchy
                .start_rename(ui, &key, &self.workspace.document);
        }
        Ok(())
    }

    fn prepare_console_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> Result<()> {
        // A restored window can still have the bootstrap viewport when rows are planned.
        if input.needs_layout(&ui.tree, text) {
            ui.layout_with_app(id, input, text, self)?;
        }
        self.prepare_console(ui)
    }

    fn prepare_console(&mut self, ui: &mut HostedSurface) -> Result<()> {
        if self
            .smoke
            .as_ref()
            .is_some_and(|smoke| smoke.step.get() == Smoke::Docked)
            && self.console.count == LOG_COUNT
        {
            self.console.append(ui);
        }
        set_label(
            &mut ui.store,
            "editor.window_action",
            floating_action_label(self.console_floating),
        );
        self.console.sync(ui)
    }

    fn prepare_preview(&mut self, ui: &mut HostedSurface) -> Result<()> {
        set_label(
            &mut ui.store,
            "editor.preview_window_action",
            floating_action_label(self.preview_floating),
        );
        self.preview
            .prepare(ui, &self.workspace.studio.catalog, &self.workspace.document)
    }

    fn close_decision(&self, panes: &[SurfaceId], reason: CloseReason) -> CloseDecision {
        let dirty = self.workspace.document.any_dirty();
        let closes_document = panes.contains(&SCENE);
        if reason != CloseReason::SessionExit && panes.contains(&SCENE) {
            eprintln!("editor: the Scene pane stays open while the editor is running");
            CloseDecision::Cancel
        } else if dirty && closes_document {
            CloseDecision::Defer
        } else {
            CloseDecision::Allow
        }
    }

    fn smoke_frame(
        &mut self,
        surface: &SolvedSurface,
        items: docking::PaneItems,
        commands: &mut Vec<HostCommand>,
    ) {
        let Some(smoke) = &mut self.smoke else {
            return;
        };
        let floating = docking::presented_floating(surface, items.console);
        let console_ok = self.console.count == LOG_COUNT + 1
            && !self.console.rows.window.is_empty()
            && smoke.console_glyphs;
        let next = match smoke.step.get() {
            Smoke::Scene if docking::presented_floating(surface, items.scene) == Some(false) => {
                commands.push(HostCommand::Show(CONSOLE));
                Smoke::Docked
            }
            Smoke::Docked if floating == Some(false) && console_ok => {
                let offset = (self.console.rows.limit() - 1_400.0).max(0.0);
                self.console.rows.offset = offset;
                if smoke.mode == SmokeMode::Drag {
                    println!(
                        "Hold Alt (Option on macOS), drag the Console tab into the editor, and release before letting go of Alt."
                    );
                    commands.push(HostCommand::Redraw(CONSOLE));
                } else {
                    commands.push(HostCommand::FloatPane(CONSOLE));
                }
                Smoke::Floating { offset }
            }
            Smoke::Docked if floating == Some(false) => Smoke::Failed,
            Smoke::Floating { offset } => {
                let dragged = smoke.mode == SmokeMode::Drag;
                let Some(previewed) = smoke.finished_drag_preview(surface, |source, overlay| {
                    matches!(source, DragSource::Tab { key, .. } if key == TabKey::Item(items.console))
                        && overlay.floating_preview.is_some()
                }) else {
                    return;
                };
                if floating != Some(true) {
                    return;
                }
                if (dragged && !previewed) || !console_ok || self.console.rows.offset != offset {
                    Smoke::Failed
                } else if let Some(fallback_root) = smoke.popup_fallback {
                    commands.push(HostCommand::OpenPopup(NativePopup::new(
                        PRIMARY,
                        OVERFLOW,
                        self.console.rows.panel,
                        Placement::default(),
                        fallback_root,
                    )));
                    Smoke::OpeningPopup { offset }
                } else {
                    println!(
                        "Drag the Console tab from inside the floating frame over the Scene pane, then release on its center docking guide."
                    );
                    Smoke::Returning { offset }
                }
            }
            Smoke::OpeningPopup { offset } if floating == Some(true) && self.popup_in_owner => {
                commands.extend(close_popup_and_dock());
                Smoke::Returning { offset }
            }
            Smoke::Returning { offset } => {
                let Some(previewed) = smoke.finished_drag_preview(surface, |source, overlay| {
                    let is_console =
                        matches!(
                            source,
                            DragSource::Tab { key, .. } if key == TabKey::Item(items.console)
                        ) || matches!(source, DragSource::Floating(_) | DragSource::Pane(_));
                    let merges = overlay.tab_gap.is_some()
                        || overlay.guide_clusters.iter().any(|cluster| {
                            cluster
                                .buttons
                                .iter()
                                .any(|button| button.active && button.zone == DropZone::Center)
                        });
                    is_console && merges && overlay.drop_preview.is_some()
                }) else {
                    return;
                };
                if floating != Some(false) {
                    return;
                }
                if (smoke.mode == SmokeMode::Commands || previewed)
                    && docking::shares_tab_group(surface, items.scene, items.console)
                    && console_ok
                    && self.console.rows.offset == offset
                    && !self.popup_in_owner
                {
                    Smoke::Complete
                } else {
                    Smoke::Failed
                }
            }
            _ => return,
        };
        if matches!(next, Smoke::Complete | Smoke::Failed) {
            commands.push(HostCommand::Exit);
        }
        println!("editor smoke: committed dock frame -> {next:?}");
        smoke.step.set(next);
    }
}

impl HostApp for Editor {
    fn install_platform_services(&mut self, services: fret_host::services::PlatformServices) {
        *self.workspace.studio.services = services;
    }

    fn refresh_native_menu(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        if id == SCENE {
            self.workspace.update_snap(ui);
            self.workspace.update_history_label(ui);
        }
    }

    fn on_native_menu(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        if id == SCENE {
            // Revalidate the projection before draining callbacks from an older context.
            self.refresh_native_menu(id, ui);
            self.workspace.studio.poll_platform(ui);
        }
    }

    fn dock_environment(&mut self, preferences: &fret_host::session::HostEnvironment) {
        self.theme = if preferences.high_contrast {
            "high_contrast"
        } else if preferences.theme == Some(winit::window::Theme::Light) {
            "light"
        } else {
            "dark"
        };
        let direction =
            if fret_data::i18n::document_direction(preferences.locale.as_deref()).is_rtl() {
                dockspace::LayoutDirection::Rtl
            } else {
                dockspace::LayoutDirection::Ltr
            };
        self.dock_metrics = preferences.dock_metrics(direction);
    }
    fn dock_metrics(&self) -> Option<fret_host::session::DockMetrics> {
        Some(self.dock_metrics)
    }

    fn dock_chrome_theme(&self) -> Option<fret_host::session::DockChromeTheme> {
        use fret_host::session::DockChromeTheme;
        Some(match self.theme {
            "light" => DockChromeTheme::studio_light(),
            "high_contrast" => DockChromeTheme::studio_high_contrast(),
            _ => DockChromeTheme::studio_dark(),
        })
    }

    fn wants_workspace_snapshot(&mut self, durable_version: u64) -> bool {
        let version = self.workspace_version(durable_version);
        self.pending_autosave = self
            .autosave_version
            .filter(|&last| last != version)
            .map(|_| version);
        self.pending_autosave.is_some()
    }

    fn workspace_snapshot(&mut self, json: Vec<u8>) {
        if let Some(layout) = &self.layout
            && let Some(data) = report(layout.save_committed(&json, &self.workspace.panels))
        {
            let save = || -> std::io::Result<()> {
                use std::io::Write;
                let parent = self
                    .archive_path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."));
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                file.write_all(&data)?;
                file.persist(&self.archive_path)?;
                Ok(())
            };
            if report(save()).is_some()
                && let Some(version) = self.pending_autosave.take()
            {
                self.autosave_version = Some(version);
            }
        }
    }

    fn frame_mounts(&mut self, id: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        match self.workspace.panels.route(id) {
            Some(Route::Scene) => [
                Some(&mut self.workspace.mount),
                Some(&mut self.workspace.hierarchy.mount),
                Some(self.workspace.inspector.skin_mount()),
            ],
            Some(Route::Console) => [Some(&mut self.console_mount), None, None],
            Some(Route::Preview) => {
                let [mount, skin] = self.preview.mounts();
                [Some(mount), Some(skin), None]
            }
            Some(Route::Instance) => self
                .workspace
                .panels
                .instances
                .get_mut(&id)
                .unwrap()
                .mounts(),
            None => [None, None, None],
        }
        .into_iter()
        .flatten()
    }

    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), BlueprintError> {
        // A hidden tab can be laid out before the host hands its surface back
        // for input or rendering. Never flush a replacement into the retired tree.
        if self.workspace.replacements.contains_key(&id) {
            return Ok(());
        }
        set_label(runtime.frame.store_mut(), "editor.theme", self.theme);
        match self.workspace.panels.route(id) {
            Some(Route::Scene) => {
                let Workspace {
                    mount,
                    hierarchy,
                    inspector,
                    diagnostics,
                    assets,
                    palette_results,
                    document,
                    studio,
                    ..
                } = self.workspace.as_mut();
                let layout_feedback = runtime.is_layout_feedback();
                let (tree, store) = runtime.frame.tree_store_mut();
                if inspector.retire_closed_color(tree, store)? {
                    inspector.sync_eyedropper(studio.services.eyedropper());
                }
                if !layout_feedback {
                    report(assets.sync(tree, store, runtime.controls, mount));
                    inspector.capture_color_text_commits(tree, store);
                }
                runtime.flush_with_controller_mount(
                    [&mut *mount, inspector.skin_mount()],
                    hierarchy.controller_mount(),
                )?;
                if !runtime.has_flushed() {
                    return Ok(());
                }

                let (tree, store) = runtime.frame.tree_store_mut();
                let hud_scale = store.surface_hud_scale(tree.id(), mount.root());
                report(palette::fit_results(tree, *palette_results, hud_scale));
                report(hierarchy.project(tree, store, document));
                if inspector.retire_closed_color(tree, store)? {
                    inspector.sync_eyedropper(studio.services.eyedropper());
                }
                report(diagnostics.sync(
                    tree,
                    store,
                    &mut [mount, &mut hierarchy.mount, inspector.skin_mount()],
                ));
                Ok(())
            }
            Some(Route::Console) => {
                runtime.flush([&mut self.console_mount])?;
                let layout_feedback = runtime.is_layout_feedback();
                let (tree, store) = runtime.frame.tree_store_mut();
                if layout_feedback {
                    report(self.console.measure_rows(tree, store));
                } else {
                    let rows = &mut self.console.rows;
                    report(rows.pool.inherit_themes(
                        tree,
                        store,
                        &self.console_mount,
                        rows.content,
                    ));
                }
                Ok(())
            }
            Some(Route::Instance) => {
                let studio = &mut self.workspace.studio;
                let panel = self.workspace.panels.instances.get_mut(&id).unwrap();
                let layout_feedback = runtime.is_layout_feedback();
                let (tree, store) = runtime.frame.tree_store_mut();
                if let Some(inspector) = panel.inspector() {
                    inspector.retire_closed_color(tree, store)?;
                    inspector.sync_eyedropper_for(studio.services.eyedropper(), id);
                    if !layout_feedback {
                        inspector.capture_color_text_commits(tree, store);
                    }
                }
                runtime.flush(panel.mounts().into_iter().flatten())
            }
            _ => runtime.flush(self.frame_mounts(id)),
        }
    }

    fn paint_overlay(&mut self, id: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        self.paint_surface = id;
        Some(self)
    }

    fn ready(&mut self, proxy: HostEventProxy) {
        self.proxy = Some(proxy.clone());
        if let Some(smoke) = &self.smoke {
            let seconds = if smoke.mode == SmokeMode::Drag {
                90
            } else {
                20
            };
            drop(self.smoke_timer.take());
            let timeout_proxy = proxy.clone();
            let timer = SmokeTimer::start(Duration::from_secs(seconds), move || {
                let _ = timeout_proxy.send_event(HostEvent::Commands(vec![HostCommand::Exit]));
            });
            self.smoke_timer = smoke.handle_timer_start(timer, || {
                let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Exit]));
            });
        }
    }

    fn on_gpu_recovered(&mut self, _gpu: &mut SharedGpuContext) {
        self.workspace.gpu = None;
        self.workspace.scene_dirty = true;
    }

    fn prepare_gpu_target(
        &mut self,
        id: SurfaceId,
        _gpu: &mut SharedGpuContext,
        target: fret_wgpu::PassTargetKey,
    ) {
        // The immediately following before_frame has the live inspector layer stack.
        self.picker_target = matches!(
            self.workspace.panels.route(id),
            Some(Route::Scene | Route::Instance)
        )
        .then_some(target);
    }

    fn before_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> fret_host::FrameRequests {
        if let Some(target) = self.picker_target.take()
            && ui
                .tree
                .layers()
                .paint_order()
                .any(|layer| ui.tree.key(layer.root) == Some("color-picker-panel"))
        {
            fret_wgpu::studio_materials::register_studio_materials_for_frame(
                &gpu.device,
                &mut gpu.renderer,
                target,
            );
        }
        match self.workspace.panels.route(id) {
            Some(Route::Scene) => {
                self.frame_started = Some(Instant::now());
                report(self.prepare_scene(ui, input, text));
                self.workspace
                    .draw_scene(ui, &gpu.device, &gpu.queue, &mut gpu.renderer, encoder);
            }
            Some(Route::Console) => {
                report(self.prepare_console_frame(id, ui, input, text));
                self.popup_in_owner = self
                    .smoke
                    .as_ref()
                    .and_then(|smoke| smoke.popup_fallback)
                    .is_some_and(|root| ui.tree.layer_surface(root) == Some(ui.root));
            }
            Some(Route::Preview) => {
                report(self.prepare_preview(ui));
            }
            Some(Route::Instance) => {
                report(self.prepare_instance(id, ui));
                report(self.poll_instance_eyedropper(id, ui));
                if let Some(inspector) = self
                    .workspace
                    .panels
                    .instances
                    .get_mut(&id)
                    .and_then(|panel| panel.inspector())
                {
                    let material = gpu
                        .renderer
                        .material_id(fret_wgpu::studio_materials::SV_MATERIAL)
                        .unwrap_or(fret_render::MaterialId(0));
                    report(inspector.publish_material(&mut ui.store, material));
                }
            }
            None => {}
        }
        fret_host::FrameRequests::default()
    }

    fn intercept_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.intercept_input_for_device(id, ui, InputDeviceId::DEFAULT, event)
    }

    fn intercept_input_for_device(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> bool {
        if id == SCENE {
            self.workspace.flush_retired(ui);
        } else if self.workspace.panels.instances.contains_key(&id) {
            report(self.prepare_instance(id, ui));
        }
        if matches!(
            event,
            InputEvent::KeyDown { .. } | InputEvent::WindowFocus(true)
        ) {
            let seat = ui.tree.seat_for_input(event, device);
            if id == SCENE {
                if !self.workspace.studio.menu_open(ui)
                    && !palette::panel(ui).is_some_and(|p| palette::is_open(ui, p))
                    && self.workspace.pending_palette.is_none()
                {
                    self.workspace.origin = None;
                    let focus = self
                        .workspace
                        .scene_focus(ui, ui.tree.focused_for_seat(seat));
                    self.workspace.set_focus(id, focus, seat);
                }
            } else {
                let focus = self
                    .workspace
                    .panels
                    .instances
                    .get(&id)
                    .map_or(Focus::Panel(id), |panel| panel.focus(id));
                self.workspace.set_focus(id, focus, seat);
            }
        }
        if self.workspace.panels.instances.contains_key(&id) {
            if let Some(inspector) = self
                .workspace
                .panels
                .instances
                .get_mut(&id)
                .and_then(|panel| panel.inspector())
            {
                return report(inspector.pre_dispatch(ui, device, event))
                    .flatten()
                    .is_some();
            }
            return false;
        }
        if id == PREVIEW {
            report(self.prepare_preview(ui));
            return report(
                self.preview
                    .route_input(ui, &self.workspace.studio.catalog, event),
            )
            .unwrap_or(false);
        }
        if id != SCENE {
            return false;
        }
        report(self.workspace.sync_document(ui));
        self.workspace.update_history_label(ui);
        self.workspace.assets.cancel_lost_marquee(&mut ui.tree);
        if report(self.workspace.diagnostics.pick_input(
            ui,
            &mut [
                &mut self.workspace.mount,
                &mut self.workspace.hierarchy.mount,
                self.workspace.inspector.skin_mount(),
            ],
            device,
            event,
        ))
        .unwrap_or(false)
        {
            return true;
        }
        if let Some(response) =
            report(self.workspace.inspector.pre_dispatch(ui, device, event)).flatten()
        {
            self.workspace
                .diagnostics
                .record_input(ui, event, &response);
            return true;
        }
        if let Some(target) = self.workspace.canvas.input(
            &mut ui.tree,
            ui.root,
            device,
            event,
            &mut self.workspace.document,
        ) {
            let mut response = InputResponse::default();
            response.consumed = true;
            response.target = Some(target);
            response.pointer_device = device;
            self.workspace
                .diagnostics
                .record_input(ui, event, &response);
            return true;
        }
        self.workspace.hierarchy.before_input(ui, event);
        false
    }

    fn handle_semantic_action(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        request: SemanticActionRequest,
    ) -> bool {
        if let Some(panel) = self.workspace.panels.instances.get(&id) {
            let focus = panel.focus(id);
            self.workspace
                .set_focus(id, focus, fret_core::SeatId::PRIMARY);
            report(self.prepare_instance(id, ui));
            return self
                .workspace
                .panels
                .instances
                .get_mut(&id)
                .and_then(|panel| panel.inspector())
                .is_some_and(|inspector| inspector.semantic(ui, request));
        }
        if id == PREVIEW {
            return self
                .preview
                .semantic(ui, &self.workspace.studio.catalog, request);
        }
        if id != SCENE {
            return false;
        }
        if self.workspace.inspector.semantic(ui, request) {
            return true;
        }
        if !self.workspace.hierarchy.semantic(ui, request) {
            return false;
        }
        report(self.workspace.sync_outliner_selection(ui));
        true
    }

    fn on_actions(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let mut commands = Vec::new();
        commands.append(&mut self.workspace.pending_redraws);
        let revision = (
            self.workspace.document.targets.document,
            self.workspace.document.revision,
            self.workspace.document.selection_revision,
        );
        let seat = event.map_or(fret_core::SeatId::PRIMARY, |event| {
            ui.tree.seat_for_input(event, response.pointer_device)
        });
        if id == SCENE {
            if self.workspace.studio.menu_open(ui) {
                self.workspace
                    .origin
                    .get_or_insert_with(|| self.workspace.studio.commands.context());
            } else if !palette::panel(ui).is_some_and(|panel| palette::is_open(ui, panel))
                && matches!(event, Some(InputEvent::PointerDown { .. }))
            {
                self.workspace.origin = None;
                let focus = self.workspace.scene_focus(ui, response.target);
                self.workspace.set_focus(id, focus, seat);
            }
        } else {
            if matches!(
                event,
                Some(
                    InputEvent::PointerDown { .. }
                        | InputEvent::WindowFocus(true)
                        | InputEvent::KeyDown { .. }
                )
            ) {
                let focus = self
                    .workspace
                    .panels
                    .instances
                    .get(&id)
                    .map_or(Focus::Panel(id), |panel| panel.focus(id));
                self.workspace.set_focus(id, focus, seat);
            }
            for item in ui.published_actions() {
                if !item.is_deliverable_in(&ui.tree) {
                    continue;
                }
                let UiAction::Trigger { action, seat, .. } = &item.action else {
                    continue;
                };
                let Some(name) = ui.store.action_interner().resolve(*action) else {
                    continue;
                };
                let focus = self
                    .workspace
                    .panels
                    .instances
                    .get(&id)
                    .map_or(Focus::Panel(id), |p| p.focus(id));
                self.workspace.set_focus(id, focus, *seat);
                match name {
                    palette::OPEN => {
                        self.workspace.pending_palette =
                            Some(self.workspace.studio.commands.context());
                        commands.extend([HostCommand::Show(SCENE), HostCommand::Redraw(SCENE)]);
                    }
                    "editor.visual_inspector" => {
                        self.workspace.pending_inspect = true;
                        commands.extend([HostCommand::Show(SCENE), HostCommand::Redraw(SCENE)]);
                    }
                    "editor.mark_saved" => {
                        let ctx = self.workspace.studio.commands.context();
                        if self.workspace.valid_context(&ctx)
                            && let Some(doc) = self.workspace.document.get_mut(ctx.document)
                            && let Some(ticket) = doc.begin_save()
                        {
                            doc.history.complete_save(ticket);
                            commands.push(HostCommand::Redraw(SCENE));
                        }
                    }
                    _ => self.workspace.run_plugin(id, name, &mut commands),
                }
            }
        }
        match self.workspace.panels.route(id) {
            Some(Route::Scene) => {
                commands.extend(
                    report(self.workspace.actions(ui, event, response, clipboard, text))
                        .unwrap_or_default(),
                );
                if std::mem::take(&mut self.workspace.toggle_requested)
                    && let Some(layout) = &mut self.layout
                {
                    report(layout.toggle(&mut self.workspace, ui, text, &mut commands));
                }
                if let Some(decision) = self.workspace.close_decision.take()
                    && let Some(plan) = self.pending_close.take()
                {
                    let event = HostEvent::ResolveClose { plan, decision };
                    if let Some(proxy) = &self.proxy {
                        let _ = proxy.send_event(event);
                    } else {
                        #[cfg(test)]
                        self.close_events.push(event);
                    }
                }
            }
            Some(Route::Preview) => {
                report(
                    self.preview
                        .settle_input(ui, &self.workspace.studio.catalog, response),
                );
                let mut forwarded = Vec::new();
                for published in ui.take_published_actions() {
                    if matches!(&published.action, UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("editor.preview_window"))
                    {
                        commands.push(toggle_floating(PREVIEW, self.preview_floating));
                    } else {
                        forwarded.push(published);
                    }
                }
                let result = self
                    .preview
                    .actions(
                        ui,
                        &self.workspace.studio.catalog,
                        &mut self.workspace.document,
                        forwarded,
                    )
                    .and_then(|changed| {
                        self.prepare_preview(ui)?;
                        Ok(changed)
                    });
                if report(result).unwrap_or_default() {
                    commands.push(HostCommand::Redraw(SCENE));
                }
            }
            Some(Route::Console) => {
                report(self.console_actions(ui, event, response, &mut commands));
            }
            Some(Route::Instance) => {
                let workspace = &mut self.workspace;
                let panel = workspace.panels.instances.get_mut(&id).unwrap();
                let binding = panel.binding;
                if report(panel.actions(ui, &mut workspace.document, event, response))
                    .unwrap_or(false)
                {
                    commands.extend([HostCommand::Redraw(id), HostCommand::Redraw(SCENE)]);
                    let focus = panel.focus(id);
                    if panel.binding != binding {
                        workspace.panels.mark_archive_changed();
                    }
                    workspace.set_focus(id, focus, seat);
                    report(self.prepare_instance(id, ui));
                }
            }
            None => {}
        }
        if matches!(self.workspace.panels.instances.get(&id), Some(panel) if panel.plugin_kind.is_some())
            && commands
                .iter()
                .any(|cmd| matches!(cmd,HostCommand::Redraw(owner) if *owner == id))
        {
            report(self.prepare_instance(id, ui));
        }
        if revision
            != (
                self.workspace.document.targets.document,
                self.workspace.document.revision,
                self.workspace.document.selection_revision,
            )
        {
            commands.extend(
                self.workspace
                    .panels
                    .instances
                    .keys()
                    .copied()
                    .map(HostCommand::Redraw),
            );
        }
        if id != SCENE
            && self.workspace.chrome_revision.0 != self.workspace.studio.commands.revision
            && !commands
                .iter()
                .any(|cmd| matches!(cmd, HostCommand::Redraw(SCENE)))
        {
            commands.push(HostCommand::Redraw(SCENE));
        }
        commands
    }

    fn on_cues(&mut self, id: SurfaceId, cues: &[UiCue]) {
        if id == SCENE {
            self.workspace.diagnostics.record_cues(cues);
        }
    }

    fn wants_batch_trace(&self, surface: SurfaceId) -> bool {
        surface == SCENE && self.workspace.diagnostics.tools.wants_batch_trace()
    }

    fn batch_trace(&mut self, surface: SurfaceId, trace: &mut dyn Iterator<Item = BatchBreak>) {
        if surface == SCENE {
            self.workspace.diagnostics.record_batches(trace);
        }
    }

    fn presented(
        &mut self,
        surface: SurfaceId,
        window: HostWindowId,
        stats: FrameStats,
    ) -> Vec<HostCommand> {
        if surface == SCENE
            && let Some(started) = self.frame_started.take()
        {
            self.frames += 1;
            if let Some(history) = self.workspace.diagnostics.tools.perf_tap() {
                use fret_devtools::{FrameTiming, StageTiming, TimingStage};
                history.record(FrameTiming::new(
                    self.frames,
                    [(
                        TimingStage::Present,
                        StageTiming::new(Some(started.elapsed()), None),
                    )]
                    .into(),
                ));
            }
        }
        if surface == SCENE
            && window == PRIMARY
            && let Some(smoke) = &self.smoke
            && matches!(smoke.step.get(), Smoke::Scene | Smoke::Docked)
            && (stats.external_textures != SCENE_TEXTURES || stats.glyph_instances == 0)
        {
            smoke.step.set(Smoke::Failed);
            return vec![HostCommand::Exit];
        }
        if surface == OVERFLOW
            && window != PRIMARY
            && stats.draw_calls > 0
            && let Some(smoke) = &self.smoke
            && let Smoke::OpeningPopup { offset } = smoke.step.get()
        {
            smoke.step.set(Smoke::Returning { offset });
            return close_popup_and_dock().into();
        }
        Vec::new()
    }

    fn dock_presented(&mut self, window: HostWindowId, surface: &SolvedSurface) {
        if window != PRIMARY || surface.surface() != docking::SURFACE {
            return;
        }
        let Some(items) = self.dock_items else {
            return;
        };
        let mut commands = Vec::new();
        for (pane, item, previous) in [
            (CONSOLE, items.console, &mut self.console_floating),
            (PREVIEW, items.preview, &mut self.preview_floating),
        ] {
            if let Some(floating) = docking::presented_floating(surface, item)
                && std::mem::replace(previous, floating) != floating
            {
                commands.push(HostCommand::Redraw(pane));
            }
        }
        self.smoke_frame(surface, items, &mut commands);
        if !commands.is_empty()
            && let Some(proxy) = &self.proxy
        {
            let _ = proxy.send_event(HostEvent::Commands(commands));
        }
    }

    fn pane_title(&self, id: SurfaceId) -> Option<&str> {
        self.workspace
            .panels
            .instances
            .get(&id)
            .map(|panel| panel.title.as_str())
            .or_else(|| docking::pane_title(id, self.workspace.document.history.is_dirty()))
    }

    fn surface_role(&self, id: SurfaceId) -> SurfaceRole {
        if id == SCENE {
            SurfaceRole::Document
        } else {
            SurfaceRole::Utility
        }
    }

    fn on_surface_destroyed(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        if id == SCENE {
            self.workspace.studio.cancel_pending();
        } else {
            self.workspace.retire_focus(id);
        }
        if self.workspace.panels.instances.contains_key(&id) {
            let studio = &mut self.workspace.studio;
            let panel = self.workspace.panels.instances.get_mut(&id).unwrap();
            if let Some(inspector) = panel.inspector() {
                inspector.cancel_eyedropper(studio.services.eyedropper());
            }
            if matches!(
                panel.content,
                panels::Content::Placeholder(_) | panels::Content::Plugin(_)
            ) {
                self.workspace.retired.push(id);
                if let Some(proxy) = &self.proxy {
                    let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Redraw(SCENE)]));
                }
                if let Some(layout) = &mut self.layout {
                    report(layout.discard(&panel.key));
                }
                self.workspace.panels.instances.remove(&id);
            } else {
                panel.parked = Some(ui.take_on_destroy());
            }
            return;
        }
        let retained = match id {
            CONSOLE => &mut self.parked_console,
            PREVIEW => &mut self.parked_preview,
            _ => return,
        };
        *retained = Some(ui.take_on_destroy());
    }

    fn restore_tab(&mut self, id: SurfaceId) -> Option<HostedSurface> {
        if let Some(panel) = self.workspace.panels.instances.get_mut(&id) {
            return panel.parked.take().map(|ui| *ui);
        }
        match id {
            CONSOLE => self.parked_console.take().map(|surface| *surface),
            PREVIEW => self.parked_preview.take().map(|surface| *surface),
            OVERFLOW
                if self
                    .smoke
                    .as_ref()
                    .is_some_and(|smoke| smoke.mode == SmokeMode::Commands) =>
            {
                let mut tree = UiTree::new();
                let root = smoke_popup_content(&mut tree);
                Some(HostedSurface::new(
                    tree,
                    DataStore::new(),
                    Default::default(),
                    root,
                ))
            }
            _ => None,
        }
    }

    fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
        let decision = self.close_decision(plan.surfaces(), reason);
        if decision == CloseDecision::Defer {
            if let Some(pending) = &self.pending_close {
                return if pending == plan {
                    CloseDecision::Defer
                } else {
                    CloseDecision::Cancel
                };
            }
            self.pending_close = Some(plan.clone());
            if let Some(proxy) = &self.proxy {
                let _ = proxy.send_event(HostEvent::Commands(vec![
                    HostCommand::Show(SCENE),
                    HostCommand::Redraw(SCENE),
                ]));
            }
        }
        decision
    }
}

impl PaintOverlay for Editor {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        if self.paint_surface == CONSOLE
            && self
                .smoke
                .as_ref()
                .is_some_and(|smoke| node == smoke.console_root)
        {
            return Some(bounds);
        }
        if self.paint_surface == SCENE {
            let workspace = &self.workspace;
            for painter in [
                &workspace.hierarchy.paint as &dyn PaintOverlay,
                &workspace.canvas,
                &workspace.assets,
                &workspace.diagnostics,
            ] {
                if let Some(bounds) = painter.bounds(node, bounds) {
                    return Some(bounds);
                }
            }
        }
        None
    }

    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if self.paint_surface == CONSOLE
            && let Some(smoke) = &mut self.smoke
            && context.node == smoke.console_root
        {
            // The root overlay runs after its descendants, with only Console's draw list.
            smoke.console_glyphs = !out.glyphs().is_empty();
        }
        if self.paint_surface == SCENE {
            let workspace = &mut self.workspace;
            for painter in [
                &mut workspace.hierarchy.paint as &mut dyn PaintOverlay,
                &mut workspace.canvas,
                &mut workspace.assets,
                &mut workspace.diagnostics,
            ] {
                if painter.bounds(context.node, context.bounds).is_some() {
                    painter.paint(tree, context, out);
                }
            }
        }
    }
}

fn report<T, E: std::fmt::Display>(result: std::result::Result<T, E>) -> Option<T> {
    result.map_err(|error| eprintln!("editor: {error}")).ok()
}

// Take an immediate controller result without draining older actions or their edit stamps.
fn take_new_trigger(
    tree: &mut UiTree,
    start: usize,
    matches: impl Fn(&UiAction) -> bool,
) -> Option<UiAction> {
    let index = start
        + tree
            .pending_actions()
            .get(start..)?
            .iter()
            .position(matches)?;
    let action = tree.pending_actions()[index].clone();
    let mut i = 0;
    tree.retain_actions(|_| {
        let keep = i != index;
        i += 1;
        keep
    });
    Some(action)
}

fn route_editor_binding(
    ui: &mut HostedSurface,
    action: UiAction,
    extra_controls: Option<&mut fret_base::BaseRuntime>,
) -> Option<fret_data::PathId> {
    let UiAction::SetPath {
        path,
        phase: EditPhase::Commit,
        ref mode,
        channel: None,
        ..
    } = action
    else {
        return None;
    };
    let value = match mode {
        EditMode::Absolute(value) => value.clone(),
        EditMode::RelativeDelta(_) | EditMode::ScaleRatio(_) => {
            mode.apply_to(ui.store.public_value(path)?)?
        }
    };
    let _ = ui.store.set(path, value.clone());
    if let Some(revision) = ui.store.revision(path)
        && ui.store.public_value(path) == Some(&value)
    {
        for controls in std::iter::once(&mut ui.controls).chain(extra_controls) {
            if let Some(key) = controls.edit_key_for_action(&action) {
                controls.acknowledge_write(
                    &mut ui.tree,
                    &mut ui.store,
                    key,
                    fret_base::WriteOutcome::Accepted {
                        canonical: value,
                        revision,
                    },
                );
                break;
            }
        }
    }
    Some(path)
}

const EDITOR_REGISTRIES: &[(&str, &str)] = &[
    ("app", "fret-ui-app"),
    ("studio", "fret-ui-studio"),
    ("icons", "fret-ui-icons"),
];
const CRAFT_LINTS: &[&str] = &[
    "no_raw_color",
    "no_raw_font_size",
    "no_raw_radius",
    "no_raw_duration",
    "non_square_icon_button",
    "redundant_high_contrast_param",
    "no_raw_interactive_shell",
    "no_hardcoded_builtin_copy",
    "visual_from_shadows_interactive_pseudo",
    "unbounded_popup_width",
    "pressed_shadowed_by_selection",
    "unemitted_component_event",
    "hover_overrides_selection_state",
    "stale_change_prop_emit",
    "positional_slot_fill_cross_package",
    "pressed_shadowed_by_state",
    "border_color_without_border_width",
    "dead_press_on_primitive",
    "live_region_label_masks_body",
    "dead_hit_none_pseudo",
    "state_border_width_shift",
    "unbounded_popup_content_width",
    "string_semantic_prop",
    "desynced_bg_color_transition",
    "implicit_icon_color",
];

fn compile_module(
    entry: &str,
    modules: &[(&str, &str)],
    tags: &[fret_data::patch::CustomTagSpec],
) -> Result<UiBlueprint> {
    compile_module_with_allows(entry, modules, tags, &[])
}

fn compile_module_with_allows(
    entry: &str,
    modules: &[(&str, &str)],
    tags: &[fret_data::patch::CustomTagSpec],
    allow: &[&str],
) -> Result<UiBlueprint> {
    package::compile(
        package::Entry {
            path: entry,
            deny: CRAFT_LINTS,
            allow,
        },
        modules,
        EDITOR_REGISTRIES,
        tags,
    )
}

fn compile_editor(source: &str) -> Result<UiBlueprint> {
    compile_module(
        "editor.fret",
        &[("editor.fret", source)],
        &[fret_grid::DATA_GRID_TAG],
    )
}

#[derive(Clone)]
struct EditorSources {
    workbench: UiBlueprint,
    outliner: Arc<CompiledModule>,
    inspector: UiBlueprint,
    preview: UiBlueprint,
}

fn compile_outliner() -> Result<Arc<CompiledModule>> {
    Ok(compile_module(
        "outliner.fret",
        &[("outliner.fret", include_str!("outliner.fret"))],
        CONTROL_TAGS,
    )?
    .compile(CONTROL_TAGS)?)
}

fn compile_workbench_inspector() -> Result<UiBlueprint> {
    // Inspector property sections iterate a bounded per-schema group list.
    compile_module_with_allows(
        "workbench_inspector.fret",
        &[
            (
                "workbench_inspector.fret",
                include_str!("workbench_inspector.fret"),
            ),
            ("inspector_color.fret", include_str!("inspector_color.fret")),
        ],
        &inspector::skin_tags(),
        &["unbounded_scroll_for_loop"],
    )
}

fn compile_preview_inspector() -> Result<UiBlueprint> {
    compile_module(
        "preview_inspector.fret",
        &[(
            "preview_inspector.fret",
            include_str!("preview_inspector.fret"),
        )],
        &inspector::skin_tags(),
    )
}

fn compile_editor_sources(source: &str) -> Result<EditorSources> {
    // Box<dyn Error> is local to its worker. Preserve the original bundle error order.
    fn join<T>(worker: thread::ScopedJoinHandle<'_, std::result::Result<T, String>>) -> Result<T> {
        worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            .map_err(Into::into)
    }

    thread::scope(|scope| {
        let outliner = thread::Builder::new().spawn_scoped(scope, || {
            compile_outliner().map_err(|error| error.to_string())
        })?;
        let inspector = thread::Builder::new().spawn_scoped(scope, || {
            compile_workbench_inspector().map_err(|error| error.to_string())
        })?;
        let preview = thread::Builder::new().spawn_scoped(scope, || {
            compile_preview_inspector().map_err(|error| error.to_string())
        })?;
        Ok(EditorSources {
            workbench: compile_editor(source)?,
            outliner: join(outliner)?,
            inspector: join(inspector)?,
            preview: join(preview)?,
        })
    })
}

fn load_editor_sources() -> Result<EditorSources> {
    let examples = std::env::var_os("FRET_EXAMPLES_DIR");
    let dir = examples
        .as_ref()
        .map_or_else(|| package::repository().join("examples"), PathBuf::from);
    let path = dir.join("editor.fret");
    let source = std::fs::read_to_string(&path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    // The stack gate exercises every cold compile on its own 1 MiB caller stack.
    if std::env::var_os("FRET_WORKBENCH_STACK_CHILD").is_some() {
        return Ok(EditorSources {
            workbench: compile_editor(&source)?,
            outliner: compile_outliner()?,
            inspector: compile_workbench_inspector()?,
            preview: compile_preview_inspector()?,
        });
    }
    if examples.is_some()
        || std::env::var_os("FRET_REGISTRIES_DIR").is_some()
        || std::env::var_os("FRET_NO_TEST_CACHE").is_some()
    {
        return compile_editor_sources(&source);
    }
    cached_editor_sources(source)
}

fn cached_editor_sources(source: String) -> Result<EditorSources> {
    // Only the default registry snapshot is immutable. Recheck the on-disk entry on every load.
    static DEFAULT: Mutex<Option<(String, EditorSources)>> = Mutex::new(None);
    let mut cache = DEFAULT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((original, compiled)) = cache.as_ref() {
        if original == &source {
            return Ok(compiled.clone());
        }
        drop(cache);
        return compile_editor_sources(&source);
    }
    let compiled = compile_editor_sources(&source)?;
    *cache = Some((source, compiled.clone()));
    Ok(compiled)
}

fn editor_fonts(interactive: bool) -> TextLayoutCache {
    #[cfg(feature = "system-fonts")]
    let mut text = if interactive {
        TextLayoutCache::with_system_fonts()
    } else {
        TextLayoutCache::new()
    };
    #[cfg(not(feature = "system-fonts"))]
    let mut text = {
        let _ = interactive;
        TextLayoutCache::new()
    };
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    text
}

fn mount_surface(
    blueprint: UiBlueprint,
    template: &str,
    mut store: DataStore,
    text: &mut TextLayoutCache,
) -> Result<(Box<HostedSurface>, MountedBundle)> {
    let mut tree = UiTree::new();
    let tags = [CONTROL_TAGS, &[fret_grid::DATA_GRID_TAG]].concat();
    let mut mount = blueprint.compile(&tags)?.mount(
        &mut tree,
        &mut store,
        template,
        MountOptions::default().with(|options| options.track_changes = true),
    )?;
    let mut ui = Box::new(HostedSurface::new(
        tree,
        store,
        Default::default(),
        mount.root(),
    ));
    ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
    ui.flush_with_mount_deltas(text, [&mut mount], |_, _, _, _| {})?;
    Ok((ui, mount))
}

fn color_trigger(ui: &HostedSurface) -> Result<NodeId> {
    let picker = find(ui, "color-picker")?;
    let control = ui
        .controls
        .control(picker)
        .and_then(|id| ui.controls.state(id));
    control
        .and_then(|state| state.part(fret_base::PartId("trigger")))
        .ok_or_else(|| "Missing picker trigger".into())
}

fn find(ui: &HostedSurface, key: &str) -> Result<NodeId> {
    let mut nodes = vec![ui.root];
    while let Some(node) = nodes.pop() {
        if ui.tree.key(node) == Some(key) {
            return Ok(node);
        }
        nodes.extend_from_slice(ui.tree.children(node));
    }
    Err(format!("editor blueprint is missing `{key}`").into())
}

fn set_value(store: &mut DataStore, name: &str, value: UiValue) {
    let path = store.path(name);
    let _ = store.set(path, value);
}

fn get_str<'a>(store: &'a DataStore, name: &str) -> Option<&'a str> {
    store.get(store.find_path(name)?)?.as_str()
}

fn set_label(store: &mut DataStore, name: &str, text: impl AsRef<str>) {
    let path = store.path(name);
    let text = text.as_ref();
    if store.get(path).and_then(UiValue::as_str) != Some(text) {
        let _ = store.set(path, UiValue::Str(text.into()));
    }
}

fn output_color(mount: &MountedBundle, name: &str) -> Result<Color> {
    let [red, green, blue, alpha] = mount
        .named_output(name)
        .and_then(UiValue::as_vec4)
        .ok_or_else(|| format!("editor blueprint is missing color `{name}`"))?;
    if alpha == 0.0 {
        Ok(Color::TRANSPARENT)
    } else {
        Ok(Color::from_linear(
            red / alpha,
            green / alpha,
            blue / alpha,
            alpha,
        ))
    }
}

fn screen([width, height]: [u32; 2]) -> UiSurface {
    UiSurface::ScreenOverlay {
        width: width as f32,
        height: height as f32,
        scale_factor: 1.0,
    }
}

fn frame_input(root: NodeId, size: [u32; 2]) -> SurfaceFrameInput {
    let surface = screen(size);
    SurfaceFrameInput::new(
        root,
        ViewportMetrics::new(surface.logical_size().into()),
        1.0,
        0.0,
    )
    .for_surface(surface)
}

fn config(title: &str, [width, height]: [u32; 2]) -> HostConfig {
    HostConfig::new(title.to_owned(), width, height)
}

fn toggle_floating(id: SurfaceId, floating: bool) -> HostCommand {
    if floating {
        HostCommand::DockPane(id)
    } else {
        HostCommand::FloatPane(id)
    }
}

fn floating_action_label(floating: bool) -> &'static str {
    if floating { "Dock Back" } else { "Float Pane" }
}

fn close_popup_and_dock() -> [HostCommand; 2] {
    [
        HostCommand::ClosePopup(OVERFLOW),
        HostCommand::DockPane(CONSOLE),
    ]
}

pub(super) fn run() -> Result<()> {
    const USAGE: &str = "usage: editor [--without-plugins] [--save-workspace <path>] [--dump-workbench <dir> | --restore-workspace <path> | --smoke | --smoke-drag | --headless [--enforce-budget] [--dump-dir <dir>] [--capture-reel <dir>]]";
    let mut mode = None;
    let mut headless = false;
    let mut enforce = false;
    let mut panel_dump = None;
    let mut dump_dir = None;
    let mut reel_dir = None;
    let mut workspace = None;
    let mut without_plugins = false;
    let mut archive_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--smoke" if mode.is_none() && !headless => mode = Some(SmokeMode::Commands),
            "--smoke-drag" if mode.is_none() && !headless => mode = Some(SmokeMode::Drag),
            "--headless" if mode.is_none() => headless = true,
            "--enforce-budget" if mode.is_none() => enforce = true,
            "--dump-workbench" if mode.is_none() => {
                panel_dump = Some(PathBuf::from(
                    args.next().ok_or("Missing output directory")?,
                ));
                headless = true;
            }
            "--dump-dir" if mode.is_none() => {
                let path = args.next().ok_or("--dump-dir requires a path")?;
                dump_dir = Some(PathBuf::from(path));
                headless = true;
            }
            "--capture-reel" if mode.is_none() => {
                let path = args.next().ok_or("--capture-reel requires a path")?;
                reel_dir = Some(PathBuf::from(path));
                headless = true;
            }
            "--without-plugins" => without_plugins = true,
            "--save-workspace" => {
                archive_path = Some(PathBuf::from(args.next().ok_or("Missing archive path")?))
            }
            "--restore-workspace" if workspace.is_none() => {
                workspace = Some(PathBuf::from(
                    args.next().ok_or("--restore-workspace requires a path")?,
                ));
            }
            _ => return Err(USAGE.into()),
        }
    }
    if (enforce && !headless) || (workspace.is_some() && (headless || mode.is_some())) {
        return Err(USAGE.into());
    }
    if let Some(dir) = panel_dump {
        return headless::capture_workbench(&dir, without_plugins);
    }
    if let Some(dir) = reel_dir {
        return headless::capture_reel(&dir);
    }
    if headless {
        return headless::run(enforce, dump_dir);
    }
    let mut text = editor_fonts(true);
    let (mut editor, mut primary, mut console, preview) = Editor::new(&mut text)?;
    if !without_plugins {
        plugins::register(&mut editor.workspace.panels)?;
    }
    let snapshot = workspace.map(std::fs::read).transpose()?;
    let mut layout = Box::new(docking::DockWorkspace::open(
        snapshot.as_deref(),
        &editor.workspace.panels,
    )?);
    let panels = layout.mount(&mut editor.workspace, &mut primary, &mut text)?;
    let popup_fallback =
        (mode == Some(SmokeMode::Commands)).then(|| smoke_popup_content(&mut console.tree));
    let console_root = console.root;
    let mut host = AppHost::new(config("Fret Editor", SIZE), primary)
        .with_text_cache(text)
        .with_tab(CONSOLE, console, KeepLifecycle::Keep)
        .with_tab(PREVIEW, preview, KeepLifecycle::Keep);
    for (id, ui) in panels {
        host = host.with_tab(id, ui, KeepLifecycle::Keep);
    }
    let (host, items) = layout.install(host, &editor.workspace.panels)?;
    if let Some(path) = archive_path {
        editor.enable_autosave(path, layout.dock.durable_version());
    }
    editor.layout = Some(layout);
    editor.dock_items = Some(items);
    let smoke = mode.map(|mode| SmokeRun::new(mode, console_root, popup_fallback));
    editor.smoke = smoke.clone();
    #[cfg(target_os = "macos")]
    let host = {
        let mut session = host.into_session()?;
        // Keep the projection prepared by the editor's first frame.
        let mut services = std::mem::take(&mut *editor.workspace.studio.services);
        services.menu().set_provider(
            session
                .macos_menu_provider(PRIMARY)
                .with_popup_surface(SCENE),
        );
        session.with_platform_services(services)
    };
    let host_result = host.run(*editor);
    if let Some(error) = smoke.as_ref().and_then(|smoke| smoke.timer_error.take()) {
        return Err(error.into());
    }
    host_result?;
    if let Some(smoke) = smoke {
        let step = smoke.step.get();
        if step != Smoke::Complete {
            return Err(format!("native editor smoke stopped at {step:?}").into());
        }
        println!(
            "{}",
            match smoke.mode {
                SmokeMode::Commands => "EDITOR_NATIVE_SMOKE_OK",
                SmokeMode::Drag => "EDITOR_NATIVE_DRAG_SMOKE_OK",
            }
        );
    }
    Ok(())
}
