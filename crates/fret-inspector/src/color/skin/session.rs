use fret_core::{InputDeviceId, PointerButton, PointerId};
use fret_data::frame::PublishedAction;

use super::*;
use crate::{
    ColorEditTarget, DocumentEdit, EditHistory, InspectorDocument, InspectorSession,
    InspectorTargets, ReflectedDocument, document::DocumentSink,
};

/// The nodes and open-state binding of an authored color popover.
#[derive(Debug, Clone, Copy)]
pub struct ColorPickerPopover {
    trigger: NodeId,
    panel: NodeId,
    controls: NodeId,
    open: PathId,
}

impl ColorPickerPopover {
    /// Associates the trigger, panel, and controls with the popover's open-state path.
    pub fn new(trigger: NodeId, panel: NodeId, controls: NodeId, open: PathId) -> Self {
        Self {
            trigger,
            panel,
            controls,
            open,
        }
    }

    /// Finds the enclosing Studio popover and its mount-local open binding from its trigger.
    pub fn studio(tree: &UiTree, mount: &MountedBundle, trigger: NodeId) -> Option<Self> {
        let scope = successors(Some(trigger), |&node| tree.parent(node))
            .find(|&node| tree.key(node) == Some("color-picker"))?;
        let panel = tree.find_by_key(scope, "color-picker-panel")?;
        let controls = tree.find_by_key(panel, "color-picker-controls")?;
        let open = mount.write_binding(scope, "open")?.path();
        Some(Self::new(trigger, panel, controls, open))
    }

    /// Returns the node that invokes this popover.
    pub fn trigger(&self) -> NodeId {
        self.trigger
    }

    /// Returns the node containing the popover content.
    pub fn panel(&self) -> NodeId {
        self.panel
    }
}

/// A color popover session for a store value (`PathId`) or a reflected inspector (`ColorEditTarget`).
/// Retains palette preferences across openings and owns the outside press for host pixel sampling.
#[derive(Debug)]
pub struct ColorPickerSession<T = PathId> {
    active: Option<OpenPicker<T>>,
    previous: Option<ColorPicker>,
    reference: Option<Color>,
    saved_swatches: Vec<Color>,
    sampling: Option<(PointerLease, EyedropperRequest)>,
    value_binding: Option<ValueBinding>,
}

#[derive(Debug)]
struct OpenPicker<T> {
    controller: ColorPickerController,
    popover: ColorPickerPopover,
    trigger: OccupantId,
    panel: OccupantId,
    target: T,
}

impl<T> OpenPicker<T> {
    fn belongs_to(&self, tree: &UiTree, store: &DataStore) -> bool {
        self.controller.parts.tree == tree.id() && self.controller.parts.store == store.id()
    }

    fn is_current(&self, tree: &UiTree, store: &DataStore) -> bool {
        self.controller.parts.live(tree, store)
            && self.trigger.is_live_in(tree)
            && self.panel.is_live_in(tree)
            && tree.layers().contains(self.panel.node())
            && !tree
                .pseudo_state(self.panel.node())
                .contains(PseudoState::EXITING)
            && store.get(self.popover.open) == Some(&UiValue::Bool(true))
    }
}

impl<T> Default for ColorPickerSession<T> {
    fn default() -> Self {
        Self {
            active: None,
            previous: None,
            reference: None,
            saved_swatches: Vec::new(),
            sampling: None,
            value_binding: None,
        }
    }
}

impl<T> ColorPickerSession<T> {
    /// Seeds the palette on the first opening. Later openings reuse the user's palette.
    pub fn with_saved_swatches(mut self, swatches: impl IntoIterator<Item = Color>) -> Self {
        self.saved_swatches = swatches.into_iter().collect();
        self
    }

    /// Change the reference without replacing a gesture draft or committing it.
    pub fn set_reference_background(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        background: Option<Color>,
    ) -> Result<(), ColorSkinError> {
        if let Some(active) = &mut self.active {
            if !active.belongs_to(tree, store) {
                return Err(ColorSkinError::Attachment);
            }
            active
                .controller
                .picker
                .set_reference_background(background);
            active.controller.publish_view(tree, store)?;
        }
        self.reference = background;
        Ok(())
    }

