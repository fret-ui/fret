use std::{
    borrow::Cow,
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use slotmap::SparseSecondaryMap;
use smol_str::SmolStr;

mod context;
mod menu;

pub use menu::{
    MenuEntryKind, MenuNode, MenuPlacement, MenuRegistry, MenuSurfaceId, MenuSurfaceKind,
    ProjectedMenu, ProjectedMenuItem,
};

pub use context::{
    CommandContext, CommandRoute, ContextDomain, ContextFallback, ContextKey, ContextLookup,
    ContextOrigin, ContextSlotValue, FallbackLayerId,
};
use context::{ContextSlots, InstalledFallback, ScopeState};

use super::keymap::{HostBinding, KeyContextId, ShortcutScratch};
use super::{
    ActionId, ChangeSource, ContextTag, KeyBinding, KeyChord, SeatId, SurfaceOrigin, UiAction,
};
use crate::{NodeId, UiTree, UiValue, behaviors::FocusCause};

/// Result of checking a command against the route and resolved invocation arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandAvailability {
    /// The invocation is eligible to execute.
    Enabled,
    /// The command can be presented but its invocation is blocked.
    Disabled {
        /// Optional explanation for a host command surface to present.
        reason: Option<SmolStr>,
    },
    /// The command is unavailable for presentation or invocation in this context.
    Hidden,
}

/// Undo metadata for the host that settles a command's action.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UndoPolicy {
    /// Skip recording an undo entry for this command.
    #[default]
    None,
    /// Record a separate undo entry on successful settlement.
    Push,
    /// Group consecutive compatible settlements within a time window.
    Grouped {
        /// Host grouping key shared by commands that can coalesce.
        key: SmolStr,
        /// Grouping window in milliseconds.
        window_ms: u32,
    },
}

type Availability =
    dyn Fn(&UiTree, &CommandContext, Option<&UiValue>) -> CommandAvailability + Send + Sync;
type Checked = dyn Fn(&UiTree, &CommandContext, Option<&UiValue>) -> bool + Send + Sync;
type Arguments = dyn Fn(&UiTree, &CommandContext) -> Option<UiValue> + Send + Sync;
type ContextValidator = dyn Fn(&UiTree, &CommandContext) -> Result<(), SmolStr> + Send + Sync;

#[derive(Clone, Copy)]
pub(super) enum InvocationArgs<'args> {
    Explicit(Option<&'args UiValue>),
    Resolved(Option<&'args UiValue>),
}

/// A host command identified by the same action ID used in the UI action queue.
#[derive(Clone)]
pub struct CommandDescriptor {
    /// Action queued on successful execution and used as the registry key.
    pub action: ActionId,
    /// Display label for command surfaces.
    pub label: SmolStr,
    /// Fallback arguments when neither the invocation nor the resolver supplies them.
    pub default_args: Option<UiValue>,
    /// Undo metadata delivered to the action consumer.
    pub undo_policy: UndoPolicy,
    icon: Option<SmolStr>,
    category: Option<SmolStr>,
    shortcut_hint: Option<SmolStr>,
    checked: Option<Arc<Checked>>,
    availability: Option<Arc<Availability>>,
    resolve_args: Option<Arc<Arguments>>,
}

impl fmt::Debug for CommandDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandDescriptor")
            .field("action", &self.action)
            .field("label", &self.label)
            .field("icon", &self.icon)
            .field("category", &self.category)
            .field("default_args", &self.default_args)
            .field("undo_policy", &self.undo_policy)
            .finish_non_exhaustive()
    }
}

impl CommandDescriptor {
    /// Creates an enabled command with no argument resolver, default arguments, or undo entry.
    pub fn new(action: ActionId, label: impl Into<SmolStr>) -> Self {
        Self {
            action,
            label: label.into(),
            default_args: None,
            undo_policy: UndoPolicy::None,
            icon: None,
            category: None,
            shortcut_hint: None,
            checked: None,
            availability: None,
            resolve_args: None,
        }
    }

    /// Documents a controller-owned shortcut without registering another input route.
    pub fn with_shortcut_hint(mut self, hint: impl Into<SmolStr>) -> Self {
        self.shortcut_hint = Some(hint.into());
        self
    }

