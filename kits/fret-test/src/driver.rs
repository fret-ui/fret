//! Surface-local observation and actions through the retained accessibility bridge.

mod input;
mod selector;

use std::{collections::HashMap, time::Duration};

use accesskit_consumer::{NodeRef, Tree};
use fret_a11y::{
    Accessibility, ActionResult, GraftTarget,
    accesskit::{Action, ActionData, ActionRequest, NodeId as AccessId, TreeId},
};
use fret_base::{ControlKind, PartId};
use fret_core::{
    ChangeSource, NodeId, PointerId, PseudoState, SeatId, TreeId as UiTreeId, UiTree, WakeDemand,
    WakeReason,
    semantics::{A11yCursor, SemanticsActions, SemanticsFlags, SemanticsRole},
};
use fret_data::store::StoreId;
use fret_render::Rect;

pub use fret_a11y::accesskit::Role;
pub use input::CapturedInput;
pub use selector::Selector;

use crate::{ClickOptions, FretTester, TestError};

const PRIVATE_ELEMENT: SemanticsFlags = SemanticsFlags::SECRET
    .union(SemanticsFlags::AGENT_HIDDEN)
    .union(SemanticsFlags::DEBUG_OVERLAY);

/// A single-use credential for input based on one observation of one surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaptureId {
    tree: UiTreeId,
    epoch: u64,
}

impl CaptureId {
    /// Returns the sequence number of this presentation.
    pub fn epoch(self) -> u64 {
        self.epoch
    }
}

/// An opaque reference to an element in one observed surface tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ElementToken {
    capture: CaptureId,
    index: usize,
}

/// Semantic node as observed in one surface capture.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceElement {
    /// Capture-scoped handle for targeting this element.
    pub element_token: ElementToken,
    /// Handle of the semantic parent, absent at the root.
    pub parent: Option<ElementToken>,
    /// Role published to AccessKit.
    pub role: Role,
    /// Accessible name when provided.
    pub label: Option<String>,
    /// Exposed textual representation of the current value.
    pub value: Option<String>,
    /// Numeric value for controls that publish one.
    pub numeric_value: Option<f64>,
    /// Visual pseudo-states at the observation boundary.
    pub state: PseudoState,
    /// Semantic capabilities and state bits.
    pub flags: SemanticsFlags,
    /// Logical surface coordinates, including scroll and presentation transforms.
    pub bounds: Rect,
    /// Horizontal and vertical scroll displacement in logical units.
    pub scroll_offset: [f32; 2],
    /// Descendant representing the active item, if exposed.
    pub active_descendant: Option<ElementToken>,
    /// Authored node key for semantic lookup.
    pub key: Option<String>,
    /// Explicit test identifier when supplied.
    pub test_id: Option<String>,
    visible: bool,
    core_role: SemanticsRole,
    part: Option<(String, &'static str)>,
}

impl SurfaceElement {
    /// Returns the midpoint of the transformed logical bounds.
    pub fn center(&self) -> [f32; 2] {
        [
            self.bounds.x + self.bounds.width * 0.5,
            self.bounds.y + self.bounds.height * 0.5,
        ]
    }
}

/// Retained elements of a single presentation in AccessKit tree order.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceTree {
    capture_id: CaptureId,
    focused: Option<ElementToken>,
    elements: Vec<SurfaceElement>,
}

impl SurfaceTree {
    /// Groups the elements and focus handle belonging to one capture.
    pub fn new(
        capture_id: CaptureId,
        focused: Option<ElementToken>,
        elements: Vec<SurfaceElement>,
    ) -> Self {
        Self {
            capture_id,
            focused,
            elements,
        }
    }

    /// Lease identifying this semantic projection.
    pub fn capture_id(&self) -> CaptureId {
        self.capture_id
    }

    /// Handle of the element holding focus, if exposed.
    pub fn focused(&self) -> Option<ElementToken> {
        self.focused
    }

