//! Preorder breakpoint evaluation against definite container border boxes.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::Range;

use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::SparseSecondaryMap;
use smallvec::SmallVec;

use crate::tree::release_column;
use crate::{DirtyFlags, NodeId, TreeError, UiTree};

use super::solve::{
    LayoutFlags, LayoutNodes,
    style::{ContainerStyle, LengthData, SolverStyle},
};
use super::{
    AlignItems, AxisSizing, Display, DisplayMode, EdgeInsets, FitTolerance, FlexWrap,
    GridLanesDirection, JustifyContent, JustifyItems, LayoutAxis, Length,
};

/// Comparison against a container border-box dimension in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContainerComparison {
    /// Match below the threshold.
    Less,
    /// Match at or below the threshold.
    AtMost,
    /// Match above the threshold.
    Greater,
    /// Match at or above the threshold.
    AtLeast,
    /// Match exactly at the threshold.
    Equal,
}

/// One axis predicate. Thresholds are resolved before registering the scope.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContainerPredicate {
    pub(crate) axis: LayoutAxis,
    pub(crate) comparison: ContainerComparison,
    pub(crate) threshold: f32,
}

impl ContainerPredicate {
    /// Selects the container axis to compare.
    #[must_use]
    pub fn with_axis(mut self, axis: LayoutAxis) -> Self {
        self.axis = axis;
        self
    }

    /// Compares one container dimension against a threshold.
    pub const fn new(axis: LayoutAxis, comparison: ContainerComparison, threshold: f32) -> Self {
        Self {
            axis,
            comparison,
            threshold,
        }
    }

    /// Container axis to compare.
    pub const fn axis(&self) -> LayoutAxis {
        self.axis
    }

    /// Comparison to apply to that extent.
    pub const fn comparison(&self) -> ContainerComparison {
        self.comparison
    }

    /// Finite, non-negative border-box threshold.
    pub const fn threshold(&self) -> f32 {
        self.threshold
    }

    fn valid(self) -> bool {
        self.threshold.is_finite() && self.threshold >= 0.0
    }

    fn matches(self, [width, height]: [Option<f32>; 2]) -> Option<bool> {
        let actual = match self.axis {
            LayoutAxis::X => width,
            LayoutAxis::Y => height,
        };
        actual.map(|value| match self.comparison {
            ContainerComparison::Less => value < self.threshold,
            ContainerComparison::AtMost => value <= self.threshold,
            ContainerComparison::Greater => value > self.threshold,
            ContainerComparison::AtLeast => value >= self.threshold,
            ContainerComparison::Equal => value == self.threshold,
        })
    }
}

/// A breakpoint with an optional second predicate that must also match.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContainerBreakpoint {
    pub(crate) predicate: ContainerPredicate,
    pub(crate) and: Option<ContainerPredicate>,
}

impl ContainerBreakpoint {
    /// Changes the first predicate, retaining any second requirement.
    #[must_use]
    pub fn with_predicate(mut self, predicate: ContainerPredicate) -> Self {
        self.predicate = predicate;
        self
    }

    /// Combines a predicate with an optional second requirement.
    pub const fn new(predicate: ContainerPredicate, and: Option<ContainerPredicate>) -> Self {
        Self { predicate, and }
    }

    /// First predicate of the breakpoint.
    pub const fn predicate(&self) -> ContainerPredicate {
        self.predicate
    }

    /// Second predicate, useful for combined inline and block constraints.
    pub const fn and(&self) -> Option<ContainerPredicate> {
        self.and
    }
}