    /// Controller-owned display hint, independent of host bindings and remaps.
    pub fn shortcut_hint(&self) -> Option<&str> {
        self.shortcut_hint.as_deref()
    }

    /// Sets the icon key used by command surfaces.
    pub fn with_icon(mut self, icon: impl Into<SmolStr>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Icon key for the host's icon registry.
    pub fn icon(&self) -> Option<&str> {
        self.icon.as_deref()
    }

    /// Sets the display category for menus and palettes.
    pub fn with_category(mut self, category: impl Into<SmolStr>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// Optional display category.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// Computes checked state from the same resolved arguments as availability.
    pub fn with_checked(
        mut self,
        checked: impl Fn(&UiTree, &CommandContext, Option<&UiValue>) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.checked = Some(Arc::new(checked));
        self
    }

    /// Evaluates the command against its opening context and the arguments it will receive.
    pub fn with_enablement(
        self,
        enabled: impl Fn(&UiTree, &CommandContext, Option<&UiValue>) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.with_availability(move |tree, context, args| {
            if enabled(tree, context, args) {
                CommandAvailability::Enabled
            } else {
                CommandAvailability::Disabled { reason: None }
            }
        })
    }

    /// Supplies the availability check run after validating context and resolving arguments.
    pub fn with_availability(
        mut self,
        evaluate: impl Fn(&UiTree, &CommandContext, Option<&UiValue>) -> CommandAvailability
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.availability = Some(Arc::new(evaluate));
        self
    }

    /// Sets the undo metadata carried with successful invocations.
    pub fn with_undo_policy(mut self, undo_policy: UndoPolicy) -> Self {
        self.undo_policy = undo_policy;
        self
    }

    /// Supplies context-dependent arguments when the caller or shortcut has no explicit value.
    pub fn with_argument_resolver(
        mut self,
        resolve: impl Fn(&UiTree, &CommandContext) -> Option<UiValue> + Send + Sync + 'static,
    ) -> Self {
        self.resolve_args = Some(Arc::new(resolve));
        self
    }

    fn arguments<'a>(
        &'a self,
        tree: &UiTree,
        context: &CommandContext,
        explicit: Option<&'a UiValue>,
    ) -> Option<Cow<'a, UiValue>> {
        explicit
            .map(Cow::Borrowed)
            .or_else(|| {
                self.resolve_args
                    .as_ref()
                    .and_then(|resolve| resolve(tree, context))
                    .map(Cow::Owned)
            })
            .or_else(|| self.default_args.as_ref().map(Cow::Borrowed))
    }

    fn evaluate(
        &self,
        tree: &UiTree,
        context: &CommandContext,
        args: Option<&UiValue>,
    ) -> CommandAvailability {
        self.availability
            .as_ref()
            .map_or(CommandAvailability::Enabled, |evaluate| {
                evaluate(tree, context, args)
            })
    }
}

/// Reusable output and working storage for batch command projection.
/// Keep one per command surface to reuse candidate and formatted label capacity.
#[derive(Debug, Default)]
pub struct CommandProjectionBuffers {
    rows: Vec<CommandProjection>,
    arguments: Vec<Option<UiValue>>,
    shortcuts: ShortcutScratch,
}

/// Owned snapshot for a menu, toolbar or palette. Execution still rechecks eligibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandProjection {
    action: ActionId,
    label: SmolStr,
    icon: Option<SmolStr>,
    category: Option<SmolStr>,
    shortcut: String,
    usable: bool,
    hint: Option<SmolStr>,
    availability: CommandAvailability,
    checked: Option<bool>,
}

impl CommandProjection {
    /// Registered action identity.
    pub fn action(&self) -> ActionId {
        self.action
    }
    /// Display label.
    pub fn label(&self) -> &str {
        &self.label
    }
    /// Icon registry key.
    pub fn icon(&self) -> Option<&str> {
        self.icon.as_deref()
    }
    /// Display category.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }
    /// Highest-priority usable shortcut formatted for the tree's platform.
    pub fn shortcut(&self) -> Option<&str> {
        self.usable.then_some(self.shortcut.as_str())
    }
    /// Display label including remaps even when disabled. Falls back to the controller hint.
    /// Use [Self::shortcut] to check whether a binding wins on this route.
    pub fn declared_shortcut(&self) -> Option<&str> {
        if self.shortcut.is_empty() {
            self.hint.as_deref()
        } else {
            Some(&self.shortcut)
        }
    }
    /// Eligibility and any disabled reason.
    pub fn availability(&self) -> &CommandAvailability {
        &self.availability
    }
    /// Checked state, absent for ordinary commands or rejected contexts.
    pub fn checked(&self) -> Option<bool> {
        self.checked
    }
}

