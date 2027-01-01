//! Validate incremental layout by solving against empty scratch storage.

use super::overlay::PlacementGraph;
use super::solve::{LayoutFlags, PostState};
use super::{LayoutScope, LayoutState, LayoutSyncArgs, ViewportMetrics, layout_rect, layout_scale};
use super::{
    measure::{solve_layout_root, text_leaf_measure, text_relative_units},
    surface::{measure_overlay, root_size},
};
use crate::behaviors::PlacementStatus;
use crate::semantics::A11yChanges;
use crate::spatial::SpatialCache;
use crate::text::TextLayoutCache;
use crate::tree::{DirtyFlags, LayerProjection, NodeId, UiTree};
use fret_render::Rect;
use slotmap::SparseSecondaryMap;
use taffy::geometry::Size as SolverSize;

struct CleanLayout<'a> {
    tree: &'a mut UiTree,
    layout: LayoutState,
    spatial: SpatialCache,
    projections: SparseSecondaryMap<NodeId, LayerProjection>,
    placements: Vec<(NodeId, PlacementStatus)>,
}

impl Drop for CleanLayout<'_> {
    fn drop(&mut self) {
        self.tree.layout = std::mem::take(&mut self.layout);
        self.tree.spatial = std::mem::take(&mut self.spatial);
        self.tree.layer_projections = std::mem::take(&mut self.projections);
        for (root, status) in self.placements.drain(..) {
            self.tree.write_placement_status(root, status);
        }
    }
}

fn publish_clean_bounds(tree: &mut UiTree) {
    for node in tree.layout.changed.drain(..) {
        let entry = &mut tree.layout.nodes[node];
        entry.post = PostState::Clean;
        if !entry.flags.contains(LayoutFlags::EXITING) {
            tree.links[node].note(crate::tree::NodeCapabilities::LAID_OUT);
            tree.spatial.write(node, layout_rect(entry.measured));
        }
    }
}

