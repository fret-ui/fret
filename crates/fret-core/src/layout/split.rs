//! Retained split topology and the frame used by a single solver probe.

use std::num::NonZeroU32;

use slotmap::SparseSecondaryMap;
use taffy::style::{CalcHandle, Overflow};
use taffy::{CoreStyle, LayoutInput, ResolveOrZero};

use super::Direction;
use super::node::ResolvedAxisConstraint;
use super::solve::{LayoutFlags, LayoutNode, LayoutNodes, style::SolverStyle};
use crate::runtime::{LayoutNodeFlags, SplitCachePool, SplitScopeConfig, SplitScopeFrame};
use crate::tree::{NodeId, release_column};
use taffy::geometry::Rect as Edges;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct SplitChildren {
    subtree: u32,
    direct: u32,
}

#[derive(Debug, Default, Clone, Copy)]
struct SplitNode {
    cache_slot: Option<NonZeroU32>,
    scope: Option<SplitScopeConfig>,
    children: SplitChildren,
    lead: bool,
    sizing_lead: bool,
}

impl SplitNode {
    fn is_lead(self) -> bool {
        self.lead || self.sizing_lead
    }

    fn contribution(self, layout: &LayoutNode) -> SplitChildren {
        if layout.flags.contains(LayoutFlags::EXITING) {
            return SplitChildren::default();
        }
        SplitChildren {
            subtree: self
                .children
                .subtree
                .saturating_add(u32::from(self.is_lead())),
            direct: if layout.flags.contains(LayoutFlags::HIDDEN) {
                0
            } else if layout.contents {
                self.children.direct
            } else {
                u32::from(self.is_lead())
            },
        }
    }
}

/// A slot is reserved when a node joins a split spine. Topology changes update only
/// the affected ancestor chains, including the effective parent across contents bridges.
#[derive(Debug, Default)]
pub(super) struct SplitState {
    nodes: SparseSecondaryMap<NodeId, SplitNode>,
    stamps: SplitCachePool,
    free: Vec<NonZeroU32>,
}

impl SplitState {
    pub(super) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        release_column(record, "layout.split.nodes", self.nodes);
        release_column(record, "layout.split.stamps", self.stamps);
        release_column(record, "layout.split.free", self.free);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub(super) fn flags(&self, id: NodeId, layout: &LayoutNode) -> LayoutNodeFlags {
        let Some(node) = self.nodes.get(id) else {
            return LayoutNodeFlags::empty();
        };
        let mut flags = LayoutNodeFlags::empty();
        flags.set(LayoutNodeFlags::IS_SPLIT_SCOPE_ROOT, node.scope.is_some());
        flags.set(LayoutNodeFlags::IS_SPLIT_LEAD, node.is_lead());
        flags.set(
            LayoutNodeFlags::SUBTREE_HAS_SPLIT_LEAD,
            node.children.subtree != 0,
        );
        flags.set(
            LayoutNodeFlags::HAS_DIRECT_SPLIT_LEAD,
            !layout.contents && node.children.direct != 0,
        );
        flags
    }

    pub(super) fn scope(&self, id: NodeId) -> Option<SplitScopeConfig> {
        self.nodes.get(id)?.scope
    }

    pub(super) fn is_lead(&self, id: NodeId) -> bool {
        self.nodes.get(id).is_some_and(|node| node.is_lead())
    }

    pub(super) fn contains(&self, id: NodeId) -> bool {
        self.nodes.contains_key(id)
    }

    pub(super) fn set_scope(&mut self, id: NodeId, scope: Option<SplitScopeConfig>) -> bool {
        let mut node = self.nodes.get(id).copied().unwrap_or_default();
        if node.scope == scope {
            return false;
        }
        node.scope = scope;
        self.store(id, node);
        true
    }

    pub(super) fn set_lead(&mut self, layout: &LayoutNodes, id: NodeId, enabled: bool) -> bool {
        self.set_lead_flag(layout, id, enabled, |node| &mut node.lead)
    }

