//! Seat-local action dispatch and prompt projection for the retained HUD stack.

use fret_core::{
    ActionId, ActiveInputDevice, InputEvent, KeyCode, KeyStroke, NodeId, OccupantId, SeatId, UiTree,
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{ActivatableStack, InputMode, PromptDevice, StackError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionTrigger {
    Keyboard(KeyStroke),
    Gamepad(KeyCode),
}

impl ActionTrigger {
    fn device(&self) -> ActiveInputDevice {
        match self {
            Self::Keyboard(_) => ActiveInputDevice::Keyboard,
            Self::Gamepad(_) => ActiveInputDevice::Gamepad,
        }
    }

    fn matches(&self, event: &Self) -> bool {
        match (self, event) {
            (Self::Keyboard(binding), Self::Keyboard(stroke)) => binding.matches_event(stroke),
            (Self::Gamepad(binding), Self::Gamepad(button)) => binding == button,
            _ => false,
        }
    }

    fn reserved_for_editor(&self, tree: &UiTree, seat: SeatId) -> bool {
        let Self::Keyboard(stroke) = self else {
            return false;
        };
        let Some(editor) = tree
            .focused_for_seat(seat)
            .filter(|&id| tree.is_text_editing(id))
        else {
            return false;
        };
        tree.text_commit_is_ime(editor)
            || (!stroke.modifiers.shortcut()
                && !matches!(
                    stroke.key,
                    KeyCode::Function(_)
                        | KeyCode::PrintScreen
                        | KeyCode::MediaPlayPause
                        | KeyCode::MediaStop
                        | KeyCode::MediaNext
                        | KeyCode::MediaPrev
                        | KeyCode::VolumeUp
                        | KeyCode::VolumeDown
                        | KeyCode::VolumeMute
                ))
    }
}

/// How an unmatched press reaches the next lower layer. UI-only routes always stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPropagation {
    ConsumeLayer,
    FallthroughToLower,
}

/// By default Core's modal, focus-trapping and shortcut boundaries contain actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayerActionPolicy {
    propagation: Option<ActionPropagation>,
}

impl LayerActionPolicy {
    pub const fn new(propagation: ActionPropagation) -> Self {
        Self {
            propagation: Some(propagation),
        }
    }

    pub fn propagation(self) -> Option<ActionPropagation> {
        self.propagation
    }

    fn blocks(self, tree: &UiTree, layer: NodeId, mode: InputMode) -> bool {
        mode == InputMode::UiOnly
            || match self.propagation {
                Some(ActionPropagation::ConsumeLayer) => true,
                Some(ActionPropagation::FallthroughToLower) => false,
                None => tree
                    .scope_tree()
                    .presentation_scope(layer)
                    .is_some_and(|scope| scope.policy.shortcut || scope.policy.traps_tab),
            }
    }
}

/// A single press binding. Register more triggers for the same action to support other devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerActionBinding {
    action: ActionId,
    trigger: ActionTrigger,
    enabled: bool,
    repeat: bool,
    label: Option<SmolStr>,
    group: Option<SmolStr>,
}

impl LayerActionBinding {
    pub fn new(action: ActionId, trigger: ActionTrigger) -> Self {
        Self {
            action,
            trigger,
            enabled: true,
            repeat: false,
            label: None,
            group: None,
        }
    }

    #[must_use]
    pub fn with_repeat(mut self, repeat: bool) -> Self {
        self.repeat = repeat;
        self
    }

    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub fn with_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    #[must_use]
    pub fn with_group(mut self, group: impl Into<SmolStr>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn action(&self) -> ActionId {
        self.action
    }
    pub fn trigger(&self) -> &ActionTrigger {
        &self.trigger
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn repeat(&self) -> bool {
        self.repeat
    }
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }
    pub fn group(&self) -> Option<&str> {
        self.group.as_deref()
    }
}

/// A reachable binding and its owning layer, in dispatch order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionPrompt<'a> {
    layer: NodeId,
    binding: &'a LayerActionBinding,
}

