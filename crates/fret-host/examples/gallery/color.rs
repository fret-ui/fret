use fret_core::{
    EditPhase, InputEvent, InputResponse, NodeId, UiAction, UiTree,
    semantics::SemanticActionRequest,
};
use fret_data::patch::MountedBlueprint;
use fret_data::{DataStore, UiValue, frame::PublishedAction};
use fret_host::session::HostedSurface;
use fret_inspector::color::{ColorNumber, ColorPicker, ColorPickerController, ColorPickerEvent};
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
            if picker.linear() != color {
                picker.replace_color(color)?;
            }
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

    pub(super) fn save(&mut self, ui: &mut HostedSurface) -> Result<()> {
        let Some(controller) = self.controller.as_mut() else {
            return Ok(());
        };
        Self::apply_edits(ui, controller)?;
        let current = controller.picker();
        let mut saved = current.saved_swatches().to_vec();
        if !saved.contains(&current.linear()) {
            saved.push(current.linear());
            controller.set_saved_swatches(&ui.tree, &mut ui.store, saved)?;
        }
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
        published: &PublishedAction,
    ) -> Result<bool> {
        let Some(controller) = &mut self.controller else {
            return Ok(false);
        };
        if let UiAction::Trigger {
            action, payload, ..
        } = &published.action
            && ui.store.action_interner().resolve(*action) == Some("studio.gallery.tint.channel")
        {
            let channel = payload
                .as_ref()
                .and_then(UiValue::as_object)
                .and_then(|fields| fields.get("channel"))
                .and_then(UiValue::as_str);
            let channel = match channel {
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
            controller.handle_channel_edit(
                &mut ui.tree,
                &mut ui.store,
                mount,
                published,
                channel,
            )?;
            Self::apply_edits(ui, controller)?;
            return Ok(true);
        }
        Ok(controller.handle_action(&mut ui.tree, &mut ui.store, mount, &published.action)?)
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
