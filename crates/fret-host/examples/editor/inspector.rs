use std::{iter::successors, sync::Arc};

use fret_base::CONTROL_TAGS;
use fret_core::{
    InputDeviceId, InputEvent, InputResponse, NodeId, NodeKind, UiAction, UiTree, UiValue,
    behaviors::Interaction,
    layout::Length,
    semantics::{SemanticActionRequest, SemanticsFlags},
};
use fret_data::{
    BlueprintError, DataStore, UiBlueprint,
    frame::PublishedAction,
    patch::{CompiledModule, EnvironmentScope, MountOptions},
    runtime::BundleMaterialBinding,
    runtime::MountedBundle,
    schema::{UniformDescriptor, UniformType},
};
use fret_host::{
    services::{EyedropperOutcome, EyedropperRequestId, EyedropperService},
    session::HostedSurface,
};
use fret_inspector::{
    ColorEditTarget, ColorPickerSession, DocumentId, InspectorAction, InspectorController,
    InspectorParts, InspectorPin, InspectorSession, InspectorSkinError, TargetId,
    asset::ASSET_PICKER_TAG,
    color::{ColorEdit, ColorEditKind, ColorPickerParts, ColorPickerPopover, EyedropperRequest},
};
use fret_render::{Color, MaterialId};

use super::{
    Result,
    model::{Document, SIZE, SIZE_SOFT_LIMITS},
};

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

// Keep the requesting seat and popup opening paired with the async reply.
struct SampleOrigin {
    seat: fret_core::SeatStamp,
    plane: fret_core::OccupantId,
    opening: u64,
}

pub(super) struct WorkbenchInspector {
    document: fret_inspector::DocumentId,
    folds: std::collections::BTreeMap<fret_inspector::DocumentId, fret_inspector::SectionFolds>,
    catalog_stamp: Option<(u64, u64)>,
    session: InspectorSession,
    color: ColorPickerSession<ColorEditTarget>,
    sample_target: Option<ColorEditTarget>,
    sample_origin: Option<SampleOrigin>,
    sampling: Option<(EyedropperRequest, Option<EyedropperRequestId>)>,
    sampling_identity: Option<(super::SurfaceId, DocumentId)>,
    material: BundleMaterialBinding,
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
        .map(|(name, kind, offset)| {
            UniformDescriptor::new(name.into(), kind, offset).with_required(true)
        });
        let material = BundleMaterialBinding::new("editor.color_plane", material_path, &uniforms)?;
        let selection = ui.store.path("editor.inspector_selection");
        let model =
            fret_inspector::InspectorModel::new(document.targets.document, selected.to_vec());
        let _ = ui.store.set(selection, model.to_value());
        let studio = ui.store.path("editor.inspector_studio");
        let _ = ui.store.set(studio, model.initial_studio_value());
        let projected = ui.store.path("editor.inspector_projected");
        let _ = ui.store.set(projected, UiValue::List(Default::default()));
        let rows = ui.store.path("editor.inspector_rows");
        let _ = ui.store.set(rows, UiValue::List(Default::default()));
        let module = compile_skin(skin)?;
        let mount = MountOptions::default()
            .with(|options| {
                options.track_changes = true;
                options.environment = EnvironmentScope::Shared(ui.root);
            })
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
        let mut controller = InspectorController::default();