#[derive(Debug)]
struct RegisteredCommand {
    descriptor: CommandDescriptor,
    shortcut: Option<KeyChord>,
}

/// Shared descriptors and user shortcut overrides for a tree's input and command surfaces.
#[derive(Default)]
pub struct CommandRegistry {
    commands: BTreeMap<u32, RegisteredCommand>,
    pub(super) host_bindings: Vec<HostBinding>,
    context_slots: SparseSecondaryMap<NodeId, ContextSlots>,
    scopes: SparseSecondaryMap<NodeId, ScopeState>,
    fallbacks: Vec<InstalledFallback>,
    fallback_revision: u64,
    context_validator: Option<Arc<ContextValidator>>,
}

impl fmt::Debug for CommandRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CommandRegistry")
            .field("commands", &self.commands)
            .field("host_bindings", &self.host_bindings)
            .field("context_slots", &self.context_slots)
            .field("fallbacks", &self.fallbacks)
            .finish_non_exhaustive()
    }
}

impl CommandRegistry {
    /// Checks host handles and cross-key rules before any command resolves its arguments.
    pub fn set_context_validator(
        &mut self,
        validate: impl Fn(&UiTree, &CommandContext) -> Result<(), SmolStr> + Send + Sync + 'static,
    ) {
        self.context_validator = Some(Arc::new(validate));
    }

    /// Registers a descriptor or replaces the descriptor for an existing action, retaining its remap.
    pub fn register(&mut self, descriptor: CommandDescriptor) {
        match self.commands.entry(descriptor.action.0) {
            Entry::Occupied(mut entry) => entry.get_mut().descriptor = descriptor,
            Entry::Vacant(entry) => {
                // Once routed through a descriptor, a binding requires that descriptor to fire.
                for shortcut in &mut self.host_bindings {
                    if shortcut.binding.action == descriptor.action {
                        shortcut.registered = true;
                    }
                }
                entry.insert(RegisteredCommand {
                    descriptor,
                    shortcut: None,
                });
            }
        }
    }

    /// Removes the descriptor, remap and host bindings. Mounts own their own bindings.
    pub fn remove(&mut self, action: ActionId) -> Option<CommandDescriptor> {
        let removed = self.commands.remove(&action.0)?;
        self.host_bindings
            .retain(|host| host.binding.action != action);
        Some(removed.descriptor)
    }

    /// Looks up the registered descriptor by its action ID.
    pub fn get(&self, action: ActionId) -> Option<&CommandDescriptor> {
        self.commands.get(&action.0).map(|entry| &entry.descriptor)
    }

    /// Iterates descriptors in ascending action ID order.
    pub fn iter(&self) -> impl Iterator<Item = &CommandDescriptor> {
        self.commands.values().map(|entry| &entry.descriptor)
    }

    /// Replaces this command's shortcut in all its bindings, retaining their scope and arguments.
    /// Pass `None` to restore the authored shortcuts.
    pub fn remap(&mut self, action: ActionId, shortcut: Option<KeyChord>) -> bool {
        let Some(entry) = self.commands.get_mut(&action.0) else {
            return false;
        };
        entry.shortcut = shortcut;
        true
    }

    pub(super) fn shortcut(&self, action: ActionId) -> Option<&KeyChord> {
        self.commands.get(&action.0)?.shortcut.as_ref()
    }
}

impl UiTree {
    /// Borrows the command descriptors and shortcut overrides retained by this tree.
    pub fn commands(&self) -> &CommandRegistry {
        &self.input.keymap.commands
    }