    /// Elements in AccessKit tree order.
    pub fn elements(&self) -> &[SurfaceElement] {
        &self.elements
    }

    /// Takes ownership of the elements.
    pub fn into_elements(self) -> Vec<SurfaceElement> {
        self.elements
    }
}

/// Pixels, semantics and wake state observed at the same presentation.
#[cfg(feature = "cpu-golden")]
#[derive(Debug)]
pub struct SurfaceState {
    tree: SurfaceTree,
    frame: crate::golden::CpuCapture,
    motion: MotionSettlement,
}

#[cfg(feature = "cpu-golden")]
impl SurfaceState {
    /// Combines the semantic projection, pixels and motion of one presentation.
    pub fn new(
        tree: SurfaceTree,
        frame: crate::golden::CpuCapture,
        motion: MotionSettlement,
    ) -> Self {
        Self {
            tree,
            frame,
            motion,
        }
    }

    /// Semantic projection corresponding to the captured pixels.
    pub fn tree(&self) -> &SurfaceTree {
        &self.tree
    }

    /// CPU rendering of the surface at this epoch.
    pub fn frame(&self) -> &crate::golden::CpuCapture {
        &self.frame
    }

    /// Pending wake activity at the observation boundary.
    pub fn motion(&self) -> &MotionSettlement {
        &self.motion
    }

    /// Sequence number of the captured presentation.
    pub fn epoch(&self) -> u64 {
        self.capture_id().epoch()
    }

    /// Single-use lease for input against this presentation.
    pub fn capture_id(&self) -> CaptureId {
        self.tree.capture_id()
    }

    /// Separates the semantic projection, pixels and motion without copying them.
    pub fn into_parts(self) -> (SurfaceTree, crate::golden::CpuCapture, MotionSettlement) {
        (self.tree, self.frame, self.motion)
    }

    /// Takes the semantic projection, dropping the pixels and wake state.
    pub fn into_tree(self) -> SurfaceTree {
        self.tree
    }

    /// Takes the rendered frame, dropping the semantic projection and wake state.
    pub fn into_frame(self) -> crate::golden::CpuCapture {
        self.frame
    }
}

/// Remaining work at the observation boundary. Reasons also cover scheduled wakeups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MotionSettlement {
    settled: bool,
    reasons: Vec<WakeReason>,
}

impl MotionSettlement {
    /// Records whether the surface is parked and its distinct wake reasons.
    pub fn new(settled: bool, reasons: Vec<WakeReason>) -> Self {
        Self { settled, reasons }
    }

    /// Whether the surface is parked.
    pub fn settled(&self) -> bool {
        self.settled
    }

    /// Distinct wake reasons from scheduled sources and leases.
    pub fn reasons(&self) -> &[WakeReason] {
        &self.reasons
    }

    /// Takes ownership of the reasons.
    pub fn into_reasons(self) -> Vec<WakeReason> {
        self.reasons
    }
}

/// Accessibility operation requested on a captured element.
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticAction {
    /// Perform the element’s default action.
    Invoke,
    /// Supply a new numeric or textual value.
    SetValue(SemanticValue),
    /// Request input focus.
    Focus,
    /// Open a collapsed control.
    Expand,
    /// Request selection of this item.
    Select,
    /// Reveal this element in its scroll container.
    ScrollIntoView,
}

/// Payload for an accessibility value change.
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticValue {
    /// Numeric control value.
    Number(f64),
    /// Text to supply to the control.
    Text(String),
}

impl From<f64> for SemanticValue {
    fn from(value: f64) -> Self {
        Self::Number(value)
    }
}

impl From<String> for SemanticValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for SemanticValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

