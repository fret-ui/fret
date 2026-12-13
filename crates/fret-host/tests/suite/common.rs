use fret_core::text::TextLayoutCache;
#[cfg(not(target_arch = "wasm32"))]
use fret_core::{InputEvent, InputOrigin, InputResponse, PointerId};
#[cfg(not(target_arch = "wasm32"))]
use fret_host::{
    driver_core::{DriverInput, InputTarget, dispatch_input},
    session::HostedSurface,
};

pub(super) fn test_text() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    text
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn dispatch_surface_input(
    ui: &mut HostedSurface,
    active_touches: &mut Vec<PointerId>,
    event: &InputEvent,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    dispatch_input(
        InputTarget {
            tree: &mut ui.tree,
            store: &mut ui.store,
            controls: &mut ui.controls,
            root: ui.root,
            active_touches,
        },
        DriverInput {
            event,
            origin: InputOrigin::Real,
            scroll: None,
            pointer: (None, None),
        },
        clipboard,
    )
}
