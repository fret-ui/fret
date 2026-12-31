//! Browser input and accessibility state shared by Canvas2D and WebGPU hosts.
//!
//! The browser calls the adapter synchronously from DOM event handlers. Geometry is in CSS
//! pixels. The host feeds projection changes to its DOM and drives presentation separately.

mod aria;
mod clipboard;
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
mod dom;
mod drop;
mod eyedropper;
mod gamepad;
mod ime;
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
mod presenter;

pub use aria::{AriaId, AriaNode, AriaProjection, AriaProjector};
pub use clipboard::{
    ClipboardEventData, dispatch_activated_clipboard, dispatch_activated_clipboard_for_seat,
    native_clipboard, native_clipboard_for_seat, native_clipboard_with_controls,
    native_clipboard_with_controls_for_seat,
};
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
pub use dom::BrowserDom;
pub use drop::{
    BrowserDropEffect, BrowserDropHandleId, BrowserFileDrop, BrowserFileDropResult, BrowserFileMeta,
};
pub use eyedropper::{
    BrowserEyeDropperAvailability, BrowserEyeDropperOutcome, BrowserEyeDropperState, parse_srgb_hex,
};
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
pub use eyedropper::{is_supported, open_promise, open_promise_for_state, promise_outcome};
pub use gamepad::{
    BrowserGamepadEvent, BrowserGamepadFamily, BrowserGamepadPoller, BrowserGamepadSnapshot,
};
pub use ime::{
    BrowserInputPhase, BrowserKeyDown, BrowserTextEdit, BrowserTextResult, ImeProxy,
    ImeProxySnapshot, SurroundingText,
};
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
pub use presenter::{BrowserPresentError, BrowserPresenter};

use fret_core::{KeyCode, KeyStroke, SeatId, UiCue, UiTree, input::ShortcutPlatform};
use fret_render::Rect;

/// CSS coordinates for the canvas content and `visualViewport` within the layout viewport.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct BrowserCoordinates {
    /// Canvas content origin in layout-viewport CSS pixels.
    pub canvas_origin: [f32; 2],
    /// Visual viewport origin in layout-viewport CSS pixels.
    pub visual_viewport_offset: [f32; 2],
}

impl BrowserCoordinates {
    /// Locates the canvas and visual viewport in layout-viewport CSS pixels.
    pub const fn new(canvas_origin: [f32; 2], visual_viewport_offset: [f32; 2]) -> Self {
        Self {
            canvas_origin,
            visual_viewport_offset,
        }
    }

    /// Converts a visual viewport point to logical canvas coordinates.
    pub fn canvas_point(self, point: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|axis| {
            point[axis] + self.visual_viewport_offset[axis] - self.canvas_origin[axis]
        })
    }

    /// Places a logical Fret rectangle relative to the visual viewport.
    pub fn css_rect(self, rect: Rect) -> Rect {
        rect.translated(std::array::from_fn(|axis| {
            self.canvas_origin[axis] - self.visual_viewport_offset[axis]
        }))
    }
}

/// Per-canvas input state. Feed Tab and assistive entry here before reconciling projections.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct BrowserInput {
    /// Composition and text input state for this canvas.
    pub ime: ImeProxy,
    /// Assistive projection state for this canvas.
    pub aria: AriaProjector,
}

impl BrowserInput {
    /// Binds text and assistive input to the same seat.
    pub fn with_seat(seat: SeatId) -> Self {
        Self {
            ime: ImeProxy::with_seat(seat),
            aria: AriaProjector::with_seat(seat),
        }
    }

    /// Route a returned dispatch event with [`ImeProxy::dispatch_key`].
    /// Activates accessibility on a non-composing Tab press and routes the key through the IME.
    pub fn key_down(
        &mut self,
        stroke: KeyStroke,
        repeat: bool,
        dom_composing: bool,
        monotonic_ns: u64,
        shortcuts: ShortcutPlatform,
    ) -> BrowserKeyDown {
        if stroke.key == KeyCode::Tab && !dom_composing {
            self.aria.activate();
        }
        self.ime
            .key_down(stroke, repeat, dom_composing, monotonic_ns, shortcuts)
    }
}

/// Drains queued audio/haptic [`UiCue`] entries emitted during the turn and forwards each one to
/// `on_cue`, returning the number of drained cues.
pub fn drain_cues(tree: &mut UiTree, mut on_cue: impl FnMut(UiCue)) -> usize {
    let mut count = 0;
    for cue in tree.drain_cues() {
        on_cue(cue);
        count += 1;
    }
    count
}
