use std::{iter::successors, sync::Arc};

use fret_base::{ControlKind, ControlState, PartId, fuzzy_match};
use fret_core::{
    ActionId, CommandAvailability, CommandDescriptor, NodeId, PseudoState, SeatId, UiAction,
    UiValue,
    behaviors::{Animation, AnimationFill, KeyframeTrack, MotionProperty},
};
use fret_host::session::HostedSurface;

use super::{find, get_str, set_label, set_value};

use super::{
    ClipboardService, HostCommand, Result, SurfaceId, Workspace,
    panels::{CommandContext, Focus, PanelCommand},
};
use std::{collections::BTreeMap, sync::RwLock};

pub(super) type Callback = fn(
    &mut Workspace,
    &mut HostedSurface,
    UiAction,
    &mut ClipboardService,
    &mut Vec<HostCommand>,
) -> Result<()>;

#[derive(Clone, Copy)]
pub(super) enum Execution {
    Core(Callback),
    Plugin(SurfaceId, &'static str),
}

struct Entry {
    category: &'static str,
    execution: Execution,
    shortcut: Option<fret_core::KeyChord>,
}

pub(super) struct CommandRegistry {
    entries: BTreeMap<u32, Entry>,
    context: Arc<RwLock<CommandContext>>,
    pub revision: u64,
}

impl CommandRegistry {
    pub fn new(document: fret_inspector::DocumentId) -> Self {
        Self {
            entries: BTreeMap::new(),
            context: Arc::new(RwLock::new(CommandContext {
                surface: super::SCENE,
                instance: None,
                seat: SeatId::PRIMARY,
                targets: Default::default(),
                focus: Focus::Scene,
                document,
            })),
            revision: 0,
        }
    }

    pub fn focus_reader(&self) -> Arc<RwLock<CommandContext>> {
        Arc::clone(&self.context)
    }

    pub fn context(&self) -> CommandContext {
        self.context.read().unwrap().clone()
    }

    pub fn focus(&mut self, context: CommandContext) {
        let mut current = self.context.write().unwrap();
        if *current != context {
            *current = context;
            self.revision += 1;
        }
    }

    pub fn invalidate(&mut self) {
        self.revision += 1;
    }

    pub fn execution(&self, action: ActionId) -> Option<Execution> {
        self.entries.get(&action.0).map(|entry| entry.execution)
    }

    pub fn register(
        &mut self,
        ui: &mut HostedSurface,
        descriptor: CommandDescriptor,
        category: &'static str,
        execution: Execution,
    ) -> Result<()> {
        let id = descriptor.action;
        if ui.tree.commands().get(id).is_some() || self.entries.contains_key(&id.0) {
            return Err("Duplicate workbench command".into());
        }
        self.entries.insert(
            id.0,
            Entry {
                category,
                execution,
                shortcut: None,
            },
        );
        ui.tree.commands_mut().register(descriptor);
        self.revision += 1;
        Ok(())
    }

    pub fn register_panel(
        &mut self,
        ui: &mut HostedSurface,
        surface: SurfaceId,
        command: &PanelCommand,
        name: &str,
    ) -> Result<()> {
        let id = ui.store.action_interner_mut().intern(name);
        let context = Arc::clone(&self.context);
        let available = command.available;
        let descriptor = CommandDescriptor::new(id, command.label)
            .with_availability(move |_, _, _| available(context.read().unwrap().clone(), surface));
        self.register(
            ui,
            descriptor,
            command.category,
            Execution::Plugin(surface, command.id),
        )?;
        if let Some(shortcut) = &command.shortcut {
            self.entries.get_mut(&id.0).unwrap().shortcut = Some(shortcut.clone());
        }
        self.rebind(ui);
        Ok(())
    }

    fn rebind(&self, ui: &mut HostedSurface) {
        let shortcuts = self.entries.iter().filter_map(|(&id, entry)| {
            Some(fret_core::KeyBinding::new(
                entry.shortcut.clone()?,
                ActionId(id),
            ))
        });
        install_shortcuts(ui, shortcuts);
    }

