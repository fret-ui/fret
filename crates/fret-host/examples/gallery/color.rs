use fret_core::{
    EditPhase, InputEvent, InputResponse, NodeId, UiAction, UiTree,
    semantics::SemanticActionRequest,
};
use fret_data::DataStore;
use fret_data::patch::MountedBlueprint;
use fret_host::session::HostedSurface;
use fret_inspector::color::{ColorPicker, ColorPickerController, ColorPickerEvent};
use fret_render::Color;

use super::Result;

#[derive(Default)]
pub(super) struct GalleryTint {
    controller: Option<ColorPickerController>,
    previous: Option<ColorPicker>,
}

impl GalleryTint {
    pub(super) fn open(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        scope: NodeId,
        color: Color,
    ) -> Result<()> {
        self.close(ui)?;
        let picker = if let Some(mut picker) = self.previous.take() {
            picker.replace_color(color)?;
            picker
        } else {
            let mut picker = ColorPicker::new(color)?;
            picker.set_saved_swatches([
                Color::from_srgb8(0x80, 0xac, 0xde, 0xff),
                Color::from_srgb8(0xd3, 0x98, 0x66, 0xff),
            ])?;
            picker
        };
        self.controller = Some(ColorPickerController::attach(
            &mut ui.tree,
            &mut ui.store,
            mount,
            scope,
            picker,
        )?);
        Ok(())
    }

    pub(super) fn close(&mut self, ui: &mut HostedSurface) -> Result<()> {
        if let Some(mut controller) = self.controller.take() {
            let closed = controller.close(&mut ui.tree, &mut ui.store);
            let settled = Self::apply_edits(ui, &mut controller);
            self.previous = Some(controller.detach(&mut ui.tree));
            closed?;
            settled?;
        }
        Ok(())
    }

    pub(super) fn update(
        &mut self,
        ui: &mut HostedSurface,
        edit: Option<&fret_data::UiValue>,
    ) -> Result<()> {
        use fret_inspector::color::ColorNumber;
        let Some(controller) = self.controller.as_mut() else {
            return Ok(());
        };
        let current = controller.picker();
        let Some(edit) = edit else {
            let mut saved = current.saved_swatches().to_vec();
            if !saved.contains(&current.linear()) {
                saved.push(current.linear());
                controller.set_saved_swatches(&ui.tree, &mut ui.store, saved)?;
            }
            return Ok(());
        };
        let fields = edit.as_object().ok_or("Missing tint edit")?;
        let channel = match fields.get("channel").and_then(|v| v.as_str()) {
            Some("hue") => ColorNumber::Hue,
            Some("saturation") => ColorNumber::Saturation,
            Some("tone") => ColorNumber::Tone,
            Some("red") => ColorNumber::Red,
            Some("green") => ColorNumber::Green,
            Some("blue") => ColorNumber::Blue,
            Some("alpha") => ColorNumber::Alpha,
            Some("exposure") => ColorNumber::Exposure,
            _ => return Err("Unknown tint channel".into()),
        };
        let value = fields
            .get("value")
            .and_then(|v| v.as_f64())
            .ok_or("Missing channel value")?;
        let mut picker = ColorPicker::new(current.linear())?;
        picker.set_plane(current.plane());
        picker.set_readout(current.readout());
        picker.set_number(channel, value)?;
        let color = picker.linear();
        controller.replace_color(&mut ui.tree, &mut ui.store, color)?;
        let path = ui.store.path("studio.gallery.tint");
        let _ = ui.store.set(path, color.into());
        Ok(())
    }

    pub(super) fn capture(&mut self, tree: &UiTree, store: &DataStore) {
        if let Some(controller) = &mut self.controller {
            controller.capture_text_commits(tree, store);
        }
    }

    pub(super) fn semantic(
        &mut self,
        ui: &mut HostedSurface,
        request: SemanticActionRequest,
    ) -> Result<bool> {
        let Some(controller) = &mut self.controller else {
            return Ok(false);
        };
        let handled =
            controller.dispatch_semantic(&mut ui.tree, &mut ui.store, ui.root, request)?;
        if handled {
            Self::apply_edits(ui, controller)?;
            ui.tree.request_anim_frame(ui.root);
        }
        Ok(handled)
    }

    pub(super) fn input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> Result<()> {
        if let Some(controller) = &mut self.controller {
            controller.handle_input(&mut ui.tree, &mut ui.store, ui.root, event, response)?;
            controller.capture_text_commits(&ui.tree, &ui.store);
        }
        Ok(())
    }

    pub(super) fn action(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        action: &UiAction,
    ) -> Result<bool> {
        Ok(if let Some(controller) = &mut self.controller {
            controller.handle_action(&mut ui.tree, &mut ui.store, mount, action)?
        } else {
            false
        })
    }

    pub(super) fn settle(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
    ) -> Result<()> {
        let Some(controller) = &mut self.controller else {
            return Ok(());
        };
        controller.settle_text_commits(&mut ui.tree, &mut ui.store, mount)?;
        Self::apply_edits(ui, controller)?;
        controller.sync_semantics(&mut ui.tree);
        Ok(())
    }

    fn apply_edits(ui: &mut HostedSurface, controller: &mut ColorPickerController) -> Result<()> {
        let path = ui.store.path("studio.gallery.tint");
        let events: Vec<_> = controller.drain_events().collect();
        for event in events {
            if let ColorPickerEvent::Edit(edit) = event {
                let color = if edit.phase == EditPhase::Cancel {
                    edit.before
                } else {
                    edit.after
                };
                let _ = ui.store.set(path, color.into());
                if edit.phase == EditPhase::Commit {
                    controller.accept_edit(&mut ui.tree, &mut ui.store, edit.tx, color)?;
                }
            }
        }
        Ok(())
    }
}
