//! Query resolved layout inputs, surface mappings and box geometry.

use super::{
    BoxModel, DEFAULT_ROOT_FONT_SIZE, Direction, Edges, InlineEdgePrecedence, LayoutAxis,
    LayoutDirection, LayoutScope, Length, MeasuredTextEnvelope, RootSizing, SurfaceLayout,
    ViewportMetrics, inset_rect, layout_scale, layout_surface_of,
};
use crate::SurfaceMapping;
use crate::runtime::{LayoutNodeFlags, SplitScopeConfig};
use crate::text::{ResolvedTextStyle, TextStyle};
use crate::tree::{DirtyFlags, NodeId, UiTree};
use fret_render::{FontScope, Rect};
use std::cell::Cell;
use taffy::CoreStyle;
use taffy::MaybeResolve;

impl UiTree {
    /// Returns the main axis used by layout, including active container queries.
    pub fn effective_flow_axis(&self, node: NodeId) -> Option<LayoutAxis> {
        let authored = self.authored_flow_axis(node)?;
        Some(
            self.layout
                .queries
                .value(node)
                .flow_axis
                .unwrap_or(authored),
        )
    }

    /// Returns the container's resolved `[column_gap, row_gap]` in logical pixels,
    /// honoring active container queries and surface viewport metrics.
    pub fn effective_layout_gap(&self, node: NodeId) -> Option<[f32; 2]> {
        self.kind(node)?;
        let layout = &self.styles.layout[node];
        let query = self.layout.queries.value(node);
        let direction = layout.direction.resolve(self.layout.direction(node));
        let viewport = self
            .layout_view(node)
            .unwrap_or_else(|| ViewportMetrics::new([0.0, 0.0]));
        let size = self.local_bounds(node).unwrap_or_default();
        let units = Cell::default();
        let resolve = |axis: Option<Length>, extent: f32| {
            let len = axis.unwrap_or(query.gap.unwrap_or(layout.gap));
            self.resolve_length(node, len, viewport, direction, &units, extent)
                .filter(|value| value.is_finite())
                .unwrap_or(0.0)
                .max(0.0)
        };
        let col_gap = resolve(
            query
                .column_gap
                .or(query.gap)
                .or_else(|| self.styles.column_gap(node).copied()),
            size.width,
        );
        let row_gap = resolve(
            query
                .row_gap
                .or(query.gap)
                .or_else(|| self.styles.row_gap(node).copied()),
            size.height,
        );
        Some([col_gap, row_gap])
    }

    /// Resolves the current lexical direction using the presenting surface's default.
    pub fn resolved_layout_direction(&self, node: NodeId) -> Direction {
        self.layout_direction_for(node, self.root_direction)
    }

    /// Resolves authored overrides against a candidate presenting direction before layout.
    #[doc(hidden)]
    pub fn layout_direction_for(&self, node: NodeId, default: Direction) -> Direction {
        self.lexical_layout_direction(Some(node))
            .unwrap_or_else(|| {
                let surface = layout_surface_of(&self.layout.nodes, &self.layers, node);
                self.layout
                    .surface(Some(surface))
                    .direction_override
                    .unwrap_or(default)
            })
    }

    pub(crate) fn lexical_layout_direction(&self, node: Option<NodeId>) -> Option<Direction> {
        std::iter::successors(node, |&node| self.parent(node)).find_map(|node| {
            match self.authored_layout_direction(node)? {
                LayoutDirection::Inherit => None,
                LayoutDirection::Ltr => Some(Direction::Ltr),
                LayoutDirection::Rtl => Some(Direction::Rtl),
            }
        })
    }

    pub(crate) fn sync_root_direction(&mut self, direction: Direction) {
        self.layout.root_direction = direction;
        let mut stack = std::mem::take(&mut self.layout.stack);
        stack.extend(
            self.layout
                .root_ids()
                .filter(|&id| self.styles.layout[id].direction == LayoutDirection::Inherit),
        );
        while let Some(id) = stack.pop() {
            if self.layout.is_exiting(id) {
                continue;
            }
            if let Some(entry) = self.layout.nodes.get_mut(id) {
                entry.direction = None;
            }
            for &child in self.children(id) {
                if self.styles.layout[child].direction == LayoutDirection::Inherit {
                    stack.push(child);
                }
            }
        }
        self.layout.stack = stack;
    }

    pub(crate) fn invalidate_authored_direction(&mut self, root: NodeId) {
        let authored = self.styles.layout[root].direction;
        let Some(node) = self.layout.nodes.get_mut(root) else {
            return;
        };
        if std::mem::replace(&mut node.authored_direction, authored) == authored {
            return;
        }
        self.invalidate_inheriting_direction_descendants(root);
    }