#[derive(Debug)]
struct ActionTarget {
    address: AccessId,
    node: NodeId,
    selectable: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct CaptureLease {
    id: CaptureId,
    cursor: A11yCursor,
    stamp: CaptureStamp,
    bridge: Accessibility,
    targets: Vec<ActionTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CaptureStamp {
    store: StoreId,
    values: u64,
    privacy: u64,
    geometry: u64,
    input: u64,
    focus: u64,
    window_focused: bool,
    clock: u64,
}

impl CaptureStamp {
    fn read(ui: &FretTester) -> Self {
        Self {
            store: ui.store.id(),
            values: ui.store.value_revision(),
            privacy: ui.store.privacy_generation(),
            geometry: ui.tree.settled_layout_revision(),
            input: ui.tree.input_activity(),
            focus: ui.tree.focus_revision_for_seat(SeatId::PRIMARY),
            window_focused: ui.tree.window_has_focus(ui.root),
            clock: ui.tree.frame_monotonic_ns(),
        }
    }
}

impl FretTester {
    /// Commits pending work without advancing time and observes pixels and semantics together.
    #[cfg(feature = "cpu-golden")]
    pub fn get_surface_state(&mut self) -> Result<SurfaceState, TestError> {
        self.get_surface_state_with(&mut crate::golden::CpuGoldenRenderer::default())
    }

    /// Uses an existing renderer so fixtures can register textures and retain glyph masks.
    #[cfg(feature = "cpu-golden")]
    pub fn get_surface_state_with(
        &mut self,
        renderer: &mut crate::golden::CpuGoldenRenderer,
    ) -> Result<SurfaceState, TestError> {
        self.pump(Duration::ZERO)?;
        let frame = renderer.capture(self)?;
        let tree = self.capture_semantics()?;
        Ok(SurfaceState::new(tree, frame, self.motion_settlement()))
    }

    /// Observes the current surface with the same token protocol as a pixel capture.
    pub fn get_semantic_state(&mut self) -> Result<SurfaceTree, TestError> {
        self.pump(Duration::ZERO)?;
        self.capture_semantics()
    }

    /// Reports whether the surface is parked and what keeps it awake.
    pub fn motion_settlement(&self) -> MotionSettlement {
        let now = self.tree.frame_monotonic_ns();
        let Some(snapshot) = self.tree.surface_wake_snapshot(self.root, now) else {
            return MotionSettlement::new(true, Vec::new());
        };
        let mut reasons: Vec<_> = snapshot
            .sources
            .into_iter()
            .map(|source| source.reason)
            .chain(
                snapshot
                    .leases
                    .into_iter()
                    .map(|lease| lease.lease().reason()),
            )
            .collect();
        reasons.sort_unstable();
        reasons.dedup();
        MotionSettlement::new(snapshot.wake.demand() == WakeDemand::Parked, reasons)
    }

    fn capture_semantics(&mut self) -> Result<SurfaceTree, TestError> {
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let projection = bridge.update(
            &self.tree,
            self.root,
            &mut self.text,
            GraftTarget::new(TreeId::ROOT, f64::from(self.environment.scale)),
        );
        let [full]: [_; 1] = projection
            .try_into()
            .map_err(|_| TestError::SemanticProjection)?;
        let consumer = Tree::new(full, self.tree.window_has_focus(self.root));
        self.capture_epoch = self
            .capture_epoch
            .checked_add(1)
            .ok_or(TestError::CaptureExhausted)?;
        let id = CaptureId {
            tree: self.tree.id(),
            epoch: self.capture_epoch,
        };
        let (snapshot, targets) = self.read_elements(id, &consumer, &bridge)?;
        self.capture = Some(CaptureLease {
            id,
            cursor: self.tree.subscribe_a11y(),
            stamp: CaptureStamp::read(self),
            bridge,
            targets,
        });
        Ok(snapshot)
    }

    fn read_elements(
        &self,
        capture_id: CaptureId,
        consumer: &Tree,
        bridge: &Accessibility,
    ) -> Result<(SurfaceTree, Vec<ActionTarget>), TestError> {
        let mut semantics = self.tree.semantics_projection();
        let mut elements = Vec::new();
        let mut targets = Vec::new();
        let mut tokens = HashMap::new();
        let mut descendants = Vec::new();
        let mut focused = None;
        let access_focus = consumer.state().focus().map(|node| node.id());
        let mut visit = vec![(consumer.state().root(), None)];
        while let Some((item, mut parent)) = visit.pop() {
            let (address, _) = item
                .tree_state
                .locate_node(item.id())
                .ok_or(TestError::SemanticProjection)?;
            if let Some(node) = bridge.published_node(TreeId::ROOT, address) {
                let semantic = semantics.node(node).ok_or(TestError::SemanticProjection)?;
                if semantic
                    .flags
                    .intersects(SemanticsFlags::AGENT_HIDDEN | SemanticsFlags::DEBUG_OVERLAY)
                {
                    continue;
                }
                let element_token = ElementToken {
                    capture: capture_id,
                    index: elements.len(),
                };
                let public = !semantic.flags.contains(SemanticsFlags::SECRET);
                let part = public.then(|| self.driver_part(node)).flatten();
                let key = public
                    .then(|| self.tree.key(node).map(str::to_owned))
                    .flatten();
                let bounded = self.tree.visual_bounds(node).unwrap_or_default();
                elements.push(SurfaceElement {
                    element_token,
                    parent,
                    role: item.role(),
                    label: public
                        .then(|| public_label(item, bridge, &self.tree))
                        .flatten(),
                    value: public.then(|| item.value()).flatten(),
                    numeric_value: public.then(|| item.data().numeric_value()).flatten(),
                    state: self.tree.pseudo_state(node),
                    flags: semantic.flags,
                    bounds: bounded,
                    visible: crate::semantics::visible_in(
                        &self.tree,
                        node,
                        bounded,
                        self.environment.viewport.size(),
                    ),
                    scroll_offset: self.tree.scroll_offset(node),
                    active_descendant: None,
                    key,
                    test_id: semantic.test_id.filter(|_| public).map(|id| id.to_string()),
                    core_role: semantic.role,
                    part,
                });
                targets.push(ActionTarget {
                    address,
                    node,
                    selectable: item.is_selected(),
                });
                descendants.push(public.then(|| item.data().active_descendant()).flatten());
                if public {
                    tokens.insert(address, element_token);
                }
                if Some(item.id()) == access_focus {
                    focused = Some(element_token);
                }
                parent = Some(element_token);
            }
            visit.extend(item.children().rev().map(|child| (child, parent)));
        }
        for (element, descendant) in elements.iter_mut().zip(descendants) {
            element.active_descendant =
                descendant.and_then(|address| tokens.get(&address).copied());
        }
        Ok((SurfaceTree::new(capture_id, focused, elements), targets))
    }

    fn driver_part(&self, node: NodeId) -> Option<(String, &'static str)> {
        let owner = self.base.part_owner(node)?;
        let root = self.base.state(owner.control())?.node();
        let semantics = self.tree.semantic_node(root)?;
        if semantics.flags.intersects(PRIVATE_ELEMENT) {
            return None;
        }
        let key = self.tree.key(root).or(semantics.test_id.as_deref())?;
        Some((key.to_owned(), owner.part().0))
    }

    fn claim_capture(&mut self, id: CaptureId) -> Result<CaptureLease, TestError> {
        if self.capture.as_ref().is_none_or(|lease| lease.id != id) {
            return Err(TestError::StaleCapture);
        }
        let lease = self.capture.take().ok_or(TestError::StaleCapture)?;
        if id.tree != self.tree.id()
            || lease.stamp != CaptureStamp::read(self)
            || lease.cursor.has_pending(&self.tree)
            || self.needs_paint()
        {
            return Err(TestError::StaleCapture);
        }
        Ok(lease)
    }

    /// Routes a validated token through AccessKit and then through Base's semantic handler.
    pub fn perform(
        &mut self,
        token: ElementToken,
        action: SemanticAction,
    ) -> Result<(), TestError> {
        let lease = self.claim_capture(token.capture)?;
        let target = lease
            .targets
            .get(token.index)
            .ok_or(TestError::StaleCapture)?;
        let action_name = match &action {
            SemanticAction::Invoke => "invoke",
            SemanticAction::SetValue(_) => "set_value",
            SemanticAction::Focus => "focus",
            SemanticAction::Expand => "expand",
            SemanticAction::Select => "select",
            SemanticAction::ScrollIntoView => "scroll_into_view",
        };
        let rejected = || TestError::SemanticAction(action_name);
        let (native, data) = match action {
            SemanticAction::Invoke => (Action::Click, None),
            SemanticAction::SetValue(SemanticValue::Number(value)) if value.is_finite() => {
                (Action::SetValue, Some(ActionData::NumericValue(value)))
            }
            SemanticAction::SetValue(SemanticValue::Number(_)) => return Err(rejected()),
            SemanticAction::SetValue(SemanticValue::Text(value)) => (
                Action::SetValue,
                Some(ActionData::Value(value.into_boxed_str())),
            ),
            SemanticAction::Focus => (Action::Focus, None),
            SemanticAction::Expand => (Action::Expand, None),
            SemanticAction::Select => match target.selectable {
                Some(true) => return Ok(()),
                Some(false) => (Action::Click, None),
                None => return Err(rejected()),
            },
            SemanticAction::ScrollIntoView => (Action::ScrollIntoView, None),
        };
        let writes_text = native == Action::SetValue && matches!(&data, Some(ActionData::Value(_)));
        let result = lease.bridge.action(
            &mut self.tree,
            ActionRequest {
                action: native,
                target_tree: TreeId::ROOT,
                target_node: target.address,
                data,
            },
        );
        let editor = match result {
            ActionResult::TextEdited(editor) => Some(editor),
            // SetValue settles a draft even when its bytes already match the request.
            ActionResult::Handled if writes_text => Some(target.node),
            ActionResult::Widget(request)
                if writes_text && request.action() == SemanticsActions::EDIT_TEXT =>
            {
                Some(request.target())
            }
            _ => None,
        };
        if let Some(editor) = editor {
            self.base.notify_text_edited(
                &mut self.tree,
                &mut self.store,
                self.root,
                editor,
                ChangeSource::Programmatic,
            );
        }
        let applied = match result {
            ActionResult::Widget(request) => self.run_semantic_action(request),
            ActionResult::Handled | ActionResult::TextEdited(_) => {
                self.collect_output();
                true
            }
            _ => false,
        };
        applied.then_some(()).ok_or_else(rejected)
    }

    /// Creates a locator matching an AccessKit role and label.
    pub fn by_role(&mut self, role: Role, label: &str) -> SemanticLocator<'_> {
        self.locator(Selector::by_role(role, label))
    }

    /// Parses a semantic selector and binds it to this tester.
    pub fn locate(&mut self, selector: &str) -> Result<SemanticLocator<'_>, TestError> {
        Ok(self.locator(selector.parse()?))
    }

