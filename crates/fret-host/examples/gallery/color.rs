use fret_core::{InputEvent, InputResponse, NodeId, UiTree, semantics::SemanticActionRequest};
use fret_data::{DataStore, frame::PublishedAction, patch::MountedBlueprint};
use fret_host::session::HostedSurface;
use fret_inspector::{ColorPickerSession, color::ColorPickerPopover};
use fret_render::Color;

use super::Result;

pub(super) struct GalleryTint(ColorPickerSession);

impl Default for GalleryTint {
    fn default() -> Self {
        Self(ColorPickerSession::default().with_saved_swatches([
            Color::from_srgb8(0x80, 0xac, 0xde, 0xff),
            Color::from_srgb8(0xd3, 0x98, 0x66, 0xff),
        ]))
    }
}

impl GalleryTint {
    pub(super) fn open(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        trigger: NodeId,
        color: Color,
    ) -> Result<()> {
        let popover =
            ColorPickerPopover::studio(&ui.tree, mount, trigger).ok_or("Missing color picker")?;
        let path = ui.store.path("studio.gallery.tint");
        self.0
            .open_value(&mut ui.tree, &mut ui.store, mount, popover, path, color)?;
        Ok(())
    }

    pub(super) fn close(&mut self, ui: &mut HostedSurface) -> Result<()> {
        Ok(self.0.retire_value(&mut ui.tree, &mut ui.store)?)
    }

    pub(super) fn save(&mut self, ui: &mut HostedSurface) -> Result<()> {
        Ok(self.0.save_value(&mut ui.tree, &mut ui.store)?)
    }

    pub(super) fn capture(&mut self, tree: &UiTree, store: &DataStore) {
        self.0.capture_text_commits(tree, store);
    }

    pub(super) fn semantic(
        &mut self,
        ui: &mut HostedSurface,
        request: SemanticActionRequest,
    ) -> Result<bool> {
        let handled = self
            .0
            .dispatch_semantic(&mut ui.tree, &mut ui.store, ui.root, request)?;
        if handled {
            self.0.apply_value_edits(&mut ui.tree, &mut ui.store)?;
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
        self.0.handle_input(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            response,
            |_, _, _| None,
        )?;
        self.0.capture_text_commits(&ui.tree, &ui.store);
        Ok(())
    }

    pub(super) fn action(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        published: &PublishedAction,
    ) -> Result<bool> {
        let handled = self.0.handle_action(
            &mut ui.tree,
            &mut ui.store,
            mount,
            published,
            "studio.gallery.tint.channel",
        )?;
        if handled {
            self.0.apply_value_edits(&mut ui.tree, &mut ui.store)?;
        }
        Ok(handled)
    }

    pub(super) fn settle(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
    ) -> Result<()> {
        Ok(self.0.settle_value(&mut ui.tree, &mut ui.store, mount)?)
    }
}