macro_rules! query_layout {
    ($($field:ident: $ty:ty => $doc:literal),+ $(,)?) => {
        /// Layout values contributed by a matching breakpoint. Empty slots use the resting style.
        #[derive(Debug, Default, Clone, Copy, PartialEq)]
        #[non_exhaustive]
        pub struct ContainerQueryLayout {
            $(#[doc = $doc] pub $field: Option<$ty>,)+
        }

        #[derive(Default)]
        struct LayoutPriorities {
            $($field: u32,)+
        }

        impl ContainerQueryLayout {
            fn overlay(&mut self, rule: &ContainerQueryRule, priorities: &mut LayoutPriorities) {
                $(if let Some(value) = rule.layout.$field
                    && (self.$field.is_none() || rule.priority > priorities.$field)
                {
                    self.$field = Some(value);
                    priorities.$field = rule.priority;
                })+
            }
        }
    };
}

query_layout! {
    w: AxisSizing => "Preferred inline sizing slot of a descendant, using the normal layout sizing algebra.",
    h: AxisSizing => "Preferred block sizing slot of a descendant, using the normal layout sizing algebra.",
    display: DisplayMode => "Visibility of a descendant. `Contents` is fixed at mount time.",
    flow_axis: LayoutAxis => "Row or column direction of a flow container, resolved with its inherited writing direction.",
    wrap: FlexWrap => "Flex line wrapping policy.",
    flex_line_count: u16 => "Minimum number of wrapped flex lines.",
    grid_lanes_direction: GridLanesDirection => "Orientation of masonry tracks.",
    dense: bool => "Backfill available gaps in masonry lanes.",
    fit_tolerance: FitTolerance => "Distance at which lanes are tied.",
    gap: Length => "Fallback gap for both axes.",
    column_gap: Length => "Gap between columns.",
    row_gap: Length => "Gap between rows.",
    padding: EdgeInsets => "Logical padding of the container.",
    align_items: AlignItems => "Cross-axis or block-axis child alignment.",
    justify_items: JustifyItems => "Inline-axis grid child alignment.",
    justify_content: JustifyContent => "Distribution along the flex main or grid inline axis.",
}

/// A layout update on a scope host or a descendant in its layout tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContainerQueryRule {
    pub(crate) breakpoint: u8,
    pub(crate) target: NodeId,
    pub(crate) priority: u32,
    pub(crate) layout: ContainerQueryLayout,
}

impl ContainerQueryRule {
    /// Sets the declaration order used to break ties.
    #[must_use]
    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    /// Retargets the layout override to a retained node.
    #[must_use]
    pub fn with_target(mut self, target: NodeId) -> Self {
        self.target = target;
        self
    }

    /// Associates a layout override with a breakpoint and target.
    pub const fn new(
        breakpoint: u8,
        target: NodeId,
        priority: u32,
        layout: ContainerQueryLayout,
    ) -> Self {
        Self {
            breakpoint,
            target,
            priority,
            layout,
        }
    }

    /// Zero-based index into the scope's breakpoint list.
    pub const fn breakpoint(&self) -> u8 {
        self.breakpoint
    }

    /// Node to update when the breakpoint matches.
    pub const fn target(&self) -> NodeId {
        self.target
    }

    /// Source declaration order. Higher values win independently for each slot.
    pub const fn priority(&self) -> u32 {
        self.priority
    }

    /// Layout values to apply.
    pub const fn layout(&self) -> ContainerQueryLayout {
        self.layout
    }
}

/// Breakpoints and layout subscriptions owned by one `@container` host.
#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct ContainerQueryScope {
    /// Up to eight breakpoints.
    pub breakpoints: Vec<ContainerBreakpoint>,
    /// For equal priority, the nearest host wins, then the later rule within that host.
    pub rules: Vec<ContainerQueryRule>,
}

impl ContainerQueryScope {
    /// Installs the ordered breakpoints and their subscriptions.
    pub const fn new(
        breakpoints: Vec<ContainerBreakpoint>,
        rules: Vec<ContainerQueryRule>,
    ) -> Self {
        Self { breakpoints, rules }
    }
}

#[derive(Debug, Clone)]
struct Scope {
    definition: ContainerQueryScope,
    by_target: FxHashMap<NodeId, SmallVec<[Range<usize>; 1]>>,
    active: Option<u8>,
    self_padding: bool,
    inner_padding: Option<taffy::Rect<LengthData>>,
}

impl Scope {
    fn new(host: NodeId, definition: ContainerQueryScope) -> Self {
        let mut by_target = FxHashMap::<_, SmallVec<[_; 1]>>::default();
        let mut start = 0;
        for rules in definition
            .rules
            .chunk_by(|left, right| left.target == right.target)
        {
            let end = start + rules.len();
            by_target
                .entry(rules[0].target)
                .or_default()
                .push(start..end);
            start = end;
        }
        Self {
            inner_padding: None,
            self_padding: definition
                .rules
                .iter()
                .any(|rule| rule.target == host && rule.layout.padding.is_some()),
            definition,
            by_target,
            active: None,
        }
    }