    /// Borrows the popover associated with the active picker, if any.
    pub fn popover(&self) -> Option<&ColorPickerPopover> {
        self.active.as_ref().map(|active| &active.popover)
    }

    /// Borrows the attached controller while a picker session is active.
    pub fn controller(&self) -> Option<&ColorPickerController> {
        self.active.as_ref().map(|active| &active.controller)
    }

    /// Identifies the device and pointer held for host pixel sampling.
    pub fn sampling_contact(&self) -> Option<(InputDeviceId, PointerId)> {
        self.sampling.map(|(press, _)| press.contact())
    }

    fn attach(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        popover: ColorPickerPopover,
        initial: (T, Color),
    ) -> Result<(), ColorSkinError> {
        if self.active.is_some() {
            return Err(ColorSkinError::Attachment);
        }
        let (target, color) = initial;
        let trigger = tree
            .occupant_id(popover.trigger)
            .ok_or(ColorSkinError::Attachment)?;
        let panel = tree
            .occupant_id(popover.panel)
            .ok_or(ColorSkinError::Attachment)?;
        let parts = ColorPickerParts::resolve(tree, store, mount, popover.controls)?;
        let extended = parts.wide.is_some();
        validate_color(color, extended)?;
        let mut picker = if let Some(mut previous) = self.previous.take() {
            if extended && !previous.extended {
                previous.set_oklch(true);
            }
            previous.extended = extended;
            previous.other_outside = [false; 2];
            if previous.linear() != color {
                previous.replace_color(color)?;
            }
            previous
        } else {
            let mut picker = ColorPicker::import(color, extended)?;
            picker.set_saved_swatches(self.saved_swatches.iter().copied())?;
            picker
        };
        picker.set_reference_background(self.reference);
        if parts.wide.is_none() {
            picker.set_oklch(false);
        }
        let controller = ColorPickerController::bind_parts(tree, store, mount, parts, picker);
        if let Err(error) = controller.publish_attachment(tree, store) {
            self.previous = Some(controller.detach(tree));
            return Err(error);
        }
        self.active = Some(OpenPicker {
            controller,
            popover,
            trigger,
            panel,
            target,
        });
        Ok(())
    }

    fn take_active(&mut self, tree: &mut UiTree, store: &DataStore) -> Option<OpenPicker<T>> {
        if !self.active.as_ref()?.belongs_to(tree, store) {
            return None;
        }
        if let Some((press, _)) = self.sampling.take() {
            press.release(tree);
        }
        self.active.take()
    }

