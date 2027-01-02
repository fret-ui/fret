//! Native visual projections mirrored from Base's `ControlSpec` contracts.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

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
        (PinInput, Some("input")) => &["invalid", "selected"],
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
        (Meter, None | Some("fill" | "value")) | (Listbox, None) => &["invalid"],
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
        | (Overlay | HoverOverlay | EdgeOverlay, None | Some("content" | "trigger")) => {
            &["open", "invalid"]
        }
        (
            Overlay | HoverOverlay | EdgeOverlay,
            Some("safe_action" | "close" | "authored_close"),
        ) => &["invalid"],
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
        (SlotTransfer, Some("drag_overlay")) => &["dragging"],
        (Sortable, None) => &["dragging", "invalid"],
        (Sortable, Some("sortable_list")) => &["drop_target", "invalid"],
        (Sortable, Some("sortable_item")) => &["dragging", "drop_target", "selected", "invalid"],
        (Sortable, Some("sortable_handle" | "sortable_overlay")) => &["dragging"],
        (InputCapture, None | Some("trigger")) => &["active"],
        _ => &[],
    }
}

fn supports(
    b: &BodyHir,
    node: &HirNode,
    tag: &str,
    controller: Option<Controller>,
    wire: Option<&str>,
    state: &str,
) -> bool {
    let prop = |k: &str| sema::component::node_prop_expr(b, node, k);
    let dot = |k: &str| sema::dot_member_name(b, prop(k)?);
    use fret_syntax::BuiltinDirective as D;
    let directive = |d| sema::component::node_has_directive(b, node, d);
    let yes = |k: &str| {
        prop(k).is_some_and(|e| {
            !matches!(
                b.exprs().get(e),
                Some(HirExpr::Literal(Literal::Bool(false)))
            )
        })
    };
    let native = Controller::for_node_tag(tag);
    let bound = wire.is_some();
    let attached = controller.or(native);
    if directive(D::AttachTo)
        || matches!(tag, "host_slot" | "render_slot" | "viewport" | "canvas")
        || bound && attached.is_none()
        || native.is_some_and(|c| states(c, None).contains(&state))
        || attached.is_some_and(|c| wire.is_some_and(|p| states(c, Some(p)).contains(&state)))
        || !bound && controller.is_some_and(|c| states(c, None).contains(&state))
    {
        return true;
    }
    let selectable = matches!(tag, "text" | "rich_text") && yes("selectable");
    let media = matches!(tag, "icon" | "image");
    let pointer = media
        && sema::component::node_body_block(b, node)
            .and_then(|a| b.block(a))
            .unwrap_or_default()
            .iter()
            .any(|s| {
                let HirStmt::Control(Control::On(_), a) = *s else {
                    return false;
                };
                block_name(b, a).is_some_and(pointer_handler)
            });
    let focus = native.is_some()
        || controller.is_some()
        || yes("focusable")
        || selectable
        || directive(D::Focus)
        || yes("focus_mode") && dot("focus_mode") != Some("none");
    match state {
        "open" => prop("aria_expanded").is_some() || directive(D::Portal),
        "selected" | "checked" => prop(state).is_some(),
        "invalid" => prop("aria_invalid").is_some() || prop("a11y_invalid").is_some(),
        "drop_target" => prop("drop_kinds").is_some(),
        "indeterminate" | "dragging" | "active" => false,
        "hover" | "pressed" if media && matches!(dot("hit"), None | Some("auto")) => pointer,
        "hover" | "pressed" => match dot("hit") {
            Some("none" | "passthrough") => false,
            _ => {
                prop("hit").is_some()
                    || selectable
                    || !matches!(
                        tag,
                        "text" | "rich_text" | "icon" | "image" | "spacer" | "divider"
                    )
                    || ["bg", "bg_image", "material"]
                        .iter()
                        .any(|k| prop(k).is_some())
            }
        },
        "focus_visible" => focus,
        _ => true,
    }
}
fn source(b: &BodyHir, node: &HirNode, state: &str) -> Option<Option<NodeId>> {
    let body = sema::component::node_body_block(b, node)
        .and_then(|a| b.block(a))
        .unwrap_or_default();
    for s in b.block(node.children)?.iter().chain(body) {
        let HirStmt::Attach(a) = *s else { continue };
        let a = b.attachments().get(a)?;
        if a.kind != AttachmentKind::Directive(fret_syntax::BuiltinDirective::VisualFrom) {
            continue;
        }
        let args = a.args.get(b.args())?;
        if !args
            .iter()
            .filter_map(arg_value)
            .any(|e| sema::dot_member_name(b, e) == Some(state))
        {
            continue;
        }
        let name = args
            .iter()
            .filter_map(arg_value)
            .find_map(|e| match *b.exprs().get(e)? {
                HirExpr::HandleRef(n) | HirExpr::Ident(n) => Some(n),
                _ => None,
            })?;
        // A slot-supplied handle has no local producer to check.
        return Some(b.nodes().iter().find_map(|(id, n)| {
            let expr = b.exprs().get(n.handle?)?;
            matches!(expr,HirExpr::Ident(k)|HirExpr::HandleRef(k) if *k==name).then_some(id)
        }));
    }
    None
}
impl Walk<'_> {
    pub(super) fn projection(
        &mut self,
        id: NodeId,
        tag: &str,
        s: &Styles<'_>,
        parent: layout::Context,
        cx: &mut layout::Context,
        spread: bool,
    ) {
        let b = self.b;
        let Some(node) = b.nodes().get(id) else {
            return;
        };
        let wrapped = match self.wrapped_controller {
            Some(RootController::Native(c)) => Some(c),
            _ => None,
        };
        cx.controller = Controller::for_node_tag(tag)
            .or(wrapped.filter(|_| is_root(b, id)))
            .or(parent.controller);
        cx.blocked = parent.blocked || s.get("hit").and_then(Value::dot) == Some("none");

        let mut unavailable = 0;
        let mut dead = 0;
        for (k, &axis) in &s.axes {
            let Some(state) = k.strip_prefix('.') else {
                continue;
            };
            let Some(target) = source(b, node, state).unwrap_or(Some(id)) else {
                continue;
            };
            let Some(n) = b.nodes().get(target) else {
                continue;
            };
            let actual = sema::nominal_name(b, n.tag).unwrap_or_default();
            // A fill's lexical parent can belong to a different controller.
            let endpoint = sema::component::structure::node_wire(b, n).or_else(|| {
                let typed = self.inputs.typed.get(&self.owner)?;
                sema::component::builtin_wire(typed.slot_wires.get(&target)?)
            });
            let local_wire = endpoint.and_then(|wire| wire.spec()).map(|spec| spec.name);
            let root = is_root(b, target);
            let controller = endpoint
                .and_then(|wire| Controller::for_tag(wire.controller_spec()?.tag))
                .or(wrapped.filter(|_| root));
            let custom = self
                .inputs
                .scopes
                .get(&self.owner.file)
                .is_some_and(|scope| scope.resolve(&actual).is_some());
            let forwarded = forwards_props(b, n);
            let projected = root && wrapped.is_some_and(|c| states(c, None).contains(&state));
            let wire = local_wire.or_else(|| {
                let sym = self.inputs.scopes.get(&self.owner.file)?.resolve(&actual)?;
                Some(
                    self.inputs
                        .summaries
                        .get(&sym.owner)?
                        .wraps()?
                        .wire_role?
                        .spec()?
                        .name,
                )
            });
            let keyboard =
                state == "pressed" && keyboard_press(b, n, &actual, controller, root, wire);
            // A caller may supply visual projections to a surface with no local controller.
            // This cannot confer keyboard activation or a behavioral role.
            let external_surface = controller.is_none()
                && Controller::for_node_tag(&actual).is_none()
                && part(b, n).is_some()
                && wire.is_none();
            if !(custom
                || external_surface
                || projected
                || keyboard
                || forwarded && root && wrapped.is_none()
                || supports(b, n, &actual, controller, local_wire, state))
            {
                unavailable |= axis;
            }
            let blocked = if target == id {
                parent.blocked
            } else {
                self.blocked
                    .get(target.index())
                    .copied()
                    .unwrap_or_default()
            };
            if blocked && matches!(state, "hover" | "pressed") && !keyboard {
                dead |= axis;
            }
        }
        let missing = |mask: u64| s.guards.iter().any(|&g| g != 0 && g & !mask == 0);
        if missing(unavailable)
            && !spread
            && self
                .inputs
                .scopes
                .get(&self.owner.file)
                .is_none_or(|scope| scope.resolve(tag).is_none())
        {
            let state = s
                .axes
                .iter()
                .find(|(_, m)| **m & !unavailable == 0)
                .map_or("", |(k, _)| k);
            self.lint(id,"unprojected_control_pseudo",&format!("`when {state}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from"));
        }
        for (state, &mask) in &s.axes {
            if mask & !dead == 0 && s.guards.iter().any(|g| g & !mask == 0) {
                self.lint(id,"dead_hit_none_pseudo",&format!("`when {state}` cannot receive pointer feedback under hit: .none. Move it to a hit target or use @visual_from"));
            }
        }
        let ink = |v: Value<'_>| v.literal().and_then(sema::parse_color_literal);
        let rest = s.get("color");
        let disabled = s
            .props
            .iter()
            .rev()
            .find(|p| p.key == "color" && s.requires(p.mask, ".disabled"))
            .map(|p| p.val);
        if let Some(own) = disabled {
            cx.disabled_ink = ink(own).filter(|c| Some(*c) != rest.and_then(ink));
        } else if let Some(v) = rest {
            if matches!(tag, "text" | "icon")
                && let Some(color) = parent.disabled_ink
                && v.variants().all(|x| ink(x).is_some_and(|c| c != color))
            {
                self.lint(id,"dead_disabled_child_color","inherit the disabled color from the control or give this leaf its own disabled color");
            }
            cx.disabled_ink = None;
        }
    }
}

