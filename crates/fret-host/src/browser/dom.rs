use std::collections::HashMap;

use fret_a11y::SemanticTarget;
use fret_base::BaseRuntime;
use fret_core::{
    ClipboardIntent, ClipboardRequest, NodeId, OccupantId, SeatId, UiTree,
    semantics::SemanticsRole as Role,
};
use fret_data::DataStore;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    ClipboardEvent, DataTransfer, Element, Event, FocusOptions, HtmlElement, HtmlTextAreaElement,
    InputEvent, Node, PointerEvent, ShadowRoot, ShadowRootInit, ShadowRootMode, VisualViewport,
};

use super::{
    AriaId, AriaProjection, AriaProjector, BrowserCoordinates, BrowserInput, BrowserInputPhase,
    BrowserTextEdit, ClipboardEventData, ImeProxy, ImeProxySnapshot, aria::dom_patch,
    dispatch_activated_clipboard_for_seat, native_clipboard_for_seat,
    native_clipboard_with_controls_for_seat,
};

#[derive(Debug)]
struct DomNode {
    element: HtmlElement,
    target: SemanticTarget,
    has_text: bool,
}

/// DOM endpoints for a browser surface. Use a dedicated element next to the canvas as `mount`.
/// The app owns event registration and routes normalized events to its retained surface.
#[derive(Debug)]
pub struct BrowserDom {
    mount: HtmlElement,
    shadow: Option<ShadowRoot>,
    textarea: Option<HtmlTextAreaElement>,
    proxy_target: Option<OccupantId>,
    aria_proxy_target: Option<SemanticTarget>,
    nodes: HashMap<AriaId, DomNode>,
    next_id: u64,
}

impl BrowserDom {
    /// Project accessibility nodes under the given DOM mount.
    pub fn new(mount: HtmlElement) -> Self {
        Self {
            mount,
            shadow: None,
            textarea: None,
            proxy_target: None,
            aria_proxy_target: None,
            nodes: HashMap::new(),
            next_id: 0,
        }
    }

    /// The input event target once a text editor has used the proxy.
    pub fn textarea(&self) -> Option<&HtmlTextAreaElement> {
        self.textarea.as_ref()
    }

    fn shadow(&mut self) -> Result<&ShadowRoot, JsValue> {
        if self.shadow.is_none() {
            self.shadow = Some(
                self.mount
                    .attach_shadow(&ShadowRootInit::new(ShadowRootMode::Open))?,
            );
        }
        Ok(self.shadow.as_ref().expect("initialized shadow root"))
    }

    fn create_element<T: JsCast>(&self, tag: &str) -> Result<T, JsValue> {
        let document = self
            .mount
            .owner_document()
            .ok_or_else(|| JsValue::from_str("missing browser document"))?;
        document.create_element(tag)?.dyn_into().map_err(Into::into)
    }

    /// Updates the existing textarea in place. Call before synchronous pointer focus and
    /// after layout and input. Composition updates leave its native value and range alone.
    pub fn sync_ime(&mut self, snapshot: Option<&ImeProxySnapshot>) -> Result<(), JsValue> {
        let Some(snapshot) = snapshot else {
            self.proxy_target = None;
            if let Some(textarea) = &self.textarea {
                textarea.blur()?;
                textarea.set_value("");
            }
            return Ok(());
        };
        if self.textarea.is_none() {
            let textarea: HtmlTextAreaElement = self.create_element("textarea")?;
            textarea.set_id("fret-ime-proxy");
            textarea.set_tab_index(-1);
            let style = textarea.style();
            style.set_property("position", "fixed")?;
            style.set_property("margin", "0")?;
            style.set_property("padding", "0")?;
            style.set_property("border", "0")?;
            style.set_property("opacity", "0")?;
            style.set_property("pointer-events", "none")?;
            style.set_property(
                "font-size",
                &format!("{}px", ImeProxySnapshot::FONT_SIZE_PX),
            )?;
            self.shadow()?.append_child(&textarea)?;
            self.textarea = Some(textarea);
        }
        let textarea = self.textarea.as_ref().expect("initialized textarea");
        self.proxy_target = Some(snapshot.target);
        textarea.set_attribute("inputmode", snapshot.input_mode)?;
        attribute(textarea, "enterkeyhint", snapshot.enter_key_hint)?;
        attribute(textarea, "autocomplete", snapshot.autocomplete())?;
        attribute(textarea, "autocorrect", snapshot.autocorrect())?;
        attribute(textarea, "autocapitalize", snapshot.autocapitalize())?;
        attribute(textarea, "spellcheck", snapshot.spellcheck())?;
        let style = textarea.style();
        let rect = snapshot.caret_css;
        for (property, value) in [
            ("left", rect.x),
            ("top", rect.y),
            ("width", rect.width.max(1.0)),
            ("height", rect.height.max(1.0)),
        ] {
            style.set_property(property, &format!("{value}px"))?;
        }
        if let Some(mirror) = &snapshot.surrounding {
            if textarea.value() != mirror.text() {
                textarea.set_value(mirror.text());
            }
            let selection = mirror.selection_utf16();
            let start = selection.start as u32;
            let end = selection.end as u32;
            let direction = if mirror.selection_backward() {
                "backward"
            } else {
                "forward"
            };
            if textarea.selection_start()? != Some(start)
                || textarea.selection_end()? != Some(end)
                || start != end && textarea.selection_direction()?.as_deref() != Some(direction)
            {
                textarea.set_selection_range_with_direction(start, end, direction)?;
            }
        }
        Ok(())
    }