impl UiTree {
    /// Re-solves the surface in empty Taffy scratch storage for testing. Placed layers
    /// derive their constraints from the scratch geometry. An open sized layer whose anchor
    /// is unavailable can retain a historical fit, so that subtree has no fresh comparison.
    /// Pass a separate text cache with the same fonts. This leaves the live layout untouched.
    pub fn clean_layout_rects(
        &mut self,
        root: Option<NodeId>,
        metrics: ViewportMetrics,
        text: &mut TextLayoutCache,
        scale: f32,
    ) -> Vec<(NodeId, Rect)> {
        let metrics = metrics.normalized();
        let scope = LayoutScope::new(self, root);
        let presented = self.layout.surface(scope.surface);
        let direction = presented.direction_override.unwrap_or(self.root_direction);
        let mut spatial = SpatialCache::default();
        let mut scratch = LayoutState {
            queries: self.layout.queries.clone(),
            surfaces: self.layout.surfaces.clone(),
            sticky_nodes: self.layout.sticky_nodes.clone(),
            reveal_start_extents: self.layout.reveal_start_extents.clone(),
            ..LayoutState::default()
        };
        scratch.default_surface = self.layout.default_surface;
        scratch.caches.reference_flex = true;
        for (_, offset) in &mut scratch.sticky_nodes {
            *offset = [0.0; 2];
        }
        for node in self.node_ids() {
            spatial.insert(node);
            scratch.spawn(node, self.layout.parent(node));
            let live = &self.layout.nodes[node];
            let exiting = live.flags.contains(LayoutFlags::EXITING);
            if exiting || !scope.includes(&self.layout.nodes, &self.layers, node) {
                let entry = &mut scratch.nodes[node];
                entry.measured = live.measured;
                if let Some(bounds) = self.local_bounds(node) {
                    spatial.write(node, bounds);
                }
                entry.contents = live.contents;
                entry.direction = live.direction;
                if exiting {
                    entry.flags.insert(LayoutFlags::EXITING);
                    scratch.roots.remove(&node);
                }
            } else {
                if self.styles.flags[node].auto_scroll_axes().contains(&true) {
                    scratch.nodes[node].measured.scrollbar_size = live.measured.scrollbar_size;
                }
                scratch.invalidate(node, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
            }
        }
        for parent in self.node_ids() {
            scratch.reorder_children(
                parent,
                self.children(parent)
                    .iter()
                    .copied()
                    .filter(|node| scratch.nodes[*node].parent == Some(parent))
                    .collect::<smallvec::SmallVec<[_; 4]>>(),
            );
        }
        scratch.root_sizing = self.layout.root_sizing.clone();
        self.layout
            .split
            .copy_config(&mut scratch.split, &scratch.nodes);
        scratch.sync(LayoutSyncArgs {
            styles: &self.styles,
            layers: &self.layers,
            lexical: (&self.links, &self.child_lists),
            text_units: |id| {
                text_relative_units(id, &self.text_styles, &self.theme_scopes, &self.links)
            },
            viewport: metrics,
            scope: &scope,
            previous: None,
            direction_changed: false,
            root_direction: direction,
        });
        scratch.surface_mut(&scope).viewport = Some(metrics);
        if scope.all_roots {
            for (_, surface) in &mut scratch.surfaces {
                surface.viewport = Some(metrics);
            }
        }
        let mut changes = A11yChanges::default();
        let scale = layout_scale(scale);
        text.bind_tree(self, scale);
        let mut measure =
            text_leaf_measure(text, self.id(), scale, |_, _, _, _, _| SolverSize::ZERO);
        let mut graph = PlacementGraph::default();
        self.order_layer_placements(&mut graph, false, |root| {
            scope.includes(&self.layout.nodes, &self.layers, root)
        });
        graph.visit_ready(|root| !self.retain_detached_placement(root));
        let initial: Vec<_> = graph
            .roots()
            .filter_map(|root| Some((root, self.stored_placement_status(root)?)))
            .collect();
        let mut projection = self.layer_projections.clone();
        for &(root, _) in &initial {
            projection.remove(root);
        }
        let clean = CleanLayout {
            layout: std::mem::replace(&mut self.layout, scratch),
            spatial: std::mem::replace(&mut self.spatial, spatial),
            projections: std::mem::replace(&mut self.layer_projections, projection),
            placements: initial,
            tree: self,
        };
        let tree = &mut *clean.tree;
        for &(root, _) in &clean.placements {
            tree.set_clean_placement(root, None);
        }
        for candidate in std::mem::take(&mut tree.layout.roots) {
            if !tree.layers.is_positioned(candidate)
                && scope.includes(&tree.layout.nodes, &tree.layers, candidate)
            {
                solve_layout_root(
                    tree,
                    (candidate, None),
                    metrics,
                    &mut measure,
                    Some(&mut changes),
                );
            }
        }
        publish_clean_bounds(tree);
        tree.refresh_sticky_offsets_in(|tree, root| !tree.layers.is_positioned(root), |_, _| {});
        for root in graph.ready() {
            let geometry = tree.layer_geometry(root);
            let (_, plan, size) = measure_overlay(geometry, None, [0.0; 2], |placement| {
                solve_layout_root(
                    tree,
                    (root, Some(placement)),
                    metrics,
                    &mut measure,
                    Some(&mut changes),
                );
                root_size(tree, root)
            });
            publish_clean_bounds(tree);
            let plan = tree.measured_arrow_plan(root, plan);
            tree.set_clean_placement(
                root,
                geometry.and_then(|geometry| geometry.place(plan, size)),
            );
            tree.refresh_sticky_offsets_in(|_, candidate| root == candidate, |_, _| {});
        }
        // A clean solve is an independent oracle even in external test binaries.
        let caches = &tree.layout.caches;
        assert_eq!((caches.style_reuses, caches.fast_flex), (0, 0));
        tree.layout
            .nodes
            .keys()
            .filter(|&node| {
                scope.includes(&tree.layout.nodes, &tree.layers, node)
                    && !graph.is_unavailable(tree.layout.root_of(node))
            })
            .map(|node| (node, layout_rect(tree.layout.nodes[node].measured)))
            .collect()
    }
}