    /// Claims a primary press outside the picker before Core's light-dismiss routing.
    /// Returns true when a second press from the sampling contact must be consumed.
    pub fn pre_dispatch(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        surface: NodeId,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<bool, ColorSkinError> {
        if self
            .active
            .as_ref()
            .is_none_or(|active| !active.belongs_to(tree, store))
        {
            return Ok(false);
        }
        self.release_retired_sampling(tree);
        if let Some((press, _)) = self.sampling {
            if press.is_pointer_live(tree) && press.has_capture(tree) {
                return Ok(
                    matches!(*event, InputEvent::PointerDown { id, button: PointerButton::Primary, .. }
                    if press.contact() == (device, id)),
                );
            }
            self.finish_sampling(tree, store, None)?;
        }
        let Some(active) = self
            .active
            .as_ref()
            .filter(|active| active.is_current(tree, store))
        else {
            return Ok(false);
        };
        let controller = &active.controller;
        let seat = tree.pointer_device_seat(device);
        if let InputEvent::PointerDown {
            id,
            button: PointerButton::Primary,
            point,
        } = *event
            && let Some(sample) = controller.sample
            && sample.seat == tree.seat_stamp(seat)
            && sample.surface.node() == surface
            && sample.eligible(tree)
            && !tree.inspect_hit_test(surface, point).is_some_and(|hit| {
                successors(Some(hit), |&node| tree.parent(node))
                    .any(|node| node == controller.parts.root)
            })
            && tree
                .controller_capture_token_for_device(device, id)
                .is_none()
            && mount.tree_id() == tree.id()
            && mount.is_live_node(controller.parts.root)
        {
            let route = PointerRoute::new(surface, seat, device, event);
            if let Some(press) = PointerLease::claim_pre_dispatch_pointer(
                tree,
                route,
                controller.parts.root,
                PointerButton::Primary,
                true,
            )
            .or_else(|| {
                PointerLease::claim_pre_dispatch_pointer(
                    tree,
                    route,
                    sample.plane.node(),
                    PointerButton::Primary,
                    true,
                )
            }) {
                debug_assert_eq!(press.seat_stamp(), sample.seat);
                self.sampling = Some((press, sample.request));
            }
        }
        Ok(false)
    }

    /// Routes the release to the host sampler, or forwards the input to the picker controls.
    /// The sampler receives the surface point and picker root. It can decline unsupported hits.
    pub fn handle_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: &InputEvent,
        response: &mut InputResponse,
        sample: impl FnOnce(&UiTree, NodeId, [f32; 2]) -> Option<Color>,
    ) -> Result<(), ColorSkinError> {
        if self
            .active
            .as_ref()
            .is_none_or(|active| !active.belongs_to(tree, store))
        {
            return Ok(());
        }
        if let Some((press, request)) = self.sampling {
            let route = PointerRoute::from_response(surface, event, response).with_composing(
                response.ime_owned
                    || response.suppressed
                    || matches!(event, InputEvent::KeyDown { repeat: true, .. }),
            );
            if press.is_stale_termination(tree, route) {
                return Ok(());
            }
            if let InputEvent::PointerUp { point, .. } = *event
                && press.accepts_release(
                    route,
                    response.released_pointer_capture(),
                    press.owner().node(),
                )
            {
                let color = self.controller().and_then(|controller| {
                    (press.is_pointer_live(tree)
                        && controller.sample.is_some_and(|sample| {
                            sample.request == request
                                && sample.seat == press.seat_stamp()
                                && sample.eligible(tree)
                        })
                        && tree
                            .pointer_capture_for_device(press.device(), press.pointer())
                            .is_none())
                    .then(|| sample(tree, controller.parts.root, point))
                    .flatten()
                });
                self.finish_sampling(tree, store, color)?;
                response.consumed = true;
                return Ok(());
            }
            if (surface == press.surface() && cancel_seat(event, response) == Some(press.seat()))
                || (matches!(
                    event,
                    InputEvent::PointerCancel { .. } | InputEvent::WindowFocus(false)
                ) && press.matches_cancel(route))
                || !press.is_pointer_live(tree)
                || !press.has_capture(tree)
            {
                self.finish_sampling(tree, store, None)?;
            } else if press.matches_input(route) {
                response.consumed = true;
                return Ok(());
            }
        }
        if let Some(active) = &mut self.active {
            active
                .controller
                .handle_input(tree, store, surface, event, response)?;
        }
        Ok(())
    }

    fn finish_sampling(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        color: Option<Color>,
    ) -> Result<(), ColorSkinError> {
        if let Some((press, request)) = self.sampling.take() {
            press.release(tree);
            if let Some(active) = &mut self.active {
                active
                    .controller
                    .resolve_eyedropper(tree, store, request, color)?;
            }
        }
        Ok(())
    }

    fn release_retired_sampling(&mut self, tree: &mut UiTree) {
        if let Some((press, request)) = self.sampling
            && self
                .controller()
                .and_then(ColorPickerController::eyedropper_request)
                != Some(request)
        {
            self.sampling = None;
            press.release(tree);
        }
    }

    /// Finds a part within the current picker. Only used on discrete operations such as sampling.
    pub fn part(&self, tree: &UiTree, mount: &MountedBundle, name: &str) -> Option<NodeId> {
        let root = self.controller()?.parts.root;
        mount.live_nodes().find(|&node| {
            mount.part(node) == Some(name)
                && successors(Some(node), |&node| tree.parent(node)).any(|node| node == root)
        })
    }