    /// Called from `ImeProxy::focus_on_pointer_down` after synchronizing its snapshot.
    pub fn focus_from_pointer(
        &self,
        projector: &AriaProjector,
        event: &PointerEvent,
        target: OccupantId,
    ) -> Result<(), JsValue> {
        if let Some(textarea) = self
            .textarea
            .as_ref()
            .filter(|_| self.proxy_target == Some(target))
        {
            event.prevent_default();
            projector
                .reconcile_focus(|| focus_element(textarea))
                .transpose()?;
        }
        Ok(())
    }

    /// Projects the currently visible semantic elements, each with a stable shadow DOM ID.
    pub fn sync_aria(
        &mut self,
        projector: &AriaProjector,
        projection: AriaProjection,
    ) -> Result<(), JsValue> {
        if !projector.is_active() {
            return Ok(());
        }
        self.shadow()?;
        for node in &projection.nodes {
            if self
                .nodes
                .get(&node.id)
                .is_some_and(|entry| entry.target.opening() != node.action_target.opening())
                && let Some(entry) = self.nodes.remove(&node.id)
            {
                entry.element.remove();
            }
            if let Some(entry) = self.nodes.get_mut(&node.id) {
                entry.target = node.action_target;
            } else {
                let element: HtmlElement = self.create_element("div")?;
                element.set_id(&format!("fret-aria-{}", self.next_id));
                self.next_id += 1;
                let style = element.style();
                style.set_property("position", "fixed")?;
                style.set_property("top", "0")?;
                style.set_property("left", "0")?;
                style.set_property("pointer-events", "none")?;
                style.set_property("color", "transparent")?;
                self.nodes.insert(
                    node.id.clone(),
                    DomNode {
                        element,
                        target: node.action_target,
                        has_text: false,
                    },
                );
            }
        }
        let mut nodes_by_target = HashMap::with_capacity(projection.nodes.len() + 1);
        let mut children: HashMap<&AriaId, Vec<String>> = HashMap::new();
        for node in dom_patch::order(&projection) {
            if let Some(element) = self.element_for(&node.id) {
                nodes_by_target.insert(node.target.node(), element.id());
                if let Some(parent) = &node.parent {
                    children.entry(parent).or_default().push(element.id());
                }
            }
        }
        self.nodes.retain(|_, item| {
            let live = nodes_by_target
                .get(&item.target.occupant().node())
                .is_some_and(|id| *id == item.element.id());
            if !live {
                item.element.remove();
            }
            live
        });
        for node in &projection.nodes {
            let Some(entry) = self.nodes.get_mut(&node.id) else {
                continue;
            };
            let element = &entry.element;
            let style = element.style();
            style.set_property("transform", &node.css_transform())?;
            style.set_property("width", &format!("{}px", node.rect_css.width))?;
            style.set_property("height", &format!("{}px", node.rect_css.height))?;
            element.set_tab_index(node.tab_index());
            let has_text = node.semantics.role == Role::Text;
            if has_text || entry.has_text {
                element.set_text_content(node.semantics.value.as_deref().filter(|_| has_text));
            }
            entry.has_text = has_text;
            dom_patch::attributes(
                Some(&node.semantics),
                node.surface_modal,
                &nodes_by_target,
                children.get(&node.id).map_or(&[], Vec::as_slice),
                |name, value| attribute(element, name, value),
            )?;
        }
        self.aria_proxy_target = projection.ime_proxy.as_ref().map(|node| node.action_target);
        if let Some(textarea) = &self.textarea {
            textarea.set_tab_index(
                projection
                    .ime_proxy
                    .as_ref()
                    .map_or(-1, |node| node.tab_index()),
            );
            dom_patch::attributes(
                projection.ime_proxy.as_ref().map(|node| &node.semantics),
                projection
                    .ime_proxy
                    .as_ref()
                    .is_some_and(|node| node.surface_modal),
                &nodes_by_target,
                &[],
                |name, value| attribute(textarea, name, value),
            )?;
        }
        let shadow = self.shadow.as_ref().expect("initialized shadow root");
        projector
            .reconcile_focus(|| {
                let order = dom_patch::tab_order(&projection)
                    .into_iter()
                    .filter_map(|node| self.element_for(&node.id))
                    .map(|element| AsRef::<Node>::as_ref(element).clone());
                let focused = shadow.active_element();
                dom_patch::reconcile_order(
                    order,
                    focused.as_ref().map(AsRef::as_ref),
                    |element, next| {
                        element.parent_node().as_ref() == Some(shadow.as_ref())
                            && element.next_sibling().as_ref() == next
                    },
                    |element, next| shadow.insert_before(element, next).map(|_| ()),
                )?;
                if let Some(element) = projection
                    .focus
                    .as_ref()
                    .and_then(|id| self.element_for(id))
                    && self
                        .mount
                        .owner_document()
                        .is_some_and(|document| document.has_focus().unwrap_or(false))
                    && shadow.active_element().as_ref() != Some(element.as_ref())
                {
                    focus_element(element)?;
                }
                Ok::<_, JsValue>(())
            })
            .transpose()?;
        Ok(())
    }