impl<'a> ActionPrompt<'a> {
    pub fn layer(&self) -> NodeId {
        self.layer
    }
    pub fn binding(&self) -> &'a LayerActionBinding {
        self.binding
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionDispatchOutcome {
    Matched {
        layer: NodeId,
        action: ActionId,
        device: ActiveInputDevice,
    },
    Suppressed {
        by_layer: NodeId,
    },
    /// No action claimed the input, including releases and editor-owned keys.
    Unmatched,
}

#[derive(Debug, Default)]
pub(super) struct LayerActions {
    policy: LayerActionPolicy,
    bindings: Vec<LayerActionBinding>,
}

impl ActivatableStack {
    // A shared presentation lives until its last seat releases it.
    pub(super) fn prune_actions(&mut self) {
        if let Some(actions) = &mut self.actions {
            actions.retain(|&root, _| {
                root == self.hud
                    || self
                        .seats
                        .values()
                        .any(|stack| stack.layers.iter().any(|layer| layer.root == root))
            });
        }
    }

    fn layer_actions_mut(
        &mut self,
        tree: &mut UiTree,
        layer: NodeId,
    ) -> Result<&mut LayerActions, StackError> {
        self.refresh(tree)?;
        let root = tree.occupant_id(layer).ok_or(StackError::InvalidLayer)?;
        if root != self.hud && !self.has_layer_any_seat(tree, root) {
            return Err(StackError::InvalidLayer);
        }
        Ok(self
            .actions
            .get_or_insert_with(Default::default)
            .entry(root)
            .or_default())
    }

    /// Registers on the HUD or a pushed layer. The first enabled match wins. Re-registering
    /// an action and trigger replaces its settings in place. A device mismatch returns false.
    pub fn register_layer_action(
        &mut self,
        tree: &mut UiTree,
        layer: NodeId,
        binding: LayerActionBinding,
    ) -> Result<bool, StackError> {
        let valid = match &binding.trigger {
            ActionTrigger::Keyboard(stroke) => !stroke.key.is_gamepad(),
            ActionTrigger::Gamepad(key) => key.is_gamepad(),
        };
        if !valid {
            return Ok(false);
        }
        let bindings = &mut self.layer_actions_mut(tree, layer)?.bindings;
        if let Some(old) = bindings
            .iter_mut()
            .find(|old| old.action == binding.action && old.trigger == binding.trigger)
        {
            *old = binding;
        } else {
            bindings.push(binding);
        }
        Ok(true)
    }

    pub fn set_layer_action_policy(
        &mut self,
        tree: &mut UiTree,
        layer: NodeId,
        policy: LayerActionPolicy,
    ) -> Result<(), StackError> {
        self.layer_actions_mut(tree, layer)?.policy = policy;
        Ok(())
    }

    fn layer_bindings_mut(&mut self, layer: NodeId) -> Option<&mut Vec<LayerActionBinding>> {
        let (_, actions) = self
            .actions
            .as_mut()?
            .iter_mut()
            .find(|(root, _)| root.node == layer)?;
        Some(&mut actions.bindings)
    }

    /// Changes all device bindings for the action on this layer.
    pub fn set_layer_action_enabled(
        &mut self,
        layer: NodeId,
        action: ActionId,
        enabled: bool,
    ) -> bool {
        let Some(bindings) = self.layer_bindings_mut(layer) else {
            return false;
        };
        let mut found = false;
        for binding in bindings
            .iter_mut()
            .filter(|binding| binding.action == action)
        {
            binding.enabled = enabled;
            found = true;
        }
        found
    }

    pub fn unregister_layer_action(&mut self, layer: NodeId, action: ActionId) -> bool {
        let Some(bindings) = self.layer_bindings_mut(layer) else {
            return false;
        };
        let before = bindings.len();
        bindings.retain(|binding| binding.action != action);
        bindings.len() != before
    }

    /// Clears the bindings while retaining the layer's policy and reserved capacity.
    pub fn clear_layer_actions(&mut self, layer: NodeId) {
        if let Some(bindings) = self.layer_bindings_mut(layer) {
            bindings.clear();
        }
    }

