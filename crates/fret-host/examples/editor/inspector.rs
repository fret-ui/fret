use std::{iter::successors, sync::Arc};

use fret_base::{CONTROL_TAGS, DraftPhase, EditKey, PartId, WriteOutcome};
use fret_core::{
    EditPhase, InputDeviceId, InputEvent, InputResponse, NodeId, NodeKind, PointerButton, UiAction,
    UiTree, UiValue, layout::Length, semantics::SemanticActionRequest,
};
use fret_data::{
    BlueprintError, DataStore, PathId, UiBlueprint, WriterAuthority,
    frame::PublishedAction,
    patch::{CompiledModule, EnvironmentScope, MountOptions, MountedBlueprint},
    runtime::BundleMaterialBinding,
    schema::{UniformDescriptor, UniformType},
};
use fret_host::session::HostedSurface;
use fret_inspector::{
    ColorEditTarget, InspectorAction, InspectorController, InspectorParts, InspectorPin, TargetId,
    WriteRejection,
    asset::ASSET_PICKER_TAG,
    color::{ColorPicker, ColorPickerController, ColorPickerParts, EyedropperRequest},
};
use fret_render::{Color, MaterialId};

use super::{
    CapturedPointer, Result,
    model::{DOCUMENT, Document, SIZE, SIZE_SOFT_LIMITS},
};

const NUMBER_INPUT: PartId = PartId("input");
const COLOR_MATERIAL_PATH: &str = "editor.color_plane_material";

pub(super) fn skin_tags() -> Vec<fret_data::patch::CustomTagSpec> {
    [
        CONTROL_TAGS,
        &[
            InspectorParts::TAG_SPEC,
            ASSET_PICKER_TAG,
            ColorPickerParts::STUDIO_TAG,
        ],
    ]
    .concat()
}

pub(super) fn compile_skin(
    skin: UiBlueprint,
) -> std::result::Result<Arc<CompiledModule>, BlueprintError> {
    skin.compile(&skin_tags())
}

pub(super) struct WorkbenchInspector {
    mount: MountedBlueprint,
    parts: InspectorParts,
    pending_axes: Vec<(EditKey, PathId)>,
    controller: InspectorController,
    color: Option<ColorBinding>,
    previous_picker: Option<ColorPicker>,
    sampling_press: Option<(CapturedPointer, EyedropperRequest)>,
    material: BundleMaterialBinding,
}

struct ColorBinding {
    controller: ColorPickerController,
    trigger: NodeId,
    popup: NodeId,
    open: PathId,
    target: ColorEditTarget,
}

