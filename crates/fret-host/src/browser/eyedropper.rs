use fret_render::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserEyeDropperAvailability {
    Supported,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrowserEyeDropperOutcome {
    Sampled(Color),
    Cancelled,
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
}

impl BrowserEyeDropperState {
    pub fn begin(&mut self, availability: BrowserEyeDropperAvailability) -> Option<u64> {
        self.pending = None;
        if availability == BrowserEyeDropperAvailability::Unsupported {
            return None;
        }
        self.generation = self.generation.checked_add(1)?;
        self.pending = Some(self.generation);
        self.pending
    }

    pub fn complete(
        &mut self,
        generation: u64,
        outcome: BrowserEyeDropperOutcome,
    ) -> Option<BrowserEyeDropperOutcome> {
        if self.pending != Some(generation) {
            return None;
        }
        self.pending = None;
        Some(outcome)
    }

    /// Invalidate pending work on user cancellation, window blur or visibility loss.
    pub fn cancel(&mut self) -> Option<BrowserEyeDropperOutcome> {
        self.pending
            .take()
            .map(|_| BrowserEyeDropperOutcome::Cancelled)
    }
}

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
pub use dom::{is_supported, open_promise, promise_outcome};

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
mod dom {
    use super::{BrowserEyeDropperOutcome, parse_srgb_hex};
    use js_sys::{Array, Function, Promise, Reflect};
    use wasm_bindgen::{JsCast, JsValue};

    pub fn is_supported(window: &web_sys::Window) -> bool {
        Reflect::has(window.as_ref(), &"EyeDropper".into()).unwrap_or(false)
            && Reflect::get(window.as_ref(), &"EyeDropper".into())
                .is_ok_and(|value| value.is_function())
    }

    /// Invoke synchronously while the user gesture is active.
    pub fn open_promise(window: &web_sys::Window) -> Option<Promise> {
        let constructor = Reflect::get(window.as_ref(), &"EyeDropper".into())
            .ok()?
            .dyn_into::<Function>()
            .ok()?;
        let picker = Reflect::construct(&constructor, &Array::new()).ok()?;
        let open = Reflect::get(&picker, &"open".into())
            .ok()?
            .dyn_into::<Function>()
            .ok()?;
        open.call0(&picker).ok()?.dyn_into::<Promise>().ok()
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