    /// Routes an accessibility request to the active picker and reports consumption.
    pub fn dispatch_semantic(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        request: SemanticActionRequest,
    ) -> Result<bool, ColorSkinError> {
        match &mut self.active {
            Some(active) => active
                .controller
                .dispatch_semantic(tree, store, surface, request),
            None => Ok(false),
        }
    }

    /// Captures pending text submissions before the store is settled.
    pub fn capture_text_commits(&mut self, tree: &UiTree, store: &DataStore) {
        if let Some(active) = &mut self.active {
            active.controller.capture_text_commits(tree, store);
        }
    }

    /// Applies captured text submissions through the active picker attachment.
    pub fn settle_text_commits(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<bool, ColorSkinError> {
        match &mut self.active {
            Some(active) => active.controller.settle_text_commits(tree, store, mount),
            None => Ok(false),
        }
    }

    /// Routes local picker actions and Studio channel actions with numeric or named channels.
    pub fn handle_action(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        published: &PublishedAction,
        channel_action: &str,
    ) -> Result<bool, ColorSkinError> {
        if !published.is_deliverable_in(tree) {
            return Ok(false);
        }
        let Some(active) = &mut self.active else {
            return Ok(false);
        };
        let controller = &mut active.controller;
        if let UiAction::Trigger {
            source,
            action,
            payload,
            tx,
            seat,
            ..
        } = &published.action
            && store.action_interner().resolve(*action) == Some(channel_action)
        {
            if !controller.parts.live(tree, store)
                || !(controller.parts.owns_channel_source(tree, mount, *source)
                    || published.edit_phase() == Some(EditPhase::Cancel)
                        && controller.owns_channel(*source, *seat, *tx))
            {
                return Ok(false);
            }
            if let Some(channel) = payload
                .as_ref()
                .and_then(UiValue::as_object)
                .and_then(|args| args.get("channel"))
                .and_then(UiValue::as_str)
            {
                let field = match channel {
                    "hue" => ColorNumber::Hue,
                    "saturation" => ColorNumber::Saturation,
                    "tone" => ColorNumber::Tone,
                    "red" => ColorNumber::Red,
                    "green" => ColorNumber::Green,
                    "blue" => ColorNumber::Blue,
                    "alpha" => ColorNumber::Alpha,
                    "exposure" => ColorNumber::Exposure,
                    _ => return Err(ColorSkinError::Channel(channel.to_owned())),
                };
                return controller.handle_channel_edit(tree, store, mount, published, field);
            }
            return controller.handle_studio_channel(tree, store, mount, published);
        }
        controller.handle_action(tree, store, mount, &published.action)
    }
}

impl ColorPickerSession<ColorEditTarget> {
    /// Checks that both the picker and its reflected row still belong to the live session.
    pub fn is_current(
        &self,
        tree: &UiTree,
        store: &DataStore,
        inspector: &InspectorSession,
    ) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active.is_current(tree, store)
                && inspector.controller().color_target_is_current(
                    &active.target,
                    tree,
                    inspector.mount(),
                )
        })
    }

    /// Attaches a picker to a reflected target and requests that its popover open on flush.
    pub fn open_inspector(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        popover: ColorPickerPopover,
        target: ColorEditTarget,
    ) -> Result<(), ColorSkinError> {
        self.open_inspector_internal(tree, store, inspector, popover, target, None)
    }

    /// Attaches a picker to a reflected target and requests that its popover open on flush,
    /// clearing any active target's host preview before replacing, closing, or failing to open.
    pub fn open_inspector_with_document(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        popover: ColorPickerPopover,
        target: ColorEditTarget,
        document: &mut dyn InspectorDocument,
    ) -> Result<(), ColorSkinError> {
        self.open_inspector_internal(tree, store, inspector, popover, target, Some(document))
    }

    fn open_inspector_internal<'a>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        popover: ColorPickerPopover,
        target: ColorEditTarget,
        mut document: Option<&mut (dyn InspectorDocument + 'a)>,
    ) -> Result<(), ColorSkinError> {
        if inspector
            .controller()
            .color_target_is_current(&target, tree, inspector.mount())
            && let Some(color) = inspector.controller().selected_color(target.path())
        {
            self.close_inspector_internal(tree, store, inspector, document.as_deref_mut());
            self.attach(tree, store, inspector.mount(), popover, (target, color))?;
            if let Some(active) = &mut self.active {
                active.controller.sync_gamuts(
                    tree,
                    store,
                    inspector.controller(),
                    active.target.path(),
                )?;
            }
            if !store.set(popover.open, true.into())
                && store.get(popover.open) != Some(&UiValue::Bool(true))
            {
                self.close_inspector_internal(tree, store, inspector, document);
                return Err(ColorSkinError::Port("open"));
            }
            if let Some(active) = &self.active
                && active.controller.parts().is_studio()
                && let Some(controls) = tree.occupant_id(active.popover.controls)
            {
                let row_key = inspector
                    .mount()
                    .authored_row_key(store, active.popover.controls);
                let picker = crate::inspector::ActiveColorPicker {
                    path: active.target.path().into(),
                    generation: active.target.generation(),
                    controls,
                    trigger: active.trigger,
                    panel: active.panel,
                    open: active.popover.open,
                    view: active.controller.parts().view_path(),
                    store: store.id(),
                    row_key,
                };
                inspector.controller_mut().set_active_color_picker(picker);
            }
        } else if self.active.is_some() && !self.is_current(tree, store, inspector) {
            self.close_inspector_internal(tree, store, inspector, document);
        }
        Ok(())
    }

    /// Cancels the draft and sampling lease, including when the popup has already unmounted.
    /// Returns true when the picker retired and the inspector rows should be republished.
    pub fn close_inspector(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
    ) -> bool {
        self.close_inspector_internal(tree, store, inspector, None)
    }

    fn close_inspector_internal<'a>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        document: Option<&mut (dyn InspectorDocument + 'a)>,
    ) -> bool {
        let Some(mut active) = self.take_active(tree, store) else {
            return false;
        };
        if let Some(document) = document {
            document.color_preview(&active.target, None);
        }
        inspector
            .controller_mut()
            .retire_color_target(active.target);
        let _ = active.controller.close(tree, store);
        if active.trigger.is_live_in(tree) {
            let _ = store.set(active.popover.open, false.into());
        }
        self.previous = Some(active.controller.detach(tree));
        true
    }

    /// Retires a closed or stale picker and signals that the inspector rows need publication.
    pub fn retire_closed_inspector(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
    ) -> bool {
        if self.active.is_some() && !self.is_current(tree, store, inspector) {
            return self.close_inspector(tree, store, inspector);
        }
        false
    }

    /// Updates the accepted color after an external document change while retaining active drafts.
    pub fn sync_inspector(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &InspectorSession,
    ) -> Result<(), ColorSkinError> {
        if self.is_current(tree, store, inspector)
            && let Some(active) = &mut self.active
            && let Some(color) = inspector.controller().selected_color(active.target.path())
        {
            active.controller.sync_confirmed_color(tree, store, color)?;
            active.controller.sync_gamuts(
                tree,
                store,
                inspector.controller(),
                active.target.path(),
            )?;
        }
        Ok(())
    }

    /// Applies the picker events to reflected targets and records accepted changes in document history.
    /// Capture and settle text commits before invoking this method.
    pub fn settle_inspector<T: From<DocumentEdit>>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        targets: &mut dyn InspectorTargets,
        history: &mut EditHistory<T>,
    ) -> Result<ColorSettlement, ColorSkinError> {
        self.settle_inspector_with_document(
            tree,
            store,
            inspector,
            &mut ReflectedDocument::new(targets, history),
        )
    }

    /// Clears a host preview before explicitly closing or switching an inspector popup.
    pub fn close_inspector_with_document(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        document: &mut dyn InspectorDocument,
    ) -> bool {
        self.close_inspector_internal(tree, store, inspector, Some(document))
    }

    /// Settle popup events after input and text commits. Only commits reach
    /// [`InspectorDocument::apply_edit`]. Publish the inspector on refresh or close.
    pub fn settle_inspector_with_document(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        inspector: &mut InspectorSession,
        document: &mut dyn InspectorDocument,
    ) -> Result<ColorSettlement, ColorSkinError> {
        if !self.is_current(tree, store, inspector)
            && self.close_inspector_with_document(tree, store, inspector, document)
        {
            return Ok(ColorSettlement {
                closed: true,
                ..Default::default()
            });
        }
        let Some(active) = &self.active else {
            return Ok(ColorSettlement::default());
        };
        if !active.belongs_to(tree, store) || !active.controller.has_pending_events() {
            return Ok(ColorSettlement::default());
        }
        let target_still_valid = {
            let (controller, mount) = inspector.controller_and_mount();
            controller.refresh(document.targets());
            controller.color_target_is_current(&active.target, tree, mount)
                && controller.selected_color(active.target.path()).is_some()
        };
        if !target_still_valid {
            self.close_inspector_with_document(tree, store, inspector, document);
            return Ok(ColorSettlement {
                closed: true,
                refresh: true,
                ..Default::default()
            });
        }
        let Some(active) = &mut self.active else {
            return Ok(ColorSettlement::default());
        };
        let (controller, mount) = inspector.controller_and_mount();
        let result = active.controller.settle_inspector_edits(
            tree,
            store,
            mount,
            controller,
            &active.target,
            &mut DocumentSink(document),
        );
        let preview = (result
            .as_ref()
            .is_ok_and(|settled| !settled.closed && settled.issue.is_none())
            && active.controller.is_previewing()
            && controller.color_target_is_current(&active.target, tree, mount))
        .then(|| active.controller.picker().linear());
        document.color_preview(&active.target, preview);
        self.release_retired_sampling(tree);
        result
    }
}

