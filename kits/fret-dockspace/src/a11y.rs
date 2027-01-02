//! Zero-allocation intrusive-arena accessibility projection and deterministic FNV-1a node IDs
//! backed by `dockspace_chrome::a11y`.

use dockspace::{Dockspace, NodeId};
pub use dockspace_chrome::a11y::{
    A11yActionOwner, A11yChildren, A11yIdentity, A11yLabelHint, A11yNode, A11yRole,
    A11ySurfaceUnzoomFallback, A11yTree, StripControlKind,
};
use dockspace_chrome::{ChromeSurfaceState, HeaderActionId};

use crate::SolvedSurface;

/// Deterministic 64-bit FNV-1a identifier for any dock accessibility node.
#[must_use]
pub fn stable_a11y_id(identity: A11yIdentity) -> u64 {
    identity.stable_u64()
}

/// Deterministic 64-bit FNV-1a identifier for a tab-strip header action button.
///
/// Unlike `std::collections::hash_map::DefaultHasher`, this value is stable across processes,
/// architectures, and Rust toolchain versions.
#[must_use]
pub fn stable_header_action_id(tabs_node: NodeId, action: HeaderActionId) -> u64 {
    A11yIdentity::HeaderAction(A11yActionOwner::TabStrip(tabs_node), action).stable_u64()
}

/// Reusable, zero-allocation steady-state accessibility tree projection for one dock surface.
#[derive(Clone, Debug, Default)]
pub struct DockA11yProjection {
    tree: A11yTree,
    unzoom_fallback: Option<A11ySurfaceUnzoomFallback>,
}

impl DockA11yProjection {
    /// Creates an empty projection arena.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            tree: A11yTree::new(),
            unzoom_fallback: None,
        }
    }

    /// Rebuilds the accessibility tree in place from `dock`, `surface`, and optional `chrome`.
    ///
    /// Steady-state updates after warmup perform zero heap allocations.
    pub fn update(
        &mut self,
        dock: &Dockspace,
        surface: &SolvedSurface,
        chrome: Option<&ChromeSurfaceState>,
    ) {
        let layout = surface.layout();
        self.tree.project_into(dock, layout, chrome);
        self.unzoom_fallback = A11yTree::surface_unzoom_fallback(layout);
    }

    /// Borrows the underlying intrusive-arena [`A11yTree`].
    #[must_use]
    pub const fn tree(&self) -> &A11yTree {
        &self.tree
    }

    /// Returns all projected nodes in arena order.
    #[must_use]
    pub fn nodes(&self) -> &[A11yNode] {
        &self.tree.nodes
    }

    /// Returns the root surface node index, if populated.
    #[must_use]
    pub const fn root(&self) -> Option<usize> {
        self.tree.root
    }

    /// Returns the projected headerless Unzoom fallback control geometry, when present.
    #[must_use]
    pub const fn unzoom_fallback(&self) -> Option<A11ySurfaceUnzoomFallback> {
        self.unzoom_fallback
    }

    /// Looks up a projected node by its semantic [`A11yIdentity`].
    #[must_use]
    pub fn find(&self, id: A11yIdentity) -> Option<&A11yNode> {
        self.tree.find(id).and_then(|idx| self.tree.get(idx))
    }

    /// Looks up a projected node by its deterministic [`stable_a11y_id`].
    #[must_use]
    pub fn find_by_stable_id(&self, stable_id: u64) -> Option<&A11yNode> {
        self.tree
            .nodes
            .iter()
            .find(|node| node.id.stable_u64() == stable_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DockChromeState, StaticMetrics, TabLabelMeasurer, TabTextNodes};
    use dockspace::{
        DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, ItemId, LayoutDirection,
        LogicalRect, RootId, SurfaceId, TabKey,
    };
    use fret_core::layout::Direction;
    use fret_core::text::{TextLayoutCache, TextStyle};

    #[test]
    fn projection_populates_stable_deterministic_ids_for_tabs_and_actions() {
        let surface = SurfaceId::const_new::<1>();
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let layout = DockLayout::new([DockSurface::new(
            surface,
            DockRoot::new(RootId::const_new::<1>(), DockNode::central_tabs([a, b])),
        )])
        .unwrap();
        let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let mut chrome = DockChromeState::new();
        let mut text = TextLayoutCache::new();
        let mut nodes = TabTextNodes::new();
        let base_style = TextStyle::default();
        let style = base_style.resolve(Direction::Ltr, None, 13.0);
        let bounds = LogicalRect::new(0.0, 0.0, 640.0, 480.0).unwrap();
        let tabs_node = dock.item_location(a).unwrap().node;

        let solved = chrome
            .solve_frame(
                &mut dock,
                surface,
                bounds,
                LayoutDirection::Ltr,
                &StaticMetrics::default(),
                &mut TabLabelMeasurer::new(&mut text, &mut nodes, style, 1.0),
            )
            .unwrap();

        let mut projection = DockA11yProjection::new();
        projection.update(&dock, &solved, None);
        assert!(projection.root().is_some());
        let tab_node = projection
            .find(A11yIdentity::Tab(tabs_node, TabKey::Item(a)))
            .expect("tab a projected");
        let stable = stable_a11y_id(tab_node.id);
        assert_eq!(
            projection.find_by_stable_id(stable).map(|n| n.id),
            Some(tab_node.id)
        );
        assert_eq!(
            stable_header_action_id(tabs_node, HeaderActionId::Pin),
            stable_header_action_id(tabs_node, HeaderActionId::Pin)
        );
        assert_ne!(
            stable_header_action_id(tabs_node, HeaderActionId::Pin),
            stable_header_action_id(tabs_node, HeaderActionId::Close)
        );
    }
}