    /// Binds a typed selector to this tester for fresh resolution.
    pub fn locator(&mut self, selector: Selector) -> SemanticLocator<'_> {
        SemanticLocator {
            tester: self,
            selector,
        }
    }
}

fn public_label(item: NodeRef<'_>, bridge: &Accessibility, tree: &UiTree) -> Option<String> {
    if let Some(label) = item.data().label() {
        return Some(label.to_owned());
    }
    let mut label = String::new();
    for source in item.labelled_by() {
        let Some((address, _)) = source.tree_state.locate_node(source.id()) else {
            continue;
        };
        if bridge
            .published_node(TreeId::ROOT, address)
            .and_then(|id| tree.semantic_node(id))
            .is_none_or(|semantic| semantic.flags.intersects(PRIVATE_ELEMENT))
        {
            continue;
        }
        let part = if source.label_comes_from_value() {
            source.value()
        } else {
            source.data().label().map(str::to_owned)
        };
        if let Some(part) = part {
            if !label.is_empty() {
                label.push(' ');
            }
            label.push_str(&part);
        }
    }
    (!label.is_empty()).then_some(label)
}

/// Resolves against the latest committed presentation before each action.
#[derive(Debug)]
pub struct SemanticLocator<'a> {
    tester: &'a mut FretTester,
    selector: Selector,
}