impl ColorPickerSession<PathId> {
    /// Attaches to an authored popover whose open state is owned by its component.
    pub fn open_value(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        popover: ColorPickerPopover,
        path: PathId,
        color: Color,
    ) -> Result<(), ColorSkinError> {
        self.retire_value(tree, store)?;
        let binding = ValueBinding::read(store, path, color);
        self.attach(tree, store, mount, popover, (path, binding.confirmed))?;
        self.value_binding = Some(binding);
        Ok(())
    }

    /// Cancels previews and detaches from the authored popover, preserving the palette.
    pub fn retire_value(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), ColorSkinError> {
        if let Some(mut active) = self.take_active(tree, store) {
            let closed = if active.controller.parts.live(tree, store) {
                active.controller.close(tree, store)
            } else {
                active.controller.retire_input(tree);
                Ok(())
            };
            let settled = self.value_binding.take().map_or(Ok(()), |mut binding| {
                // Import authoritative replacements only after the next widget has
                // resolved its color capabilities. The retiring widget may be SDR-only.
                binding.cancel_preview(store, active.target)
            });
            self.previous = Some(active.controller.detach(tree));
            closed.and(settled)?;
        }
        Ok(())
    }

    /// Publishes live edits and restores the baseline on cancellation. Only a commit records a recent swatch.
    pub fn apply_value_edits(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), ColorSkinError> {
        if let Some(active) = &mut self.active
            && let Some(binding) = &mut self.value_binding
            && active.belongs_to(tree, store)
        {
            let result = apply_value_events(tree, store, active, binding);
            self.release_retired_sampling(tree);
            return result;
        }
        Ok(())
    }