    pub fn unregister(&mut self, ui: &mut HostedSurface, surface: SurfaceId) {
        self.entries.retain(|&action, entry| {
            if matches!(entry.execution, Execution::Plugin(owner, _) if owner == surface) {
                ui.tree.commands_mut().remap(ActionId(action), None);
                ui.tree.commands_mut().remove(ActionId(action));
                false
            } else {
                true
            }
        });
        self.revision += 1;
        self.rebind(ui);
        refresh(ui, self);
    }
}

pub(super) fn install_shortcuts(
    ui: &mut HostedSurface,
    extra: impl IntoIterator<Item = fret_core::KeyBinding>,
) {
    use fret_core::{KeyBinding, KeyChord, KeyCode, KeyStroke, Modifiers, ShortcutStroke};
    let mut bindings = Vec::new();
    for (name, key, shift, label) in [
        (OPEN, "p", true, "Open command palette"),
        ("editor.undo", "z", false, "Undo"),
        ("editor.redo", "y", false, "Redo"),
        ("editor.redo", "z", true, "Redo"),
        ("editor.mark_saved", "s", false, "Mark saved"),
        ("editor.visual_inspector", "", false, "Visual inspector"),
    ] {
        let id = ui.store.action_interner_mut().intern(name);
        if ui.tree.commands().get(id).is_none() {
            ui.tree
                .commands_mut()
                .register(CommandDescriptor::new(id, label));
        }
        let stroke = KeyStroke::logical(
            if key.is_empty() {
                KeyCode::Function(12)
            } else {
                KeyCode::Character(key.into())
            },
            Modifiers {
                shift,
                ..Default::default()
            },
        );
        let mut binding = KeyBinding::new(
            KeyChord::single(ShortcutStroke {
                primary: !key.is_empty(),
                stroke,
            }),
            id,
        );
        binding.allow_in_text_input = name == OPEN;
        bindings.push(binding);
    }
    bindings.extend(extra);
    // This example owns the surface's host bindings. The authored root mount
    // republishes its own shortcuts on flush, so leave that map independent.
    ui.tree.keymap_mut().clear();
    for binding in bindings {
        ui.tree.keymap_mut().bind(binding);
    }
}

pub(super) const OPEN: &str = "editor.palette_open";

pub(super) fn control(ui: &HostedSurface) -> Option<&ControlState> {
    let trigger = find(ui, "palette-open").ok()?;
    successors(ui.tree.parent(trigger), |&node| ui.tree.parent(node))
        .filter_map(|node| {
            ui.controls
                .control(node)
                .and_then(|id| ui.controls.state(id))
        })
        .find(|state| state.spec().kind == ControlKind::CommandPalette)
}

pub(super) fn panel(ui: &HostedSurface) -> Option<NodeId> {
    control(ui)?.part(PartId("content"))
}

pub(super) fn is_open(ui: &HostedSurface, panel: NodeId) -> bool {
    ui.tree.layers().contains(panel) && !ui.tree.pseudo_state(panel).contains(PseudoState::EXITING)
}

// The registry caps the results viewport independently of the current row density.
// Resolve the cap after the skin flush so a theme change also snaps to whole rows.
pub(super) fn fit_results(
    tree: &mut fret_core::UiTree,
    results: NodeId,
    scale: f32,
) -> std::result::Result<(), fret_core::TreeError> {
    use fret_core::layout::{AxisSizing, Length};
    let Some(AxisSizing::BoundedFit { min, .. }) = tree.style(results).and_then(|s| s.h) else {
        return Ok(());
    };
    let Some(panel) = tree.parent(results) else {
        return Ok(());
    };
    let Some(surface) = tree.layer_surface(panel) else {
        return Ok(());
    };
    let (Some(view), Some(list), Some(popup)) = (
        tree.visual_bounds(surface),
        tree.visual_bounds(results),
        tree.visual_bounds(panel),
    ) else {
        return Ok(());
    };
    // The authored maximum is independent of previous snaps. Reserve the popup's bottom inset.
    let bottom = (popup.y + popup.height - list.y - list.height).max(0.0);
    let cap = (176.0 * scale).min((view.y + view.height - list.y - bottom).max(0.0));
    let mut origin = None;
    let mut snapped = cap;
    for &child in tree.children(results) {
        let Some(row) = tree.bounds(child).filter(|r| r.height > 0.0) else {
            continue;
        };
        let extent = row.y - *origin.get_or_insert(row.y) + row.height;
        if extent > cap + 0.01 {
            break;
        }
        snapped = extent;
    }
    let sizing = Some(AxisSizing::BoundedFit {
        min,
        max: Some(Length::Px(snapped)),
    });
    if tree.style(results).is_some_and(|s| s.h != sizing) {
        tree.node_mut(results)?.edit_style(|s| s.h = sizing)?;
    }
    Ok(())
}

pub(super) fn register(ui: &mut HostedSurface) {
    let action = ui.store.action_interner_mut().intern(OPEN);
    ui.tree
        .commands_mut()
        .register(CommandDescriptor::new(action, "Open command palette"));
    install_shortcuts(ui, []);
    if let Some(panel) = panel(ui)
        && let Ok(fade) = KeyframeTrack::new(
            MotionProperty::Opacity,
            vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
        )
    {
        ui.tree.set_exit_animation(
            panel,
            Some(Arc::new(Animation {
                duration: 0.12,
                fill: AnimationFill::Forwards,
                tracks: vec![fade],
                ..Animation::default()
            })),
        );
    }
}

pub(super) fn seed(store: &mut fret_data::DataStore) {
    set_value(store, "editor.palette_open", false.into());
    set_value(
        store,
        "editor.palette_rows",
        UiValue::List(Default::default()),
    );
    set_label(store, "editor.palette_query", "");
}

pub(super) fn refresh(ui: &mut HostedSurface, registry: &CommandRegistry) {
    let Some(panel) = panel(ui) else {
        return;
    };
    let ctx = registry.context();
    let seat = ctx.seat;
    let open = is_open(ui, panel);
    let Some(context) = open
        .then(|| ui.tree.layer_command_context(panel, seat).cloned())
        .flatten()
        .or_else(|| {
            ui.tree
                .capture_command_context(
                    ui.root,
                    seat,
                    if ctx.surface == super::SCENE {
                        ui.tree.focused_for_seat(seat)
                    } else {
                        Some(ui.root)
                    },
                )
                .map(Arc::new)
        })
    else {
        return;
    };
    let query = get_str(&ui.store, "editor.palette_query").unwrap_or_default();
    let mut matches: Vec<_> = ui
        .tree
        .commands()
        .iter()
        .filter_map(|command| {
            let id = ui.store.action_interner().resolve(command.action)?;
            if id == OPEN {
                return None;
            }
            let matched = fuzzy_match(command.label.as_str(), query.trim())?;
            let available = if open {
                ui.tree
                    .evaluate_overlay_command(panel, command.action, &context, None)
            } else {
                ui.tree.evaluate_command(command.action, &context, None)
            };
            if available == CommandAvailability::Hidden {
                return None;
            }
            Some((
                matched.score,
                command.action,
                command.label.as_str(),
                available,
            ))
        })
        .collect();
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(b.2)));
    let mut details = Vec::with_capacity(matches.len());
    let rows = matches
        .into_iter()
        .map(|(_, id, label, availability)| {
            let enabled = availability == CommandAvailability::Enabled;
            let reason = match availability {
                CommandAvailability::Disabled {
                    reason: Some(reason),
                } => reason.as_str().into(),
                _ => UiValue::Null,
            };
            let entry = registry.entries.get(&id.0);
            let category = entry.map_or("Workbench", |entry| entry.category);
            let shortcut = ui
                .tree
                .effective_command_shortcut(id, &context)
                .or_else(|| entry.and_then(|entry| entry.shortcut.as_ref()))
                .map_or(UiValue::Null, |chord| {
                    chord.label(ui.tree.shortcut_platform()).as_str().into()
                });
            let mut fields: std::collections::BTreeMap<_, _> = [
                ("id".into(), u64::from(id.0).into()),
                ("label".into(), label.into()),
                ("disabled".into(), (!enabled).into()),
                ("shortcut".into(), shortcut),
            ]
            .into_iter()
            .collect();
            // Studio's CommandItem is a closed record. Keep the full projection for
            // command inspection, and show the reason in the inactive shortcut slot.
            let mut detail = fields.clone();
            detail.insert("category".into(), category.into());
            detail.insert("reason".into(), reason.clone());
            details.push(UiValue::Object(Arc::new(detail)));
            if reason != UiValue::Null {
                fields.insert("shortcut".into(), reason);
            }
            UiValue::Object(Arc::new(fields))
        })
        .collect();
    set_value(
        &mut ui.store,
        "editor.palette_commands",
        UiValue::List(details.into()),
    );
    set_value(&mut ui.store, "editor.palette_rows", UiValue::List(rows));
}