    /// Cancels pending key chords before granting mutable access to the registry.
    pub fn commands_mut(&mut self) -> &mut CommandRegistry {
        self.reset_key_chord();
        &mut self.input.keymap.commands
    }

    pub(super) fn validate_command_context(
        &self,
        context: &CommandContext,
    ) -> Result<(), Option<SmolStr>> {
        if !context.is_live(self) {
            return Err(None);
        }
        if !context.domains_match() {
            return Err(Some("command.context-domain-mismatch".into()));
        }
        self.commands()
            .context_validator
            .as_ref()
            .map_or(Ok(()), |validate| validate(self, context).map_err(Some))
    }

    /// Projects a registered command with the same explicit arguments used for execution.
    pub fn project_command(
        &self,
        action: ActionId,
        context: &CommandContext,
        explicit_args: Option<&UiValue>,
    ) -> Option<CommandProjection> {
        self.project_one(None, action, context, explicit_args)
    }

    /// Projects a selection using the same post-close route checks as overlay execution.
    pub fn project_overlay_command(
        &self,
        overlay: NodeId,
        action: ActionId,
        context: &CommandContext,
        explicit_args: Option<&UiValue>,
    ) -> Option<CommandProjection> {
        self.project_one(Some(overlay), action, context, explicit_args)
    }

    fn project_one(
        &self,
        overlay: Option<NodeId>,
        action: ActionId,
        context: &CommandContext,
        explicit: Option<&UiValue>,
    ) -> Option<CommandProjection> {
        let command = self.commands().get(action)?;
        let status = self.projection_context(overlay, context);
        let (mut row, args) = self.project_descriptor(command, context, explicit, &status);
        if status.is_ok() {
            self.project_shortcuts(
                context,
                std::slice::from_mut(&mut row),
                &[args],
                explicit,
                &mut ShortcutScratch::default(),
            );
        }
        Some(row)
    }

    /// Projects all registered commands in action order, including hidden entries.
    pub fn project_commands(&self, context: &CommandContext) -> Vec<CommandProjection> {
        let mut buffers = CommandProjectionBuffers::default();
        self.project_commands_into(context, &mut buffers);
        buffers.rows
    }

    /// Projects all registered commands against the opening context of a closing overlay.
    pub fn project_overlay_commands(
        &self,
        overlay: NodeId,
        context: &CommandContext,
    ) -> Vec<CommandProjection> {
        let mut buffers = CommandProjectionBuffers::default();
        self.project_overlay_commands_into(overlay, context, &mut buffers);
        buffers.rows
    }