    /// Settles text and color edits into the bound value or retires a stale attachment.
    pub fn settle_value(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<(), ColorSkinError> {
        if self
            .active
            .as_ref()
            .is_some_and(|active| !active.is_current(tree, store))
        {
            return self.retire_value(tree, store);
        }
        self.settle_text_commits(tree, store, mount)?;
        self.apply_value_edits(tree, store)?;
        if let Some(controller) = self.controller() {
            controller.sync_semantics(tree);
        }
        Ok(())
    }

    /// Applies pending edits before saving and publishing the current swatch.
    pub fn save_value(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), ColorSkinError> {
        self.apply_value_edits(tree, store)?;
        if let Some(active) = &mut self.active {
            active.controller.require_live(tree, store)?;
            active.controller.picker.save_current();
            active.controller.publish_swatches(store)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct ValueBinding {
    confirmed: Color,
    baseline: Option<UiValue>,
    baseline_revision: Option<u64>,
    preview: Option<ValuePreview>,
}

#[derive(Debug)]
struct ValuePreview {
    tx: TransactionId,
    revision: u64,
}

impl ValueBinding {
    fn read(store: &DataStore, path: PathId, fallback: Color) -> Self {
        let baseline = store.public_value(path).cloned();
        Self {
            confirmed: baseline
                .as_ref()
                .and_then(UiValue::as_color)
                .unwrap_or(fallback),
            baseline,
            baseline_revision: store.revision(path),
            preview: None,
        }
    }

    fn owns_revision(&self, store: &DataStore, path: PathId) -> bool {
        store.revision(path)
            == self
                .preview
                .as_ref()
                .map_or(self.baseline_revision, |preview| Some(preview.revision))
    }

    fn cancel_preview(
        &mut self,
        store: &mut DataStore,
        path: PathId,
    ) -> Result<(), ColorSkinError> {
        if let Some(preview) = self.preview.take()
            && store.revision(path) == Some(preview.revision)
        {
            // The display fallback is never an authoritative rollback value.
            let baseline = self.baseline.clone().ok_or(ColorSkinError::ValueBinding)?;
            let _ = store.set(path, baseline);
            if store.public_value(path) != self.baseline.as_ref() {
                return Err(ColorSkinError::ValueBinding);
            }
            self.baseline_revision = store.revision(path);
        }
        Ok(())
    }

    fn refresh(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        active: &mut OpenPicker<PathId>,
    ) -> Result<(), ColorSkinError> {
        *self = Self::read(store, active.target, self.confirmed);
        let result = active.controller.replace_color(tree, store, self.confirmed);
        active.controller.events.clear();
        result
    }
}

fn bound_color(store: &DataStore, path: PathId) -> Option<Color> {
    store.public_value(path).and_then(UiValue::as_color)
}

fn write_bound_color(
    store: &mut DataStore,
    path: PathId,
    color: Color,
) -> Result<Option<u64>, ColorSkinError> {
    if store.public_value(path).is_none() {
        return Err(ColorSkinError::ValueBinding);
    }
    let changed = store.set(path, color.into());
    if bound_color(store, path) != Some(color) {
        return Err(ColorSkinError::ValueBinding);
    }
    if changed {
        return store
            .revision(path)
            .map(Some)
            .ok_or(ColorSkinError::ValueBinding);
    }
    Ok(None)
}

fn apply_value_events(
    tree: &mut UiTree,
    store: &mut DataStore,
    active: &mut OpenPicker<PathId>,
    binding: &mut ValueBinding,
) -> Result<(), ColorSkinError> {
    let path = active.target;
    if !binding.owns_revision(store, path) {
        let attempted_commit = active.controller.pending_commit.is_some();
        binding.refresh(tree, store, active)?;
        if attempted_commit {
            return Err(ColorSkinError::ValueBinding);
        }
        return Ok(());
    }
    let controller = &mut active.controller;
    let mut events = std::mem::take(&mut controller.events);
    let result = events.drain(..).try_for_each(|event| {
        if let ColorPickerEvent::Edit(edit) = event {
            match edit.phase {
                EditPhase::Begin => {}
                EditPhase::Live => {
                    if let Some(revision) = write_bound_color(store, path, edit.after)? {
                        binding.preview = Some(ValuePreview {
                            tx: edit.tx,
                            revision,
                        });
                    }
                }
                EditPhase::Cancel => {
                    if binding
                        .preview
                        .as_ref()
                        .is_some_and(|preview| preview.tx == edit.tx)
                    {
                        binding.cancel_preview(store, path)?;
                    }
                }
                EditPhase::Commit => {
                    write_bound_color(store, path, edit.after)?;
                    *binding = ValueBinding::read(store, path, edit.after);
                    controller.accept_edit(tree, store, edit.tx, binding.confirmed)?;
                }
            }
        }
        Ok(())
    });
    controller.events = events;
    if let Err(error) = result {
        binding.refresh(tree, store, active)?;
        return Err(error);
    }
    Ok(())
}
