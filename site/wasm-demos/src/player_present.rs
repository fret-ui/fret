//! Playground-specific bindings for the shared frame presenters.
#![forbid(unsafe_code)]
use crate::{
    WebPlayer,
    editor::PlaygroundEditor,
    frame::PresentableFrame,
    present::{CpuPresenter, DrawStats, GpuPresenter},
};
use wasm_bindgen::prelude::*;

impl WebPlayer {
    fn frame_for_present(&self) -> PresentableFrame<'_> {
        let ui = &self.session;
        PresentableFrame {
            source: self.source_id,
            size: ui.size,
            painted: ui.painted,
            list: &ui.list,
            text: &ui.text,
            damage: ui.paint.damage_region(),
        }
    }
}

#[wasm_bindgen]
impl CpuPresenter {
    pub fn present(&mut self, player: &WebPlayer) -> Result<Option<DrawStats>, JsError> {
        self.sync_textures(
            player
                .session
                .decoded_textures()
                .map(|tex| (tex.id, tex.size, tex.rgba.as_ref())),
        )?;
        self.present_frame(player.frame_for_present())
    }

    pub fn present_editor(&mut self, editor: &PlaygroundEditor) -> Result<u32, JsError> {
        Ok(self
            .present_frame(editor.frame_for_present())?
            .map_or(0, |stats| stats.draw_calls))
    }
}

#[wasm_bindgen]
impl GpuPresenter {
    pub fn present(&mut self, player: &WebPlayer) -> Result<Option<DrawStats>, JsError> {
        if player.session.uses_liquid_glass() {
            self.ensure_liquid_glass_material()?;
        }
        self.sync_textures(
            player
                .session
                .decoded_textures()
                .map(|tex| (tex.id, tex.size, tex.rgba.as_ref())),
        )?;
        self.present_frame(player.frame_for_present())
    }

    pub fn present_editor(&mut self, editor: &PlaygroundEditor) -> Result<u32, JsError> {
        Ok(self
            .present_frame(editor.frame_for_present())?
            .map_or(0, |stats| stats.draw_calls))
    }
}
