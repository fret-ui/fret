#![deny(unsafe_code)]

#[cfg(any(target_arch = "wasm32", test))]
mod input_roles;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
mod allocations;
#[cfg(target_arch = "wasm32")]
mod input;
#[cfg(target_arch = "wasm32")]
mod present;
#[cfg(target_arch = "wasm32")]
mod session;
#[cfg(target_arch = "wasm32")]
mod source;

#[cfg(target_arch = "wasm32")]
use std::{fmt::Display, sync::atomic::Ordering::Relaxed};

#[cfg(target_arch = "wasm32")]
use fret_core::{
    ClipboardIntent, InputEvent, NodeId, PointerId, UiTree, input::PointerPhase,
    text::TextLayoutCache,
};
#[cfg(target_arch = "wasm32")]
use serde::Serialize;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use web_sys::Performance;

#[cfg(target_arch = "wasm32")]
use session::{Session, Size, Survivors};
#[cfg(target_arch = "wasm32")]
use source::{Diagnostic, Highlight};

#[cfg(target_arch = "wasm32")]
fn error(message: impl Display) -> JsError {
    JsError::new(&message.to_string())
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct WebPlayer {
    session: Session,
    performance: Performance,
    highlight: bool,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct TickSample {
    pub tick_cpu_us: f64,
    pub steady_alloc_bytes: u32,
    pub repainted: bool,
    pub wake_parked: bool,
    pub draw_commands: u32,
    pub glyph_count: u32,
    pub live_nodes: u32,
}

#[cfg(target_arch = "wasm32")]
#[derive(Serialize)]
struct ReloadResult {
    diagnostics: Vec<Diagnostic>,
    highlights: Vec<Highlight>,
    survivors: Option<Survivors>,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WebPlayer {
    #[wasm_bindgen(constructor)]
    pub fn new(
        ui_font: &[u8],
        mono_font: &[u8],
        mode: &str,
        mac_keys: bool,
    ) -> Result<Self, JsError> {
        let performance = web_sys::window()
            .and_then(|window| window.performance())
            .ok_or_else(|| error("Browser performance clock unavailable"))?;
        let (highlight, trusted) = match mode {
            "playground" => (true, false),
            "gallery" | "story" => (false, true),
            _ => return Err(error("Unknown player mode")),
        };
        let mut text = TextLayoutCache::new();
        if [ui_font, mono_font]
            .into_iter()
            .any(|font| text.register_font_bytes(font) == 0)
        {
            return Err(error("Fret font registration failed"));
        }
        Ok(Self {
            session: Session::new(text, mac_keys, trusted),
            performance,
            highlight,
        })
    }

    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) {
        if [width, height, dpr].into_iter().all(f32::is_finite) {
            self.session.resize(Size::new(width, height, dpr));
        }
    }

    pub fn preferences(&mut self, theme: &str, rtl: bool) {
        self.session.preferences(theme, rtl);
    }

    /// Sets the live text scale factor within `[0.75, 2.5]` without remounting.
    pub fn set_text_scale(&mut self, scale: f32) -> Result<f32, JsError> {
        self.session.set_text_scale(scale).map_err(error)
    }

    /// Sets the active control density (`compact`, `regular`, `comfortable`, or `touch`).
    pub fn set_density(&mut self, density: &str) -> Result<String, JsError> {
        self.session
            .set_density(density)
            .map(str::to_owned)
            .map_err(error)
    }

    /// Configures named input roles before the first load. Keys are role names and values are seat IDs.
    pub fn set_input_roles(&mut self, roles: JsValue) -> Result<(), JsError> {
        self.session
            .set_input_roles(
                serde_wasm_bindgen::from_value::<crate::input_roles::InputRoles>(roles)
                    .map_err(error)?,
            )
            .map_err(error)
    }

    pub fn reload(&mut self, code: &str, include_highlights: bool) -> Result<JsValue, JsError> {
        let mut result = ReloadResult {
            diagnostics: Vec::new(),
            highlights: Vec::new(),
            survivors: None,
        };
        match source::read(
            code,
            &self.session.policy,
            &mut result.highlights,
            self.highlight && include_highlights,
        ) {
            Ok(blueprint) => match self.session.reload(blueprint) {
                Ok(survivors) => result.survivors = survivors,
                Err(diagnostic) => result.diagnostics.push(diagnostic),
            },
            Err(diagnostics) => result.diagnostics = diagnostics,
        }
        serde_wasm_bindgen::to_value(&result).map_err(error)
    }

    pub fn highlight(&self, code: &str) -> Result<JsValue, JsError> {
        let mut highlights = Vec::new();
        if self.highlight {
            source::highlight_source(code, &mut highlights);
        }
        serde_wasm_bindgen::to_value(&highlights).map_err(error)
    }

    pub fn frame(&mut self, timestamp_ms: f64) -> Result<TickSample, JsError> {
        let start = self.performance.now();
        let before = allocations::BYTES.load(Relaxed);
        let result = self.session.tick(timestamp_ms);
        let bytes = allocations::BYTES.load(Relaxed).wrapping_sub(before);
        let elapsed = (self.performance.now() - start) * 1_000.0;
        let frame = result.map_err(error)?;
        Ok(TickSample {
            tick_cpu_us: elapsed,
            steady_alloc_bytes: bytes as u32,
            repainted: frame.repainted,
            wake_parked: matches!(frame.wake, fret_core::WakeDemand::Parked),
            draw_commands: self.session.list.commands().len() as u32,
            glyph_count: self.session.list.glyphs().len() as u32,
            live_nodes: self.session.live_node_count(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pointer(
        &mut self,
        kind: &str,
        id: u32,
        phase: &str,
        button: i16,
        xy: &[f32],
        delta: &[f32],
    ) -> bool {
        let id = input::pointer_id(kind, id);
        let button = input::pointer_button(button);
        let event = match (phase, xy, delta) {
            ("pointercancel", _, _) => InputEvent::PointerCancel { id },
            ("pointerleave", _, _) => InputEvent::PointerLeave { id },
            ("pointerdown", &[x, y], _) => PointerPhase::Down(button).at(id, [x, y]),
            ("pointerup", &[x, y], _) => PointerPhase::Up(button).at(id, [x, y]),
            ("pointermove", &[x, y], &[dx, dy]) => PointerPhase::Move([dx, dy]).at(id, [x, y]),
            _ => return false,
        };
        self.session.input(event).consumed
    }

    /// Routes a navigation command from the specified gamepad seat.
    pub fn navigate(&mut self, command: &str, seat: u32) -> bool {
        use fret_core::{ActiveInputDevice, NavDirection, SeatId};

        let seat = SeatId(seat);
        let device = ActiveInputDevice::Gamepad;
        let direction = match command {
            "up" => NavDirection::Up,
            "down" => NavDirection::Down,
            "left" => NavDirection::Left,
            "right" => NavDirection::Right,
            "confirm" => {
                return self
                    .session
                    .input(InputEvent::Confirm { device, seat })
                    .consumed;
            }
            "cancel" => {
                return self
                    .session
                    .input(InputEvent::Cancel { device, seat })
                    .consumed;
            }
            _ => return false,
        };
        self.session
            .input(InputEvent::Navigate {
                direction,
                device,
                seat,
            })
            .consumed
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, bits: u8) -> bool {
        self.session
            .input(
                PointerPhase::Wheel([dx, dy], input::modifiers(bits)).at(PointerId::Mouse, [x, y]),
            )
            .consumed
    }

    pub fn keyboard(&mut self, key: &str, code: &str, bits: u8, down: bool, repeat: bool) -> u8 {
        let response = self
            .session
            .input(input::keyboard(key, code, bits, down, repeat));
        // Let the browser deliver its clipboard event. The event obtains its own request.
        u8::from(response.consumed)
            | (u8::from(response.accepts_text) << 1)
            | (u8::from(response.clipboard.is_some()) << 2)
    }

    pub fn copy_or_cut(&mut self, cut: bool, write_text: &js_sys::Function) -> bool {
        self.session.root().is_some_and(|root| {
            write_clipboard(&mut self.session.tree, root, cut, |text| {
                write_text
                    .call1(&JsValue::UNDEFINED, &JsValue::from_str(text))
                    .is_ok()
            })
        })
    }

    pub fn paste(&mut self, text: &str) -> bool {
        self.session
            .root()
            .is_some_and(|root| paste_clipboard(&mut self.session.tree, root, text))
    }

    pub fn window_focus(&mut self, focus: bool) {
        self.session.input(InputEvent::WindowFocus(focus));
    }

    pub fn text_commit(&mut self, text: &str) -> bool {
        self.session
            .input(InputEvent::TextCommit(text.into()))
            .consumed
    }

    pub fn preedit(&mut self, text: &str) {
        self.session.input(InputEvent::ImePreedit {
            text: text.into(),
            selection_utf16: None,
        });
    }

    pub fn cancel_ime(&mut self) {
        self.session.cancel_ime();
    }

    pub fn editor(&mut self) -> Result<JsValue, JsError> {
        serde_wasm_bindgen::to_value(&self.session.editor_info()).map_err(error)
    }

    pub fn focus_callsign(&mut self) -> bool {
        self.session.focus_callsign()
    }

    pub fn shield_max(&mut self, max: u32) {
        self.session.set_shield_max(i64::from(max));
    }

    pub fn zero_divisor_faults(&self) -> f64 {
        self.session.zero_divisor_faults() as f64
    }
}

#[cfg(target_arch = "wasm32")]
fn write_clipboard(
    tree: &mut UiTree,
    root: NodeId,
    cut: bool,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    let intent = if cut {
        ClipboardIntent::Cut
    } else {
        ClipboardIntent::Copy
    };
    let Some(request) = tree.request_clipboard(root, intent) else {
        return false;
    };
    let written = tree.clipboard_text(request).is_some_and(write);
    if written && cut {
        let _ = tree.confirm_clipboard_cut(request);
    }
    written
}

#[cfg(target_arch = "wasm32")]
fn paste_clipboard(tree: &mut UiTree, root: NodeId, text: &str) -> bool {
    tree.request_clipboard(root, ClipboardIntent::Paste)
        .is_some_and(|request| tree.apply_clipboard_paste(request, text))
}

#[cfg(target_arch = "wasm32")]
#[cfg(test)]
mod clipboard_tests {
    use fret_core::{FocusMode, NodeKind, NodeStyle, ShortcutPlatform, text::TextEditConfig};

    use super::*;

    fn editor() -> (UiTree, NodeId, NodeId) {
        let mut tree = UiTree::new();
        tree.set_default_shortcut_platform(ShortcutPlatform::Control);
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let target = tree
            .spawn_child(
                root,
                NodeKind::Text("hello world".into()),
                NodeStyle::default().with(|style| {
                    style.focus_mode = FocusMode::All;
                }),
            )
            .unwrap();
        tree.set_text_input(target, Some(TextEditConfig::default()));
        assert!(tree.set_focus_in(root, target));
        assert!(tree.set_text_selection_utf16(target, [0, 5]));
        (tree, root, target)
    }

    #[test]
    fn shortcut_copy_then_menu_paste_uses_the_paste_intent() {
        let (mut tree, root, target) = editor();
        let copy = tree.dispatch(
            root,
            input::keyboard("c", "KeyC", 2, true, false),
            Default::default(),
        );
        assert_eq!(copy.clipboard.unwrap().intent(), ClipboardIntent::Copy);
        assert!(write_clipboard(&mut tree, root, false, |text| text == "hello"));
        assert!(tree.set_text_selection_utf16(target, [6, 11]));
        assert!(paste_clipboard(&mut tree, root, "日本"));
        assert_eq!(tree.text_edit(target).unwrap().draft(), "hello 日本");
    }

    #[test]
    fn direct_menu_cut_and_paste_need_no_key_events() {
        let (mut tree, root, target) = editor();
        assert!(write_clipboard(&mut tree, root, true, |text| text == "hello"));
        assert_eq!(tree.text_edit(target).unwrap().draft(), " world");
        assert!(paste_clipboard(&mut tree, root, "🙂"));
        assert_eq!(tree.text_edit(target).unwrap().draft(), "🙂 world");
    }

    #[test]
    fn a_failed_clipboard_write_keeps_the_cut_selection() {
        let (mut tree, root, target) = editor();
        assert!(!write_clipboard(&mut tree, root, true, |text| {
            assert_eq!(text, "hello");
            false
        }));
        assert_eq!(tree.text_edit(target).unwrap().draft(), "hello world");
        assert!(write_clipboard(&mut tree, root, false, |text| text == "hello"));
        assert!(paste_clipboard(&mut tree, root, "goodbye"));
        assert_eq!(tree.text_edit(target).unwrap().draft(), "goodbye world");
    }

    /// Runs the unit tests in a WASM host through the repository's wasm-bindgen CLI.
    #[wasm_bindgen]
    pub fn verify_clipboard_contracts() {
        shortcut_copy_then_menu_paste_uses_the_paste_intent();
        direct_menu_cut_and_paste_need_no_key_events();
        a_failed_clipboard_write_keeps_the_cut_selection();
    }
}