    /// Reuses output and scratch storage, validating the route once per batch.
    pub fn project_commands_into<'a>(
        &self,
        context: &CommandContext,
        buffers: &'a mut CommandProjectionBuffers,
    ) -> &'a [CommandProjection] {
        self.project_batch(None, context, buffers)
    }

    /// Reuses output and scratch storage for a menu or palette selection.
    pub fn project_overlay_commands_into<'a>(
        &self,
        overlay: NodeId,
        context: &CommandContext,
        buffers: &'a mut CommandProjectionBuffers,
    ) -> &'a [CommandProjection] {
        self.project_batch(Some(overlay), context, buffers)
    }

    fn project_batch<'a>(
        &self,
        overlay: Option<NodeId>,
        context: &CommandContext,
        buffers: &'a mut CommandProjectionBuffers,
    ) -> &'a [CommandProjection] {
        let status = self.projection_context(overlay, context);
        let CommandProjectionBuffers {
            rows,
            arguments,
            shortcuts,
        } = buffers;
        arguments.clear();
        for (index, command) in self.commands().iter().enumerate() {
            let (mut row, args) = self.project_descriptor(command, context, None, &status);
            arguments.push(args);
            if let Some(previous) = rows.get_mut(index) {
                row.shortcut = std::mem::take(&mut previous.shortcut);
                row.shortcut.clear();
                *previous = row;
            } else {
                rows.push(row);
            }
        }
        rows.truncate(arguments.len());
        if status.is_ok() {
            self.project_shortcuts(context, rows, arguments, None, shortcuts);
        }
        arguments.clear();
        rows
    }

    fn projection_context(
        &self,
        overlay: Option<NodeId>,
        context: &CommandContext,
    ) -> Result<(), Option<SmolStr>> {
        if !self.command_route_allowed(overlay, context, true) {
            return Err(None);
        }
        self.validate_command_context(context)
    }

    fn project_descriptor(
        &self,
        command: &CommandDescriptor,
        context: &CommandContext,
        explicit: Option<&UiValue>,
        status: &Result<(), Option<SmolStr>>,
    ) -> (CommandProjection, Option<UiValue>) {
        let (availability, checked, args) = match status {
            Err(reason) => (
                CommandAvailability::Disabled {
                    reason: reason.clone(),
                },
                None,
                None,
            ),
            Ok(()) => {
                let (availability, args) =
                    self.evaluate_validated(command, context, InvocationArgs::Explicit(explicit));
                let checked = command
                    .checked
                    .as_ref()
                    .map(|check| check(self, context, args.as_deref()));
                (availability, checked, args.map(Cow::into_owned))
            }
        };
        (
            CommandProjection {
                action: command.action,
                label: command.label.clone(),
                icon: command.icon.clone(),
                category: command.category.clone(),
                shortcut: String::new(),
                usable: false,
                hint: command.shortcut_hint.clone(),
                availability,
                checked,
            },
            args,
        )
    }

    fn project_shortcuts(
        &self,
        context: &CommandContext,
        rows: &mut [CommandProjection],
        arguments: &[Option<UiValue>],
        explicit: Option<&UiValue>,
        scratch: &mut ShortcutScratch,
    ) {
        let lookup = |rows: &[CommandProjection], action: ActionId| {
            rows.binary_search_by_key(&action.0, |row| row.action.0)
                .ok()
        };
        let winners =
            self.shortcut_winners(self.shortcut_source(), context, scratch, &mut |binding| {
                let index = lookup(rows, binding.action);
                if let Some(index) = index
                    && binding.args.as_ref() == explicit
                {
                    return (rows[index].availability.clone(), true);
                }
                let (availability, args) = self.binding_invocation(binding, context);
                (
                    availability,
                    index.is_some_and(|i| arguments[i].as_ref() == args.as_deref()),
                )
            });
        let platform = self.shortcut_platform();
        let mut project = |action, chord: &KeyChord, usable| {
            if let Some(index) = lookup(rows, action)
                && rows[index].shortcut.is_empty()
            {
                rows[index].usable = usable;
                super::keys::write_shortcut_label(
                    &mut rows[index].shortcut,
                    chord
                        .strokes()
                        .iter()
                        .map(|stroke| stroke.resolved(platform)),
                    platform,
                );
            }
        };
        for (action, chord) in winners {
            project(action, chord, true);
        }
        // Retain the effective label when available. A declaration is display-only.
        for (action, chord) in self.declared_shortcuts(context, explicit) {
            project(action, chord, false);
        }
    }

    // Callers have already validated the shared context for this lookup.
    pub(super) fn binding_invocation<'a>(
        &'a self,
        binding: &'a KeyBinding,
        context: &CommandContext,
    ) -> (CommandAvailability, Option<Cow<'a, UiValue>>) {
        let args = binding.args.as_ref();
        if let Some(command) = self.commands().get(binding.action) {
            return self.evaluate_validated(command, context, InvocationArgs::Explicit(args));
        }
        let availability = if self.accepts_trigger_payload(context.target, args) {
            CommandAvailability::Enabled
        } else {
            CommandAvailability::Disabled { reason: None }
        };
        (availability, args.map(Cow::Borrowed))
    }

    /// Evaluates a command for the captured route with its resolved arguments.
    pub fn evaluate_command(
        &self,
        action: ActionId,
        context: &CommandContext,
        explicit_args: Option<&UiValue>,
    ) -> CommandAvailability {
        self.preflight_command(
            None,
            action,
            context,
            InvocationArgs::Explicit(explicit_args),
            true,
        )
        .0
    }

    /// Evaluates a menu or palette selection with the same restore checks used to execute it.
    pub fn evaluate_overlay_command(
        &self,
        overlay: NodeId,
        action: ActionId,
        context: &CommandContext,
        explicit_args: Option<&UiValue>,
    ) -> CommandAvailability {
        self.preflight_command(
            Some(overlay),
            action,
            context,
            InvocationArgs::Explicit(explicit_args),
            true,
        )
        .0
    }

    pub(super) fn evaluate_invocation<'args>(
        &'args self,
        action: ActionId,
        context: &CommandContext,
        args: InvocationArgs<'args>,
    ) -> (CommandAvailability, Option<Cow<'args, UiValue>>) {
        let Some(command) = self.commands().get(action) else {
            return (CommandAvailability::Hidden, None);
        };
        if let Err(reason) = self.validate_command_context(context) {
            return (CommandAvailability::Disabled { reason }, None);
        }
        self.evaluate_validated(command, context, args)
    }

    fn evaluate_validated<'args>(
        &'args self,
        command: &'args CommandDescriptor,
        context: &CommandContext,
        args: InvocationArgs<'args>,
    ) -> (CommandAvailability, Option<Cow<'args, UiValue>>) {
        let args = match args {
            InvocationArgs::Explicit(explicit) => command.arguments(self, context, explicit),
            InvocationArgs::Resolved(args) => args.map(Cow::Borrowed),
        };
        if !self.accepts_trigger_payload(context.target, args.as_deref()) {
            return (CommandAvailability::Disabled { reason: None }, args);
        }
        (command.evaluate(self, context, args.as_deref()), args)
    }

    /// Tests whether the command can run with the captured route and supplied arguments.
    pub fn command_enabled(
        &self,
        action: ActionId,
        context: &CommandContext,
        args: Option<&UiValue>,
    ) -> bool {
        self.evaluate_command(action, context, args) == CommandAvailability::Enabled
    }

    /// Executes a registered command and restores the captured focus before queueing its action.
    #[must_use]
    pub fn execute_command(
        &mut self,
        action: ActionId,
        context: &CommandContext,
        args: Option<UiValue>,
        source: ChangeSource,
    ) -> bool {
        self.execute_command_inner(
            None,
            action,
            context,
            InvocationArgs::Explicit(args.as_ref()),
            source,
            true,
        ) == CommandAvailability::Enabled
    }

    /// Executes a selection from an in-tree menu or palette. A disabled command leaves it open.
    #[must_use]
    pub fn execute_overlay_command(
        &mut self,
        overlay: NodeId,
        action: ActionId,
        context: &CommandContext,
        args: Option<UiValue>,
        source: ChangeSource,
    ) -> bool {
        self.execute_command_inner(
            Some(overlay),
            action,
            context,
            InvocationArgs::Explicit(args.as_ref()),
            source,
            true,
        ) == CommandAvailability::Enabled
    }

    /// Queues an overlay selection while the controller waits for accepted visibility.
    #[must_use]
    pub fn queue_overlay_command(
        &mut self,
        overlay: NodeId,
        action: ActionId,
        context: &CommandContext,
        source: ChangeSource,
    ) -> bool {
        let (availability, args) = self.preflight_command(
            Some(overlay),
            action,
            context,
            InvocationArgs::Explicit(None),
            true,
        );
        if availability != CommandAvailability::Enabled {
            return false;
        }
        let payload = args.map(Cow::into_owned);
        self.with_input_origin(context.surface, context.seat, |tree| {
            let (surface, tx) = tree.trigger_origin(context.target);
            tree.try_emit_action(UiAction::Trigger {
                source: context.target,
                action,
                payload,
                source_kind: source,
                seat: context.seat,
                surface,
                tx,
                point: None,
                command_context: Some(Arc::new(context.clone().without_layer_opening())),
            })
        })
    }

    pub(super) fn execute_shortcut_command(
        &mut self,
        action: ActionId,
        context: &CommandContext,
        args: InvocationArgs<'_>,
        source: ChangeSource,
    ) -> CommandAvailability {
        self.execute_command_inner(None, action, context, args, source, false)
    }

    pub(super) fn evaluate_shortcut_command<'args>(
        &'args self,
        action: ActionId,
        context: &CommandContext,
        args: Option<&'args UiValue>,
    ) -> (CommandAvailability, Option<Cow<'args, UiValue>>) {
        self.preflight_command(None, action, context, InvocationArgs::Explicit(args), false)
    }

    fn preflight_command<'args>(
        &'args self,
        overlay: Option<NodeId>,
        action: ActionId,
        context: &CommandContext,
        args: InvocationArgs<'args>,
        restore_focus: bool,
    ) -> (CommandAvailability, Option<Cow<'args, UiValue>>) {
        if self.commands().get(action).is_none() {
            return (CommandAvailability::Hidden, None);
        }
        if !self.command_route_allowed(overlay, context, restore_focus) {
            return (CommandAvailability::Disabled { reason: None }, None);
        }
        self.evaluate_invocation(action, context, args)
    }

    fn command_route_allowed(
        &self,
        overlay: Option<NodeId>,
        context: &CommandContext,
        restore_focus: bool,
    ) -> bool {
        let closing = overlay.map(|root| self.command_overlay_closing(root, context));
        let closing_roots = closing.as_deref().unwrap_or_default();
        let restoring = restore_focus && context.route() != CommandRoute::Hover;
        !(closing.as_ref().is_some_and(|roots| roots.is_empty())
            || !self.can_restore_command_target(context.surface, context.target, closing_roots)
            || restoring
                && (overlay.is_some() || self.focused_for_seat(context.seat) != context.focus())
                && context.focus().is_some_and(|node| {
                    !self.can_restore_command_focus(context.surface, node, closing_roots)
                }))
    }

    fn execute_command_inner(
        &mut self,
        overlay: Option<NodeId>,
        action: ActionId,
        context: &CommandContext,
        args: InvocationArgs<'_>,
        source: ChangeSource,
        restore_focus: bool,
    ) -> CommandAvailability {
        let (availability, args) =
            self.preflight_command(overlay, action, context, args, restore_focus);
        if availability != CommandAvailability::Enabled {
            return availability;
        }
        let payload = args.map(Cow::into_owned);
        self.with_input_origin(context.surface, context.seat, |tree| {
            let (surface, tx) = tree.trigger_origin(context.target);
            if let Some(overlay) = overlay {
                let closing_root = tree.layers().menu_group(overlay).unwrap_or(overlay);
                let _ = tree.retire_layer(closing_root);
            }
            if restore_focus
                && context.route() != CommandRoute::Hover
                && tree.focused_for_seat(context.seat) != context.focus()
            {
                tree.focus_in(
                    context.surface,
                    context.seat,
                    context.focus(),
                    FocusCause::Restored,
                );
            }
            tree.input.actions.push(UiAction::Trigger {
                source: context.target,
                action,
                payload,
                source_kind: source,
                seat: context.seat,
                surface,
                tx,
                point: None,
                command_context: Some(Arc::new(context.clone().without_layer_opening())),
            });
        });
        CommandAvailability::Enabled
    }
}