    pub(crate) fn invalidate_inheriting_direction_descendants(&mut self, root: NodeId) {
        let mut stack = std::mem::take(&mut self.layout.stack);
        stack.extend_from_slice(self.children(root));
        while let Some(child) = stack.pop() {
            if self.styles.layout[child].direction == LayoutDirection::Inherit
                && !self.layout.is_exiting(child)
            {
                self.layout
                    .invalidate(child, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
                self.layout.dirty_surface(child, &self.layers);
                stack.extend_from_slice(self.children(child));
            }
        }
        self.layout.stack = stack;
    }

    /// Sets or removes the split scope established by this node's content box.
    pub fn set_split_scope(
        &mut self,
        id: NodeId,
        config: Option<SplitScopeConfig>,
    ) -> Result<(), crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        if self.layout.split.set_scope(id, config) {
            self.mark_dirty(id, DirtyFlags::LAYOUT);
        }
        Ok(())
    }

    /// Selects whether this node takes its width from the nearest effective split scope.
    pub fn set_split_lead(&mut self, id: NodeId, enabled: bool) -> Result<(), crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        if self.layout.split.set_lead(&self.layout.nodes, id, enabled) {
            self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
        }
        Ok(())
    }

    pub(crate) fn layout_split_flags(&self, id: NodeId) -> LayoutNodeFlags {
        self.layout
            .nodes
            .get(id)
            .map_or_else(LayoutNodeFlags::empty, |entry| {
                self.layout.split.flags(id, entry)
            })
    }

    /// Freezes the layout mirror at the last published geometry for this exiting node.
    /// Call during the lifecycle's parent-first snapshot traversal.
    pub(crate) fn exclude_exiting_snapshot_from_layout(&mut self, id: NodeId) {
        if let Some(parent) = self.layout.exclude_from_layout(id) {
            self.mark_dirty(parent, DirtyFlags::LAYOUT);
        }
    }

    pub(crate) fn restore_exiting_snapshot_to_layout(&mut self, id: NodeId) {
        if let Some(parent) = self.layout.restore_exiting(id) {
            if self.layout.queries.refresh(&self.layout.nodes, id) {
                self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
            }
            if parent != id {
                self.sync_layout_child_order(parent);
            }
            self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
            if parent != id {
                self.mark_dirty(parent, DirtyFlags::LAYOUT);
            }
        }
    }

    pub(super) fn presented_layout(&self, id: NodeId) -> &SurfaceLayout {
        let state = &self.layout;
        if state.surfaces.is_empty() {
            return &state.default_surface;
        }
        state.surface(Some(self.layout_surface_root(id)))
    }

    pub(crate) fn layout_surface_root(&self, id: NodeId) -> NodeId {
        layout_surface_of(&self.layout.nodes, &self.layers, id)
    }

    /// Returns the resolved maximum border-box extent along `[width, height]`, when bounded.
    pub fn resolved_max_size(&self, id: NodeId) -> [Option<f32>; 2] {
        let Some(node) = self.layout.nodes.get(id) else {
            return [None; 2];
        };
        let style = self
            .layout
            .styles
            .popup_style(id)
            .unwrap_or_else(|| self.layout.styles.style(node.style));
        let parent_content = self
            .layout
            .parent(id)
            .and_then(|parent| self.content_bounds(parent))
            .map(|rect| [Some(rect.width), Some(rect.height)])
            .unwrap_or([None; 2]);
        let calc = |handle, basis| self.layout.styles.calc(&self.styles.calcs, handle, basis);
        let max = style.max_size();
        [
            max.width
                .maybe_resolve(parent_content[0], calc)
                .filter(|v| v.is_finite()),
            max.height
                .maybe_resolve(parent_content[1], calc)
                .filter(|v| v.is_finite()),
        ]
    }

    /// Last layout metrics of the surface presenting this node.
    pub fn layout_view(&self, id: NodeId) -> Option<ViewportMetrics> {
        self.presented_layout(id).viewport
    }

    pub(crate) fn layout_font_size(&self, id: NodeId) -> f32 {
        self.layout_view(id)
            .map_or(DEFAULT_ROOT_FONT_SIZE, |v| v.root_font_size)
    }

    pub(crate) fn has_layout_children(&self, id: NodeId) -> bool {
        self.layout.children.contains_key(id)
    }

    pub(crate) fn screen_snap(&self, id: NodeId) -> Option<(f32, [f32; 2])> {
        self.presented_layout(id).snap
    }

    /// Sets the physical pixel grid for caller-managed screen bounds, before extraction and input.
    /// The origin is measured in physical pixels. Use the same density for extraction and rendering.
    /// A subsequent layout pass replaces this grid.
    /// Returns false for a missing surface or an invalid density or origin.
    pub fn set_screen_pixel_grid(&mut self, surface: NodeId, scale: f32, origin: [f32; 2]) -> bool {
        if self.kind(surface).is_none()
            || !scale.is_finite()
            || scale <= 0.0
            || !origin.into_iter().all(f32::is_finite)
        {
            return false;
        }
        let scope = LayoutScope {
            surface: Some(surface),
            all_roots: false,
        };
        self.set_layout_mapping(
            &scope,
            Some((scale, origin)),
            self.surface_mapping(surface),
            layout_scale(scale),
        );
        self.mark_dirty(surface, DirtyFlags::PAINT | DirtyFlags::HIT);
        true
    }

    /// Returns the mapping last laid out for this surface, if it was mapped explicitly.
    pub fn surface_mapping(&self, id: NodeId) -> Option<SurfaceMapping> {
        self.presented_layout(id).mapping
    }

    /// Reports visual changes since this surface was last extracted.
    pub fn has_dirty_surface_visuals(&self, root: NodeId) -> bool {
        self.layout
            .surfaces
            .get(root)
            .map_or(self.dirty_visuals, |surface| surface.dirty_visuals)
    }

    /// Marks this surface's draw list current without clearing sibling surfaces' changes.
    pub fn clear_surface_visuals(&mut self, root: NodeId) {
        if let Some(surface) = self.layout.surfaces.get_mut(root) {
            surface.dirty_visuals = false;
        }
    }

    /// Sets the layout constraints for this node when it acts as a root or an intrinsic row.
    pub fn set_root_sizing(
        &mut self,
        id: NodeId,
        sizing: RootSizing,
    ) -> Result<(), crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        if crate::tree::update_sparse(&mut self.layout.root_sizing, id, Some(sizing)) {
            self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
        }
        Ok(())
    }

    pub(crate) fn text_raster_scale(&self, id: NodeId) -> Option<f32> {
        self.presented_layout(id)
            .text_input
            .map(|(_, scale, _)| scale)
    }

    pub(crate) fn text_layout_inputs(&self, id: NodeId) -> (Rect, ResolvedTextStyle<'_>) {
        self.text_layout_inputs_at(
            id,
            self.bounds(id).unwrap_or_default(),
            self.layout_font_size(id),
        )
    }

    pub(crate) fn text_layout_inputs_at(
        &self,
        id: NodeId,
        outer: Rect,
        font_size: f32,
    ) -> (Rect, ResolvedTextStyle<'_>) {
        let bounds = self.text_content_bounds_in(id, outer);
        let style = TextStyle::defaulted(self.text_style(id)).resolve(
            self.layout.direction(id),
            self.root_locale.as_ref(),
            font_size,
        );
        let mut viewport = self
            .layout_view(id)
            .unwrap_or_else(|| ViewportMetrics::new([0.0; 2]));
        viewport.root_font_size = font_size;
        let style = self
            .theme_scopes
            .resolve_text_style(id, &self.links, viewport, style);
        let style = self.kinds.resolve_text_leaf(id, style);
        let style = self.resolve_text_paint(id, style);
        (bounds, style)
    }

    pub(crate) fn text_content_bounds_in(&self, id: NodeId, outer: Rect) -> Rect {
        let outer = self
            .layout
            .reveal_natural_boxes
            .get(id)
            .map_or(outer, |natural| {
                Rect::new(outer.x, outer.y, natural.size.width, natural.size.height)
            });
        self.content_in_box(id, outer)
    }

    pub(crate) fn measured_text_envelope(
        &self,
        root: NodeId,
        id: NodeId,
        width: f32,
        scale: f32,
        fonts: FontScope,
    ) -> Option<MeasuredTextEnvelope> {
        let (measured_fonts, raster, _) = self.layout.surface(Some(root)).text_input?;
        if measured_fonts != fonts || raster.to_bits() != scale.to_bits() {
            return None;
        }
        self.layout
            .measured_text_envelopes
            .get(&id)?
            .at_width(width)
    }

    // The envelope slots follow the same replacement clock as the final
    // layouts. Style, presentation and font invalidation discard the proof.
    pub(crate) fn same_vertical_text_metrics(&self, id: NodeId, old: Rect, new: Rect) -> bool {
        let Some(pair) = self.layout.measured_text_envelopes.get(&id) else {
            return false;
        };
        let [Some(a), Some(b)] =
            [old, new].map(|rect| pair.at_width(self.text_content_bounds_in(id, rect).width))
        else {
            return false;
        };
        a.block.height == b.block.height
            && a.block.top_trim == b.block.top_trim
            && a.margin == b.margin
            && a.block.height.is_finite()
            && a.block.top_trim.is_finite()
            && self.layout.caches.entries.same_text_baseline(
                self.layout.nodes[id].cache_id,
                [old.width, new.width],
                new.height,
            )
    }

    /// Content box in layout coordinates before visual transforms and scrolling.
    pub fn content_bounds(&self, id: NodeId) -> Option<Rect> {
        self.content_bounds_in(id, self.bounds(id)?)
    }

    pub(crate) fn content_bounds_in(&self, id: NodeId, outer: Rect) -> Option<Rect> {
        let entry = self.layout.nodes.get(id)?;
        if entry.contents {
            return None;
        }
        let layout = entry.measured;
        Some(inset_rect(
            outer,
            Edges::from_solver(layout.padding) + self.viewport_insets(id),
        ))
    }

    /// Content box relative to the node's own outer layout box, independent of translation.
    pub(crate) fn local_content_bounds(&self, id: NodeId) -> Option<Rect> {
        let entry = self.layout.nodes.get(id)?;
        if entry.contents {
            return None;
        }
        let outer = self.bounds(id)?;
        let (width, height) = self
            .layout
            .reveal_natural_boxes
            .get(id)
            .map_or((outer.width, outer.height), |natural| {
                (natural.size.width, natural.size.height)
            });
        let layout = entry.measured;
        Some(inset_rect(
            Rect::new(0.0, 0.0, width, height),
            Edges::from_solver(layout.padding) + self.viewport_insets(id),
        ))
    }

    pub(crate) fn text_content_clip(
        &self,
        id: NodeId,
        outer: Rect,
        axes: [bool; 2],
    ) -> Option<fret_render::ClipBox> {
        let layout = self.layout.nodes.get(id)?.measured;
        let content = Edges::from_solver(layout.padding) + self.viewport_insets(id);
        let border = self
            .styles
            .painted_border(id, self.layout.direction(id))
            .sanitized();
        let insets = [content.left, content.right, content.top, content.bottom];
        let edges = fret_render::BorderWidths(std::array::from_fn(|i| insets[i].max(border.0[i])));
        (edges != border)
            .then(|| fret_render::ClipBox::padding_box(outer, Default::default(), edges, axes))
    }

    pub(crate) fn content_in_box(&self, id: NodeId, outer: Rect) -> Rect {
        let padding = self
            .layout
            .nodes
            .get(id)
            .map_or_else(Edges::default, |node| {
                Edges::from_solver(node.measured.padding)
            });
        inset_rect(outer, padding + self.viewport_insets(id))
    }

    pub(crate) fn resolved_padding_insets(&self, id: NodeId) -> Edges<f32> {
        if let Some(entry) = self.layout.nodes.get(id)
            && self.layout_view(id).is_some()
        {
            return Edges::from_solver(entry.measured.padding);
        }
        let Some(&insets) = self.styles.padding(id) else {
            return Edges::zero();
        };
        let direction = self.layout.direction(id);
        let order = self
            .styles
            .inline_edge_precedence(id)
            .map_or_else(InlineEdgePrecedence::default, |orders| orders[0]);
        let bounds = self.bounds(id).unwrap_or_default();
        let resolve = |length: Length, axis: f32| match length {
            Length::Px(px) if px.is_finite() => px.max(0.0),
            Length::Percent(pct) if pct.is_finite() && axis.is_finite() => {
                (axis * pct * 0.01).max(0.0)
            }
            _ => 0.0,
        };
        let physical = insets.physical(direction, order);
        Edges {
            left: resolve(physical.left, bounds.width),
            right: resolve(physical.right, bounds.width),
            top: resolve(physical.top, bounds.height),
            bottom: resolve(physical.bottom, bounds.height),
        }
    }

    /// Margin, border, padding, and content boxes in surface coordinates.
    pub fn box_model(&self, id: NodeId) -> Option<BoxModel> {
        let boxes = self.layout_box_model(id)?.rects();
        let world = self.node_to_surface(id)?;
        let [margin, border, padding, content] = boxes.map(|rect| world.bounds(rect));
        Some(BoxModel {
            margin: margin?,
            border: border?,
            padding: padding?,
            content: content?,
        })
    }

    /// The box model in untransformed layout coordinates.
    pub fn layout_box_model(&self, id: NodeId) -> Option<BoxModel> {
        let state = &self.layout;
        let entry = state.nodes.get(id)?;
        if entry.contents {
            return None;
        }
        let layout = entry.measured;
        let border = self.bounds(id)?;
        let padding = inset_rect(border, self.viewport_insets(id));
        Some(BoxModel {
            margin: inset_rect(border, Edges::from_solver(layout.margin.map(|v| -v))),
            border,
            padding,
            content: inset_rect(padding, Edges::from_solver(layout.padding)),
        })
    }
}
