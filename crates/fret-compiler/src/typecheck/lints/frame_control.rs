//! Direct children of a native control that share its default Frame cell.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::sizing::{SkinValue, resting_property};
use super::{AstNode, BuiltinDirective, Controller, Lints, Source, ast, dot, has_directive, key};

const POSITIONING: &[&str] = &[
    "anchor",
    "offset_x",
    "offset_y",
    "inset",
    "inset_start",
    "inset_end",
    "inset_top",
    "inset_bottom",
    "left",
    "right",
    "top",
    "bottom",
    "x",
    "y",
    "position",
];

fn has_layout_box(source: Source<'_>, node: &ast::Node) -> bool {
    !matches!(
        resting_property(source, node, &["display"]),
        Some(SkinValue::Value((_, value))) if matches!(dot(&value).as_deref(), Some("none" | "contents"))
    )
}

fn uses_frame(control: Controller) -> bool {
    use Controller::*;
    match control {
        // The runtime starts MenuBar and ToastViewport in Row and Col respectively.
        // SplitPane projects its own linear topology.
        MenuBar | ToastViewport | SplitPane => false,
        // These controls deliberately place their surfaces in layers.
        Menu | Overlay | RadialMenu => false,
        Button | HoldButton | TextEdit | Toggle | Switch | Checkbox | CheckboxGroup
        | RadioGroup | ToggleGroup | Toolbar | Field | Fieldset | Form | PinInput | Slider
        | DragNumber | Meter | ScrollBar | ScrollArea | Listbox | Select | Combobox
        | Autocomplete | CommandPalette | Collapsible | Accordion | Tabs | MenuItem
        | MenuItemCheckbox | MenuItemRadio | TreeView | Carousel | Typewriter | SlotTransfer
        | InputCapture => true,
    }
}

fn controller_positions(control: Controller, child: &ast::Node) -> bool {
    let parts: &[&str] = match control {
        Controller::Slider => &["thumb", "fill"],
        Controller::ScrollBar => &["thumb"],
        Controller::ScrollArea => &[
            "horizontal_track",
            "horizontal_thumb",
            "vertical_track",
            "vertical_thumb",
        ],
        _ => return false,
    };
    child
        .parts()
        .any(|part| key(part.name()).is_some_and(|name| parts.contains(&name.as_str())))
}

impl Lints<'_, '_> {
    pub(super) fn frame_control_children(&mut self, node: &ast::Node, tag: &str) {
        let Some(control) = Controller::for_tag(tag).filter(|control| uses_frame(*control)) else {
            return;
        };
        if has_layout_box(self.source, node)
            && node
                .items()
                .filter_map(|item| ast::Node::cast(item.syntax().clone()))
                .filter(|child| {
                    has_layout_box(self.source, child)
                        && !has_directive(child, BuiltinDirective::Portal)
                        && !has_directive(child, BuiltinDirective::AnchorTo)
                        && !controller_positions(control, child)
                        && resting_property(self.source, child, POSITIONING).is_none()
                })
                .nth(1)
                .is_some()
            && let Some(diagnostic) = self.diagnostic(
                "stacked_frame_control_children",
                node.syntax(),
                format!("unpositioned children of `{tag}` share one frame cell"),
            )
        {
            self.diagnostics.push(diagnostic.with_suggestion(
                "wrap the children in `row` or `col`, or position them explicitly",
            ));
        }
    }
}