#[cfg(test)]
mod shortcut_projection_tests {
    use super::*;
    use crate::{KeyCode, KeyStroke, NodeKind, NodeStyle, ShortcutStroke};

    #[test]
    fn disabled_labels_follow_remaps_without_adding_an_input_route() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let action = ActionId(1);
        tree.commands_mut().register(
            CommandDescriptor::new(action, "Rename")
                .with_shortcut_hint("F2")
                .with_enablement(|_, _, _| false),
        );
        let context = tree
            .capture_command_context(root, SeatId::PRIMARY, None)
            .unwrap();
        let chord = |number| {
            KeyChord::single(ShortcutStroke {
                primary: false,
                stroke: KeyStroke::logical(KeyCode::Function(number), Default::default()),
            })
        };
        let check = |tree: &UiTree, expected: &str| {
            let row = tree.project_command(action, &context, None).unwrap();
            assert_eq!(row.declared_shortcut(), Some(expected));
            assert_eq!(row.shortcut(), None);
            assert!(tree.effective_command_shortcut(action, &context).is_none());
        };
        check(&tree, "F2");
        let token = tree
            .keymap_mut()
            .bind_tracked(KeyBinding::new(chord(3), action));
        check(&tree, "F3");
        assert!(tree.commands_mut().remap(action, Some(chord(4))));
        check(&tree, "F4");
        assert!(tree.keymap_mut().unbind(token));
        check(&tree, "F2");
    }
}