impl Walk<'_> {
    // A visual source can precede or follow its consumer, including across branches.
    pub(super) fn hit_paths(&mut self, r: &HirResolver<'_>) {
        let b = self.b;
        if !b
            .attachments()
            .values()
            .iter()
            .any(|a| a.kind == AttachmentKind::Directive(fret_syntax::BuiltinDirective::VisualFrom))
        {
            return;
        }
        let mut pending = vec![(b.root().fields, false)];
        while let Some((block, blocked)) = pending.pop() {
            for s in b.block(block).unwrap_or_default() {
                match *s {
                    HirStmt::Node(h) => {
                        if let Some(n) = b.nodes().get(h) {
                            if let Some(dest) = self.blocked.get_mut(h.index()) {
                                *dest = blocked;
                            }
                            let hit = Styles::collect(
                                r.universe,
                                self.owner,
                                b,
                                n.children,
                                sema::component::node_prop_expr(b, n, "skin"),
                            )
                            .get("hit")
                            .and_then(Value::dot);
                            pending.push((n.children, blocked || hit == Some("none")));
                        }
                    }
                    HirStmt::Forward(h) => {
                        if let Some(f) = b.forwards().get(h) {
                            pending.push((f.payload, blocked));
                        }
                    }
                    HirStmt::Control(_, a) => pending.push((a, blocked)),
                    HirStmt::Slot(h) => {
                        if let Some(slot) = b.slots().get(h) {
                            pending.push((slot.contract, blocked))
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn keyboard_press(
    b: &BodyHir,
    n: &HirNode,
    tag: &str,
    controller: Option<Controller>,
    root: bool,
    wire: Option<&str>,
) -> bool {
    use Controller::*;
    let control = Controller::for_node_tag(tag).or(controller.filter(|_| root));
    let role = ["role", "a11y_role"]
        .iter()
        .find_map(|k| sema::dot_member_name(b, sema::component::node_prop_expr(b, n, k)?));
    matches!(
        control,
        Some(Button | Toggle | Checkbox | Switch | Typewriter)
    ) || matches!(
        (controller, wire),
        (
            Some(Button | Toggle | Checkbox | Switch | CheckboxGroup),
            Some("trigger")
        ) | (Some(CheckboxGroup | ToggleGroup | RadioGroup), Some("item"))
            | (Some(Typewriter), Some("advance"))
    ) || layout::action_role(role) && supports(b, n, tag, controller, wire, "focus_visible")
}