pub(super) fn open_from_panel(ui: &mut HostedSurface, registry: &CommandRegistry) {
    let seat = registry.context().seat;
    if let Some(panel) = panel(ui)
        && let Some(ctx) = ui
            .tree
            .capture_command_context(ui.root, seat, Some(ui.root))
    {
        let _ = ui.tree.set_next_layer_command_context(panel, Arc::new(ctx));
        set_label(&mut ui.store, "editor.palette_query", "");
        refresh(ui, registry);
        set_value(&mut ui.store, "editor.palette_open", true.into());
    }
}

pub(super) fn handle(
    ui: &mut HostedSurface,
    action: &UiAction,
    registry: &CommandRegistry,
) -> bool {
    let UiAction::Trigger {
        action,
        payload,
        source_kind,
        seat,
        command_context,
        ..
    } = action
    else {
        return false;
    };
    let Some(name) = ui.store.action_interner().resolve(*action) else {
        return false;
    };
    if !matches!(
        name,
        OPEN | "editor.palette_close" | "editor.palette_select" | "editor.palette_submit"
    ) {
        return false;
    }
    let Some(panel) = panel(ui) else {
        return false;
    };
    match name {
        OPEN => {
            if !is_open(ui, panel) {
                if let Some(context) = command_context.clone().or_else(|| {
                    ui.tree
                        .capture_command_context(ui.root, *seat, ui.tree.focused_for_seat(*seat))
                        .map(Arc::new)
                }) {
                    let _ = ui.tree.set_next_layer_command_context(panel, context);
                }
                set_label(&mut ui.store, "editor.palette_query", "");
                refresh(ui, registry);
                set_value(&mut ui.store, "editor.palette_open", true.into());
            }
        }
        "editor.palette_close" => set_value(&mut ui.store, "editor.palette_open", false.into()),
        "editor.palette_select" | "editor.palette_submit" => {
            let first_enabled = || {
                let rows = ui
                    .store
                    .get(ui.store.find_path("editor.palette_rows")?)?
                    .as_list()?;
                rows.iter().filter_map(UiValue::as_object).find_map(|row| {
                    (row.get("disabled")?.as_bool() == Some(false))
                        .then(|| row.get("id")?.as_u64())
                        .flatten()
                })
            };
            let id = payload
                .as_ref()
                .and_then(UiValue::as_u64)
                .or_else(first_enabled)
                .and_then(|key| u32::try_from(key).ok())
                .map(ActionId);
            if *seat != registry.context().seat {
                return true;
            }
            let context = ui.tree.layer_command_context(panel, *seat).cloned();
            if let Some((id, context)) = id.zip(context)
                && ui
                    .tree
                    .execute_overlay_command(panel, id, &context, None, *source_kind)
            {
                set_value(&mut ui.store, "editor.palette_open", false.into());
            }
        }
        _ => return false,
    }
    true
}
