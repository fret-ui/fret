#![warn(missing_docs)]

use std::{cell::Cell, collections::HashMap, rc::Rc};

use fret_a11y::{
    SemanticPresentation, SemanticTarget, VirtualItem, VirtualViewport, VirtualWindows,
};
use fret_base::BaseRuntime;
use fret_core::{NodeId, OccupantId, SeatId, SeatStamp, TreeId, UiTree, semantics::SemanticsNode};
use fret_data::{DataStore, patch::VirtualItemKey};
use fret_render::Rect;

use super::BrowserCoordinates;

#[cfg(any(
    test,
    all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
#[path = "dom_patch.rs"]
pub(super) mod dom_patch;

/// The stable key for a shadow element. A recycled slot takes the new item's key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AriaId {
    /// Identity derived from a retained node's semantic ID.
    Node {
        /// Tree namespace for the semantic ID.
        tree: TreeId,
        /// Stable semantic ID of the node within its tree.
        semantics_id: u64,
    },
    /// Identity for an item rendered in a recyclable slot.
    VirtualItem {
        /// Live occupant of the list or grid containing the item.
        container: OccupantId,
        /// Data key of the item in that container.
        key: VirtualItemKey,
    },
    /// The existing input proxy for the focused text editor.
    ImeProxy,
}

/// A semantic node positioned in browser CSS pixels.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AriaNode {
    /// Stable identity for shadow element reconciliation.
    pub id: AriaId,
    /// Shadow parent, or `None` for a root-level element.
    pub parent: Option<AriaId>,
    /// Live UI occupant that handles browser accessibility events.
    pub target: OccupantId,
    /// Identity to capture when routing a callback from this published element.
    pub action_target: SemanticTarget,
    /// Role, state, and label projected from the retained UI.
    pub semantics: SemanticsNode,
    /// Bounds relative to the browser viewport in CSS pixels.
    pub rect_css: Rect,
    /// Whether this dialog governs the entire browser surface.
    pub surface_modal: bool,
    pub(super) tab_order: Option<usize>,
}

impl AriaNode {
    /// CSS translation placing the shadow element at the projected top-left position.
    pub fn css_transform(&self) -> String {
        format!(
            "translate3d({}px, {}px, 0)",
            self.rect_css.x, self.rect_css.y
        )
    }

    /// DOM tab index when tab stops are placed in sequential focus order.
    pub fn tab_index(&self) -> i32 {
        if self.tab_order.is_some() { 0 } else { -1 }
    }
}

/// Reconcile nodes by ID inside the shadow root. Apply `ime_proxy` to the existing textarea.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct AriaProjection {
    /// Visible semantic nodes in tree order.
    pub nodes: Vec<AriaNode>,
    /// Semantic attributes for the focused text editor's input proxy.
    pub ime_proxy: Option<AriaNode>,
    /// Shadow element that should receive accessibility focus.
    pub focus: Option<AriaId>,
    pub(super) ime_proxy_index: usize,
}

/// Projects retained semantics for one browser surface and manages DOM focus reconciliation.
#[derive(Debug, Default)]
pub struct AriaProjector {
    seat: SeatId,
    projection_generation: u64,
    seat_stamp: SeatStamp,
    active: bool,
    is_reconciling_focus: Rc<Cell<bool>>,
    virtual_windows: VirtualWindows,
}

impl AriaProjector {
    /// Creates an inactive projector for one input seat.
    pub fn with_seat(seat: SeatId) -> Self {
        Self {
            seat,
            seat_stamp: SeatStamp {
                seat,
                generation: 0,
            },
            ..Self::default()
        }
    }

    /// The seat whose focus is mirrored into this shadow root.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Changes the seat used by subsequent projections and assistive actions.
    pub fn set_seat(&mut self, seat: SeatId) {
        self.seat = seat;
        self.projection_generation = self.projection_generation.wrapping_add(1);
        self.seat_stamp = SeatStamp {
            seat,
            generation: 0,
        };
    }

    /// Call on Tab or when the browser reports focus on the assistive entry point.
    pub fn activate(&mut self) {
        self.active = true;
    }

    /// Whether the surface has enabled its assistive projection.
    pub fn is_active(&self) -> bool {
        self.active
    }

    fn is_reconciling_focus(&self) -> bool {
        self.is_reconciling_focus.get()
    }