        controller.set_soft_bounds(SIZE, SIZE_SOFT_LIMITS);
        let session = InspectorSession::attach(&ui.tree, &mut ui.store, mount, root, controller)?;
        ui.controls
            .attach(&mut ui.tree, &mut ui.store, session.mount())?;
        let mut inspector = Self {
            document: document.targets.document,
            folds: Default::default(),
            catalog_stamp: None,
            session,
            color: ColorPickerSession::default(),
            sample_target: None,
            sample_origin: None,
            sampling: None,
            sampling_identity: None,
            material,
        };
        inspector.set_selection(ui, document, selected)?;
        Ok(inspector)
    }

    pub fn needs_catalog(&self, catalog: &super::studio::Catalog) -> bool {
        self.catalog_stamp != Some(catalog.stamp())
    }

    pub fn publish_catalog(
        &mut self,
        ui: &mut HostedSurface,
        catalog: &super::studio::Catalog,
    ) -> Result<()> {
        self.session
            .publish_with_catalog(&mut ui.tree, &mut ui.store, catalog)?;
        self.catalog_stamp = Some(catalog.stamp());
        Ok(())
    }

    pub fn skin_mount(&mut self) -> &mut MountedBundle {
        self.session.mount_mut()
    }

    pub fn publish_material(&self, store: &mut DataStore, id: MaterialId) -> Result<()> {
        let path = store.path(COLOR_MATERIAL_PATH);
        if store.get(path).and_then(UiValue::as_i64) != Some(i64::from(id.0)) {
            if id == MaterialId(0) {
                let _ = store.set(path, 0.into());
                return Ok(());
            }
            let generation = store
                .material_registry_mut()
                .register(id, self.material.layout().clone())?;
            store.set_registered_material(path, id, generation)?;
        }
        Ok(())
    }

    pub fn retire_closed_color(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> std::result::Result<bool, BlueprintError> {
        let retired = self
            .color
            .retire_closed_inspector(tree, store, &mut self.session);
        if retired {
            self.sample_target = None;
            self.sample_origin = None;
            self.session
                .publish(tree, store)
                .map_err(|error| match error {
                    InspectorSkinError::Blueprint(error) => error,
                    error => BlueprintError::new(Default::default(), error.to_string()),
                })?;
            tree.request_anim_frame(tree.interaction_root(self.session.mount().root()));
        }
        Ok(retired)
    }

    pub fn capture_color_text_commits(&mut self, tree: &UiTree, store: &DataStore) {
        self.color.capture_text_commits(tree, store);
    }

    #[cfg(test)]
    pub fn targets(&self) -> Vec<TargetId> {
        self.session
            .controller()
            .targets()
            .iter()
            .map(|t| t.target)
            .collect()
    }

    pub fn set_selection(
        &mut self,
        ui: &mut HostedSurface,
        document: &Document,
        selected: &[TargetId],
    ) -> Result<()> {
        let controller = self.session.controller_mut();
        if self.document != document.targets.document {
            controller.set_pin(InspectorPin::FollowSelection);
            self.folds
                .insert(self.document, std::mem::take(&mut controller.folds));
            self.document = document.targets.document;
            controller.folds = self.folds.remove(&self.document).unwrap_or_default();
        }
        let previous = controller.targets().to_vec();
        controller.set_selection(document.targets.document, selected.iter().copied());
        if previous != controller.targets() {
            self.color
                .close_inspector(&mut ui.tree, &mut ui.store, &mut self.session);
            self.feedback(ui, "");
        }
        self.refresh(ui, document)
    }

    pub fn retire(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        self.cancel_color(ui)?;
        self.session
            .controller_mut()
            .set_pin(InspectorPin::FollowSelection);
        self.set_selection(ui, document, &[])
    }

    pub fn target_refs(&self) -> &[fret_inspector::TargetRef] {
        self.session.controller().targets()
    }

    pub fn refresh(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        self.catalog_stamp = None;
        self.session
            .controller_mut()
            .set_field_driven(super::model::DRAW_DIAMETER, true);
        self.session
            .sync_reflection(&mut ui.tree, &document.targets);
        let mount = self.session.mount();
        let _ = mount.set_local(
            &mut ui.store,
            mount.root_instance(),
            "pinned",
            (self.session.controller().pin() != InspectorPin::FollowSelection).into(),
        );
        self.color
            .sync_inspector(&mut ui.tree, &mut ui.store, &self.session)?;
        self.session.publish(&mut ui.tree, &mut ui.store)?;
        self.flush(ui)
    }

    pub fn cancel_color(&mut self, ui: &mut HostedSurface) -> Result<()> {
        self.sample_target = None;
        self.sample_origin = None;
        if self
            .color
            .close_inspector(&mut ui.tree, &mut ui.store, &mut self.session)
        {
            self.session.publish(&mut ui.tree, &mut ui.store)?;
            self.flush_mount(ui)?;
        }
        Ok(())
    }

    pub fn pre_dispatch(
        &mut self,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<Option<InputResponse>> {
        self.retire_closed_color(&mut ui.tree, &mut ui.store)?;
        // Only the fallback sampler needs to claim an outside pointer press.
        if matches!(self.sampling, Some((_, Some(_)))) {
            return Ok(None);
        }
        let consumed = self.color.pre_dispatch(
            &mut ui.tree,
            &mut ui.store,
            self.session.mount(),
            ui.root,
            device,
            event,
        )?;
        Ok(consumed.then(|| {
            let mut response = InputResponse::default();
            response.consumed = true;
            response.pointer_device = device;
            response
        }))
    }

    pub fn semantic(&mut self, ui: &mut HostedSurface, request: SemanticActionRequest) -> bool {
        self.color
            .dispatch_semantic(&mut ui.tree, &mut ui.store, ui.root, request)
            .unwrap_or(false)
    }

    pub fn route_input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> Result<()> {
        self.retire_closed_color(&mut ui.tree, &mut ui.store)?;
        self.session
            .sync_relative_draft(&mut ui.tree, &ui.controls, event, response)?;
        let surface = ui.root;
        self.color.handle_input(
            &mut ui.tree,
            &mut ui.store,
            surface,
            event,
            response,
            |tree, picker, point| sample_ui_fill(tree, surface, picker, point),
        )?;
        Ok(())
    }

    pub fn apply_action(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
        item: PublishedAction,
    ) -> Result<(bool, Option<UiAction>)> {
        let mut changed = false;
        if !item.is_deliverable_in(&ui.tree) {
            return Ok((changed, None));
        }

        if let UiAction::Trigger {
            source,
            action,
            payload: Some(value),
            ..
        } = &item.action
            && self.session.mount().is_live_node(*source)
            && ui.store.action_interner().resolve(*action) == Some("editor.inspector_section")
            && let Some(group) = value.as_str()
        {
            self.session
                .controller_mut()
                .toggle_section(&fret_inspector::GroupId(group.into()));

            self.session.publish(&mut ui.tree, &mut ui.store)?;
            self.flush(ui)?;
            return Ok((false, None));
        }
        if self.handle_picker_action(ui, &item, document)? {
            changed |= self.apply_color_events(ui, document)?;
            return Ok((changed, None));
        }
        if matches!(&item.action, UiAction::Trigger { source, action, .. }
                if self.session.mount().is_live_node(*source) && ui.store.action_interner().resolve(*action) == Some("editor.inspector_pin"))
        {
            self.toggle_pin(ui, document)?;
            return Ok((changed, None));
        }
        let result = document.edit_targets(|targets, history| {
            self.session.handle_action(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                &item,
                targets,
                history,
            )
        })?;
        match result {
            None => return Ok((false, None)),
            Some(InspectorAction::Forward) => {
                return Ok((false, Some(item.action)));
            }
            Some(InspectorAction::Handled) => {
                self.catalog_stamp = None;
            }
            Some(InspectorAction::Applied(edit)) => {
                changed |= !edit.applied().changes().is_empty();
                self.feedback(ui, "");
                self.color
                    .sync_inspector(&mut ui.tree, &mut ui.store, &self.session)?;
            }
            Some(InspectorAction::Rejected(issue)) => self.feedback(ui, issue.message().as_str()),
            Some(_) => {}
        }
        self.flush(ui)?;
        Ok((changed, None))
    }

    fn toggle_pin(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        self.color
            .close_inspector(&mut ui.tree, &mut ui.store, &mut self.session);
        let controller = self.session.controller_mut();
        match controller.pin() {
            InspectorPin::FollowSelection => {
                if let Some(&target) = controller.targets().first() {
                    controller.pin_target(target);
                }
            }
            InspectorPin::Pinned(_) => controller.set_pin(InspectorPin::FollowSelection),
            _ => controller.set_pin(InspectorPin::FollowSelection),
        }
        self.feedback(ui, "");
        self.refresh(ui, document)
    }

    fn flush(&mut self, ui: &mut HostedSurface) -> Result<()> {
        // Retire a tree-closed popover before the mount can reapply its open binding.
        self.retire_closed_color(&mut ui.tree, &mut ui.store)?;
        self.flush_mount(ui)
    }

    fn flush_mount(&mut self, ui: &mut HostedSurface) -> Result<()> {
        self.flush_controls(ui)?;
        if self.retire_closed_color(&mut ui.tree, &mut ui.store)? {
            self.flush_controls(ui)?;
        }
        Ok(())
    }

    fn flush_controls(&mut self, ui: &mut HostedSurface) -> Result<()> {
        ui.controls.flush_with_mount_deltas(
            &mut ui.tree,
            &mut ui.store,
            self.session.mount_mut(),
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
        Ok(())
    }

    fn feedback(&self, ui: &mut HostedSurface, message: &str) {
        let mount = self.session.mount();
        let _ = mount.set_local(
            &mut ui.store,
            mount.root_instance(),
            "feedback",
            message.into(),
        );
    }

    fn handle_picker_action(
        &mut self,
        ui: &mut HostedSurface,
        item: &PublishedAction,
        document: &Document,
    ) -> Result<bool> {
        let UiAction::Trigger {
            source,
            action,
            payload,
            seat,
            ..
        } = &item.action
        else {
            return Ok(false);
        };
        if self.session.mount().is_live_node(*source) {
            match ui.store.action_interner().resolve(*action) {
                Some("editor.inspector_color_show") => {
                    if let Some(row) = payload.as_ref().and_then(UiValue::as_str) {
                        self.open_color(ui, *source, row, document)?;
                    }
                    return Ok(true);
                }
                Some("editor.inspector_color_dismissed") => {
                    if self
                        .color
                        .popover()
                        .is_some_and(|popover| popover.panel() == *source)
                    {
                        self.cancel_color(ui)?;
                    }
                    return Ok(true);
                }
                _ => {}
            }
        }
        let previous = self
            .color
            .controller()
            .and_then(|picker| picker.eyedropper_request());
        let handled = self.color.handle_action(
            &mut ui.tree,
            &mut ui.store,
            self.session.mount(),
            item,
            "editor.inspector_color_channel",
        )?;
        if previous.is_none()
            && self
                .color
                .controller()
                .is_some_and(|picker| picker.eyedropper_request().is_some())
        {
            self.sample_origin = self.sample_origin(&ui.tree, *seat);
        }
        Ok(handled)
    }

    fn sample_origin(&self, tree: &UiTree, seat: fret_core::SeatId) -> Option<SampleOrigin> {
        let plane = self.color.part(tree, self.session.mount(), "plane")?;
        Some(SampleOrigin {
            seat: tree.seat_stamp(seat),
            plane: tree.occupant_id(plane)?,
            opening: tree.layer_open_generation(self.color.popover()?.panel())?,
        })
    }

    fn open_color(
        &mut self,
        ui: &mut HostedSurface,
        trigger: NodeId,
        row: &str,
        document: &Document,
    ) -> Result<()> {
        let Some(popover) = ColorPickerPopover::studio(&ui.tree, self.session.mount(), trigger)
        else {
            return Ok(());
        };
        if self
            .color
            .popover()
            .is_some_and(|open| open.panel() == popover.panel())
        {
            return self.cancel_color(ui);
        }
        let Some(target) = self.session.color_edit_target(&ui.tree, trigger, row) else {
            return Ok(());
        };
        self.session.controller_mut().refresh(&document.targets);
        if self
            .session
            .controller()
            .selected_color(target.path())
            .is_some()
        {
            self.cancel_color(ui)?;
            // Capture the same row before Begin. A target captured on completion
            // would have a transaction floor newer than the sampling request.
            self.sample_target = self.session.color_edit_target(&ui.tree, trigger, row);
            self.color.open_inspector(
                &mut ui.tree,
                &mut ui.store,
                &mut self.session,
                popover,
                target,
            )?;
            self.flush_mount(ui)?;
        }
        Ok(())
    }

    pub fn sync_eyedropper(&mut self, service: &mut EyedropperService) {
        self.sync_eyedropper_for(service, super::SCENE);
    }

    pub fn sync_eyedropper_for(
        &mut self,
        service: &mut EyedropperService,
        surface: super::SurfaceId,
    ) {
        let request = self
            .color
            .controller()
            .and_then(|picker| picker.eyedropper_request());
        let identity = request.map(|_| (surface, self.document));
        if self.sampling.map(|(request, _)| request) == request
            && self.sampling_identity == identity
        {
            return;
        }
        if let Some((_, Some(id))) = self.sampling.take()
            && service.active() == Some(id)
        {
            service.cancel();
        }
        self.sampling_identity = None;
        // Remember unavailable requests so the next frame keeps the UI sampler.
        self.sampling = request.map(|request| {
            let id = if self.sample_origin.is_some() && service.is_supported() {
                let id = service.begin();
                if id.is_none() {
                    let _ = service.poll();
                }
                id
            } else {
                None
            };
            self.sampling_identity = Some((surface, self.document));
            (request, id)
        });
    }

    pub fn cancel_eyedropper(&mut self, service: &mut EyedropperService) {
        if let Some((_, Some(id))) = self.sampling.take()
            && service.active() == Some(id)
        {
            service.cancel();
        }
        self.sampling_identity = None;
    }

    pub fn poll_eyedropper(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
        service: &mut EyedropperService,
    ) -> Result<bool> {
        self.poll_eyedropper_for(ui, document, service, super::SCENE)
    }

    pub fn poll_eyedropper_for(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
        service: &mut EyedropperService,
        surface: super::SurfaceId,
    ) -> Result<bool> {
        if self.sampling.is_some() {
            self.retire_closed_color(&mut ui.tree, &mut ui.store)?;
        }
        self.sync_eyedropper_for(service, surface);
        let Some((request, Some(id))) = self.sampling else {
            return Ok(false);
        };
        if service.active() != Some(id) {
            self.sampling = Some((request, None));
            return Ok(false);
        }
        match service.poll() {
            None => Ok(false),
            Some(EyedropperOutcome::Unavailable) => {
                self.sampling = Some((request, None));
                Ok(false)
            }
            Some(outcome) => {
                self.sampling = None;
                self.sampling_identity = None;
                self.resolve_eyedropper(ui, document, request, outcome)
            }
        }
    }

    fn resolve_eyedropper(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
        request: EyedropperRequest,
        outcome: EyedropperOutcome,
    ) -> Result<bool> {
        // ColorPickerSession exposes its picker read-only. Finish the existing
        // Begin through the inspector's transaction sink, then retire the popup.
        let mut changed = false;
        if let EyedropperOutcome::Sampled(color) = outcome
            && let Some(target) = self.sample_target.as_ref()
            && let Some(picker) = self.color.controller()
            && picker.eyedropper_request() == Some(request)
            && self.color.is_current(&ui.tree, &ui.store, &self.session)
            && let Some(origin) = &self.sample_origin
            && self
                .color
                .popover()
                .and_then(|panel| ui.tree.layer_open_generation(panel.panel()))
                == Some(origin.opening)
            && ui.tree.is_seat_stamp_live(origin.seat)
            && origin.plane.is_live_in(&ui.tree)
            && !ui
                .tree
                .semantic_flags(picker.parts().root())
                .intersects(SemanticsFlags::READ_ONLY | SemanticsFlags::DISABLED)
            && ui.tree.can_interact_for_seat(
                ui.root,
                origin.seat.seat,
                origin.plane.node(),
                Interaction::Edit,
            )
        {
            let before = picker.picker().linear();
            let edit = ColorEdit::new(
                request.id,
                fret_core::EditPhase::Commit,
                ColorEditKind::Eyedropper,
                before,
                Color {
                    a: before.a,
                    ..color
                },
            );
            // Borrow the mount and the controller independently for this edit.
            let mut controller = std::mem::take(self.session.controller_mut());
            controller.refresh(&document.targets);
            let receipt = document.edit(|sink| {
                controller.route_color_edit(target, &ui.tree, self.session.mount(), edit, sink)
            });
            *self.session.controller_mut() = controller;
            match receipt {
                Ok(Some(receipt)) => {
                    changed = !receipt.applied().changes().is_empty();
                    self.feedback(ui, "");
                }
                Ok(None) => {}
                Err(issue) => self.feedback(ui, issue.message()),
            }
        }
        self.cancel_color(ui)?;
        Ok(changed)
    }

    pub fn apply_color_events(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
    ) -> Result<bool> {
        if self.retire_closed_color(&mut ui.tree, &mut ui.store)? {
            self.flush_mount(ui)?;
        }
        let settled_text =
            self.color
                .settle_text_commits(&mut ui.tree, &mut ui.store, self.session.mount())?;
        let result = document.edit_targets(|targets, history| {
            self.color.settle_inspector(
                &mut ui.tree,
                &mut ui.store,
                &mut self.session,
                targets,
                history,
            )
        })?;
        if let Some(issue) = result.issue {
            self.feedback(ui, issue.message());
        } else if result.changed {
            self.feedback(ui, "");
        }
        if result.closed {
            self.color
                .close_inspector(&mut ui.tree, &mut ui.store, &mut self.session);
        }
        if result.changed {
            self.refresh(ui, document)?;
        } else if result.refresh || result.closed {
            self.session.publish(&mut ui.tree, &mut ui.store)?;
            self.retire_closed_color(&mut ui.tree, &mut ui.store)?;
        }
        if settled_text || result.closed {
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
    use fret_base::PartId;
    use fret_core::{
        ChangeSource, EditMode, EditPhase, EventKind, KeyCode, KeyStroke, Modifiers, PointerButton,
        PointerId,
        input::{PhysicalSequenceId, PointerPhase, PointerSequenceKey},
        text::TextLayoutCache,
        value::VectorChannel,
    };
    use fret_data::UiReflect;
    use fret_data::WriterAuthority;

    impl WorkbenchInspector {
        fn apply_actions(
            &mut self,
            ui: &mut HostedSurface,
            document: &mut Document,
            actions: impl IntoIterator<Item = PublishedAction>,
        ) -> Result<(bool, Vec<UiAction>)> {
            let mut changed = self.apply_color_events(ui, document)?;
            let mut forwarded = Vec::new();
            for item in actions {
                let (applied, action) = self.apply_action(ui, document, item)?;
                changed |= applied;
                forwarded.extend(action);
            }
            Ok((changed, forwarded))
        }

        fn drain_actions<const N: usize>(
            &mut self,
            ui: &mut HostedSurface,
            document: &mut Document,
            mut peers: [&mut MountedBundle; N],
        ) -> Result<(bool, Vec<UiAction>)> {
            self.capture_color_text_commits(&ui.tree, &ui.store);
            let batch = ui.publish_with_mount_deltas(
                &mut Default::default(),
                std::iter::once(self.session.mount_mut())
                    .chain(peers.iter_mut().map(|peer| &mut **peer)),
                |_, _, _, _| {},
            )?;
            self.apply_actions(ui, document, batch.into_published_actions())
        }
    }

    fn opened() -> (
        Box<HostedSurface>,
        WorkbenchInspector,
        super::super::model::DocumentStore,
    ) {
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
            inspector
                .color
                .is_current(&ui.tree, &ui.store, &inspector.session),
            "swatch bounds: {:?}",
            ui.tree.visual_bounds(trigger)
        );
        (ui, inspector, document)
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

    fn published_tint(store: &DataStore) -> Color {
        let rows = store.find_path("editor.inspector_rows").unwrap();
        let row = store
            .get(rows)
            .and_then(UiValue::as_list)
            .unwrap()
            .iter()
            .filter_map(UiValue::as_object)
            .find(|row| row["role"].as_str() == Some("field") && row["path"].as_str() == Some(TINT))
            .unwrap();
        row.get("color_value")
            .and_then(UiValue::as_color)
            .expect("published tint swatch")
    }

    #[test]
    fn exposure_live_cancel_and_commit_project_the_tint_swatch() -> Result<()> {
        let (mut ui, mut inspector, mut document) = opened();
        let baseline = document.targets.objects[0].tint;
        let track = inspector
            .color
            .part(&ui.tree, inspector.session.mount(), "exposure_track")
            .unwrap();
        let bounds = ui.tree.visual_bounds(track).unwrap();
        let start = center(&ui.tree, track);
        let end = [start[0] + bounds.width * 0.2, start[1]];
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;

        assert_eq!(published_tint(&ui.store), baseline);
        for commit in [false, true] {
            assert!(
                pointer(
                    &mut ui,
                    &mut inspector,
                    InputEvent::PointerDown {
                        id,
                        button,
                        point: start
                    }
                )
                .consumed
            );
            assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
            assert!(
                pointer(
                    &mut ui,
                    &mut inspector,
                    InputEvent::PointerMove {
                        id,
                        point: end,
                        delta: [end[0] - start[0], 0.0],
                    }
                )
                .consumed
            );
            assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
            let preview = published_tint(&ui.store);
            let picker = inspector.color.controller().unwrap().picker().linear();
            assert_ne!(preview, baseline);
            assert_eq!(preview.a, baseline.a);
            for (actual, expected) in preview.to_array().into_iter().zip(picker.to_array()) {
                assert!((actual - expected).abs() < 1e-5, "{actual} vs {expected}");
            }
            assert_eq!(document.targets.objects[0].tint, baseline);
            let terminal = if commit {
                InputEvent::PointerUp {
                    id,
                    button,
                    point: end,
                }
            } else {
                InputEvent::PointerCancel { id }
            };
            pointer(&mut ui, &mut inspector, terminal);
            assert_eq!(
                inspector.drain_actions(&mut ui, &mut document, [])?.0,
                commit
            );
            let expected = if commit { preview } else { baseline };
            assert_eq!(published_tint(&ui.store), expected);
            assert_eq!(document.targets.objects[0].tint, expected);
            assert!(inspector.session.controller().draft(TINT, None).is_none());
        }
        assert_eq!(document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn closing_or_unmounting_a_preview_republishes_the_tint_swatch() -> Result<()> {
        for dismissal in ["cancel", "close layer", "unmount"] {
            let (mut ui, mut inspector, mut document) = opened();
            let baseline = document.targets.objects[0].tint;
            let panel = inspector.color.popover().unwrap().panel();
            let plane = inspector
                .color
                .part(&ui.tree, inspector.session.mount(), "plane")
                .unwrap();
            let point = center(&ui.tree, plane);
            assert!(
                pointer(
                    &mut ui,
                    &mut inspector,
                    InputEvent::PointerDown {
                        id: PointerId::Mouse,
                        button: PointerButton::Primary,
                        point,
                    }
                )
                .consumed
            );
            assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
            assert_ne!(published_tint(&ui.store), baseline);
            match dismissal {
                "cancel" => inspector.cancel_color(&mut ui)?,
                "close layer" => {
                    assert!(ui.tree.close_layer(panel));
                    inspector.flush(&mut ui)?;
                }
                "unmount" => {
                    assert!(ui.tree.remove_subtree(panel));
                    assert!(!inspector.drain_actions(&mut ui, &mut document, [])?.0);
                }
                _ => unreachable!(),
            }
            assert_eq!(published_tint(&ui.store), baseline, "{dismissal}");
            assert!(inspector.color.popover().is_none());
            assert!(inspector.session.controller().draft(TINT, None).is_none());
            assert_eq!(document.targets.objects[0].tint, baseline);
            assert_eq!(document.history.undo_len(), 0);
        }
        Ok(())
    }

    #[test]
    fn editor_uint_binds_exact_decimal_text_to_the_unsigned_row() -> Result<()> {
        use fret_inspector::{DocumentEdit, EditHistory, InspectorTargets, TargetRef};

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
                (target.document == super::super::model::DOCUMENT && target.target == TargetId(0))
                    .then_some(self)
            }
            fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
                (target.document == super::super::model::DOCUMENT && target.target == TargetId(0))
                    .then_some(self)
            }
        }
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
            inspector.session.sync_reflection(&mut ui.tree, count);
            inspector.session.publish(&mut ui.tree, &mut ui.store)?;
            inspector.flush(ui)?;
            ui.layout(super::super::screen(super::super::SIZE), text)?;
            let input = inspector
                .session
                .mount()
                .live_nodes()
                .find(|&node| {
                    ui.tree.text_edit(node).is_some()
                        && ui
                            .tree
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
            let batch = ui.publish_with_mount_deltas(
                text,
                [inspector.session.mount_mut()],
                |_, _, _, _| {},
            )?;
            let mut commits = 0;
            let mut history = EditHistory::<DocumentEdit>::default();
            for action in batch.actions() {
                let result = inspector.session.handle_action(
                    &mut ui.tree,
                    &mut ui.store,
                    &mut ui.controls,
                    action,
                    count,
                    &mut history,
                )?;
                match result {
                    Some(InspectorAction::Applied(_)) => commits += 1,
                    Some(InspectorAction::Handled) => {}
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
    }

    #[test]
    fn projected_scrub_settles_once_and_only_after_publication() -> Result<()> {
        for (external_change, invalid_publication) in [(false, false), (true, false), (false, true)]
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
                .session
                .mount()
                .live_nodes()
                .find(|&node| {
                    ui.tree
                        .semantic_node(node)
                        .is_some_and(|semantic| semantic.label.as_deref() == Some("Position Y"))
                })
                .ok_or("Missing Position Y input")?;
            let owner = ui.controls.part_owner(input).unwrap();
            let control = ui.controls.state(owner.control()).unwrap();
            let handle = control.part(PartId("handle")).unwrap();
            let path = inspector
                .session
                .mount()
                .write_binding(control.node(), "value")
                .unwrap()
                .path();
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
                    [inspector.session.mount_mut()],
                    |_, _, _, _| {},
                )?;
                assert_eq!(batch.actions().len(), expected.len());
                for (published, &(phase, delta)) in batch.actions().iter().zip(expected) {
                    let edit = published.edit.as_ref().expect("published scrub edit");
                    assert_eq!(edit.tx(), *transaction.get_or_insert(edit.tx()));
                    assert_eq!(edit.phase(), phase);
                    assert_eq!(edit.mode(), &EditMode::RelativeDelta(delta));
                    assert_eq!(
                        published.writer,
                        Some(WriterAuthority::ProjectedHostPath {
                            local: path,
                            host: inspector.session.parts().rows,
                        })
                    );
                }
                Ok(inspector
                    .apply_actions(ui, document, batch.into_published_actions())?
                    .0)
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
                        .session
                        .controller()
                        .draft(POSITION, Some(VectorChannel::Y))
                        .unwrap()
                        .mode(),
                    &EditMode::RelativeDelta(expected.last().unwrap().1)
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
    }

    #[test]
    fn native_text_row_commits_through_the_published_projection() -> Result<()> {
        let mut text = super::super::editor_fonts(false);
        let (editor, mut ui, _, _) = super::super::Editor::new(&mut text)?;
        let mut inspector = editor.workspace.inspector;
        let mut document = editor.workspace.document;
        assert!(document.targets.objects[0].set_field(NOTE, "Original".into()));
        inspector.set_selection(&mut ui, &document, &[TargetId(0)])?;
        ui.layout(super::super::screen(super::super::SIZE), &mut text)?;

        let (input, path) = inspector
            .session
            .mount()
            .live_nodes()
            .find_map(|node| {
                if ui.tree.semantic_node(node)?.label.as_deref() != Some("Note") {
                    return None;
                }
                Some((
                    node,
                    inspector
                        .session
                        .mount()
                        .write_binding(node, "value")?
                        .path(),
                ))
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
        let batch = ui.publish_with_mount_deltas(
            &mut text,
            [inspector.session.mount_mut()],
            |_, _, _, _| {},
        )?;
        assert!(batch.actions().iter().any(|item| {
            matches!(&item.action, UiAction::SetPath { source, phase: EditPhase::Commit, .. }
                    if *source == input)
                && item.writer
                    == Some(WriterAuthority::ProjectedHostPath {
                        local: path,
                        host: inspector.session.parts().rows,
                    })
        }));
        assert_eq!(ui.store.get(path), Some(&"Original".into()));
        assert_eq!(
            document.targets.objects[0].get_field(NOTE),
            Some("Original".into())
        );
        assert!(
            inspector
                .apply_actions(&mut ui, &mut document, batch.into_published_actions())?
                .0
        );
        assert_eq!(
            document.targets.objects[0].get_field(NOTE),
            Some("Revised".into())
        );
        assert_eq!(ui.store.get(path), Some(&"Revised".into()));
        assert_eq!(document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn selection_switch_retires_uncommitted_text_even_for_equal_values() -> Result<()> {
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
                inspector.session.mount().live_nodes().find(|&node| {
                    ui.tree
                        .semantic_node(node)
                        .is_some_and(|semantic| semantic.label.as_deref() == Some("Note"))
                        && inspector
                            .session
                            .mount()
                            .write_binding(node, "value")
                            .is_some()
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
                [inspector.session.mount_mut()],
                |_, _, _, _| {},
            )?;
            let delayed = published.into_published_actions().into_iter().find(|item| {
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
    }

    #[test]
    fn eyedropper_commits_only_the_stamped_device_that_pressed() -> Result<()> {
        let (mut ui, mut inspector, mut document) = opened();
        let picker = inspector.color.controller().unwrap().parts().root();
        let field = inspector
            .color
            .part(&ui.tree, inspector.session.mount(), "hex")
            .unwrap();
        let baseline = document.targets.objects[0].tint;
        let arm = |ui: &mut HostedSurface,
                   inspector: &mut WorkbenchInspector,
                   document: &mut Document|
         -> Result<()> {
            // Studio swaps the sample and cancel buttons while sampling.
            let eyedropper = inspector
                .color
                .part(&ui.tree, inspector.session.mount(), "eyedropper")
                .unwrap();
            assert!(
                ui.tree
                    .trigger(eyedropper, &EventKind::Click, ChangeSource::Mouse)
            );
            assert!(!inspector.drain_actions(ui, document, [])?.0);
            assert!(
                inspector
                    .color
                    .controller()
                    .unwrap()
                    .eyedropper_request()
                    .is_some()
            );
            Ok(())
        };
        arm(&mut ui, &mut inspector, &mut document)?;
        let point = [550.0, 630.0];
        let sample =
            sample_ui_fill(&ui.tree, ui.root, picker, point).ok_or("missing eyedropper sample")?;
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
        assert!(inspector.color.sampling_contact() == Some((a.device, id)));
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
        assert!(inspector.color.sampling_contact().is_none());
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
        assert!(inspector.color.sampling_contact().is_none());
        assert!(ui.tree.pointer_capture_for_device(a.device, id).is_none());
        Ok(())
    }

    #[test]
    fn closing_or_unmounting_popup_retires_eyedropper_with_live_opener() -> Result<()> {
        check_eyedropper_retirement()
    }

    fn check_eyedropper_retirement() -> Result<()> {
        for unmount in [false, true] {
            let (mut ui, mut inspector, mut document) = opened();
            let baseline = document.targets.objects[0].tint;
            let popover = inspector.color.popover().unwrap();
            let (popup, trigger) = (popover.panel(), popover.trigger());
            let eyedropper = inspector
                .color
                .part(&ui.tree, inspector.session.mount(), "eyedropper")
                .unwrap();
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
                    .controller()
                    .unwrap()
                    .eyedropper_request()
                    .is_some()
            );
            assert!(inspector.session.controller().draft(TINT, None).is_some());
            let id = PointerId::Mouse;
            let button = PointerButton::Primary;
            let point = [550.0, 630.0];
            pointer(
                &mut ui,
                &mut inspector,
                InputEvent::PointerDown { id, button, point },
            );
            assert!(inspector.color.sampling_contact().is_some());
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
            assert!(inspector.color.popover().is_none());
            assert!(inspector.color.sampling_contact().is_none());
            assert!(inspector.session.controller().draft(TINT, None).is_none());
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
        check_cancelled_color_drag()
    }

    fn check_cancelled_color_drag() -> Result<()> {
        let (mut ui, mut inspector, mut document) = opened();
        let popup = inspector.color.popover().unwrap().panel();
        let swatch = inspector
            .color
            .part(&ui.tree, inspector.session.mount(), "save_swatch")
            .unwrap();
        assert!(
            ui.tree
                .trigger(swatch, &EventKind::Click, ChangeSource::Mouse)
        );
        inspector.drain_actions(&mut ui, &mut document, []).unwrap();
        let saved = inspector
            .color
            .controller()
            .unwrap()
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
        assert!(inspector.color.controller().unwrap().is_previewing());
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
        let picker = inspector.color.controller().unwrap().picker();
        assert_eq!(picker.linear(), external);
        assert_eq!(picker.saved_swatches(), saved);
        assert_eq!(document.history.undo_len(), 0);

        let alpha = inspector
            .color
            .part(&ui.tree, inspector.session.mount(), "alpha_track")
            .unwrap();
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