    pub(super) fn set_sizing_lead(&mut self, layout: &LayoutNodes, id: NodeId, enabled: bool) {
        self.set_lead_flag(layout, id, enabled, |node| &mut node.sizing_lead);
    }

    fn set_lead_flag(
        &mut self,
        layout: &LayoutNodes,
        id: NodeId,
        enabled: bool,
        field: impl Fn(&mut SplitNode) -> &mut bool,
    ) -> bool {
        let mut node = self.nodes.get(id).copied().unwrap_or_default();
        let old = node.contribution(&layout[id]);
        if *field(&mut node) == enabled {
            return false;
        }
        *field(&mut node) = enabled;
        let next = node.contribution(&layout[id]);
        self.store(id, node);
        self.update_parents(layout, layout[id].parent, old, next);
        true
    }

    pub(super) fn contribution(&self, id: NodeId, layout: &LayoutNode) -> SplitChildren {
        self.nodes
            .get(id)
            .map_or_else(SplitChildren::default, |node| node.contribution(layout))
    }

    pub(super) fn update_parents(
        &mut self,
        layout: &LayoutNodes,
        mut parent: Option<NodeId>,
        mut old: SplitChildren,
        mut next: SplitChildren,
    ) {
        while old != next
            && let Some(id) = parent
            && let Some(entry) = layout.get(id)
        {
            let mut node = self.nodes.get(id).copied().unwrap_or_default();
            let prior = node.contribution(entry);
            node.children.subtree = adjust_count(node.children.subtree, old.subtree, next.subtree);
            node.children.direct = adjust_count(node.children.direct, old.direct, next.direct);
            let updated = node.contribution(entry);
            self.store(id, node);
            (old, next, parent) = (prior, updated, entry.parent);
        }
    }

    fn store(&mut self, id: NodeId, mut node: SplitNode) {
        if node.scope.is_none() && !node.is_lead() && node.children.subtree == 0 {
            self.remove(id);
        } else {
            node.cache_slot = node.cache_slot.or_else(|| self.free.pop()).or_else(|| {
                let slot = self.stamps.allocate()?;
                // Reserve during registration so reclamation on subtree exit does not allocate.
                self.free.reserve(slot.get() as usize);
                Some(slot)
            });
            self.nodes.insert(id, node);
        }
    }

    pub(super) fn remove(&mut self, id: NodeId) {
        if let Some(slot) = self.nodes.remove(id).and_then(|node| node.cache_slot) {
            self.stamps.sync_child(Some(slot), None, || {});
            self.free.push(slot);
        }
    }