impl SemanticLocator<'_> {
    /// Restricts this locator to descendants of an existing scope.
    pub fn within(mut self, scope: Selector) -> Self {
        self.selector = scope.then(self.selector);
        self
    }

    /// Captures and returns all elements matching the locator.
    pub fn find_all(&mut self) -> Result<Vec<SurfaceElement>, TestError> {
        let surface = self.tester.get_semantic_state()?;
        Ok(surface
            .find_all(&self.selector)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Clicks the unique target using the current seat modifiers.
    pub fn click(self) -> Result<(), TestError> {
        let root = self.tester.root();
        let options = ClickOptions::default().with_modifiers(
            self.tester
                .tree
                .input_modifiers_for_seat(root, SeatId::PRIMARY),
        );
        self.click_with_options(options)
    }

    /// Resolves a fresh target and clicks it with the given pointer settings.
    pub fn click_with_options(mut self, options: ClickOptions) -> Result<(), TestError> {
        let token = self.resolve()?.element_token;
        let target = self
            .tester
            .capture
            .as_ref()
            .and_then(|lease| lease.targets.get(token.index))
            .ok_or(TestError::StaleCapture)?
            .node;
        let center =
            self.tester
                .gesture_point_for_node(target, PointerId::Mouse, options.warn_if_missed)?;
        self.tester
            .input(token.capture)
            .click_with_options(center, options)
    }

    /// Returns the unique matching element from a fresh capture.
    pub fn resolve(&mut self) -> Result<SurfaceElement, TestError> {
        self.tester
            .get_semantic_state()?
            .query(&self.selector)
            .cloned()
    }

    /// Resolves the target and submits an accessibility operation.
    pub fn perform(mut self, action: SemanticAction) -> Result<(), TestError> {
        let token = self.resolve()?.element_token;
        self.tester.perform(token, action)
    }

    /// Invokes the unique match’s default action.
    pub fn invoke(self) -> Result<(), TestError> {
        self.perform(SemanticAction::Invoke)
    }

    /// Requests a numeric or textual change on the unique match.
    pub fn set_value(self, value: impl Into<SemanticValue>) -> Result<(), TestError> {
        self.perform(SemanticAction::SetValue(value.into()))
    }

    /// Requests focus for the unique match.
    pub fn focus(self) -> Result<(), TestError> {
        self.perform(SemanticAction::Focus)
    }

    /// Requests expansion of the matching control.
    pub fn expand(self) -> Result<(), TestError> {
        self.perform(SemanticAction::Expand)
    }

    /// Requests selection of the matching item.
    pub fn select(self) -> Result<(), TestError> {
        self.perform(SemanticAction::Select)
    }

    /// Requests that the matching element be brought into view.
    pub fn scroll_into_view(self) -> Result<(), TestError> {
        self.perform(SemanticAction::ScrollIntoView)
    }

    /// Drags the located element, using its numeric scrub handle when one is authored.
    pub fn drag_delta(mut self, delta: [f32; 2]) -> Result<(), TestError> {
        let token = self.resolve()?.element_token;
        let address = self
            .tester
            .capture
            .as_ref()
            .and_then(|lease| lease.targets.get(token.index))
            .ok_or(TestError::StaleCapture)?;
        let node = address.node;
        let base = &self.tester.base;
        let target = base
            .part_owner(node)
            .and_then(|owner| base.state(owner.control()))
            .filter(|state| state.spec().kind == ControlKind::DragNumber)
            .and_then(|state| state.part(PartId("handle")))
            .unwrap_or(node);
        let center = self
            .tester
            .gesture_point_for_node(target, PointerId::Mouse, true)?;
        self.tester.input(token.capture).drag(center, &[delta])
    }
}
