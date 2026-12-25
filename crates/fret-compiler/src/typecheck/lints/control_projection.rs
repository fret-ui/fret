//! Native visual projections mirrored from Base's `ControlSpec` contracts.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::Controller;

// The compiler has no runtime dependency on fret-base. Like native event
// signatures, these contracts include state attributes that the v1 runtime
// exposes as pseudo-states (for example data-active and data-scrubbing).
pub(super) fn states(controller: Controller, part: Option<&str>) -> &'static [&'static str] {
    use Controller::*;
    match (controller, part) {
        (Toggle | Switch, None | Some("trigger")) => &["checked", "invalid"],
        (Checkbox, None | Some("trigger")) | (CheckboxGroup, Some("item" | "trigger")) => {
            &["checked", "indeterminate", "invalid"]
        }
        (RadioGroup | ToggleGroup, Some("item")) => &["checked", "invalid"],
        (RadioGroup, Some("radio_indicator" | "radio_dot")) => &["checked", "invalid"],
        (CheckboxGroup | RadioGroup | ToggleGroup, None) => &["invalid"],
        (HoldButton, Some("trigger")) => &["active", "checked"],
        (HoldButton, None) => &["active"],
        (TextEdit, None) => &["invalid"],
        (Field, None | Some("input" | "error")) | (Fieldset | Form, None) => &["invalid"],
        (PinInput, Some("input")) => &["invalid"],
        (PinInput, Some("caret")) => &["active"],
        (PinInput, Some("slot")) => &["active", "selected"],
        (DragNumber, None | Some("input" | "handle" | "decrease" | "increase")) => {
            &["dragging", "indeterminate", "invalid"]
        }
        (Rating, None) => &["active", "invalid"],
        (Rating, Some("item")) => &["checked", "indeterminate", "selected", "active"],
        (Slider, None | Some("track" | "thumb" | "fill"))
        | (SplitPane | ResizablePanelGroup, None | Some("handle"))
        | (ScrollBar, None | Some("track" | "thumb" | "viewport"))
        | (
            ScrollArea,
            None
            | Some(
                "viewport" | "horizontal_track" | "horizontal_thumb" | "vertical_track"
                | "vertical_thumb",
            ),
        ) => &["active", "invalid"],
        (Meter, None | Some("fill" | "reading")) | (Listbox, None) => &["invalid"],
        (Select | Combobox | Autocomplete | CommandPalette, None | Some("trigger" | "content"))
        | (Autocomplete | CommandPalette, Some("input"))
        | (CommandPalette, Some("results")) => &["open", "invalid"],
        (Combobox, Some("input")) => &["open", "invalid", "active"],
        (Combobox, Some("chip")) => &["active"],
        (Listbox | Select | Combobox | Autocomplete | CommandPalette, Some("option")) => {
            &["selected", "active"]
        }
        (Collapsible | Accordion, Some("trigger" | "content")) => &["open", "invalid"],
        (Collapsible | Accordion | Tabs | TreeView | SlotTransfer, None)
        | (Tabs, Some("strip")) => &["invalid"],
        // Hosts can register the tab itself as a drag destination. The engine's
        // DRAG_OVER bit remains visible alongside the tab selection projection.
        (Tabs, Some("tab")) => &["selected", "invalid", "active", "drop_target"],
        (Tabs, Some("panel")) => &["invalid", "active"],
        (Tabs, Some("close")) => &["active"],
        (Menu, None | Some("trigger" | "menu_sub_trigger"))
        | (Overlay | EdgeOverlay, None | Some("content" | "trigger")) => &["open", "invalid"],
        (Overlay | EdgeOverlay, Some("safe_action" | "close" | "authored_close")) => &["invalid"],
        (EdgeOverlay, Some("handle")) => &["dragging"],
        (MenuItemCheckbox | MenuItemRadio, None) => &["checked", "invalid"],
        (MenuItemCheckbox | MenuItemRadio, Some("indicator")) => &["checked"],
        (RadialMenu, None) => &["invalid"],
        (RadialMenu, Some("item")) => &["selected"],
        (ToastViewport, None | Some("trigger")) => &["open"],
        (ToastViewport, Some("item")) => &["open", "active"],
        (TreeView, Some("item" | "row")) => &["selected", "open", "active", "drop_target"],
        (TreeView, Some("trigger")) => &["open"],
        (TreeView, Some("toggle")) => &["checked"],
        (Carousel, Some("slide")) => &["active"],
        (Carousel, Some("dot" | "carousel_thumb")) => &["active", "selected"],
        (Carousel, None) => &["checked", "dragging"],
        (Carousel, Some("autoplay_toggle")) => &["checked"],
        (SlotTransfer, Some("slot")) => &["dragging", "drop_target", "selected", "invalid"],
        (Sortable, None) => &["dragging", "invalid"],
        (Sortable, Some("sortable_list")) => &["drop_target", "invalid"],
        (Sortable, Some("sortable_item")) => &["dragging", "drop_target", "selected", "invalid"],
        (Sortable, Some("sortable_handle" | "sortable_overlay")) => &["dragging"],
        (InputCapture, None | Some("trigger")) => &["active"],
        _ => &[],
    }
}