    fn element_for(&self, id: &AriaId) -> Option<&HtmlElement> {
        match id {
            AriaId::ImeProxy => self.textarea.as_ref().map(AsRef::as_ref),
            _ => self.nodes.get(id).map(|entry| &entry.element),
        }
    }

    /// Looks up the retained focus target attached to a `focusin` event inside the shadow root.
    pub fn aria_target(&self, element: &Element) -> Option<SemanticTarget> {
        if self
            .textarea
            .as_ref()
            .is_some_and(|proxy| element == AsRef::<Element>::as_ref(proxy))
        {
            return self
                .aria_proxy_target
                .filter(|target| Some(target.occupant()) == self.proxy_target);
        }
        self.nodes
            .values()
            .find(|node| element == AsRef::<Element>::as_ref(&node.element))
            .map(|node| node.target)
    }

    /// The visual viewport origin in CSS pixels, sampled during the current layout turn.
    pub fn coordinates(
        canvas_origin: [f32; 2],
        viewport: Option<&VisualViewport>,
    ) -> BrowserCoordinates {
        BrowserCoordinates {
            canvas_origin,
            visual_viewport_offset: viewport.map_or([0.0; 2], |view| {
                [view.offset_left() as f32, view.offset_top() as f32]
            }),
        }
    }

    /// Handle a native clipboard event for the focused editor.
    pub fn native_clipboard(
        tree: &mut UiTree,
        root: NodeId,
        intent: ClipboardIntent,
        event: &ClipboardEvent,
    ) -> bool {
        Self::native_clipboard_for_seat(tree, root, SeatId::PRIMARY, intent, event)
    }

    /// Handles a native clipboard event for the seat bound to this browser input.
    pub fn native_clipboard_for_seat(
        tree: &mut UiTree,
        root: NodeId,
        seat: SeatId,
        intent: ClipboardIntent,
        event: &ClipboardEvent,
    ) -> bool {
        let handled = event
            .clipboard_data()
            .is_some_and(|mut data| native_clipboard_for_seat(tree, root, seat, intent, &mut data));
        if handled {
            event.prevent_default();
        }
        handled
    }

    /// Handles a native DOM clipboard event through [`BaseRuntime`] so controller paste filtering
    /// and text-edited notifications run automatically.
    pub fn native_clipboard_with_controls(
        controls: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        intent: ClipboardIntent,
        event: &ClipboardEvent,
    ) -> bool {
        Self::native_clipboard_with_controls_for_seat(
            controls,
            tree,
            store,
            root,
            SeatId::PRIMARY,
            intent,
            event,
        )
    }

    /// Handles a native clipboard event through controls for a specific seat.
    pub fn native_clipboard_with_controls_for_seat(
        controls: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        seat: SeatId,
        intent: ClipboardIntent,
        event: &ClipboardEvent,
    ) -> bool {
        let handled = event.clipboard_data().is_some_and(|mut data| {
            native_clipboard_with_controls_for_seat(
                controls, tree, store, root, seat, intent, &mut data,
            )
        });
        if handled {
            event.prevent_default();
        }
        handled
    }