impl WorkbenchInspector {
    pub fn new(
        ui: &mut HostedSurface,
        slot: NodeId,
        skin: UiBlueprint,
        document: &Document,
        selected: &[TargetId],
    ) -> Result<Self> {
        let material_path = ui.store.path(COLOR_MATERIAL_PATH);
        let _ = ui.store.set(material_path, 0.into());
        let uniforms = [
            ("mode", UniformType::Float, 0),
            ("hue", UniformType::Float, 4),
            ("linear", UniformType::Vec4, 16),
        ]
        .map(|(name, kind, offset)| UniformDescriptor {
            name: name.into(),
            kind,
            offset,
            required: true,
            semantic: None,
            default: None,
        });
        let material = BundleMaterialBinding::new("editor.color_plane", material_path, &uniforms)?;
        let selection = ui.store.path("editor.inspector_selection");
        let model = fret_inspector::InspectorModel {
            document: DOCUMENT,
            targets: selected.to_vec(),
        };
        let _ = ui.store.set(selection, model.to_value());
        let studio = ui.store.path("editor.inspector_studio");
        let _ = ui.store.set(studio, model.initial_studio_value());
        let projected = ui.store.path("editor.inspector_projected");
        let _ = ui.store.set(projected, UiValue::List(Default::default()));
        let rows = ui.store.path("editor.inspector_rows");
        let _ = ui.store.set(rows, UiValue::List(Default::default()));
        let module = compile_skin(skin)?;
        let mount = MountOptions {
            track_changes: true,
            environment: EnvironmentScope::Shared(ui.root),
            ..Default::default()
        }
        .with_materials(vec![material.clone()])
        .mount(&module, &mut ui.tree, &mut ui.store, "PropertyInspector")?;
        let mount_root = mount.root();
        ui.tree.node_mut(mount_root)?.edit_style(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Percent(100.0);
            style.min_width = Length::Px(0.0);
            style.min_height = Length::Px(0.0);
        })?;
        ui.tree.append_child(slot, mount_root)?;
        let root = ui
            .tree
            .find_by_key(mount_root, "property-inspector")
            .ok_or("Missing inspector root")?;
        let parts = InspectorParts::attach(&ui.tree, &ui.store, &mount, root)?;
        ui.store
            .register_transactional_row_source(&mount, parts.rows);
        ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
        let mut controller = InspectorController::default();
        controller.folds = document.inspector_folds.clone();
        controller.set_soft_bounds(SIZE, SIZE_SOFT_LIMITS);
        let mut inspector = Self {
            mount,
            parts,
            pending_axes: Vec::new(),
            controller,
            color: None,
            previous_picker: None,
            sampling_press: None,
            material,
        };
        inspector.set_selection(ui, document, selected)?;
        Ok(inspector)
    }

    pub fn skin_mount(&mut self) -> &mut MountedBlueprint {
        &mut self.mount
    }

    pub fn publish_material(&self, store: &mut DataStore, id: MaterialId) -> Result<()> {
        let path = store.path(COLOR_MATERIAL_PATH);
        if store.get(path).and_then(UiValue::as_i64) != Some(i64::from(id.0)) {
            let generation = store
                .material_registry_mut()
                .register(id, self.material.layout().clone())?;
            store.set_registered_material(path, id, generation)?;
        }
        Ok(())
    }

    pub fn retire_closed_color(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        if self.color.is_some() && !self.color_is_current(tree, store) {
            self.retire_color(tree, store);
        }
    }

    pub fn capture_color_text_commits(&mut self, tree: &UiTree, store: &DataStore) {
        if let Some(color) = &mut self.color {
            color.controller.capture_text_commits(tree, store);
        }
    }

    pub fn set_selection(
        &mut self,
        ui: &mut HostedSurface,
        document: &Document,
        selected: &[TargetId],
    ) -> Result<()> {
        let previous = self.controller.targets().to_vec();
        self.controller
            .set_selection(DOCUMENT, selected.iter().copied());
        if previous != self.controller.targets() {
            self.cancel_color(ui)?;
            self.feedback(ui, "");
        }
        self.refresh(ui, document)
    }

    pub fn refresh(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        self.import_targets(ui, document)?;
        self.publish(ui, document)?;
        self.flush(ui)
    }

    pub fn cancel_color(&mut self, ui: &mut HostedSurface) -> Result<()> {
        if self.color.is_some() {
            self.retire_color(&mut ui.tree, &mut ui.store);
            self.flush(ui)?;
        }
        Ok(())
    }

    fn color_is_current(&self, tree: &UiTree, store: &DataStore) -> bool {
        self.color.as_ref().is_some_and(|color| {
            self.mount.is_live_node(color.trigger)
                && self.mount.is_live_node(color.popup)
                && tree.layers().contains(color.popup)
                && !tree
                    .pseudo_state(color.popup)
                    .contains(fret_core::PseudoState::EXITING)
                && store.get(color.open) == Some(&UiValue::Bool(true))
                && self
                    .controller
                    .color_target_is_current(&color.target, tree, &self.mount)
        })
    }

    fn retire_color(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        if let Some(mut color) = self.color.take() {
            self.controller.retire_color_target(color.target);
            if let Some((press, _)) = self.sampling_press.take() {
                press.release(tree);
            }
            if self.mount.is_live_node(color.popup) && tree.kind(color.popup).is_some() {
                let _ = color.controller.close(tree, store);
                let _ = store.set(color.open, false.into());
            }
            self.previous_picker = Some(color.controller.detach(tree));
        }
    }

    pub fn pre_dispatch(
        &mut self,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<Option<InputResponse>> {
        if let Some((press, _)) = self.sampling_press {
            if !self.color_is_current(&ui.tree, &ui.store) {
                self.cancel_color(ui)?;
            } else if !press.is_captured(&ui.tree) {
                self.finish_sampling(ui, None)?;
            } else {
                // A second primary press cannot replace the current sample.
                // Core still handles secondary cancel and other devices' presses.
                return Ok(matches!(
                    *event,
                    InputEvent::PointerDown { id, button: PointerButton::Primary, .. }
                        if press.owns(device, id)
                )
                .then(|| {
                    let mut response = InputResponse::default();
                    response.consumed = true;
                    response.pointer_device = device;
                    response
                }));
            }
        }
        if let InputEvent::PointerDown {
            id,
            button: PointerButton::Primary,
            point,
        } = *event
            && self.color_is_current(&ui.tree, &ui.store)
            && let Some(color) = &self.color
            && let Some(request) = color.controller.eyedropper_request()
            && !ui.tree.inspect_hit_test(ui.root, point).is_some_and(|hit| {
                successors(Some(hit), |&node| ui.tree.parent(node))
                    .any(|node| node == color.controller.parts().root())
            })
            && let Some(target) = self.picker_part(&ui.tree, "close")
            && let Some(press) = CapturedPointer::begin(&mut ui.tree, device, id, target)
        {
            // Capture on a focusable picker part so the outside press keeps the
            // popup open while Core records the physical press and release.
            self.sampling_press = Some((press, request));
        }
        Ok(None)
    }

    pub fn semantic(&mut self, ui: &mut HostedSurface, request: SemanticActionRequest) -> bool {
        if let Some(color) = &mut self.color
            && color
                .controller
                .dispatch_semantic(&mut ui.tree, &mut ui.store, ui.root, request)
                .unwrap_or(false)
        {
            return true;
        }
        false
    }

    pub fn route_input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> Result<()> {
        if self.color.is_some() && !self.color_is_current(&ui.tree, &ui.store) {
            self.cancel_color(ui)?;
        }
        if let Some((press, _)) = self.sampling_press {
            let device = response.pointer_device;
            if let InputEvent::PointerUp {
                id,
                button: PointerButton::Primary,
                point,
            } = *event
                && press.owns(device, id)
            {
                let point = press.released_to_owner(&ui.tree, response).then_some(point);
                self.finish_sampling(ui, point)?;
                response.consumed = true;
                return Ok(());
            }
            if press.cancelled(event, response) || !press.is_captured(&ui.tree) {
                self.finish_sampling(ui, None)?;
            } else if event.pointer_id().is_some_and(|id| press.owns(device, id)) {
                response.consumed = true;
                return Ok(());
            }
        }
        // A relative draft can carry a delta while the selected values still differ.
        if let InputEvent::PointerMove { id, .. } = *event
            && let Some(capture) = ui
                .tree
                .pointer_capture_for_device(response.pointer_device, id)
            && self.mount.is_live_node(capture.target)
            && let Some(owner) = ui.controls.part_owner(capture.target)
            && owner.part == PartId("handle")
            && let Some(control) = ui.controls.state(owner.control)
            && control.accepted_value() == &UiValue::Null
            && control.draft_phase() == Some(DraftPhase::Editing)
            && let Some(input) = control.part(NUMBER_INPUT)
            && ui
                .tree
                .text_content(input)
                .is_some_and(|text| !text.as_str().is_empty())
        {
            ui.tree.node_mut(input)?.set_text("")?;
        }
        if let Some(color) = &mut self.color {
            color
                .controller
                .handle_input(&mut ui.tree, &mut ui.store, ui.root, event, response)?;
        }
        Ok(())
    }

    fn finish_sampling(&mut self, ui: &mut HostedSurface, point: Option<[f32; 2]>) -> Result<()> {
        if let Some((press, request)) = self.sampling_press.take() {
            press.release(&mut ui.tree);
            if let Some(color) = &mut self.color
                && color.controller.eyedropper_request() == Some(request)
            {
                let sample = point.and_then(|point| {
                    sample_ui_fill(&ui.tree, ui.root, color.controller.parts().root(), point)
                });
                color
                    .controller
                    .resolve_eyedropper(&ui.tree, &mut ui.store, request, sample)?;
            }
        }
        Ok(())
    }

    pub fn apply_actions(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
        actions: Vec<PublishedAction>,
    ) -> Result<(bool, Vec<UiAction>)> {
        let mut changed = self.apply_color_events(ui, document)?;
        let mut forwarded = Vec::new();
        if actions.is_empty() {
            return Ok((changed, forwarded));
        }
        for item in actions {
            if !item.is_deliverable_in(&ui.tree) {
                continue;
            }
            let action = &item.action;
            if let Some(color) = &mut self.color
                && matches!(action,UiAction::Trigger {action,..} if ui.store.action_interner().resolve(*action)==Some("editor.inspector_color_channel"))
            {
                color.controller.handle_studio_channel(
                    &mut ui.tree,
                    &mut ui.store,
                    &self.mount,
                    &item,
                )?;
                changed |= self.apply_color_events(ui, document)?;
                continue;
            }
            if self.handle_picker_action(ui, action, document)? {
                changed |= self.apply_color_events(ui, document)?;
                continue;
            }
            if matches!(action, UiAction::Trigger { source, action, .. }
                if self.mount.is_live_node(*source) && ui.store.action_interner().resolve(*action) == Some("editor.inspector_pin"))
            {
                self.toggle_pin(ui, document)?;
                continue;
            }
            let receipt = match (action, item.writer) {
                (
                    UiAction::SetPath {
                        phase: EditPhase::Commit,
                        ..
                    },
                    Some(WriterAuthority::ProjectedHostPath { local, host }),
                ) if host == self.parts.rows => ui
                    .controls
                    .edit_key_for_action(action)
                    .map(|key| (key, local)),
                _ => None,
            };
            let result = document.edit(|sink| {
                self.parts.handle_published_action(
                    &mut self.controller,
                    &ui.tree,
                    &ui.store,
                    &self.mount,
                    &item,
                    sink,
                )
            });
            if let Some(receipt) = receipt {
                self.pending_axes.push(receipt);
                if self.controller.waiting_for_axes(&item) {
                    continue;
                }
            }
            let rejection = match result {
                InspectorAction::Forward if receipt.is_none() => {
                    forwarded.push(item.action);
                    continue;
                }
                InspectorAction::Handled | InspectorAction::Forward => {
                    if document.inspector_folds != self.controller.folds {
                        document.inspector_folds = self.controller.folds.clone();
                    }
                    Some(WriteRejection {
                        code: "edit.conflict".into(),
                        message: "The property edit is no longer current".into(),
                    })
                }
                InspectorAction::Applied(edit) => {
                    changed |= !edit.applied.changes.is_empty();
                    self.feedback(ui, "");
                    self.import_targets(ui, document)?;
                    None
                }
                InspectorAction::Rejected(issue) => {
                    self.feedback(ui, issue.message.as_str());
                    Some(issue)
                }
            };
            self.publish(ui, document)?;
            if let UiAction::SetPath {
                seat,
                tx,
                phase: EditPhase::Commit | EditPhase::Cancel,
                ..
            } = action
            {
                for (key, path) in self
                    .pending_axes
                    .extract_if(.., |(key, _)| key.seat == *seat && key.tx == tx.0)
                {
                    let outcome = match (
                        &rejection,
                        ui.store.public_value(path),
                        ui.store.revision(path),
                    ) {
                        (None, Some(canonical), Some(revision)) => WriteOutcome::Accepted {
                            canonical: canonical.clone(),
                            revision,
                        },
                        (Some(issue), _, _) => WriteOutcome::Rejected(issue.clone()),
                        _ => WriteOutcome::Rejected(WriteRejection {
                            code: "edit.retired".into(),
                            message: "The editor was removed".into(),
                        }),
                    };
                    ui.controls
                        .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome);
                }
            }
            self.flush(ui)?;
        }
        self.flush(ui)?;
        Ok((changed, forwarded))
    }

    fn toggle_pin(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        self.cancel_color(ui)?;
        match self.controller.pin() {
            InspectorPin::FollowSelection => {
                if let Some(&target) = self.controller.targets().first() {
                    self.controller.pin_target(target);
                }
            }
            InspectorPin::Pinned(_) => self.controller.set_pin(InspectorPin::FollowSelection),
        }
        self.feedback(ui, "");
        self.refresh(ui, document)
    }

    fn import_targets(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        self.controller
            .set_field_driven(super::model::DRAW_DIAMETER, true);
        self.controller.refresh(&document.targets);
        self.controller
            .sync_command_context(&mut ui.tree, self.parts.root(), &document.targets);
        let instance = self.mount.root_instance();
        let _ = self.mount.set_local(
            &mut ui.store,
            instance,
            "pinned",
            (self.controller.pin() != InspectorPin::FollowSelection).into(),
        );

        if let Some(color) = &mut self.color
            && self
                .controller
                .color_target_is_current(&color.target, &ui.tree, &self.mount)
            && let Some(tint) = self.controller.selected_color(color.target.path())
        {
            color
                .controller
                .sync_confirmed_color(&mut ui.tree, &mut ui.store, tint)?;
        }
        Ok(())
    }

    fn publish(&mut self, ui: &mut HostedSurface, _document: &Document) -> Result<()> {
        self.parts.publish(
            &mut self.controller,
            &mut ui.tree,
            &mut ui.store,
            &mut self.mount,
        )?;
        if self.color.is_some() && !self.color_is_current(&ui.tree, &ui.store) {
            self.cancel_color(ui)?;
        }
        Ok(())
    }

    fn flush(&mut self, ui: &mut HostedSurface) -> Result<()> {
        // A layer explicitly closed by the tree must retire its document edit
        // before the mount can reapply the saved open value.
        self.retire_closed_color(&mut ui.tree, &mut ui.store);
        ui.controls.flush_with_mount_deltas(
            &mut ui.tree,
            &mut ui.store,
            &mut self.mount,
            |tree, store, mount, delta| {
                for &node in delta.spawned.iter().chain(&delta.props_changed) {
                    if mount.tag(node) == Some("text_input") {
                        let hint = mount.active_prop(store, node, "placeholder");
                        let _ = tree.set_text_placeholder(
                            node,
                            hint.as_ref().and_then(UiValue::as_str).map(Into::into),
                        );
                    }
                }
            },
        )?;
        self.retire_closed_color(&mut ui.tree, &mut ui.store);
        Ok(())
    }

    fn feedback(&self, ui: &mut HostedSurface, message: &str) {
        let _ = self.mount.set_local(
            &mut ui.store,
            self.mount.root_instance(),
            "feedback",
            message.into(),
        );
    }

    fn picker_part(&self, tree: &UiTree, name: &str) -> Option<NodeId> {
        let root = self.color.as_ref()?.controller.parts().root();
        self.mount.live_nodes().find(|&node| {
            self.mount.part(node) == Some(name)
                && successors(Some(node), |&node| tree.parent(node)).any(|node| node == root)
        })
    }

    fn handle_picker_action(
        &mut self,
        ui: &mut HostedSurface,
        action: &UiAction,
        document: &Document,
    ) -> Result<bool> {
        let UiAction::Trigger {
            source,
            action: trigger,
            payload,
            ..
        } = action
        else {
            return Ok(false);
        };
        if self.mount.is_live_node(*source) {
            match ui.store.action_interner().resolve(*trigger) {
                Some("editor.inspector_color_show") => {
                    if let Some(row) = payload.as_ref().and_then(UiValue::as_str) {
                        self.open_color(ui, *source, row, document)?;
                    }
                    return Ok(true);
                }
                Some("editor.inspector_color_dismissed") => {
                    if self
                        .color
                        .as_ref()
                        .is_some_and(|color| color.popup == *source)
                    {
                        self.cancel_color(ui)?;
                    }
                    return Ok(true);
                }
                _ => {}
            }
        }
        if let Some(color) = &mut self.color {
            return Ok(color.controller.handle_action(
                &mut ui.tree,
                &mut ui.store,
                &self.mount,
                action,
            )?);
        }
        Ok(false)
    }

    fn open_color(
        &mut self,
        ui: &mut HostedSurface,
        swatch: NodeId,
        row: &str,
        document: &Document,
    ) -> Result<()> {
        let Some(scope) = successors(Some(swatch), |&node| ui.tree.parent(node))
            .find(|&node| ui.tree.key(node) == Some("color-picker"))
        else {
            return Ok(());
        };
        let panel = ui
            .tree
            .find_by_key(scope, "color-picker-panel")
            .ok_or("Missing color panel")?;
        if self
            .color
            .as_ref()
            .is_some_and(|color| color.popup == panel)
        {
            return self.cancel_color(ui);
        }
        let Some(target) =
            self.parts
                .color_edit_target(&self.controller, &ui.tree, &self.mount, swatch, row)
        else {
            return Ok(());
        };
        self.controller.refresh(&document.targets);
        let Some(tint) = self.controller.selected_color(target.path()) else {
            return Ok(());
        };
        self.cancel_color(ui)?;
        let open = self
            .mount
            .write_binding(scope, "open")
            .map(|binding| binding.path)
            .ok_or("Missing color popup_open state")?;
        let picker = if let Some(mut picker) = self.previous_picker.take() {
            picker.replace_color(tint)?;
            picker
        } else {
            ColorPicker::new(tint)?
        };
        let controls = ui
            .tree
            .find_by_key(panel, "color-picker-controls")
            .ok_or("Missing picker controls")?;
        let mut controller = ColorPickerController::attach(
            &mut ui.tree,
            &mut ui.store,
            &self.mount,
            controls,
            picker,
        )?;
        controller.open(&mut ui.tree, &mut ui.store)?;
        let _ = ui.store.set(open, true.into());
        self.flush(ui)?;
        self.color = Some(ColorBinding {
            controller,
            trigger: swatch,
            popup: panel,
            open,
            target,
        });
        self.retire_closed_color(&mut ui.tree, &mut ui.store);
        Ok(())
    }

    fn apply_color_events(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
    ) -> Result<bool> {
        if self.color.is_some() && !self.color_is_current(&ui.tree, &ui.store) {
            self.cancel_color(ui)?;
        }
        let Some(color) = &mut self.color else {
            return Ok(false);
        };
        let settled_text =
            color
                .controller
                .settle_text_commits(&mut ui.tree, &mut ui.store, &self.mount)?;
        if !color.controller.has_pending_events() {
            if settled_text {
                self.flush(ui)?;
            }
            return Ok(false);
        }
        self.controller.refresh(&document.targets);
        let result = document.edit(|sink| {
            color.controller.settle_inspector_edits(
                &mut ui.tree,
                &mut ui.store,
                &self.mount,
                &mut self.controller,
                &color.target,
                sink,
            )
        })?;
        if let Some(issue) = result.issue {
            self.feedback(ui, &issue.message);
        } else if result.changed {
            self.feedback(ui, "");
        }
        if result.closed {
            self.cancel_color(ui)?;
        }
        if result.changed {
            self.refresh(ui, document)?;
        } else if result.refresh || result.closed {
            self.publish(ui, document)?;
        }
        if settled_text {
            self.flush(ui)?;
        }
        Ok(result.changed)
    }
}

