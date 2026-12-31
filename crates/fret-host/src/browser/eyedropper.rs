use fret_render::Color;

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
use wasm_bindgen::JsCast;

/// Availability of the browser's screen color picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserEyeDropperAvailability {
    /// A native picker can be opened.
    Supported,
    /// The API is missing or inaccessible.
    Unsupported,
}

/// Completion of a browser color request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrowserEyeDropperOutcome {
    /// Selected screen color.
    Sampled(Color),
    /// The user dismissed the picker.
    Cancelled,
    /// Sampling could not be started or completed.
    Unavailable,
}

/// Decodes only the six-digit sRGB format supplied by EyeDropper.
pub fn parse_srgb_hex(value: &str) -> Option<Color> {
    if value.len() != 7 {
        return None;
    }
    Color::from_hex(value)
}

/// One outstanding promise per window. A new request supersedes the previous one.
#[derive(Debug, Default)]
pub struct BrowserEyeDropperState {
    generation: u64,
    pending: Option<u64>,
    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    active_abort_controller: Option<wasm_bindgen::JsValue>,
}

impl BrowserEyeDropperState {
    /// Begin a request and return its identity when supported.
    pub fn begin(&mut self, availability: BrowserEyeDropperAvailability) -> Option<u64> {
        #[cfg(all(
            target_arch = "wasm32",
            any(feature = "backend-cpu", feature = "backend-wgpu")
        ))]
        {
            self.abort_active();
        }
        self.pending = None;
        if availability == BrowserEyeDropperAvailability::Unsupported {
            return None;
        }
        self.generation = self.generation.checked_add(1)?;
        self.pending = Some(self.generation);
        self.pending
    }

    /// Settle the matching request and ignore obsolete completions.
    pub fn complete(
        &mut self,
        generation: u64,
        outcome: BrowserEyeDropperOutcome,
    ) -> Option<BrowserEyeDropperOutcome> {
        if self.pending != Some(generation) {
            return None;
        }
        self.pending = None;
        #[cfg(all(
            target_arch = "wasm32",
            any(feature = "backend-cpu", feature = "backend-wgpu")
        ))]
        {
            self.active_abort_controller = None;
        }
        Some(outcome)
    }

    /// Invalidate pending work on user cancellation, window blur or visibility loss.
    pub fn cancel(&mut self) -> Option<BrowserEyeDropperOutcome> {
        #[cfg(all(
            target_arch = "wasm32",
            any(feature = "backend-cpu", feature = "backend-wgpu")
        ))]
        {
            self.abort_active();
        }
        self.pending
            .take()
            .map(|_| BrowserEyeDropperOutcome::Cancelled)
    }

    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    fn set_abort_controller(&mut self, controller: wasm_bindgen::JsValue) {
        self.active_abort_controller = Some(controller);
    }

    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    fn abort_active(&mut self) {
        let Some(controller) = self.active_abort_controller.take() else {
            return;
        };
        let Ok(abort) = js_sys::Reflect::get(&controller, &"abort".into()) else {
            return;
        };
        let Ok(abort) = abort.dyn_into::<js_sys::Function>() else {
            return;
        };
        let _ = abort.call0(&controller);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
pub use dom::{is_supported, open_promise, open_promise_for_state, promise_outcome};

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
mod dom {
    use super::{BrowserEyeDropperOutcome, BrowserEyeDropperState, parse_srgb_hex};
    use js_sys::{Array, Function, Object, Promise, Reflect};
    use wasm_bindgen::{JsCast, JsValue};

    /// Check for the EyeDropper API on this window.
    pub fn is_supported(window: &web_sys::Window) -> bool {
        Reflect::has(window.as_ref(), &"EyeDropper".into()).unwrap_or(false)
            && Reflect::get(window.as_ref(), &"EyeDropper".into())
                .is_ok_and(|value| value.is_function())
    }

    /// Invoke synchronously while the user gesture is active.
    pub fn open_promise(window: &web_sys::Window) -> Option<Promise> {
        open_promise_with_state(window, None)
    }

    /// Invoke synchronously with a cancellable browser request owned by `state`.
    pub fn open_promise_for_state(
        window: &web_sys::Window,
        state: &mut BrowserEyeDropperState,
    ) -> Option<Promise> {
        open_promise_with_state(window, Some(state))
    }

    fn open_promise_with_state(
        window: &web_sys::Window,
        mut state: Option<&mut BrowserEyeDropperState>,
    ) -> Option<Promise> {
        let constructor = Reflect::get(window.as_ref(), &"EyeDropper".into())
            .ok()?
            .dyn_into::<Function>()
            .ok()?;
        let picker = Reflect::construct(&constructor, &Array::new()).ok()?;
        let open = Reflect::get(&picker, &"open".into())
            .ok()?
            .dyn_into::<Function>()
            .ok()?;
        let controller = Reflect::get(window.as_ref(), &"AbortController".into())
            .ok()
            .and_then(|value| value.dyn_into::<Function>().ok())
            .and_then(|constructor| Reflect::construct(&constructor, &Array::new()).ok());
        let promise = if let Some(controller) = controller {
            if let Ok(signal) = Reflect::get(&controller, &"signal".into()) {
                let options = Object::new();
                if Reflect::set(&options, &"signal".into(), &signal).is_ok() {
                    if let Some(state) = state.as_deref_mut() {
                        state.set_abort_controller(controller);
                    }
                    open.call1(&picker, &options)
                } else {
                    open.call0(&picker)
                }
            } else {
                open.call0(&picker)
            }
        } else {
            open.call0(&picker)
        };
        promise.ok()?.dyn_into::<Promise>().ok()
    }

    /// Decode a promise result before checking its generation with the state machine.
    pub fn promise_outcome(result: Result<JsValue, JsValue>) -> BrowserEyeDropperOutcome {
        use BrowserEyeDropperOutcome::*;
        match result {
            Ok(value) => Reflect::get(&value, &"sRGBHex".into())
                .ok()
                .and_then(|hex| hex.as_string())
                .and_then(|hex| parse_srgb_hex(&hex))
                .map_or(Unavailable, Sampled),
            Err(error) => match Reflect::get(&error, &"name".into())
                .ok()
                .and_then(|name| name.as_string())
                .as_deref()
            {
                Some("AbortError") => Cancelled,
                _ => Unavailable,
            },
        }
    }
}