    /// Suppresses the browser's default context menu when Fret handled the `contextmenu` event.
    pub fn context_menu(event: &Event, handled: bool) -> bool {
        if handled {
            event.prevent_default();
        }
        handled
    }

    /// Requests pointer lock on `target` (typically the surface canvas) for continuous scrubbing.
    pub fn request_pointer_lock(target: &Element) {
        target.request_pointer_lock();
    }

    /// Releases any active pointer lock in the current browser document.
    pub fn exit_pointer_lock() {
        if let Some(document) = web_sys::window().and_then(|window| window.document()) {
            document.exit_pointer_lock();
        }
    }

    /// Normalizes either DOM text input event and applies any synchronous cancellation.
    pub fn text_input(
        ime: &mut ImeProxy,
        tree: &mut UiTree,
        root: NodeId,
        event: &InputEvent,
        monotonic_ns: u64,
    ) -> bool {
        let data = event.data();
        let edit = match event.input_type().as_str() {
            _ if event.is_composing() => BrowserTextEdit::Composition,
            "insertCompositionText" | "insertFromComposition" | "deleteCompositionText" => {
                BrowserTextEdit::Composition
            }
            "insertFromPaste" | "deleteByCut" => BrowserTextEdit::Clipboard,
            "insertLineBreak" | "insertParagraph" => BrowserTextEdit::LineBreak,
            "deleteContentBackward" => BrowserTextEdit::DeleteBackward,
            "deleteContentForward" => BrowserTextEdit::DeleteForward,
            "insertText" | "insertReplacementText" if let Some(data) = &data => {
                BrowserTextEdit::Insert(data)
            }
            _ => return false,
        };
        let phase = if event.type_() == "beforeinput" {
            BrowserInputPhase::BeforeInput {
                cancelable: event.cancelable(),
            }
        } else {
            BrowserInputPhase::Input
        };
        let result = ime.text_input(tree, root, phase, edit, monotonic_ns);
        if result.prevent_default {
            event.prevent_default();
        }
        result.consumed
    }

    /// Read browser activation and start the requested operation inside the event turn.
    pub fn activated_clipboard<T>(
        tree: &mut UiTree,
        dispatch: impl FnOnce(&mut UiTree) -> Option<ClipboardRequest>,
        begin: impl FnOnce(&mut UiTree, ClipboardRequest) -> T,
    ) -> Option<T> {
        Self::activated_clipboard_for_seat(
            tree,
            SeatId::PRIMARY,
            |tree, _seat| dispatch(tree),
            begin,
        )
    }

    /// Reads browser activation and starts a clipboard operation for a specific seat.
    pub fn activated_clipboard_for_seat<T>(
        tree: &mut UiTree,
        seat: SeatId,
        dispatch: impl FnOnce(&mut UiTree, SeatId) -> Option<ClipboardRequest>,
        begin: impl FnOnce(&mut UiTree, ClipboardRequest) -> T,
    ) -> Option<T> {
        let active = web_sys::window().is_some_and(|window| {
            let activation = window.navigator().user_activation();
            !activation.is_undefined() && !activation.is_null() && activation.is_active()
        });
        dispatch_activated_clipboard_for_seat(tree, seat, active, dispatch, begin)
    }

    /// Reads activation using the seat bound to `input.ime`.
    pub fn activated_clipboard_for_input<T>(
        input: &BrowserInput,
        tree: &mut UiTree,
        dispatch: impl FnOnce(&mut UiTree, SeatId) -> Option<ClipboardRequest>,
        begin: impl FnOnce(&mut UiTree, ClipboardRequest) -> T,
    ) -> Option<T> {
        Self::activated_clipboard_for_seat(tree, input.ime.seat(), dispatch, begin)
    }
}

impl ClipboardEventData for DataTransfer {
    fn read_text(&mut self) -> Option<String> {
        self.get_data("text/plain").ok()
    }
    fn write_text(&mut self, text: &str) -> bool {
        self.set_data("text/plain", text).is_ok()
    }
}

fn focus_element(element: &HtmlElement) -> Result<(), JsValue> {
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    element.focus_with_options(&options)
}

fn attribute(element: &Element, name: &str, value: Option<&str>) -> Result<(), JsValue> {
    match value {
        Some(value) => element.set_attribute(name, value),
        None => element.remove_attribute(name),
    }
}