fn sample_ui_fill(tree: &UiTree, root: NodeId, picker: NodeId, point: [f32; 2]) -> Option<Color> {
    let hit = tree.inspect_hit_test(root, point)?;
    let ancestors = successors(Some(hit), |&node| tree.parent(node));
    if ancestors.clone().any(|node| node == picker) {
        return None;
    }
    for node in ancestors {
        if matches!(
            tree.kind(node),
            Some(
                NodeKind::Custom { .. }
                    | NodeKind::RenderSlot { .. }
                    | NodeKind::Sprite { .. }
                    | NodeKind::Viewport { .. }
            )
        ) {
            return None;
        }
        let style = tree.style(node)?;
        if style.background.a == 1.0 {
            return Some(style.background);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::model::{NOTE, POSITION, TINT};
    use super::*;
    use fret_core::{
        ChangeSource, EditMode, EventKind, KeyCode, KeyStroke, Modifiers, PointerId,
        input::{PhysicalSequenceId, PointerPhase, PointerSequenceKey},
        text::TextLayoutCache,
        value::VectorChannel,
    };
    use fret_data::UiReflect;

    impl WorkbenchInspector {
        fn drain_actions<const N: usize>(
            &mut self,
            ui: &mut HostedSurface,
            document: &mut Document,
            mut peers: [&mut MountedBlueprint; N],
        ) -> Result<(bool, Vec<UiAction>)> {
            self.capture_color_text_commits(&ui.tree, &ui.store);
            let batch = ui.publish_with_mount_deltas(
                &mut Default::default(),
                std::iter::once(&mut self.mount).chain(peers.iter_mut().map(|peer| &mut **peer)),
                |_, _, _, _| {},
            )?;
            self.apply_actions(ui, document, batch.actions)
        }
    }

    fn opened() -> (HostedSurface, WorkbenchInspector, Document) {
        let mut text = super::super::editor_fonts(false);
        let (editor, mut ui, _, _) = super::super::Editor::new(&mut text).unwrap();
        let mut inspector = editor.workspace.inspector;
        let mut document = editor.workspace.document;
        let trigger = super::super::color_trigger(&ui).unwrap();
        let _ = ui.tree.scroll_into_view(ui.root, trigger);
        ui.layout(super::super::screen(super::super::SIZE), &mut text)
            .unwrap();
        let point = center(&ui.tree, trigger);
        assert_eq!(ui.tree.hit_test(ui.root, point), Some(trigger));
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        pointer(
            &mut ui,
            &mut inspector,
            InputEvent::PointerDown { id, button, point },
        );
        pointer(
            &mut ui,
            &mut inspector,
            InputEvent::PointerUp { id, button, point },
        );
        inspector.drain_actions(&mut ui, &mut document, []).unwrap();
        ui.layout(super::super::screen(super::super::SIZE), &mut text)
            .unwrap();
        assert!(
            inspector.color_is_current(&ui.tree, &ui.store),
            "swatch bounds: {:?}",
            ui.tree.visual_bounds(trigger)
        );
        (*ui, inspector, document)
    }

    fn pointer(
        ui: &mut HostedSurface,
        inspector: &mut WorkbenchInspector,
        event: InputEvent,
    ) -> InputResponse {
        if let Some(response) = inspector
            .pre_dispatch(ui, InputDeviceId::DEFAULT, &event)
            .unwrap()
        {
            return response;
        }
        let mut response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event.clone(),
            Default::default(),
        );
        inspector.route_input(ui, &event, &mut response).unwrap();
        response
    }

    fn center(tree: &UiTree, node: NodeId) -> [f32; 2] {
        let bounds = tree.visual_bounds(node).unwrap();
        [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ]
    }

    #[test]
    fn editor_uint_binds_exact_decimal_text_to_the_unsigned_row() -> Result<()> {
        use fret_inspector::{InspectorTargets, ReflectedSink, TargetRef};

        struct Count(u64);
        impl UiReflect for Count {
            fn schema(&self) -> std::borrow::Cow<'static, fret_data::UiSchema> {
                std::borrow::Cow::Owned(fret_data::fret_schema!("Counter";
                    "count" => "Exact count", fret_data::FieldKind::UInt { min: None, max: None }, category = "Object";
                ))
            }
            fn get_field(&self, path: &str) -> Option<UiValue> {
                (path == "count").then(|| self.0.into())
            }
            fn set_field(&mut self, path: &str, value: UiValue) -> bool {
                if path != "count" {
                    return false;
                }
                self.0 = value.as_u64().unwrap();
                true
            }
        }
        impl InspectorTargets for Count {
            fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
                (target.document == DOCUMENT && target.target == TargetId(0)).then_some(self)
            }
            fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
                (target.document == DOCUMENT && target.target == TargetId(0)).then_some(self)
            }
        }
        super::super::with_workbench_stack(|| {
            let mut text = super::super::editor_fonts(false);
            let (editor, mut ui, _, _) = super::super::Editor::new(&mut text)?;
            let mut inspector = editor.workspace.inspector;
            let mut count = Count(0);
            let propose = |inspector: &mut WorkbenchInspector,
                           ui: &mut HostedSurface,
                           text: &mut TextLayoutCache,
                           count: &mut Count,
                           to: u64|
             -> Result<()> {
                inspector.controller.refresh(count);
                inspector.parts.publish(
                    &mut inspector.controller,
                    &mut ui.tree,
                    &mut ui.store,
                    &mut inspector.mount,
                )?;
                inspector.flush(ui)?;
                ui.layout(super::super::screen(super::super::SIZE), text)?;
                let input = inspector
                    .mount
                    .live_nodes()
                    .find(|&node| {
                        ui.tree
                            .semantic_node(node)
                            .is_some_and(|sem| sem.label.as_deref() == Some("Exact count"))
                    })
                    .unwrap();
                assert!(ui.tree.set_focus_in(ui.root, input));
                ui.tree.set_text_editing(input, true);
                let previous = count.0.to_string();
                assert_eq!(ui.tree.text_edit(input).unwrap().draft(), previous);
                let _ = ui.tree.set_text_selection_utf16(input, [0, previous.len()]);
                for event in [
                    InputEvent::TextCommit(to.to_string().into()),
                    InputEvent::KeyDown {
                        stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
                        repeat: false,
                    },
                ] {
                    pointer(ui, inspector, event);
                }
                let batch =
                    ui.publish_with_mount_deltas(text, [&mut inspector.mount], |_, _, _, _| {})?;
                let mut commits = 0;
                for action in batch.actions {
                    let result = inspector.parts.handle_published_action(
                        &mut inspector.controller,
                        &ui.tree,
                        &ui.store,
                        &inspector.mount,
                        &action,
                        &mut ReflectedSink(count),
                    );
                    match result {
                        InspectorAction::Applied(_) => commits += 1,
                        InspectorAction::Handled => {}
                        other => panic!("{other:?}"),
                    }
                }
                assert_eq!(commits, 1);
                assert_eq!(count.0, to);
                Ok(())
            };
            for to in [i64::MAX as u64 + 2, u64::MAX, 0] {
                propose(&mut inspector, &mut ui, &mut text, &mut count, to)?;
            }
            Ok(())
        })
    }

    #[test]
    fn projected_scrub_settles_once_and_only_after_publication() -> Result<()> {
        super::super::with_workbench_stack(|| {
            for (external_change, invalid_publication) in
                [(false, false), (true, false), (false, true)]
            {
                let mut text = super::super::editor_fonts(false);
                let (editor, mut ui, _, _) = super::super::Editor::new(&mut text)?;
                let mut inspector = editor.workspace.inspector;
                let mut document = editor.workspace.document;
                document.targets.objects[0].position[1] = 10.0;
                document.targets.objects[1].position[1] = 30.0;
                inspector.set_selection(&mut ui, &document, &[TargetId(0), TargetId(1)])?;
                let values = |document: &Document| {
                    [0, 1].map(|index| document.targets.objects[index].position[1])
                };
                let input = inspector
                    .mount
                    .live_nodes()
                    .find(|&node| {
                        ui.tree
                            .semantic_node(node)
                            .is_some_and(|semantic| semantic.label.as_deref() == Some("Position Y"))
                    })
                    .ok_or("Missing Position Y input")?;
                let owner = ui.controls.part_owner(input).unwrap();
                let control = ui.controls.state(owner.control).unwrap();
                let handle = control.part(PartId("handle")).unwrap();
                let path = inspector
                    .mount
                    .write_binding(control.node(), "value")
                    .unwrap()
                    .path;
                ui.layout(super::super::screen(super::super::SIZE), &mut text)?;
                let _ = ui.tree.scroll_into_view(ui.root, handle);
                ui.layout(super::super::screen(super::super::SIZE), &mut text)?;
                let start = center(&ui.tree, handle);
                assert_eq!(ui.tree.hit_test(ui.root, start), Some(handle));
                ui.tree.set_input_modifiers(Modifiers {
                    ctrl: true,
                    ..Default::default()
                });
                let point_at = |total| [start[0] + total, start[1]];
                let id = PointerId::Mouse;
                let button = PointerButton::Primary;
                let mut transaction = None;
                let mut settle_scrub = |inspector: &mut WorkbenchInspector,
                                        ui: &mut HostedSurface,
                                        document: &mut Document,
                                        expected: &[(EditPhase, f64)]|
                 -> Result<bool> {
                    let batch = ui.publish_with_mount_deltas(
                        &mut text,
                        [&mut inspector.mount],
                        |_, _, _, _| {},
                    )?;
                    assert_eq!(batch.actions.len(), expected.len());
                    for (published, &(phase, delta)) in batch.actions.iter().zip(expected) {
                        let edit = published.edit.as_ref().expect("published scrub edit");
                        assert_eq!(edit.tx, *transaction.get_or_insert(edit.tx));
                        assert_eq!(edit.phase, phase);
                        assert_eq!(edit.mode, EditMode::RelativeDelta(delta));
                        assert_eq!(
                            published.writer,
                            Some(WriterAuthority::ProjectedHostPath {
                                local: path,
                                host: inspector.parts.rows,
                            })
                        );
                    }
                    Ok(inspector.apply_actions(ui, document, batch.actions)?.0)
                };
                pointer(
                    &mut ui,
                    &mut inspector,
                    PointerPhase::Down(button).at(id, start),
                );
                for (distance, total, expected) in [
                    (
                        167.0,
                        167.0,
                        &[(EditPhase::Begin, 0.0), (EditPhase::Live, 2.0)][..],
                    ),
                    (250.0, 417.0, &[(EditPhase::Live, 5.0)][..]),
                ] {
                    pointer(
                        &mut ui,
                        &mut inspector,
                        PointerPhase::Move([distance, 0.0]).at(id, point_at(total)),
                    );
                    assert!(!settle_scrub(
                        &mut inspector,
                        &mut ui,
                        &mut document,
                        expected
                    )?);
                    assert_eq!(
                        inspector
                            .controller
                            .draft(POSITION, Some(VectorChannel::Y))
                            .unwrap()
                            .mode,
                        EditMode::RelativeDelta(expected.last().unwrap().1)
                    );
                    assert_eq!(values(&document), [10.0, 30.0]);
                    assert_eq!(ui.store.get(path), Some(&UiValue::Null));
                    assert_eq!(document.history.undo_len(), 0);
                }
                if external_change {
                    document.targets.objects[1].position[1] = 40.0;
                    inspector.refresh(&mut ui, &document)?;
                }
                pointer(
                    &mut ui,
                    &mut inspector,
                    PointerPhase::Up(button).at(id, point_at(417.0)),
                );
                let commit = ui.tree.pending_actions().iter()
                    .find(|action| matches!(action, UiAction::SetPath { phase: EditPhase::Commit, path: candidate, .. } if *candidate == path))
                    .cloned();
                if invalid_publication {
                    assert!(commit.is_some());
                    let module = fret_data::parse_blueprint(
                        r#"
@fret(1)
extern readonly items: List<Int>
export component Bounded() {
    col {
        for group in [0] key group {
            for item in items key item @bounded(max: 1) {
                text(f"{item}")
            }
        }
    }
}
"#,
                    )?
                    .compile(fret_base::CONTROL_TAGS)?;
                    let items = ui.store.path("items");
                    assert!(ui.store.set(items, UiValue::List([1.into()].into())));
                    let mut bounded =
                        module.mount(&mut ui.tree, &mut ui.store, "Bounded", Default::default())?;
                    ui.store
                        .enable_ingress()
                        .submit(items, UiValue::List([1.into(), 2.into()].into()));
                    let error = inspector
                        .drain_actions(&mut ui, &mut document, [&mut bounded])
                        .unwrap_err();
                    assert!(error.to_string().contains("loop exceeds"), "{error}");
                    assert_eq!(
                        ui.store.get(items).and_then(UiValue::as_list),
                        Some([1.into()].as_slice())
                    );
                    assert!(ui.take_published_actions().is_empty());
                    assert_eq!(values(&document), [10.0, 30.0]);
                    assert_eq!(document.history.undo_len(), 0);
                } else if external_change {
                    assert!(commit.is_none(), "A superseded scrub emitted a commit");
                    assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
                    assert_eq!(values(&document), [10.0, 40.0]);
                    assert_eq!(document.history.undo_len(), 0);
                } else {
                    let commit = commit.expect("admitted projected write");
                    assert!(settle_scrub(
                        &mut inspector,
                        &mut ui,
                        &mut document,
                        &[(EditPhase::Commit, 5.0)],
                    )?);
                    assert_eq!(values(&document), [15.0, 35.0]);
                    assert_eq!(document.history.undo_len(), 1);
                    ui.tree.emit_action(commit);
                    assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
                    assert_eq!(values(&document), [15.0, 35.0]);
                    assert_eq!(document.history.undo_len(), 1);
                }
            }
            Ok(())
        })
    }

    #[test]
    fn native_text_row_commits_through_the_published_projection() -> Result<()> {
        super::super::with_workbench_stack(|| {
            let mut text = super::super::editor_fonts(false);
            let (editor, mut ui, _, _) = super::super::Editor::new(&mut text)?;
            let mut inspector = editor.workspace.inspector;
            let mut document = editor.workspace.document;
            assert!(document.targets.objects[0].set_field(NOTE, "Original".into()));
            inspector.set_selection(&mut ui, &document, &[TargetId(0)])?;
            ui.layout(super::super::screen(super::super::SIZE), &mut text)?;

            let (input, path) = inspector
                .mount
                .live_nodes()
                .find_map(|node| {
                    if ui.tree.semantic_node(node)?.label.as_deref() != Some("Note") {
                        return None;
                    }
                    Some((node, inspector.mount.write_binding(node, "value")?.path))
                })
                .ok_or("Missing Note editor")?;
            assert!(ui.tree.set_focus_in(ui.root, input));
            ui.tree.set_text_editing(input, true);
            assert!(ui.tree.set_text_selection_utf16(input, [0, 8]));
            for event in [
                InputEvent::TextCommit("Revised".into()),
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                    repeat: false,
                },
            ] {
                assert!(
                    ui.controls
                        .dispatch(
                            &mut ui.tree,
                            &mut ui.store,
                            ui.root,
                            event,
                            Default::default()
                        )
                        .consumed
                );
            }
            let batch =
                ui.publish_with_mount_deltas(&mut text, [&mut inspector.mount], |_, _, _, _| {})?;
            assert!(batch.actions.iter().any(|item| {
                matches!(&item.action, UiAction::SetPath { source, phase: EditPhase::Commit, .. }
                    if *source == input)
                    && item.writer
                        == Some(WriterAuthority::ProjectedHostPath {
                            local: path,
                            host: inspector.parts.rows,
                        })
            }));
            assert_eq!(ui.store.get(path), Some(&"Original".into()));
            assert_eq!(
                document.targets.objects[0].get_field(NOTE),
                Some("Original".into())
            );
            assert!(
                inspector
                    .apply_actions(&mut ui, &mut document, batch.actions)?
                    .0
            );
            assert_eq!(
                document.targets.objects[0].get_field(NOTE),
                Some("Revised".into())
            );
            assert_eq!(ui.store.get(path), Some(&"Revised".into()));
            assert_eq!(document.history.undo_len(), 1);
            Ok(())
        })
    }

    #[test]
    fn selection_switch_retires_uncommitted_text_even_for_equal_values() -> Result<()> {
        super::super::with_workbench_stack(|| {
            for (other_name, other_note) in [("Pine", "Other"), ("Oak", "Shared")] {
                let mut text = super::super::editor_fonts(false);
                let (editor, mut ui, _, _) = super::super::Editor::new(&mut text)?;
                let mut inspector = editor.workspace.inspector;
                let mut document = editor.workspace.document;
                for (object, (name, note)) in document
                    .targets
                    .objects
                    .iter_mut()
                    .zip([("Oak", "Shared"), (other_name, other_note)])
                {
                    object.name = name.into();
                    assert!(object.set_field(NOTE, note.into()));
                }
                let note_input = |inspector: &WorkbenchInspector, ui: &HostedSurface| {
                    inspector.mount.live_nodes().find(|&node| {
                        ui.tree
                            .semantic_node(node)
                            .is_some_and(|semantic| semantic.label.as_deref() == Some("Note"))
                            && inspector.mount.write_binding(node, "value").is_some()
                    })
                };
                let enter = InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
                    repeat: false,
                };
                inspector.set_selection(&mut ui, &document, &[TargetId(0)])?;
                for (from, to, before, after) in
                    [(0, 1, "Shared", other_note), (1, 0, other_note, "Shared")]
                {
                    ui.layout(super::super::screen(super::super::SIZE), &mut text)?;
                    let input = note_input(&inspector, &ui).ok_or("Missing Note editor")?;
                    let occupant = ui.tree.occupant_id(input).ok_or("Missing Note occupant")?;
                    assert!(ui.tree.set_focus_in(ui.root, input));
                    ui.tree.set_text_editing(input, true);
                    assert!(ui.tree.set_text_selection_utf16(input, [0, before.len()]));
                    assert!(
                        pointer(
                            &mut ui,
                            &mut inspector,
                            InputEvent::TextCommit("Stale".into())
                        )
                        .consumed
                    );
                    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), "Stale");
                    assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);

                    inspector.set_selection(&mut ui, &document, &[TargetId(from)])?;
                    assert!(occupant.is_live_in(&ui.tree));
                    assert_eq!(ui.tree.focused(), Some(input));
                    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), "Stale");

                    inspector.set_selection(&mut ui, &document, &[TargetId(to)])?;
                    assert!(!occupant.is_live_in(&ui.tree));
                    let input = note_input(&inspector, &ui).ok_or("Missing replacement editor")?;
                    assert_eq!(ui.tree.text_content(input).unwrap().as_str(), after);
                    ui.layout(super::super::screen(super::super::SIZE), &mut text)?;
                    assert!(ui.tree.set_focus_in(ui.root, input));
                    ui.tree.set_text_editing(input, true);
                    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), after);
                    let _ = pointer(&mut ui, &mut inspector, enter.clone());
                    assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
                    assert_eq!(
                        document.targets.objects[from as usize].get_field(NOTE),
                        Some(before.into())
                    );
                    assert_eq!(
                        document.targets.objects[to as usize].get_field(NOTE),
                        Some(after.into())
                    );
                    assert_eq!(document.history.undo_len(), 0);
                }

                let input = note_input(&inspector, &ui).ok_or("Missing Note editor on A")?;
                let occupant = ui
                    .tree
                    .occupant_id(input)
                    .ok_or("Missing Note occupant on A")?;
                assert_eq!(ui.tree.focused(), Some(input));
                assert!(ui.tree.set_text_selection_utf16(input, [0, "Shared".len()]));
                for event in [InputEvent::TextCommit("Delayed".into()), enter.clone()] {
                    assert!(pointer(&mut ui, &mut inspector, event).consumed);
                }
                let published = ui.publish_with_mount_deltas(
                    &mut text,
                    [&mut inspector.mount],
                    |_, _, _, _| {},
                )?;
                let delayed = published.actions.into_iter().find(|item| {
                    matches!(&item.action, UiAction::SetPath { source, mode: EditMode::Absolute(value), phase: EditPhase::Commit, .. }
                        if *source == input && value == &"Delayed".into())
                }).ok_or("Missing delayed Commit from A")?;
                assert_eq!(delayed.occupant, Some(occupant));
                assert!(delayed.is_deliverable_in(&ui.tree));

                inspector.set_selection(&mut ui, &document, &[TargetId(1)])?;
                let replacement = note_input(&inspector, &ui).ok_or("Missing Note editor on B")?;
                assert!(!occupant.is_live_in(&ui.tree));
                assert!(!delayed.is_deliverable_in(&ui.tree));
                let (changed, forwarded) =
                    inspector.apply_actions(&mut ui, &mut document, vec![delayed])?;
                assert!(!changed && forwarded.is_empty());
                assert_eq!(
                    ui.tree.text_content(replacement).unwrap().as_str(),
                    other_note
                );
                assert_eq!(
                    document.targets.objects[0].get_field(NOTE),
                    Some("Shared".into())
                );
                assert_eq!(
                    document.targets.objects[1].get_field(NOTE),
                    Some(other_note.into())
                );
                assert_eq!(document.history.undo_len(), 0);
            }
            Ok(())
        })
    }

    #[test]
    fn eyedropper_commits_only_the_stamped_device_that_pressed() -> Result<()> {
        super::super::with_workbench_stack(|| {
            let (mut ui, mut inspector, mut document) = opened();
            let color = inspector.color.as_ref().unwrap();
            let picker = color.controller.parts().root();
            let field = inspector.picker_part(&ui.tree, "hex").unwrap();
            let baseline = document.targets.objects[0].tint;
            let arm = |ui: &mut HostedSurface,
                       inspector: &mut WorkbenchInspector,
                       document: &mut Document|
             -> Result<()> {
                // Studio swaps the sample and cancel buttons while sampling.
                let eyedropper = inspector.picker_part(&ui.tree, "eyedropper").unwrap();
                assert!(
                    ui.tree
                        .trigger(eyedropper, &EventKind::Click, ChangeSource::Mouse)
                );
                assert!(!inspector.drain_actions(ui, document, [])?.0);
                assert!(
                    inspector
                        .color
                        .as_ref()
                        .unwrap()
                        .controller
                        .eyedropper_request()
                        .is_some()
                );
                Ok(())
            };
            arm(&mut ui, &mut inspector, &mut document)?;
            let point = [550.0, 630.0];
            let sample = sample_ui_fill(&ui.tree, ui.root, picker, point)
                .ok_or("missing eyedropper sample")?;
            let id = PointerId::Mouse;
            let button = PointerButton::Primary;
            let stamp = |device, button, serial| PointerSequenceKey {
                device: InputDeviceId(device),
                pointer: id,
                button,
                sequence: PhysicalSequenceId(serial),
            };
            let send = |ui: &mut HostedSurface,
                        inspector: &mut WorkbenchInspector,
                        key: PointerSequenceKey,
                        event: InputEvent|
             -> Result<InputResponse> {
                if let Some(response) = inspector.pre_dispatch(ui, key.device, &event)? {
                    return Ok(response);
                }
                let mut response = ui.controls.dispatch_for_pointer(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    event.clone(),
                    Default::default(),
                    (Some(key.device), Some(key)),
                );
                assert_eq!(response.pointer_device, key.device);
                inspector.route_input(ui, &event, &mut response)?;
                Ok(response)
            };
            let a = stamp(8, button, 8);
            let b = stamp(9, button, 9);
            let down = PointerPhase::Down(button).at(id, point);
            let up = PointerPhase::Up(button).at(id, point);
            send(&mut ui, &mut inspector, a, down.clone())?;
            assert!(ui.tree.pointer_capture_for_device(a.device, id).is_some());
            assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
            assert!(ui.tree.pointer_capture_for_device(a.device, id).is_some());
            for event in super::super::ignored_escape_presses() {
                pointer(&mut ui, &mut inspector, event);
                assert!(ui.tree.pointer_capture_for_device(a.device, id).is_some());
            }
            let field_point = center(&ui.tree, field);
            let response = send(
                &mut ui,
                &mut inspector,
                b,
                PointerPhase::Down(button).at(id, field_point),
            )?;
            assert_eq!(response.target, Some(field));
            send(
                &mut ui,
                &mut inspector,
                b,
                PointerPhase::Up(button).at(id, field_point),
            )?;
            assert_eq!(ui.tree.focused(), Some(field));
            assert!(
                pointer(
                    &mut ui,
                    &mut inspector,
                    InputEvent::ImePreedit {
                        text: "漢".into(),
                        selection_utf16: None,
                    }
                )
                .consumed
            );
            let stroke = KeyStroke::logical(KeyCode::Escape, Default::default());
            let escape = pointer(
                &mut ui,
                &mut inspector,
                InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                },
            );
            assert!(escape.ime_owned && escape.consumed);
            assert!(ui.tree.pointer_capture_for_device(a.device, id).is_some());
            pointer(&mut ui, &mut inspector, InputEvent::KeyUp { stroke });
            send(&mut ui, &mut inspector, b, InputEvent::PointerCancel { id })?;
            assert!(
                inspector
                    .sampling_press
                    .is_some_and(|(press, _)| press.owns(a.device, id))
            );
            assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
            assert_eq!(document.targets.objects[0].tint, baseline);
            assert_eq!(document.history.undo_len(), 0);

            let secondary = PointerButton::Secondary;
            let right = stamp(a.device.0, secondary, 10);
            let result = send(
                &mut ui,
                &mut inspector,
                right,
                PointerPhase::Down(secondary).at(id, point),
            )?;
            assert!(result.consumed);
            assert!(inspector.sampling_press.is_none());
            assert!(ui.tree.pointer_capture_for_device(a.device, id).is_none());
            send(
                &mut ui,
                &mut inspector,
                right,
                PointerPhase::Up(secondary).at(id, point),
            )?;
            send(&mut ui, &mut inspector, a, up.clone())?;
            assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
            assert_eq!(document.targets.objects[0].tint, baseline);
            assert_eq!(document.history.undo_len(), 0);

            arm(&mut ui, &mut inspector, &mut document)?;
            let a = stamp(a.device.0, button, 11);
            send(&mut ui, &mut inspector, a, down)?;
            assert!(ui.tree.pointer_capture_for_device(a.device, id).is_some());
            send(&mut ui, &mut inspector, a, up)?;
            assert!(inspector.drain_actions(&mut ui, &mut document, [])?.0);
            assert_eq!(
                document.targets.objects[0].tint,
                Color {
                    a: baseline.a,
                    ..sample
                }
            );
            assert_eq!(document.history.undo_len(), 1);
            assert!(inspector.sampling_press.is_none());
            assert!(ui.tree.pointer_capture_for_device(a.device, id).is_none());
            Ok(())
        })
    }

    #[test]
    fn closing_or_unmounting_popup_retires_eyedropper_with_live_opener() -> Result<()> {
        super::super::with_workbench_stack(check_eyedropper_retirement)
    }

    fn check_eyedropper_retirement() -> Result<()> {
        for unmount in [false, true] {
            let (mut ui, mut inspector, mut document) = opened();
            let baseline = document.targets.objects[0].tint;
            let color = inspector.color.as_ref().unwrap();
            let (popup, trigger) = (color.popup, color.trigger);
            let eyedropper = inspector.picker_part(&ui.tree, "eyedropper").unwrap();
            assert!(
                ui.tree
                    .trigger(eyedropper, &EventKind::Click, ChangeSource::Mouse)
            );
            assert!(
                !inspector
                    .drain_actions(&mut ui, &mut document, [])
                    .unwrap()
                    .0
            );
            assert!(
                inspector
                    .color
                    .as_ref()
                    .unwrap()
                    .controller
                    .eyedropper_request()
                    .is_some()
            );
            assert!(inspector.controller.draft(TINT, None).is_some());
            let id = PointerId::Mouse;
            let button = PointerButton::Primary;
            let point = [550.0, 630.0];
            pointer(
                &mut ui,
                &mut inspector,
                InputEvent::PointerDown { id, button, point },
            );
            assert!(inspector.sampling_press.is_some());
            if unmount {
                assert!(ui.tree.remove_subtree(popup));
                assert!(
                    !inspector
                        .drain_actions(&mut ui, &mut document, [])
                        .unwrap()
                        .0
                );
            } else {
                assert!(ui.tree.close_layer(popup));
                inspector.flush(&mut ui).unwrap();
            }
            assert!(ui.tree.kind(trigger).is_some());
            assert!(inspector.color.is_none());
            assert!(inspector.sampling_press.is_none());
            assert!(inspector.controller.draft(TINT, None).is_none());
            pointer(
                &mut ui,
                &mut inspector,
                InputEvent::PointerUp { id, button, point },
            );
            assert!(
                !inspector
                    .drain_actions(&mut ui, &mut document, [])
                    .unwrap()
                    .0
            );
            assert_eq!(document.targets.objects[0].tint, baseline);
            assert_eq!(document.history.undo_len(), 0);
        }
        Ok(())
    }

    #[test]
    fn cancelled_drag_resyncs_document_color_before_next_alpha_edit() -> Result<()> {
        super::super::with_workbench_stack(check_cancelled_color_drag)
    }

    fn check_cancelled_color_drag() -> Result<()> {
        let (mut ui, mut inspector, mut document) = opened();
        let popup = inspector.color.as_ref().unwrap().popup;
        let swatch = inspector.picker_part(&ui.tree, "save_swatch").unwrap();
        assert!(
            ui.tree
                .trigger(swatch, &EventKind::Click, ChangeSource::Mouse)
        );
        inspector.drain_actions(&mut ui, &mut document, []).unwrap();
        let saved = inspector
            .color
            .as_ref()
            .unwrap()
            .controller
            .picker()
            .saved_swatches()
            .to_vec();
        let plane = ui.tree.find_by_key(popup, "color-picker-sv").unwrap();
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let point = center(&ui.tree, plane);
        pointer(
            &mut ui,
            &mut inspector,
            InputEvent::PointerDown { id, button, point },
        );
        assert!(
            !inspector
                .drain_actions(&mut ui, &mut document, [])
                .unwrap()
                .0
        );
        assert!(inspector.color.as_ref().unwrap().controller.is_previewing());
        let external = Color::from_linear(0.11, 0.28, 0.49, 0.84);
        document.targets.objects[0].tint = external;
        inspector.refresh(&mut ui, &document).unwrap();
        pointer(&mut ui, &mut inspector, InputEvent::PointerCancel { id });
        assert!(
            !inspector
                .drain_actions(&mut ui, &mut document, [])
                .unwrap()
                .0
        );
        let picker = inspector.color.as_ref().unwrap().controller.picker();
        assert_eq!(picker.linear(), external);
        assert_eq!(picker.saved_swatches(), saved);
        assert_eq!(document.history.undo_len(), 0);

        let alpha = inspector.picker_part(&ui.tree, "alpha_track").unwrap();
        let point = center(&ui.tree, alpha);
        pointer(
            &mut ui,
            &mut inspector,
            InputEvent::PointerDown { id, button, point },
        );
        inspector.drain_actions(&mut ui, &mut document, []).unwrap();
        pointer(
            &mut ui,
            &mut inspector,
            InputEvent::PointerUp { id, button, point },
        );
        assert!(
            inspector
                .drain_actions(&mut ui, &mut document, [])
                .unwrap()
                .0
        );
        let applied = document.targets.objects[0].tint;
        assert_ne!(applied.a, external.a);
        assert_eq!(
            Color {
                a: external.a,
                ..applied
            },
            external
        );
        assert_eq!(document.history.undo_len(), 1);
        Ok(())
    }
}
