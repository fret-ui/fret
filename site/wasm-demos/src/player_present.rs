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

macro_rules! bind_player {
    ($presenter:ident) => {
        #[wasm_bindgen]
        impl $presenter {
            pub fn present(&mut self, player: &WebPlayer) -> Result<Option<DrawStats>, JsError> {
                self.present_frame(player.frame_for_present())
            }

            pub fn present_editor(&mut self, editor: &PlaygroundEditor) -> Result<u32, JsError> {
                Ok(self
                    .present_frame(editor.frame_for_present())?
                    .map_or(0, |stats| stats.draw_calls))
            }
        }
    };
}
bind_player!(CpuPresenter);
bind_player!(GpuPresenter);