    /// Give this check to the DOM `focusin` listener so it can reject echoed focus before
    /// borrowing the application state that owns this projector.
    pub fn focus_reconciliation(&self) -> impl Fn() -> bool + 'static {
        let flag = Rc::clone(&self.is_reconciling_focus);
        move || flag.get()
    }

    /// Stages a virtual viewport with the same membership rules as native accessibility.
    pub fn set_virtual_viewport(
        &mut self,
        tree: &UiTree,
        viewport: VirtualViewport<'_>,
        item_at: impl FnMut(usize) -> Option<VirtualItem>,
    ) {
        self.virtual_windows.set(tree, viewport, item_at);
    }

    /// Restores ordinary retained projection for this collection.
    pub fn clear_virtual_viewport(&mut self, container: NodeId) {
        self.virtual_windows.clear(container);
    }

    /// No tree traversal or DOM output occurs before activation.
    /// Resolve virtual identity from the published mount's `virtual_item_key` and its container.
    pub fn project(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        coordinates: BrowserCoordinates,
        editor: Option<OccupantId>,
        mut virtual_item: impl FnMut(NodeId) -> Option<(NodeId, VirtualItemKey)>,
    ) -> AriaProjection {
        if !self.active {
            return AriaProjection::default();
        }
        self.projection_generation = self.projection_generation.wrapping_add(1);
        self.seat_stamp = tree.seat_stamp(self.seat);
        let projection_generation = self.projection_generation;
        let seat_stamp = self.seat_stamp;
        let mut projection = AriaProjection::default();
        let mut semantics = tree.semantics_projection();
        let presentation = SemanticPresentation::new(tree, root, &mut semantics);
        self.virtual_windows.refresh(tree, &presentation);
        let mut pending: Vec<_> = presentation
            .roots()
            .iter()
            .rev()
            .copied()
            .filter(|&node| presentation.parent(tree, node).is_none())
            .map(|node| (node, None))
            .collect();
        let focused = SemanticPresentation::logical_focus_for_seat(tree, root, self.seat);
        let window_active = tree.window_has_focus(root);
        let tab_order: HashMap<_, _> = tree
            .sequential_focus_order(root, self.seat)
            .into_iter()
            .enumerate()
            .map(|(index, node)| (node, index))
            .collect();
        while let Some((node, parent)) = pending.pop() {
            let Some(action_target) = presentation
                .target(tree, node, &mut semantics)
                .map(|target| target.with_projection_stamp(projection_generation, seat_stamp))
            else {
                continue;
            };
            let Some(mut semantic) = semantics.node(node) else {
                continue;
            };
            let Some(flags) = presentation.project_flags(node, semantic.flags) else {
                continue;
            };
            semantic.flags = flags;
            // Preserve shared live regions while hiding another seat's focused widget state.
            if focused != Some(node)
                && (semantic.active_descendant.is_some() || semantic.live.is_some())
                && tree
                    .focused_seats()
                    .any(|(seat, id)| seat != self.seat && id == node)
            {
                semantic.active_descendant = None;
                semantic.live = Some(fret_core::semantics::LiveRegion::Off);
            }
            let target = action_target.occupant();
            let proxy = editor == Some(target) && focused == Some(node);
            let id = if proxy {
                AriaId::ImeProxy
            } else if let Some((container, key)) = virtual_item(node)
                && let Some(container) = tree.occupant_id(container)
            {
                AriaId::VirtualItem { container, key }
            } else {
                AriaId::Node {
                    tree: tree.id(),
                    semantics_id: tree.semantics_id(node),
                }
            };
            if window_active && focused == Some(node) {
                projection.focus = Some(id.clone());
            }
            let child_parent = if proxy {
                parent.clone()
            } else {
                Some(id.clone())
            };
            pending.extend(
                presentation
                    .children(tree, node, &self.virtual_windows)
                    .rev()
                    .map(|child| (child, child_parent.clone())),
            );
            let aria_node = AriaNode {
                id,
                parent,
                target,
                action_target,
                semantics: semantic,
                rect_css: coordinates.css_rect(tree.visual_bounds(node).unwrap_or_default()),
                surface_modal: presentation.is_surface_modal(node),
                tab_order: tab_order.get(&node).copied(),
            };
            if proxy {
                projection.ime_proxy_index = projection.nodes.len();
                projection.ime_proxy = Some(aria_node);
            } else {
                projection.nodes.push(aria_node);
            }
        }
        projection
    }

    /// Wrap the synchronous DOM focus call so its `focusin` cannot echo back to Fret.
    pub fn reconcile_focus<T>(&self, focus: impl FnOnce() -> T) -> Option<T> {
        if self.is_reconciling_focus.replace(true) {
            return None;
        }
        struct Reset<'a>(&'a Cell<bool>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _reset = Reset(&self.is_reconciling_focus);
        Some(focus())
    }

    /// Forwards assistive focus and any controller continuation using the published identity.
    pub fn focus_from_dom(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        controls: &mut BaseRuntime,
        root: NodeId,
        target: SemanticTarget,
    ) -> bool {
        if !self.active || self.is_reconciling_focus() {
            return false;
        }
        if !target.matches_projection(self.projection_generation, self.seat_stamp)
            || tree.seat_stamp(self.seat) != self.seat_stamp
        {
            return false;
        }
        let Some(focus) = target.focus_for_seat(tree, root, self.seat, &self.virtual_windows)
        else {
            return false;
        };
        if let Some(request) = focus.widget() {
            tree.with_input_origin(focus.surface(), self.seat, |tree| {
                controls.dispatch_semantic_detailed_for_seat(
                    tree,
                    store,
                    focus.surface(),
                    self.seat,
                    request,
                )
            });
        }
        true
    }
}