    pub(super) fn sync_cache(
        &mut self,
        id: NodeId,
        frame: Option<SplitFrame>,
        clear: impl FnOnce(),
    ) {
        let slot = self.nodes.get(id).and_then(|node| node.cache_slot);
        self.stamps
            .sync_child(slot, frame.map(|active| active.frame), clear);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn copy_config(&self, target: &mut Self, layout: &LayoutNodes) {
        for (id, node) in &self.nodes {
            target.set_scope(id, node.scope);
            target.set_lead(layout, id, node.lead);
            target.set_sizing_lead(layout, id, node.sizing_lead);
        }
    }
}

fn adjust_count(count: u32, old: u32, next: u32) -> u32 {
    if next >= old {
        count.saturating_add(next - old)
    } else {
        count.saturating_sub(old - next)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SplitFrame {
    pub(super) frame: SplitScopeFrame,
    pub(super) direction: Direction,
}

impl SplitFrame {
    pub(super) fn enter(
        config: SplitScopeConfig,
        style: &SolverStyle,
        axis: ResolvedAxisConstraint,
        padding: Edges<f32>,
        input: &mut LayoutInput,
        allow_available: bool,
    ) -> Option<Self> {
        let available = allow_available
            .then(|| input.available_space.width.into_option())
            .flatten();
        let width = axis.resolve(input.known_dimensions.width, available)?;
        if input.known_dimensions.width.is_none() {
            input.known_dimensions.width = Some(width);
            input.known_dimensions_are_definite.width = true;
        }
        let gutter = if style.overflow.y == Overflow::Scroll {
            style.scrollbar_width
        } else {
            0.0
        };
        let content = SplitScopeFrame::resolve_content_box_width(
            width,
            padding.horizontal_axis_sum(),
            axis.border,
            gutter,
        );
        Some(Self {
            frame: SplitScopeFrame::enter(content, config),
            direction: Direction::from_taffy(style.direction),
        })
    }

    pub(super) fn descend(
        self,
        style: &SolverStyle,
        padding: Edges<f32>,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> Self {
        let start = self.margin_start(style, &calc)
            + inline_start(self.direction, padding)
            + inline_start(self.direction, style.border()).resolve_or_zero(Some(0.0), &calc);
        Self {
            frame: self.frame.descend(start),
            direction: Direction::from_taffy(style.direction),
        }
    }

    pub(super) fn margin_start(
        self,
        style: &SolverStyle,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> f32 {
        inline_start(self.direction, style.margin()).resolve_or_zero(Some(0.0), calc)
    }
}

fn inline_start<T>(direction: Direction, edges: Edges<T>) -> T {
    if direction.is_rtl() {
        edges.right
    } else {
        edges.left
    }
}

pub(super) fn fixed_outer_width(style: &SolverStyle, calc: impl Fn(CalcHandle, f32) -> f32) -> f32 {
    // Authored fixed prefixes may contain viewport-relative calculations.
    let width = style.size.width.maybe_resolve(Some(0.0), &calc);
    let min = style.min_size.width.maybe_resolve(Some(0.0), &calc);
    let max = style.max_size.width.maybe_resolve(Some(0.0), &calc);
    let padding = style
        .padding()
        .resolve_or_zero(Some(0.0), &calc)
        .horizontal_axis_sum();
    let border = style
        .border()
        .resolve_or_zero(Some(0.0), &calc)
        .horizontal_axis_sum();
    ResolvedAxisConstraint::new(width, min, max, padding, border)
        .resolve(None, Some(0.))
        .unwrap_or_default()
        + style
            .margin()
            .resolve_or_zero(Some(0.0), &calc)
            .horizontal_axis_sum()
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn stamps_follow_only_the_live_split_spine_and_reuse_peak_capacity() {
        let mut keys = slotmap::SlotMap::<NodeId, ()>::with_key();
        let mut layout = LayoutNodes::default();
        let root = keys.insert(());
        layout.insert(root, LayoutNode::default());
        let children: Vec<_> = (1..10_000)
            .map(|_| {
                let id = keys.insert(());
                layout.insert(
                    id,
                    LayoutNode {
                        parent: Some(root),
                        ..Default::default()
                    },
                );
                id
            })
            .collect();
        let mut state = SplitState::default();
        let check = |state: &SplitState, live: usize, peak: usize| {
            assert_eq!(state.nodes.len(), live);
            assert_eq!(state.free.len() + live, peak);
            let mut slots: Vec<_> = state
                .nodes
                .values()
                .map(|n| n.cache_slot.unwrap().get())
                .chain(state.free.iter().map(|n| n.get()))
                .collect();
            slots.sort_unstable();
            assert!(slots.into_iter().eq(1..=peak as u32));
        };
        check(&state, 0, 0);
        assert_eq!(state.nodes.capacity(), 0);
        for id in [children[0], children[9998]] {
            assert!(state.set_lead(&layout, id, true));
            check(&state, 2, 2);
            assert!(state.nodes.capacity() < 16);
            assert!(state.set_lead(&layout, id, false));
            check(&state, 0, 2);
        }
        for &id in &children {
            state.set_lead(&layout, id, true);
            state.set_lead(&layout, id, false);
        }
        check(&state, 0, 2);
        for id in children {
            state.set_lead(&layout, id, true);
        }
        check(&state, 10_000, 10_000);
        assert_eq!(state.stamps.allocate().unwrap().get(), 10_001);
    }
}