    fn rules_for(&self, target: NodeId) -> impl DoubleEndedIterator<Item = &ContainerQueryRule> {
        self.by_target
            .get(&target)
            .into_iter()
            .flatten()
            .flat_map(|range| &self.definition.rules[range.clone()])
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Cascade {
    effective: ContainerQueryLayout,
    ancestor_padding: Option<EdgeInsets>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct QueryUpdate {
    pub(super) node: NodeId,
    pub(super) inner_padding_only: bool,
}

#[derive(Debug, Default, Clone)]
pub(super) struct ContainerQueries {
    scopes: SparseSecondaryMap<NodeId, Scope>,
    values: SparseSecondaryMap<NodeId, Cascade>,
    presentation: Vec<NodeId>,
    pending_presentation: FxHashSet<NodeId>,
    pub(super) updates: Vec<QueryUpdate>,
    #[cfg(test)]
    visited_rules: std::cell::Cell<usize>,
}

impl ContainerQueries {
    pub(super) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        release_column(record, "layout.queries.scopes", self.scopes);
        release_column(record, "layout.queries.values", self.values);
        release_column(record, "layout.queries.presentation", self.presentation);
        release_column(
            record,
            "layout.queries.pending_presentation",
            self.pending_presentation,
        );
        release_column(record, "layout.queries.updates", self.updates);
    }

    pub(super) fn is_host(&self, node: NodeId) -> bool {
        self.scopes.contains_key(node)
    }

    /// Exclude a host's own conditional padding from its breakpoint input.
    pub(super) fn has_self_padding(&self, node: NodeId) -> bool {
        self.scopes
            .get(node)
            .is_some_and(|scope| scope.self_padding)
    }

    pub(super) fn has_scopes(&self) -> bool {
        !self.scopes.is_empty()
    }

    pub(super) fn has_value(&self, node: NodeId) -> bool {
        self.values.contains_key(node)
    }

    pub(super) fn value(&self, node: NodeId) -> ContainerQueryLayout {
        self.values
            .get(node)
            .map(|v| v.effective)
            .unwrap_or_default()
    }

    /// Padding applied to the outer box, before this host's own rules.
    pub(super) fn ancestor_padding(&self, node: NodeId) -> Option<EdgeInsets> {
        self.values.get(node)?.ancestor_padding
    }

    pub(super) fn set_inner_padding(&mut self, node: NodeId, padding: taffy::Rect<LengthData>) {
        if let Some(scope) = self.scopes.get_mut(node) {
            scope.inner_padding = Some(padding);
        }
    }

    pub(super) fn container_style<'a>(
        &'a self,
        node: NodeId,
        style: &'a SolverStyle,
    ) -> ContainerStyle<'a> {
        let padding = self
            .scopes
            .get(node)
            .and_then(|scope| scope.inner_padding.as_ref())
            .unwrap_or(&style.padding);
        ContainerStyle { style, padding }
    }

    pub(super) fn clear_scope(&mut self, host: NodeId) -> Option<ContainerQueryScope> {
        self.scopes.remove(host).map(|scope| scope.definition)
    }

    pub(super) fn remove(&mut self, node: NodeId) {
        if !self.scopes.is_empty() {
            self.scopes.remove(node);
        }
        if !self.values.is_empty() {
            self.values.remove(node);
        }
    }

    fn active_value(&self, nodes: &LayoutNodes, node: NodeId) -> Cascade {
        let mut ancestor = None;
        let mut layout = ContainerQueryLayout::default();
        let mut priorities = LayoutPriorities::default();
        for host in std::iter::successors(Some(node), |&id| nodes.get(id)?.parent) {
            if let Some(scope) = self.scopes.get(host)
                && let Some(mask) = scope.active
            {
                for rule in scope.rules_for(node).rev() {
                    #[cfg(test)]
                    self.visited_rules.set(self.visited_rules.get() + 1);
                    if mask & (1 << rule.breakpoint) != 0 {
                        if host != node
                            && let Some(padding) = rule.layout.padding
                            && ancestor.is_none_or(|(priority, _)| rule.priority > priority)
                        {
                            ancestor = Some((rule.priority, padding));
                        }
                        layout.overlay(rule, &mut priorities);
                    }
                }
            }
        }
        Cascade {
            effective: layout,
            ancestor_padding: ancestor.map(|(_, padding)| padding),
        }
    }