    /// Uses the controller's explicit seat, or the primary seat for keyboard input.
    pub fn dispatch_action(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
    ) -> Result<ActionDispatchOutcome, StackError> {
        self.dispatch_action_for_seat(
            tree,
            event.explicit_seat().unwrap_or(SeatId::PRIMARY),
            event,
        )
    }

    /// Routes a press without dispatching it to Core. A controller must belong to this seat.
    pub fn dispatch_action_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        event: &InputEvent,
    ) -> Result<ActionDispatchOutcome, StackError> {
        self.refresh(tree)?;
        let (trigger, repeat) = match event {
            InputEvent::KeyDown { stroke, repeat } if !stroke.key.is_gamepad() => {
                (ActionTrigger::Keyboard(stroke.clone()), *repeat)
            }
            InputEvent::GamepadButton {
                seat: owner,
                button,
                pressed: true,
                repeat,
            } if *owner == seat && button.is_gamepad() => {
                (ActionTrigger::Gamepad(button.clone()), *repeat)
            }
            _ => return Ok(ActionDispatchOutcome::Unmatched),
        };
        if trigger.reserved_for_editor(tree, seat) {
            return Ok(ActionDispatchOutcome::Unmatched);
        }
        Ok(self.route_actions(tree, seat, |_, binding| {
            (!repeat || binding.repeat) && binding.trigger.matches(&trigger)
        }))
    }

    /// Returns the effective initial presses for this device. Unlabelled bindings also
    /// claim their triggers and may use the host's InputActionBar for their visual IDs.
    pub fn resolve_active_prompts(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        device: PromptDevice,
    ) -> Result<SmallVec<[ActionPrompt<'_>; 8]>, StackError> {
        self.refresh(tree)?;
        Ok(self.active_prompts(tree, seat, device))
    }

    pub(super) fn active_prompts(
        &self,
        tree: &UiTree,
        seat: SeatId,
        device: PromptDevice,
    ) -> SmallVec<[ActionPrompt<'_>; 8]> {
        let mut prompts = SmallVec::<[ActionPrompt<'_>; 8]>::new();
        let input = match device {
            PromptDevice::KeyboardMouse => ActiveInputDevice::Keyboard,
            PromptDevice::Touch => return prompts,
            _ => ActiveInputDevice::Gamepad,
        };
        self.route_actions(tree, seat, |layer, binding| {
            if binding.trigger.device() == input
                && !binding.trigger.reserved_for_editor(tree, seat)
                && !prompts
                    .iter()
                    .any(|prior| prior.binding.trigger.matches(&binding.trigger))
            {
                prompts.push(ActionPrompt { layer, binding });
            }
            false
        });
        prompts
    }

    // Both dispatch and projection cross exactly the same boundaries, including empty layers.
    fn route_actions<'a>(
        &'a self,
        tree: &UiTree,
        seat: SeatId,
        mut claim: impl FnMut(NodeId, &'a LayerActionBinding) -> bool,
    ) -> ActionDispatchOutcome {
        let stack = self
            .seats
            .get(&seat)
            .filter(|stack| tree.is_seat_stamp_live(stack.stamp));
        let base = stack.map_or(self.default_policy, |stack| stack.base_policy);
        let layers = stack
            .into_iter()
            .flat_map(|stack| stack.layers.iter().rev())
            .map(|layer| (layer.root, layer.policy))
            .chain([(self.hud, base)]);
        for (root, route) in layers {
            let actions = self
                .actions
                .as_ref()
                .and_then(|registry| registry.get(&root));
            if let Some(actions) = actions {
                for binding in &actions.bindings {
                    if binding.enabled && claim(root.node, binding) {
                        return ActionDispatchOutcome::Matched {
                            layer: root.node,
                            action: binding.action,
                            device: binding.trigger.device(),
                        };
                    }
                }
            }
            let policy = actions.map(|actions| actions.policy).unwrap_or_default();
            if policy.blocks(tree, root.node, route.mode) {
                return ActionDispatchOutcome::Suppressed {
                    by_layer: root.node,
                };
            }
        }
        ActionDispatchOutcome::Unmatched
    }
}