    fn set_value(&mut self, node: NodeId, value: Cascade) -> Option<QueryUpdate> {
        let mut old = self.values.get(node).copied().unwrap_or_default();
        if old == value {
            return None;
        }
        if value == Cascade::default() {
            self.values.remove(node);
        } else {
            self.values.insert(node, value);
        }
        if old.effective.display != value.effective.display {
            self.queue_presentation(node);
        }
        // An ancestor padding change still affects the outer item, even when
        // the inner cascade has a higher-priority override.
        old.effective.padding = value.effective.padding;
        Some(QueryUpdate {
            node,
            inner_padding_only: old == value,
        })
    }

    pub(super) fn refresh(&mut self, nodes: &LayoutNodes, node: NodeId) -> bool {
        self.set_value(node, self.active_value(nodes, node))
            .is_some()
    }

    pub(super) fn evaluate(
        &mut self,
        host: NodeId,
        size: [Option<f32>; 2],
        settled: bool,
        nodes: &LayoutNodes,
    ) {
        let Some(scope) = self.scopes.get_mut(host) else {
            return;
        };
        let mut mask = 0;
        let mut evaluated = false;
        for (index, breakpoint) in scope.definition.breakpoints.iter().enumerate() {
            let first = breakpoint.predicate.matches(size);
            let second = breakpoint
                .and
                .map_or(Some(true), |predicate| predicate.matches(size));
            let matches = match (first, second) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            let bit = 1 << index;
            evaluated |= matches.is_some();
            // Intrinsic probes can precede the assigned size of a fractional axis.
            // In final layout an absent external size makes that breakpoint inactive.
            if matches.unwrap_or_else(|| !settled && scope.active.is_some_and(|m| m & bit != 0)) {
                mask |= bit;
            }
        }
        if !settled && !evaluated && !scope.definition.breakpoints.is_empty()
            || scope.active.replace(mask) == Some(mask)
        {
            return;
        }
        let len = scope.definition.rules.len();
        for index in 0..len {
            let scope = &self.scopes[host];
            let target = scope.definition.rules[index].target;
            if scope.by_target[&target][0].start != index
                || !std::iter::successors(Some(target), |&node| nodes.get(node)?.parent)
                    .take_while(|&node| {
                        nodes
                            .get(node)
                            .is_some_and(|entry| !entry.flags.contains(LayoutFlags::EXITING))
                    })
                    .any(|node| node == host)
            {
                continue;
            }
            if let Some(update) = self.set_value(target, self.active_value(nodes, target)) {
                self.updates.push(update);
            }
        }
    }

    pub(super) fn take_presentation(&mut self) -> Vec<NodeId> {
        if !self.pending_presentation.is_empty() {
            self.pending_presentation.clear();
        }
        std::mem::take(&mut self.presentation)
    }

    pub(super) fn queue_presentation(&mut self, node: NodeId) {
        if self.pending_presentation.insert(node) {
            self.presentation.push(node);
        }
    }

    pub(super) fn return_presentation(&mut self, mut scratch: Vec<NodeId>) {
        if self.presentation.is_empty() {
            self.pending_presentation.extend(scratch.iter().copied());
            self.presentation = scratch;
        } else if !scratch.is_empty() {
            // Keep the retained work ahead of work queued during publication.
            self.pending_presentation.clear();
            self.pending_presentation.extend(scratch.iter().copied());
            scratch.extend(
                self.presentation
                    .drain(..)
                    .filter(|&node| self.pending_presentation.insert(node)),
            );
            self.presentation = scratch;
        }
    }
}

impl UiTree {
    /// Replaces a container's breakpoint registration. Rule targets must be in its retained
    /// subtree and share its layout root. Self queries can only change child arrangement.
    pub fn set_container_query_scope(
        &mut self,
        host: NodeId,
        scope: Option<ContainerQueryScope>,
    ) -> Result<(), TreeError> {
        self.kind(host).ok_or(TreeError::MissingNode)?;
        let scope = if let Some(mut scope) = scope {
            if self.styles.flags[host].display() == Display::Contents
                || scope.breakpoints.len() > 8
                || !valid_breakpoints(&scope.breakpoints)
            {
                return Err(TreeError::InvalidContainerQuery);
            }
            for rule in &mut scope.rules {
                let target = rule.target;
                let layout = &mut rule.layout;
                self.kind(target).ok_or(TreeError::MissingNode)?;
                if usize::from(rule.breakpoint) >= scope.breakpoints.len()
                    || layout.display == Some(DisplayMode::Contents)
                    || layout.display.is_some()
                        && self.styles.flags[target].display() == Display::Contents
                    || target == host
                        && (layout.w.is_some() || layout.h.is_some() || layout.display.is_some())
                    || !self.is_within(target, host)
                    || self.layout.root_of(target) != self.layout.root_of(host)
                {
                    return Err(TreeError::InvalidContainerQuery);
                }
                layout.w = layout.w.map(super::node::sanitize);
                layout.h = layout.h.map(super::node::sanitize);
            }
            // Mount-time sorting retains author order for updates on the same subscriber.
            let mut siblings = FxHashSet::default();
            let mut ordinals = FxHashMap::default();
            let mut preorder_key = |target| {
                let mut path = SmallVec::<[usize; 8]>::new();
                let mut node = target;
                while node != host {
                    let Some(parent) = self.parent(node) else {
                        break;
                    };
                    if siblings.insert(parent) {
                        ordinals.extend(self.children(parent).iter().copied().zip(0..));
                    }
                    path.push(ordinals.get(&node).copied().unwrap_or_default());
                    node = parent;
                }
                path.reverse();
                path
            };
            scope
                .rules
                .sort_by_cached_key(|rule| preorder_key(rule.target));
            Some(scope)
        } else {
            None
        };
        let previous = self.layout.queries.clear_scope(host);
        if previous.is_none() && scope.is_none() {
            return Ok(());
        }
        if let Some(previous) = previous {
            for rule in previous.rules {
                if self.kind(rule.target).is_some()
                    && self.layout.queries.refresh(&self.layout.nodes, rule.target)
                {
                    self.mark_dirty(rule.target, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
                }
            }
        }
        if let Some(definition) = scope {
            self.layout
                .queries
                .scopes
                .insert(host, Scope::new(host, definition));
        }
        self.mark_dirty(host, DirtyFlags::LAYOUT);
        Ok(())
    }

    /// Updates the predicates of a registered container while retaining its rule order and
    /// target index. The caller must preserve each breakpoint's ordinal and the rule list.
    #[doc(hidden)]
    pub fn update_container_query_breakpoints(
        &mut self,
        host: NodeId,
        breakpoints: &[ContainerBreakpoint],
    ) -> Result<bool, TreeError> {
        self.kind(host).ok_or(TreeError::MissingNode)?;
        let Some(scope) = self.layout.queries.scopes.get_mut(host) else {
            return Ok(false);
        };
        if scope.definition.breakpoints.len() != breakpoints.len() {
            return Ok(false);
        }
        if self.styles.flags[host].display() == Display::Contents || !valid_breakpoints(breakpoints)
        {
            return Err(TreeError::InvalidContainerQuery);
        }
        if scope.definition.breakpoints != breakpoints {
            scope.definition.breakpoints.copy_from_slice(breakpoints);
            self.mark_dirty(host, DirtyFlags::LAYOUT);
        }
        Ok(true)
    }

    /// Returns the last evaluated breakpoint mask. Bit zero corresponds to the first breakpoint.
    pub fn container_query_matches(&self, host: NodeId) -> Option<u8> {
        self.layout.queries.scopes.get(host)?.active
    }

    /// Returns settled border-box extents on axes whose sizes were assigned independently of
    /// descendant content. Other axes are unavailable to size queries.
    pub fn container_query_extents(&self, host: NodeId) -> [Option<f32>; 2] {
        let Some(bounds) = self.local_bounds(host) else {
            return [None; 2];
        };
        let flags = self.layout.nodes[host].flags;
        [
            flags
                .contains(LayoutFlags::EXTRINSIC_WIDTH)
                .then_some(bounds.width),
            flags
                .contains(LayoutFlags::EXTRINSIC_HEIGHT)
                .then_some(bounds.height),
        ]
    }
}

fn valid_breakpoints(breakpoints: &[ContainerBreakpoint]) -> bool {
    breakpoints
        .iter()
        .all(|bp| bp.predicate.valid() && bp.and.is_none_or(ContainerPredicate::valid))
}

#[cfg(test)]
#[test]
fn target_index_keeps_rule_order_across_disjoint_runs() {
    use crate::{NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let first = tree.spawn(NodeKind::Box, NodeStyle::default());
    let second = tree.spawn(NodeKind::Box, NodeStyle::default());
    let scope = Scope::new(
        first,
        ContainerQueryScope {
            breakpoints: Vec::new(),
            rules: [(first, 1), (second, 2), (first, 3)]
                .into_iter()
                .map(|(target, priority)| ContainerQueryRule {
                    target,
                    breakpoint: 0,
                    layout: ContainerQueryLayout::default(),
                    priority,
                })
                .collect(),
        },
    );
    assert!(
        scope
            .rules_for(first)
            .rev()
            .map(|rule| rule.priority)
            .eq([3, 1])
    );
}

#[cfg(test)]
#[test]
fn returning_retained_display_work_merges_reentrant_nodes_once() {
    use crate::{NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let [first, second, third] =
        std::array::from_fn(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    let queries = &mut tree.layout.queries;
    queries.queue_presentation(first);
    queries.queue_presentation(second);
    let retained = queries.take_presentation();
    queries.queue_presentation(second);
    queries.queue_presentation(third);
    queries.return_presentation(retained);
    assert_eq!(queries.presentation, [first, second, third]);
    assert_eq!(
        queries.pending_presentation,
        FxHashSet::from_iter([first, second, third])
    );
}

#[cfg(test)]
#[test]
fn layer_close_during_display_publication_preserves_reentrant_updates() -> Result<(), TreeError> {
    use super::{LayoutPass, LayoutScope, ViewportMetrics, publish_layout};
    use crate::{
        NodeKind, NodeStyle,
        behaviors::{Layer, LayerKind, OpenPresentation},
    };

    let mut tree = UiTree::new();
    let style = NodeStyle::default().with(|style| {
        style.width = Length::Px(100.0);
        style.height = Length::Px(100.0);
    });
    let host = tree.spawn(NodeKind::Box, style);
    let trigger = tree.spawn_child(host, NodeKind::Box, NodeStyle::default())?;
    let layer = tree.spawn_child(host, NodeKind::Box, NodeStyle::default())?;
    let target = tree.spawn_child(layer, NodeKind::Box, NodeStyle::default())?;
    let breakpoint = |comparison, threshold| ContainerBreakpoint {
        predicate: ContainerPredicate {
            axis: LayoutAxis::X,
            comparison,
            threshold,
        },
        and: None,
    };
    let hide = |target, breakpoint| ContainerQueryRule {
        target,
        breakpoint,
        priority: 0,
        layout: ContainerQueryLayout {
            display: Some(DisplayMode::None),
            ..Default::default()
        },
    };
    tree.set_container_query_scope(
        host,
        Some(ContainerQueryScope {
            breakpoints: vec![
                breakpoint(ContainerComparison::Less, 50.0),
                breakpoint(ContainerComparison::AtLeast, 0.0),
            ],
            rules: vec![hide(trigger, 0), hide(target, 1)],
        }),
    )?;
    tree.open_presentation(OpenPresentation::surface(
        host,
        Layer::new(layer, LayerKind::Persistent).with(|layer| {
            layer.anchor = Some(trigger);
        }),
    ))?;
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    assert_eq!(tree.styles.flags[target].display(), Display::None);

    tree.layout
        .queries
        .evaluate(host, [Some(20.0), None], true, &tree.layout.nodes);
    tree.layout.defer_overlay_posts(&tree.layers);
    tree.layout.queries.queue_presentation(trigger);
    assert_eq!(tree.layout.queries.presentation, [trigger]);
    assert_eq!(
        tree.layout.queries.pending_presentation,
        FxHashSet::from_iter([trigger])
    );

    let scope = LayoutScope::new(&tree, Some(host));
    publish_layout(&mut tree, &scope, &mut |_, _| {}, None, false);
    assert_eq!(tree.styles.flags[trigger].display(), Display::None);
    assert_eq!(tree.layout.parent(layer), None);
    assert_eq!(tree.layout.queries.presentation, [target]);
    assert_eq!(
        tree.layout.queries.pending_presentation,
        FxHashSet::from_iter([target])
    );

    tree.unregister_layer(layer);
    assert_eq!(tree.layout.parent(layer), Some(host));
    tree.set_container_query_scope(host, None)?;
    publish_layout(&mut tree, &scope, &mut |_, _| {}, None, false);
    assert_ne!(tree.styles.flags[target].display(), Display::None);
    assert_ne!(tree.styles.flags[trigger].display(), Display::None);
    assert!(tree.layout.queries.presentation.is_empty());
    assert!(tree.layout.queries.pending_presentation.is_empty());
    Ok(())
}

#[cfg(test)]
#[test]
fn updating_query_thresholds_retains_the_index_and_skips_unchanged_rules() -> Result<(), TreeError>
{
    use crate::{NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let host = tree.spawn(NodeKind::Box, NodeStyle::default());
    let targets: Vec<_> = (0..128)
        .map(|_| tree.spawn_child(host, NodeKind::Box, NodeStyle::default()))
        .collect::<Result<_, _>>()?;
    let breakpoint = |threshold| ContainerBreakpoint {
        predicate: ContainerPredicate {
            axis: LayoutAxis::X,
            comparison: ContainerComparison::Greater,
            threshold,
        },
        and: None,
    };
    tree.set_container_query_scope(
        host,
        Some(ContainerQueryScope {
            breakpoints: vec![breakpoint(10.0)],
            rules: targets
                .iter()
                .rev()
                .map(|&target| ContainerQueryRule {
                    target,
                    breakpoint: 0,
                    priority: 0,
                    layout: ContainerQueryLayout {
                        display: Some(DisplayMode::None),
                        ..Default::default()
                    },
                })
                .collect(),
        }),
    )?;
    tree.layout
        .queries
        .evaluate(host, [Some(100.0), None], true, &tree.layout.nodes);
    assert_eq!(tree.layout.queries.presentation, targets);
    let before = tree.layout.queries.visited_rules.get();
    let allocations = allocation_counter::measure(|| {
        assert_eq!(
            tree.update_container_query_breakpoints(host, &[breakpoint(20.0)]),
            Ok(true)
        );
    });
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
    assert_eq!(tree.container_query_matches(host), Some(1));
    tree.layout
        .queries
        .evaluate(host, [Some(100.0), None], true, &tree.layout.nodes);
    assert_eq!(tree.layout.queries.visited_rules.get(), before);
    assert_eq!(
        tree.update_container_query_breakpoints(host, &[breakpoint(f32::NAN)]),
        Err(TreeError::InvalidContainerQuery)
    );
    assert_eq!(
        tree.update_container_query_breakpoints(host, &[breakpoint(120.0)]),
        Ok(true)
    );
    tree.layout
        .queries
        .evaluate(host, [Some(100.0), None], true, &tree.layout.nodes);
    assert_eq!(tree.container_query_matches(host), Some(0));
    assert_eq!(
        tree.layout.queries.visited_rules.get() - before,
        targets.len()
    );
    assert!(
        targets
            .iter()
            .all(|&target| tree.layout.queries.value(target).display.is_none())
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn transition_visits_one_rule_per_target() -> Result<(), TreeError> {
    use crate::{NodeKind, NodeStyle};

    for count in [64, 512] {
        let mut tree = UiTree::new();
        let host = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut rules = Vec::with_capacity(count);
        for _ in 0..count {
            rules.push(ContainerQueryRule {
                target: tree.spawn_child(host, NodeKind::Box, NodeStyle::default())?,
                breakpoint: 0,
                priority: 0,
                layout: ContainerQueryLayout {
                    display: Some(DisplayMode::None),
                    ..Default::default()
                },
            });
        }
        tree.set_container_query_scope(
            host,
            Some(ContainerQueryScope {
                breakpoints: vec![ContainerBreakpoint {
                    predicate: ContainerPredicate {
                        axis: LayoutAxis::X,
                        comparison: ContainerComparison::Greater,
                        threshold: 50.0,
                    },
                    and: None,
                }],
                rules,
            }),
        )?;
        let layout = &mut tree.layout;
        layout
            .queries
            .evaluate(host, [Some(100.0), None], true, &layout.nodes);
        assert_eq!(layout.queries.visited_rules.get(), count);
        assert_eq!(layout.queries.updates.len(), count);
        assert_eq!(layout.queries.presentation.len(), count);
    }
    Ok(())
}
