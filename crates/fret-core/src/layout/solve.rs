//! Adapts the retained mirror to Taffy's layout algorithms for the duration of one solve.

use std::{
    hash::{BuildHasher, Hash, Hasher},
    iter::successors,
    ops::{Index, IndexMut},
};

use rustc_hash::{FxBuildHasher, FxHashMap, FxHasher};
use slotmap::{Key, KeyData, SecondaryMap, SparseSecondaryMap};
use smallvec::SmallVec;
use taffy::geometry::{Rect as Edges, Size};
use taffy::style::{
    CalcHandle, Contain, Dimension, Display as TaffyDisplay, LengthPercentage,
    LengthPercentageAuto, Overflow,
};
use taffy::tree::ScrollableOverflow;
use taffy::{
    AvailableSpace, CacheTree, CoreStyle, DetailedGridInfo, DetailedLayoutInfo, FlexWrap, Layout,
    LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, NodeId as TaffyId, ResolveOrZero, RunMode, SizingMode, TraversePartialTree,
    compute_cached_layout, compute_flexbox_layout, compute_grid_layout, compute_oof_layout,
};

use super::cache::{LayoutCache, NO_SLOT, Pool, SupplyKey, normalize_available};
use super::grid::{GridStyleRef, RepeatBudget};
use super::node::{
    BorderBoxConstraints, sanitize_input, sanitize_output, sanitize_overflow, solver_length,
};
use super::query::ContainerQueries;
use super::split::{SplitFrame, SplitState, fixed_outer_width};
use super::{CalcLengths, Direction, Display, ScrollMode, ViewportMetrics, calc, space_key};
use super::{RootSizing, UnitFlags};
use crate::{
    NodeId, NodeKind,
    runtime::{AxisSizing, AxisSizingProvenance, ContainerTopology, LayoutNodeFlags},
    semantics::{A11yChange, A11yChanges},
    tree::{
        DenseColumn, KindColumn, release_column,
        style::{NodeFlags, StyleColumns},
    },
};

mod horizontal;
pub(super) mod style;
use style::{ContainerStyle, LengthData, SolverStyle as Style};

const SCRATCH_STYLE: u32 = 1 << 31;
// Bound the number of native flex/grid frames on a 1 MiB test thread stack.
const LAYOUT_SEGMENT_DEPTH: u8 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StyleId(u32);

impl Default for StyleId {
    fn default() -> Self {
        Self(NO_SLOT)
    }
}

impl StyleId {
    fn scratch(self) -> Option<u32> {
        (self.0 != NO_SLOT && self.0 & SCRATCH_STYLE != 0).then_some(self.0 & !SCRATCH_STYLE)
    }
}

#[derive(Debug)]
struct Shared<Value> {
    value: Value,
    fingerprint: Option<u64>,
    users: usize,
}

#[derive(Debug)]
struct Interned<Value> {
    entries: Pool<Shared<Value>>,
    buckets: FxHashMap<u64, SmallVec<[u32; 1]>>,
}

impl<Value> Default for Interned<Value> {
    fn default() -> Self {
        Self {
            entries: Pool::default(),
            buckets: FxHashMap::default(),
        }
    }
}

impl<Value: PartialEq> Interned<Value> {
    fn replace(
        &mut self,
        old: u32,
        value: Value,
        fingerprint: impl FnOnce(&Value) -> Option<u64>,
    ) -> u32 {
        if self.get(old) == Some(&value) {
            return old;
        }
        self.release(old);
        let fingerprint = fingerprint(&value);
        if let Some(id) = self.retain_matching(fingerprint, &value) {
            return id;
        }
        let id = self.entries.insert(Shared {
            value,
            fingerprint,
            users: 1,
        });
        if let Some(key) = fingerprint {
            self.buckets.entry(key).or_default().push(id);
        }
        id
    }

    fn retain_matching(&mut self, fingerprint: Option<u64>, value: &Value) -> Option<u32> {
        let id = self
            .buckets
            .get(&fingerprint?)?
            .iter()
            .copied()
            .find(|&id| self.get(id) == Some(value))?;
        self.entries.get_mut(id).users += 1;
        Some(id)
    }

    fn release(&mut self, id: u32) {
        if id == NO_SLOT {
            return;
        }
        let item = self.entries.get_mut(id);
        item.users -= 1;
        if item.users == 0 {
            if let Some(key) = item.fingerprint
                && let Some(bucket) = self.buckets.get_mut(&key)
            {
                bucket.retain(|other| *other != id);
                if bucket.is_empty() {
                    self.buckets.remove(&key);
                }
            }
            self.entries.remove(id);
        }
    }

    fn get(&self, id: u32) -> Option<&Value> {
        self.entries.get(id).map(|entry| &entry.value)
    }
}

/// Identical non-grid styles share one copy. Each node stores a pool index.
#[derive(Debug, Default)]
pub(super) struct ResolvedStyles {
    fallback: Style,
    styles: Interned<Style>,
    scratch: Pool<Style>,
    popups: SparseSecondaryMap<NodeId, ConstrainedStyle>,
    calc_views: FxHashMap<u32, (NodeId, ViewportMetrics)>,
    reveals: SparseSecondaryMap<NodeId, Reveal>,
    split_leads: SparseSecondaryMap<NodeId, SplitLeadStyle>,
}

#[derive(Debug)]
struct SplitLeadStyle {
    style: Style,
    assigned: bool,
}

#[derive(Debug)]
struct Reveal {
    key: (StyleId, [f32; 2], Option<bool>),
    start: [Option<f32>; 2],
    flex_allocation: Option<usize>,
    outer: Style,
}

#[derive(Debug)]
struct ConstrainedStyle {
    caps: Size<Option<f32>>,
    width: Option<f32>,
    style: Style,
}

impl ResolvedStyles {
    pub(super) fn has_reveal(&self, node: NodeId) -> bool {
        !self.reveals.is_empty() && self.reveals.contains_key(node)
    }

    pub(super) fn remove_reveal(&mut self, node: NodeId) -> bool {
        !self.reveals.is_empty() && self.reveals.remove(node).is_some()
    }

    pub(super) fn sync_reveal(
        &mut self,
        node: NodeId,
        style: StyleId,
        reveal: [Option<f32>; 2],
        start: [Option<f32>; 2],
        parent_row: Option<bool>,
    ) -> bool {
        let factors = reveal.map(|factor| factor.unwrap_or(1.0));
        if factors == [1.0; 2] {
            return self.remove_reveal(node);
        }
        let key = (style, factors, parent_row);
        if self
            .reveals
            .get(node)
            .is_some_and(|reveal| reveal.key == key && reveal.start == start)
        {
            return false;
        }
        let mut outer = self.style(style).clone();
        let main_axis = parent_row.map(|row| usize::from(!row));
        let flex_allocation =
            main_axis.filter(|&axis| factors[axis] < 1.0 && outer.flex_grow > 0.0);
        let intrinsic_reveal = std::array::from_fn::<_, 2, _>(|axis| {
            factors[axis] < 1.0 && Some(axis) != flex_allocation
        });
        let zero = LengthData::from(LengthPercentage::length(0.0));
        if intrinsic_reveal[0] {
            outer.size.width = Dimension::max_content().into();
            outer.min_size.width = LengthPercentageAuto::auto().into();
            outer.max_size.width = LengthPercentageAuto::auto().into();
            outer.padding.left = zero;
            outer.padding.right = zero;
            outer.border.left = zero;
            outer.border.right = zero;
        }
        if intrinsic_reveal[1] {
            outer.size.height = Dimension::max_content().into();
            outer.min_size.height = LengthPercentageAuto::auto().into();
            outer.max_size.height = LengthPercentageAuto::auto().into();
            outer.padding.top = zero;
            outer.padding.bottom = zero;
            outer.border.top = zero;
            outer.border.bottom = zero;
        }
        if factors[0] < 1.0 && outer.overflow.x == Overflow::Visible {
            outer.overflow.x = Overflow::Clip;
        }
        if factors[1] < 1.0 && outer.overflow.y == Overflow::Visible {
            outer.overflow.y = Overflow::Clip;
        }
        if main_axis.is_some_and(|axis| intrinsic_reveal[axis]) {
            outer.flex_basis = Dimension::auto().into();
            outer.flex_grow = 0.0;
            outer.flex_shrink = 0.0;
        }
        if intrinsic_reveal.contains(&true) {
            outer.aspect_ratio = None;
        }
        if !intrinsic_reveal[0]
            && let Some(lead) = self.split_leads.get(node)
        {
            outer.size.width = lead.style.size.width;
        }
        outer.refresh_proofs();
        self.reveals.insert(
            node,
            Reveal {
                key,
                start,
                flex_allocation,
                outer,
            },
        );
        true
    }

    pub(super) fn sync_calc_view(&mut self, node: NodeId, has_calcs: bool, view: ViewportMetrics) {
        if has_calcs {
            self.calc_views.insert(calc::node_index(node), (node, view));
            self.popups.remove(node);
        } else if !self.calc_views.is_empty() {
            self.calc_views.remove(&calc::node_index(node));
        }
    }

    pub(super) fn calc(
        &self,
        calcs: &SparseSecondaryMap<NodeId, CalcLengths>,
        handle: CalcHandle,
        basis: f32,
    ) -> f32 {
        let Some((index, id, non_negative)) = calc::decode(handle) else {
            return 0.0;
        };
        let Some(&(node, viewport)) = self.calc_views.get(&index) else {
            return 0.0;
        };
        calcs.get(node).map_or(0.0, |calcs| {
            super::node::solver_length(calcs.resolve(id, viewport, basis), non_negative)
        })
    }

    pub(super) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        release_column(record, "layout.styles.interned", self.styles.entries);
        release_column(record, "layout.styles.buckets", self.styles.buckets);
        release_column(record, "layout.styles.scratch", self.scratch);
        release_column(record, "layout.styles.popups", self.popups);
        release_column(record, "layout.styles.calc_views", self.calc_views);
        release_column(record, "layout.styles.reveals", self.reveals);
        release_column(record, "layout.styles.split_leads", self.split_leads);
    }

    pub(super) fn remove(&mut self, node: NodeId, style: StyleId) {
        self.release_style(style);
        if !self.popups.is_empty() {
            self.popups.remove(node);
        }
        if !self.calc_views.is_empty() {
            self.calc_views.remove(&calc::node_index(node));
        }
        self.remove_reveal(node);
        if !self.split_leads.is_empty() {
            self.split_leads.remove(node);
        }
    }

    // The representative is a newly interned node still live in this sync.
    pub(super) fn retain_interned(&mut self, id: StyleId) {
        debug_assert!(id.scratch().is_none());
        self.styles.entries.get_mut(id.0).users += 1;
    }

    pub(super) fn sync(
        &mut self,
        node: NodeId,
        old: StyleId,
        style: Style,
        repeated: bool,
    ) -> (StyleId, bool) {
        if self.get_style(old) == Some(&style) {
            return (old, false);
        }
        self.popups.remove(node);
        self.remove_reveal(node);
        (self.replace_style(old, style, repeated), true)
    }

    // Unlike initial style sync, an in-solve projection runs after reveal
    // setup. Rebuild its outer item if the live natural style changed.
    fn sync_projection(
        &mut self,
        node: NodeId,
        old: StyleId,
        style: Style,
        lead: bool,
    ) -> (StyleId, bool) {
        let reveal = self.reveals.get(node).map(|r| (r.key, r.start));
        let (id, changed) = self.sync(node, old, style, true);
        self.sync_split_lead(node, id, lead, changed);
        if let Some(((_, factors, parent_row), start)) = reveal {
            self.sync_reveal(node, id, factors.map(Some), start, parent_row);
        }
        (id, changed)
    }

    fn replace_style(&mut self, old: StyleId, style: Style, repeated: bool) -> StyleId {
        if let Some(id) = old.scratch() {
            *self.scratch.get_mut(id) = style;
            return old;
        }
        let fingerprint = |style: &Style| style.grid.is_none().then(|| style_fingerprint(style));
        if repeated
            && self
                .styles
                .entries
                .get(old.0)
                .is_some_and(|style| style.users == 1)
        {
            // The last node in a batch can be the sole remaining user of a
            // shared style. Join its peers before allocating a private slot.
            self.styles.release(old.0);
            if let Some(id) = self.styles.retain_matching(fingerprint(&style), &style) {
                return StyleId(id);
            }
            return StyleId(self.scratch.insert(style) | SCRATCH_STYLE);
        }
        StyleId(self.styles.replace(old.0, style, fingerprint))
    }

    fn release_style(&mut self, id: StyleId) {
        if let Some(id) = id.scratch() {
            self.scratch.remove(id);
        } else {
            self.styles.release(id.0);
        }
    }

    fn get_style(&self, id: StyleId) -> Option<&Style> {
        match id.scratch() {
            Some(id) => self.scratch.get(id),
            None => self.styles.get(id.0),
        }
    }

    pub(super) fn style(&self, id: StyleId) -> &Style {
        self.get_style(id).unwrap_or(&self.fallback)
    }

    // Split widths are probe-local writes into a retained, unshared style. Interned
    // authored styles remain the source when a lead loses its active scope.
    pub(super) fn sync_split_lead(&mut self, node: NodeId, id: StyleId, lead: bool, changed: bool) {
        if lead {
            if changed || !self.split_leads.contains_key(node) {
                self.split_leads.insert(
                    node,
                    SplitLeadStyle {
                        style: self.style(id).clone(),
                        assigned: false,
                    },
                );
                self.remove_reveal(node);
            }
        } else if !self.split_leads.is_empty() && self.split_leads.remove(node).is_some() {
            self.remove_reveal(node);
        }
    }

    pub(super) fn split_lead_style(&self, node: NodeId) -> Option<&Style> {
        self.split_leads.get(node).map(|lead| &lead.style)
    }

    fn split_width_assigned(&self, node: NodeId) -> bool {
        self.split_leads.get(node).is_some_and(|lead| lead.assigned)
    }

    pub(super) fn set_split_width(
        &mut self,
        node: NodeId,
        id: StyleId,
        width: Option<f32>,
    ) -> bool {
        let assigned = width.is_some();
        let width = width.map_or_else(
            || self.style(id).size.width,
            |width| Dimension::length(width).into(),
        );
        let Some(lead) = self.split_leads.get_mut(node) else {
            return false;
        };
        if lead.style.size.width == width && lead.assigned == assigned {
            return false;
        }
        lead.assigned = assigned;
        lead.style.size.width = width;
        lead.style.refresh_proofs();
        if let Some(reveal) = self.reveals.get_mut(node)
            && (reveal.key.1[0] == 1.0 || reveal.flex_allocation == Some(0))
        {
            reveal.outer.size.width = width;
            reveal.outer.refresh_proofs();
        }
        true
    }

    fn solver_style(&self, node: NodeId, id: StyleId, root: NodeId) -> &Style {
        if node == root
            && let Some(style) = self.popup_style(node)
        {
            return style;
        }
        self.split_lead_style(node)
            .unwrap_or_else(|| self.style(id))
    }

    pub(super) fn prepare_popup(
        &mut self,
        node: NodeId,
        id: StyleId,
        caps: Option<Size<Option<f32>>>,
        width: Option<f32>,
        calcs: &SparseSecondaryMap<NodeId, CalcLengths>,
    ) -> bool {
        let caps = caps.unwrap_or(Size::NONE);
        if caps == Size::NONE && width.is_none() {
            return self.popups.remove(node).is_some();
        }
        let Some(base) = (match id.scratch() {
            Some(id) => self.scratch.get(id),
            None => self.styles.get(id.0),
        }) else {
            return self.popups.remove(node).is_some();
        };
        let limits = cap_sizes(base.min_size(), base.max_size(), caps, |handle, basis| {
            self.calc(calcs, handle, basis)
        });
        let Some(entry) = self.popups.entry(node) else {
            return false;
        };
        let entry = entry.or_insert_with(|| ConstrainedStyle {
            caps: Size::NONE,
            width: None,
            style: base.clone(),
        });
        if (entry.caps, entry.width) == (caps, width) {
            return false;
        }
        (entry.caps, entry.width) = (caps, width);
        let style = &mut entry.style;
        (style.min_size, style.max_size) = (
            limits.0.map(LengthData::from),
            limits.1.map(LengthData::from),
        );
        style.size.width = base.size.width;
        if let Some(width) = width {
            style.min_size.width = LengthPercentageAuto::length(width).into();
            style.max_size.width = LengthPercentageAuto::length(width).into();
            style.size.width = Dimension::length(width).into();
        }
        style.refresh_proofs();
        true
    }

    pub(super) fn popup_style(&self, node: NodeId) -> Option<&Style> {
        self.popups.get(node).map(|entry| &entry.style)
    }

    pub(super) fn update_overflow(
        &mut self,
        node: NodeId,
        id: StyleId,
        apply: impl FnOnce(&mut Style),
    ) -> StyleId {
        let mut style = self.style(id).clone();
        apply(&mut style);
        style.refresh_proofs();
        let overflow = (style.overflow, style.scrollbar_width);
        let popup = self.popups.remove(node);
        let next = self.replace_style(id, style, false);
        if let Some(mut popup) = popup {
            (popup.style.overflow, popup.style.scrollbar_width) = overflow;
            popup.style.refresh_proofs();
            self.popups.insert(node, popup);
        }
        if let Some(lead) = self.split_leads.get_mut(node) {
            (lead.style.overflow, lead.style.scrollbar_width) = overflow;
            lead.style.refresh_proofs();
        }
        if let Some(reveal) = self.reveals.get_mut(node) {
            reveal.key.0 = next;
            let factors = reveal.key.1;
            let revealed = |overflow, factor| {
                if factor < 1.0 && overflow == Overflow::Visible {
                    Overflow::Clip
                } else {
                    overflow
                }
            };
            reveal.outer.overflow.x = revealed(overflow.0.x, factors[0]);
            reveal.outer.overflow.y = revealed(overflow.0.y, factors[1]);
            reveal.outer.scrollbar_width = overflow.1;
            reveal.outer.refresh_proofs();
        }
        next
    }
}

pub(super) fn cap_sizes(
    min_size: Size<LengthPercentageAuto>,
    max_size: Size<LengthPercentageAuto>,
    caps: Size<Option<f32>>,
    calc: impl Fn(CalcHandle, f32) -> f32,
) -> (Size<LengthPercentageAuto>, Size<LengthPercentageAuto>) {
    (
        min_size.zip_map(caps, |min, cap| {
            if min.is_auto() {
                min
            } else {
                constrain(min, cap, &calc)
            }
        }),
        max_size.zip_map(caps, |max, cap| constrain(max, cap, &calc)),
    )
}

fn constrain(
    authored: LengthPercentageAuto,
    cap: Option<f32>,
    calc: impl Fn(CalcHandle, f32) -> f32,
) -> LengthPercentageAuto {
    cap.map_or(authored, |cap| {
        let resolved = authored.resolve_to_option(cap, calc).unwrap_or(cap);
        LengthPercentageAuto::length(resolved.min(cap))
    })
}

fn style_fingerprint(style: &Style) -> u64 {
    let mut hash = FxHasher::default();
    for value in [
        style.size.width,
        style.size.height,
        style.min_size.width,
        style.min_size.height,
        style.max_size.width,
        style.max_size.height,
        style.gap.width,
        style.border.left,
        style.flex_basis,
    ] {
        value.hash(&mut hash);
    }
    style.fit_tolerance.hash(&mut hash);
    style.flex_line_count.hash(&mut hash);
    (style.grid_lanes_direction as u8, style.grid_auto_flow as u8).hash(&mut hash);
    for edges in [style.inset, style.margin, style.padding] {
        [edges.left, edges.right, edges.top, edges.bottom].hash(&mut hash);
    }
    (
        style.display as u8,
        Direction::from_taffy(style.direction) as u8,
        style.position as u8,
        style.overflow.x as u8,
        style.overflow.y as u8,
        style.flex_direction as u8,
        style.flex_wrap as u8,
        style.flex_grow.to_bits(),
        style.flex_shrink.to_bits(),
        style.aspect_ratio.map(f32::to_bits),
    )
        .hash(&mut hash);
    hash.finish()
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum PostState {
    #[default]
    Clean,
    Dirty,
    ScrollChanged,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ScrollGeometry {
    overflow: ScrollableOverflow,
    scrollbar_size: Size<f32>,
}

impl From<Layout> for ScrollGeometry {
    fn from(layout: Layout) -> Self {
        Self {
            overflow: layout.scrollable_overflow_rect,
            scrollbar_size: layout.scrollbar_size,
        }
    }
}

bitflags::bitflags! {
    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    pub(super) struct LayoutFlags: u16 {
        const PARENT_WIDTH = 1;
        const PARENT_HEIGHT = 2;
        const BASELINE = 4;
        const STYLE_EDITED = 8;
        const PROBES_DISCARDED = 16;
        const LEAF_PROBES = 32;
        const EXITING = 64;
        const HIDDEN = 128;
        const EXTRINSIC_WIDTH = 256;
        const EXTRINSIC_HEIGHT = 512;
        const IN_CHANGED_PASS = 1024;
        const PROVISIONAL_LAYOUT = 2048;
        const RESET_AUTO_GUTTERS = 4096;
        const PENDING_SUBTREE = 8192;
        const PENDING_FULL = 16384;
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LayoutNode {
    pub(super) style: StyleId,
    pub(super) cache_id: u32,
    pub(super) direction: Option<Direction>,
    pub(super) authored_direction: super::LayoutDirection,
    pub(super) parent: Option<NodeId>,
    pub(super) measured: Layout,
    pub(super) uniform_border: f32,
    pub(super) post: PostState,
    pub(super) contents: bool,
    pub(super) flags: LayoutFlags,
}

impl Default for LayoutNode {
    fn default() -> Self {
        Self {
            style: StyleId::default(),
            cache_id: NO_SLOT,
            direction: None,
            authored_direction: super::LayoutDirection::Inherit,
            parent: None,
            measured: Layout::default(),
            uniform_border: 0.,
            post: PostState::default(),
            contents: false,
            flags: LayoutFlags::empty(),
        }
    }
}

impl LayoutNode {
    pub(super) fn queue_post(&mut self, id: NodeId, changed: &mut Vec<NodeId>) {
        if self.post == PostState::Clean {
            self.post = PostState::Dirty;
            changed.push(id);
        }
    }

    pub(super) fn sync_dependencies(&mut self, style: &Style) {
        self.flags
            .remove(LayoutFlags::PARENT_WIDTH | LayoutFlags::PARENT_HEIGHT | LayoutFlags::BASELINE);
        self.flags.insert(style.proofs.dependencies);
        if self.contents {
            self.flags.remove(LayoutFlags::BASELINE);
        }
    }

    /// Percentage padding on either view depends on the parent's inline size.
    pub(super) fn include_padding_dependencies(&mut self, p: Edges<LengthData>) {
        if [p.left, p.right, p.top, p.bottom]
            .into_iter()
            .any(LengthData::uses_percentage)
        {
            self.flags.insert(LayoutFlags::PARENT_WIDTH);
        }
    }

    fn cache_input(&self, mut input: LayoutInput, reveal: bool, text: bool) -> LayoutInput {
        // A reveal may discard a known dimension and resolve a flex basis against
        // the parent before reusing the original available space.
        if reveal {
            return input;
        }
        if !self.flags.contains(LayoutFlags::PARENT_WIDTH) {
            input.parent_size.width = None;
        }
        if !self.flags.contains(LayoutFlags::PARENT_HEIGHT) {
            input.parent_size.height = None;
            if text && input.known_dimensions.height.is_none() {
                input.available_space.height = AvailableSpace::MaxContent;
            }
        }
        normalize_available(input)
    }
}

#[derive(Debug, PartialEq)]
struct LeafResult {
    supply: SupplyKey,
    input: LayoutInput,
    size: Size<f32>,
    overflow: ScrollableOverflow,
}

impl LeafResult {
    fn fingerprint(&self) -> u64 {
        let input = self.input;
        let rect = self.overflow.rect();
        let reversed = self.overflow.is_reversed();
        FxBuildHasher.hash_one((
            [input.known_dimensions.width, input.known_dimensions.height]
                .map(|dim| dim.map(f32::to_bits)),
            [input.parent_size.width, input.parent_size.height].map(|dim| dim.map(f32::to_bits)),
            [input.available_space.width, input.available_space.height].map(space_key),
            input.sizing_mode as u8,
            self.supply,
            [
                self.size.width,
                self.size.height,
                rect.left,
                rect.right,
                rect.top,
                rect.bottom,
            ]
            .map(f32::to_bits),
            [reversed.x, reversed.y],
        ))
    }
}

#[derive(Debug)]
struct FixedResults([u32; 2]);

impl Default for FixedResults {
    fn default() -> Self {
        Self([NO_SLOT; 2])
    }
}

/// Fixed boxes retain a size probe and the final result, including measured overflow, without
/// Taffy's nine intrinsic probe slots. Equal results share storage after each leaf is measured.
#[derive(Debug, Default)]
pub(super) struct LayoutCaches {
    #[cfg(any(test, feature = "test-support"))]
    pub(super) reference_flex: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) style_reuses: usize,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fast_flex: usize,
    #[cfg(test)]
    watched_probes: FxHashMap<NodeId, usize>,
    #[cfg(test)]
    resized_rows: usize,
    #[cfg(test)]
    placed_columns: usize,
    #[cfg(test)]
    probes: usize,
    #[cfg(test)]
    text_misses: usize,
    #[cfg(test)]
    misses: usize,
    rows: SparseSecondaryMap<NodeId, horizontal::Plan>,
    flex_lines: Vec<Vec<single_line::Item>>,
    fixed: SecondaryMap<NodeId, FixedResults>,
    results: Interned<LeafResult>,
    pub(super) entries: Pool<LayoutCache>,
    pub(super) single_lines: SparseSecondaryMap<NodeId, super::LeafMeasurement>,
    details: SparseSecondaryMap<NodeId, DetailedLayoutInfo>,
    pub(super) contained: SparseSecondaryMap<NodeId, ContainedInput>,
}

impl LayoutCaches {
    pub(super) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        release_column(record, "layout.caches.rows", self.rows);
        release_column(record, "layout.caches.flex_lines", self.flex_lines);
        release_column(record, "layout.caches.single_lines", self.single_lines);
        release_column(record, "layout.caches.entries", self.entries);
        release_column(record, "layout.caches.fixed", self.fixed);
        release_column(record, "layout.caches.fixed_results", self.results.entries);
        release_column(record, "layout.caches.fixed_buckets", self.results.buckets);
        release_column(record, "layout.caches.grid_details", self.details);
        release_column(record, "layout.caches.boundaries", self.contained);
    }

    pub(super) fn clear(&mut self, id: NodeId, node: &mut LayoutNode) {
        // SparseSecondaryMap::remove opens a hash entry even for a miss.
        if !self.single_lines.is_empty() {
            self.single_lines.remove(id);
        }
        if !self.rows.is_empty() {
            // A contained cell can be invalidated without clearing its row.
            for row in [Some(id), node.parent].into_iter().flatten() {
                if let Some(plan) = self.rows.get_mut(row) {
                    plan.columns.clear();
                }
            }
        }
        self.remove_fixed(id);
        self.entries.clear(&mut node.cache_id);
        node.flags
            .remove(LayoutFlags::PROBES_DISCARDED | LayoutFlags::LEAF_PROBES);
    }

    pub(super) fn remove(&mut self, id: NodeId, node: &mut LayoutNode, parent_live: bool) {
        if !self.single_lines.is_empty() {
            self.single_lines.remove(id);
        }
        if !self.rows.is_empty() {
            self.rows.remove(id);
            if parent_live
                && let Some(parent) = node.parent
                && let Some(plan) = self.rows.get_mut(parent)
            {
                plan.columns.clear();
            }
        }
        self.remove_fixed(id);
        self.entries.clear(&mut node.cache_id);
        node.flags
            .remove(LayoutFlags::PROBES_DISCARDED | LayoutFlags::LEAF_PROBES);
        if !self.details.is_empty() {
            self.details.remove(id);
        }
        if !self.contained.is_empty() {
            self.contained.remove(id);
        }
    }

    fn clear_hidden(&mut self, id: NodeId, node: &mut LayoutNode) {
        self.clear(id, node);
        if !self.details.is_empty() {
            self.details.remove(id);
        }
        if !self.contained.is_empty() {
            self.contained.remove(id);
        }
    }

    fn remove_fixed(&mut self, id: NodeId) {
        if !self.fixed.is_empty()
            && let Some(FixedResults(keys)) = self.fixed.remove(id)
        {
            for key in keys {
                self.results.release(key);
            }
        }
    }

    fn fixed_slot(mode: RunMode) -> Option<usize> {
        match mode {
            RunMode::ComputeSize => Some(0),
            RunMode::PerformLayout => Some(1),
            RunMode::PerformHiddenLayout => None,
        }
    }

    fn get_fixed(&self, id: NodeId, input: LayoutInput, supply: SupplyKey) -> Option<LayoutOutput> {
        let slot = Self::fixed_slot(input.run_mode)?;
        let result = self.results.get(self.fixed.get(id)?.0[slot])?;
        (result.supply == supply && result.input == input)
            .then(|| LayoutOutput::from_sizes(result.size, result.overflow))
    }

    fn store_fixed(
        &mut self,
        id: NodeId,
        input: LayoutInput,
        output: &LayoutOutput,
        supply: SupplyKey,
    ) {
        let Some(index) = Self::fixed_slot(input.run_mode) else {
            return;
        };
        let Some(entry) = self.fixed.entry(id) else {
            return;
        };
        let slot = &mut entry.or_default().0[index];
        let result = LeafResult {
            supply,
            input,
            size: output.size,
            overflow: output.scrollable_overflow_rect,
        };
        *slot = self
            .results
            .replace(*slot, result, |result| Some(result.fingerprint()));
    }

    pub(super) fn measures_as_before(
        &self,
        id: NodeId,
        node: &LayoutNode,
        mut measure: impl FnMut(LayoutInput) -> LayoutOutput,
    ) -> bool {
        if !node.flags.contains(LayoutFlags::LEAF_PROBES)
            || node.flags.contains(LayoutFlags::PROBES_DISCARDED)
        {
            return false;
        }
        if node.cache_id != NO_SLOT {
            return self.entries.measures_as_before(node.cache_id, measure);
        }
        // A non-fixed compact box has precisely one final and no size probes.
        let Some(first) = self
            .fixed
            .get(id)
            .and_then(|keys| self.results.get(keys.0[1]))
        else {
            return false;
        };
        let output = measure(first.input);
        super::cache::compact_box_output(first.input, &output)
            && output.size == first.size
            && output.scrollable_overflow_rect == first.overflow
    }
}

/// Slot-indexed mirror with bounded capacity growth. Scratch layouts can contain just
/// part of the tree, so each populated row keeps its owner for membership and iteration.
#[derive(Debug, Default)]
pub(super) struct LayoutNodes {
    rows: DenseColumn<(NodeId, LayoutNode)>,
    // Keep the unshifted origin so fractional steps never accumulate rounding errors.
    origins: SparseSecondaryMap<NodeId, taffy::Point<f32>>,
}

fn translated(base: taffy::Point<f32>, [x, y]: [f32; 2]) -> taffy::Point<f32> {
    taffy::Point {
        x: base.x + x,
        y: base.y + y,
    }
}

impl crate::UiTree {
    pub(crate) fn virtual_slot_eligible(&self, id: NodeId) -> bool {
        self.kind(id).is_some()
            && self.styles.layout[id].position == super::Position::Absolute
            && !matches!(
                self.styles.flags[id].display(),
                super::Display::Contents | super::Display::None
            )
            && !self.is_exiting_snapshot(id)
    }

    pub(crate) fn retire_virtual_offset(&mut self, id: NodeId) {
        if self.styles.sizing.virtual_offsets.remove(id).is_some()
            && let Some(base) = self.layout.nodes.origins.remove(id)
        {
            self.layout.nodes[id].measured.location = base;
        }
    }

    /// Translates an absolute virtual slot relative to its solved position, in logical pixels.
    /// This changes published bounds (including descendants), never sizing or scroll extents.
    /// The viewport owner supplies the absolute offset each frame and zero to release it.
    /// Returns false for an invalid or unchanged offset or a non-absolute slot.
    pub fn set_virtual_offset(&mut self, id: NodeId, offset: [f32; 2]) -> bool {
        if !self.virtual_slot_eligible(id) || !offset.into_iter().all(f32::is_finite) {
            return false;
        }
        let offsets = &mut self.styles.sizing.virtual_offsets;
        if offsets.get(id).copied().unwrap_or_default() == offset {
            return false;
        }
        let nodes = &mut self.layout.nodes;
        let base = nodes
            .origins
            .get(id)
            .copied()
            .unwrap_or(nodes[id].measured.location);
        let location = translated(base, offset);
        if !location.x.is_finite() || !location.y.is_finite() {
            return false;
        }
        if offset == [0.0; 2] {
            offsets.remove(id);
            nodes.origins.remove(id);
        } else {
            self.links[id].note(crate::tree::NodeCapabilities::PAINT);
            offsets.insert(id, offset);
            if !nodes.origins.contains_key(id) {
                nodes.origins.insert(id, base);
            }
        }
        let measured = &mut nodes[id].measured;
        measured.location = location;
        let rect = super::layout_rect(*measured);
        let bounds = self.natural_to_display_bounds(id, rect);
        if self.write_local_bounds(id, bounds) {
            self.virtual_geometry_changed(id);
        }
        true
    }
}

impl LayoutNodes {
    pub(super) fn mark_pending_path(&mut self, node: NodeId, dirty: bool) {
        let mut next = Some(node);
        while let Some(id) = next {
            let Some(entry) = self.get_mut(id) else { break };
            if entry.flags.contains(LayoutFlags::PENDING_SUBTREE) == dirty {
                break;
            }
            entry.flags.set(LayoutFlags::PENDING_SUBTREE, dirty);
            next = entry.parent;
        }
    }

    // A baseline can be forwarded through intermediate formatting contexts.
    pub(super) fn baseline_dependency(&self, node: NodeId) -> bool {
        std::iter::successors(Some(node), |&id| self[id].parent)
            .any(|id| self[id].flags.contains(LayoutFlags::BASELINE))
    }

    pub(super) fn insert(&mut self, id: NodeId, value: LayoutNode) {
        self.rows
            .insert_with_fill(id, (id, value), Default::default());
    }

    pub(super) fn get(&self, id: NodeId) -> Option<&LayoutNode> {
        let (owner, row) = self.rows.get(id)?;
        (*owner == id).then_some(row)
    }

    pub(super) fn get_mut(&mut self, id: NodeId) -> Option<&mut LayoutNode> {
        let (owner, row) = self.rows.get_mut(id)?;
        (*owner == id).then_some(row)
    }

    pub(super) fn remove(&mut self, id: NodeId) -> Option<LayoutNode> {
        if !self.origins.is_empty() {
            self.origins.remove(id);
        }
        let row = self.rows.get_mut(id)?;
        (row.0 == id).then(|| std::mem::take(row).1)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn keys(&self) -> impl Iterator<Item = NodeId> {
        self.rows
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !id.is_null())
    }
}

impl Index<NodeId> for LayoutNodes {
    type Output = LayoutNode;

    fn index(&self, id: NodeId) -> &LayoutNode {
        let (owner, row) = &self.rows[id];
        assert_eq!(
            *owner, id,
            "layout node must belong to the current occupant"
        );
        row
    }
}

impl IndexMut<NodeId> for LayoutNodes {
    fn index_mut(&mut self, id: NodeId) -> &mut LayoutNode {
        let (owner, row) = &mut self.rows[id];
        assert_eq!(
            *owner, id,
            "layout node must belong to the current occupant"
        );
        row
    }
}

pub(super) type Children = SparseSecondaryMap<NodeId, SmallVec<[NodeId; 4]>>;
type GutterChanges = FxHashMap<NodeId, [bool; 2]>;
type Measure<'a> = dyn FnMut(
        LayoutInput,
        super::LeafProbe<'_>,
        &ContainerStyle<'_>,
        &dyn Fn(CalcHandle, f32) -> f32,
    ) -> LayoutOutput
    + 'a;

#[derive(Debug, PartialEq)]
pub(super) struct RevealBox {
    pub(super) size: Size<f32>,
    padding: Edges<f32>,
    border: Edges<f32>,
}

pub(super) fn children_of(children: &Children, node: NodeId) -> &[NodeId] {
    children.get(node).map_or(&[], SmallVec::as_slice)
}

pub(super) fn solver_children<'a>(
    children: &'a Children,
    flattened: &'a Children,
    node: NodeId,
) -> &'a [NodeId] {
    if !flattened.is_empty()
        && let Some(children) = flattened.get(node)
    {
        return children;
    }
    children_of(children, node)
}

pub(super) fn gutters(layout: Layout) -> [bool; 2] {
    [
        layout.scrollbar_size.height > 0.0,
        layout.scrollbar_size.width > 0.0,
    ]
}

fn auto_gutters(layout: Layout, axes: [bool; 2], scale_factor: f32) -> [bool; 2] {
    let active = gutters(layout);
    let limit = super::scroll::layout_scroll_limit(&layout, scale_factor);
    let overflow = layout.scrollable_overflow_rect;
    let rect = overflow.rect();
    let reversed = overflow.is_reversed();
    let client = [
        layout.size.width
            - layout.scrollbar_size.width.min(layout.size.width)
            - layout.border.left
            - layout.border.right,
        layout.size.height
            - layout.scrollbar_size.height.min(layout.size.height)
            - layout.border.top
            - layout.border.bottom,
    ];
    // Signed headroom for deactivation hysteresis only: matches Taffy's reachable
    // overflow when overflowing, and preserves negative headroom when content fits
    // inside the client box so auto gutters do not oscillate across the 1px boundary.
    let headroom = [
        if reversed.x {
            if rect.left < 0.0 {
                -rect.left
            } else {
                (rect.right - rect.left) - client[0]
            }
        } else {
            rect.right - client[0]
        },
        if reversed.y {
            if rect.top < 0.0 {
                -rect.top
            } else {
                (rect.bottom - rect.top) - client[1]
            }
        } else {
            rect.bottom - client[1]
        },
    ];
    std::array::from_fn(|axis| {
        axes[axis] && (limit[axis] != 0.0 || active[axis] && headroom[axis] >= -1.0)
    })
}

fn extend_scroll_content(layout: &mut Layout, extent: [f32; 2], axes: [bool; 2]) {
    let overflow = layout.scrollable_overflow_rect;
    let reversed = overflow.is_reversed();
    let mut rect = overflow.rect();
    let client = layout.size - layout.scrollbar_size - layout.border.sum_axes();
    let [width, height] = extent.map(|extent| solver_length(extent, true));
    if axes[0] && width > 0.0 {
        if reversed.x {
            rect.left = rect.left.min(client.width - width - layout.padding.left);
            rect.right = rect.right.max(client.width);
        } else {
            rect.right = rect.right.max(width + layout.padding.right);
        }
    }
    if axes[1] && height > 0.0 {
        if reversed.y {
            rect.top = rect.top.min(client.height - height - layout.padding.top);
            rect.bottom = rect.bottom.max(client.height);
        } else {
            rect.bottom = rect.bottom.max(height + layout.padding.bottom);
        }
    }
    layout.scrollable_overflow_rect = ScrollableOverflow::new(rect, reversed);
}

pub(super) struct Solve<'a> {
    pub(super) native_text: bool,
    pub(super) nodes: &'a mut LayoutNodes,
    pub(super) children: &'a Children,
    pub(super) flattened: &'a Children,
    pub(super) styles: &'a mut ResolvedStyles,
    pub(super) root: NodeId,
    pub(super) split: &'a mut SplitState,
    pub(super) queries: &'a mut ContainerQueries,
    pub(super) relative: &'a mut FxHashMap<NodeId, UnitFlags>,
    pub(super) viewport: ViewportMetrics,
    pub(super) scale_factor: f32,
    pub(super) root_sizing: &'a SparseSecondaryMap<NodeId, RootSizing>,
    pub(super) active_split_frame: Option<SplitFrame>,
    pub(super) kinds: &'a KindColumn,
    pub(super) flags: &'a SecondaryMap<NodeId, NodeFlags>,
    pub(super) authored: &'a StyleColumns,
    pub(super) active_axes: [bool; 2],
    pub(super) active_cell: Option<[&'static [super::TrackSize]; 2]>,
    pub(super) active_grid_auto_fit: bool,
    pub(super) grid_repeat_budgets: [RepeatBudget; 2],
    pub(super) layout_calcs: &'a SparseSecondaryMap<NodeId, CalcLengths>,
    pub(super) natural_node: Option<NodeId>,
    pub(super) natural_boxes: &'a mut SparseSecondaryMap<NodeId, RevealBox>,
    pub(super) query_boxes: &'a mut Vec<(NodeId, QueryBox)>,
    pub(super) caches: &'a mut LayoutCaches,
    pub(super) changed: &'a mut Vec<NodeId>,
    pub(super) scroll_modes: &'a SparseSecondaryMap<NodeId, ScrollMode>,
    pub(super) scroll_content_extents: &'a SparseSecondaryMap<NodeId, [f32; 2]>,
    pub(super) gutter_changes: Option<&'a mut GutterChanges>,
    pub(super) measure: &'a mut Measure<'a>,
    pub(super) a11y_changes: &'a mut A11yChanges,
    pub(super) overlay_scroll_geometry: Option<&'a mut FxHashMap<NodeId, ScrollGeometry>>,
    pub(super) work: LayoutWork,
}

/// Settled geometry carried across the parent's final placement callback.
#[derive(Debug)]
pub(super) struct QueryBox {
    padding: Edges<f32>,
    locked: [Option<f32>; 2],
}

/// A partial solve and a deferred callback both resume in the parent's context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ContainedInput {
    input: LayoutInput,
    axes: [bool; 2],
    cell: Option<[&'static [super::TrackSize]; 2]>,
    grid_auto_fit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LayoutRequest {
    id: TaffyId,
    parent: ContainedInput,
    natural_node: Option<NodeId>,
    split: Option<SplitFrame>,
}

type CompletedRequests = FxHashMap<TaffyId, SmallVec<[(LayoutRequest, LayoutOutput); 1]>>;

#[derive(Default)]
pub(super) struct LayoutWork {
    natural_body: Option<(TaffyId, horizontal::NaturalBody)>,
    depth: u8,
    deferred: Option<LayoutRequest>,
    completed: CompletedRequests,
}

pub(super) fn taffy_id(id: NodeId) -> TaffyId {
    TaffyId::from(id.data().as_ffi())
}

fn node_id(id: TaffyId) -> NodeId {
    NodeId::from(KeyData::from_ffi(id.into()))
}

impl Solve<'_> {
    fn contained_input(&self, input: LayoutInput) -> ContainedInput {
        ContainedInput {
            input,
            axes: self.active_axes,
            cell: self.active_cell,
            grid_auto_fit: self.active_grid_auto_fit,
        }
    }

    fn layout_request(&self, id: TaffyId, input: LayoutInput) -> LayoutRequest {
        LayoutRequest {
            id,
            parent: self.contained_input(input),
            natural_node: self.natural_node,
            split: self.active_split_frame,
        }
    }

    fn solve_segments(&mut self, initial: LayoutRequest) -> LayoutOutput {
        // Taffy's callbacks are synchronous. When a segment runs out of native
        // stack, unwind it, solve the exact child request, and replay the segment
        // with that answer. The retained caches still serve completed inner calls.
        let mut parents = Vec::new();
        let mut request = initial;
        loop {
            self.active_axes = request.parent.axes;
            self.active_cell = request.parent.cell;
            self.active_grid_auto_fit = request.parent.grid_auto_fit;
            self.natural_node = request.natural_node;
            self.active_split_frame = request.split;
            self.work.depth = 1;
            let output = self.compute_node(request.id, node_id(request.id), request.parent.input);
            self.work.depth = 0;
            if let Some(child) = self.work.deferred.take() {
                parents.push((request, std::mem::take(&mut self.work.completed)));
                request = child;
            } else if let Some((parent, completed)) = parents.pop() {
                self.work.completed = completed;
                self.work
                    .completed
                    .entry(request.id)
                    .or_default()
                    .push((request, output));
                request = parent;
            } else {
                self.work.completed = CompletedRequests::default();
                return output;
            }
        }
    }

    fn children(&self, id: TaffyId) -> &[NodeId] {
        solver_children(self.children, self.flattened, node_id(id))
    }

    fn style(&self, id: NodeId) -> &Style {
        self.styles
            .solver_style(id, self.nodes[id].style, self.root)
    }

    fn box_parent(&self, node: NodeId) -> Option<NodeId> {
        successors(self.nodes[node].parent, |&id| self.nodes[id].parent)
            .find(|&id| !self.nodes[id].contents)
    }

    fn outer_style(&self, id: NodeId) -> &Style {
        self.styles
            .reveals
            .get(id)
            .map_or_else(|| self.style(id), |reveal| &reveal.outer)
    }

    fn container_style(&self, id: NodeId) -> ContainerStyle<'_> {
        let style = if self.natural_node == Some(id) {
            self.style(id)
        } else {
            self.outer_style(id)
        };
        self.queries.container_style(id, style)
    }

    fn pre_resolve_direct_split_lead_children(&mut self, node: NodeId) {
        if self.split.is_empty()
            || !self
                .split
                .flags(node, &self.nodes[node])
                .contains(LayoutNodeFlags::HAS_DIRECT_SPLIT_LEAD)
        {
            return;
        }
        let frame = self.active_split_frame;
        let style = self.container_style(node);
        let row = style.display == TaffyDisplay::Flex && super::horizontal(style.flex_direction);
        let calc = |handle, basis| self.styles.calc(self.layout_calcs, handle, basis);
        let gap = if row {
            style.gap.width.resolve_or_zero(Some(0.0), calc)
        } else {
            0.0
        };
        let reverse = row && style.flex_direction == taffy::FlexDirection::RowReverse;
        let mut prefix = Some(0.0);
        let mut children = solver_children(self.children, self.flattened, node).iter();
        while let Some(&child) = if reverse {
            children.next_back()
        } else {
            children.next()
        } {
            let style = self.outer_style(child);
            if style.display == TaffyDisplay::None
                || style.position.is_out_of_flow()
                || self.nodes[child].flags.contains(LayoutFlags::EXITING)
            {
                continue;
            }
            let calc = |handle, basis| self.styles.calc(self.layout_calcs, handle, basis);
            if self.split.is_lead(child) {
                let width = frame.zip(prefix).map(|(active, prefix)| {
                    let offset = prefix + active.margin_start(style, calc);
                    active.frame.resolve_lead_width(offset)
                });
                if self
                    .styles
                    .set_split_width(child, self.nodes[child].style, width)
                {
                    self.caches.clear(child, &mut self.nodes[child]);
                }
                if row && frame.is_some() {
                    break;
                }
            } else if row && frame.is_some() {
                let sizing = self.authored.axis_sizing(child, self.queries.value(child))[0];
                if matches!(
                    sizing,
                    Some(
                        AxisSizing::Auto
                            | AxisSizing::Fit
                            | AxisSizing::BoundedFit { .. }
                            | AxisSizing::ShrinkableFit { .. }
                            | AxisSizing::FlexFit(_)
                    )
                ) || style.size.width.dimension().is_sizing_keyword()
                {
                    // A content-sized prefix has no stable width at this point in flex layout.
                    prefix = None;
                } else {
                    prefix = prefix.map(|prefix| prefix + fixed_outer_width(style, calc) + gap);
                }
            }
        }
    }

    fn project_query_style(&mut self, node: NodeId) -> bool {
        let entry = self.nodes[node];
        let parent = self
            .box_parent(node)
            .map(|id| {
                self.authored.parent_placement(
                    id,
                    self.nodes[id].direction.unwrap_or_default(),
                    self.queries.value(id),
                )
            })
            .unwrap_or_default();
        let direction = entry.direction.unwrap_or_default();
        let (mut style, mut units, shared_tracks) = self.authored.to_taffy(
            (node, self.styles.style(entry.style)),
            direction,
            self.viewport,
            gutters(entry.measured),
            parent,
            self.queries,
        );
        if let Some(&sizing) = self.root_sizing.get(node) {
            units |= sizing.apply(
                &mut style,
                self.viewport,
                entry.parent.is_some(),
                |handle, basis| self.resolve_calc_value(handle, basis),
            );
        }
        let hidden = style.display == TaffyDisplay::None;
        self.split.set_sizing_lead(
            self.nodes,
            node,
            self.authored.axis_sizing(node, self.queries.value(node))[0]
                == Some(AxisSizing::SplitLead),
        );
        let before = self.split.contribution(node, &entry);
        let row = &mut self.nodes[node];
        row.flags.set(LayoutFlags::HIDDEN, hidden);
        let after = self.split.contribution(node, row);
        self.split
            .update_parents(self.nodes, entry.parent, before, after);
        let mut style = Style::from_layout(style, shared_tracks);
        // A query can change gaps or alignment alongside padding. It cannot
        // replace the live percentage border handles or the corrected gutter.
        let live = self.styles.style(entry.style);
        style.border = live.border;
        style.overflow = live.overflow;
        style.scrollbar_width = live.scrollbar_width;
        style.refresh_proofs();
        let row = &mut self.nodes[node];
        row.sync_dependencies(&style);
        units |= self
            .authored
            .project_query_padding(node, self.queries, self.viewport, row);
        let (id, changed) =
            self.styles
                .sync_projection(node, row.style, style, self.split.is_lead(node));
        row.style = id;
        units |= self.relative.get(&node).copied().unwrap_or_default()
            & (UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT);
        if units.is_empty() {
            self.relative.remove(&node);
        } else {
            self.relative.insert(node, units);
        }
        changed
    }

    fn evaluate_container_queries(
        &mut self,
        host: NodeId,
        size: [Option<f32>; 2],
        settled: bool,
    ) -> bool {
        self.queries.evaluate(host, size, settled, self.nodes);
        let mut updates = std::mem::take(&mut self.queries.updates);
        let mut changed = false;
        for update in updates.drain(..) {
            changed = true;
            let node = update.node;
            if update.inner_padding_only {
                // Only inner padding changed. Rebuilding the item would also
                // copy named grid lines and discard live border projections.
                let units = self.authored.project_query_padding(
                    node,
                    self.queries,
                    self.viewport,
                    &mut self.nodes[node],
                );
                if !units.is_empty() {
                    *self.relative.entry(node).or_default() |= units;
                }
            } else {
                self.project_query_style(node);
                for &child in solver_children(self.children, self.flattened, node) {
                    if self.authored.axis_sizing(child, self.queries.value(child)) != [None; 2]
                        && self.project_query_style(child)
                    {
                        self.caches.clear(child, &mut self.nodes[child]);
                    }
                }
            }
            let mut next = Some(node);
            while let Some(current) = next {
                let entry = &mut self.nodes[current];
                self.caches.contained.remove(current);
                self.caches.clear(current, entry);
                next = (current != host).then_some(entry.parent).flatten();
            }
        }
        self.queries.updates = updates;
        changed
    }

    fn parent_supplies(&self, node: NodeId, parent: Option<NodeId>) -> [bool; 2] {
        let Some(parent) = parent else {
            return self.active_axes;
        };
        let style = self.container_style(parent);
        let mut axes = self.active_axes;
        if style.display == TaffyDisplay::Flex && style.flex_wrap != FlexWrap::NoWrap {
            axes[usize::from(super::horizontal(style.flex_direction))] = false;
        }
        if matches!(style.display, TaffyDisplay::Grid | TaffyDisplay::GridLanes)
            && !matches!(
                self.flags[parent].topology,
                Some(ContainerTopology::Frame | ContainerTopology::Stack)
            )
        {
            let lanes = style.display == TaffyDisplay::GridLanes;
            if lanes {
                axes[1 - super::grid::lanes_axis(&style)] = false;
            }
            axes = super::grid::supplied_axes(
                self.authored,
                parent,
                node,
                axes,
                self.active_grid_auto_fit,
                lanes,
            );
        }
        axes
    }

    fn resolve_axis_dimensions(
        &self,
        node: NodeId,
        style: &Style,
        sizing: [Option<AxisSizing>; 2],
        constraints: &BorderBoxConstraints,
        input: &mut LayoutInput,
    ) -> ([AxisSizingProvenance; 2], [bool; 2]) {
        use AxisSizingProvenance::*;
        let parent = self.box_parent(node);
        let parent_axes = self.parent_supplies(node, parent);
        let container = parent.map(|id| self.container_style(id));
        let main = container
            .filter(|s| s.display == TaffyDisplay::Flex)
            .map(|s| usize::from(!super::horizontal(s.flex_direction)));
        let known = [input.known_dimensions.width, input.known_dimensions.height];
        let definite = [
            input.known_dimensions_are_definite.width,
            input.known_dimensions_are_definite.height,
        ];
        let available = [input.available_space.width, input.available_space.height]
            .map(AvailableSpace::into_option);
        let self_align = [
            if main.is_none() {
                style.justify_self
            } else {
                style.align_self
            },
            style.align_self,
        ];
        let stretched = std::array::from_fn(|axis| {
            let Some(container) = container else {
                return false;
            };
            if main == Some(axis) || style.position.is_out_of_flow() {
                return false;
            }
            let margins = if axis == 0 {
                [style.margin.left, style.margin.right]
            } else {
                [style.margin.top, style.margin.bottom]
            };
            let align = self_align[axis].unwrap_or(if main.is_none() && axis == 0 {
                container.justify_items
            } else {
                container.align_items
            });
            matches!(
                align,
                taffy::AlignItems::NORMAL | taffy::AlignItems::STRETCH
            ) && !margins.into_iter().any(LengthData::is_auto)
        });
        let mut sources = std::array::from_fn(|axis| {
            let sizing = sizing[axis];
            let auto = sizing.map_or(style.proofs.auto[axis], |s| s == AxisSizing::Auto);
            let intrinsic = IntrinsicOrProbe { auto };
            let fractional = sizing.is_some_and(AxisSizing::is_fractional);
            let percent = style.axis_uses_percentage(axis);
            if axis == 0 && self.styles.split_width_assigned(node) {
                return ExplicitAuthored;
            }
            if constraints.axes[axis].preferred.is_some()
                && sizing.map_or(!percent || parent_axes[axis], |s| {
                    s.is_extrinsic(parent_axes[axis], |_| percent)
                })
            {
                return ExplicitAuthored;
            }
            if style.position.is_out_of_flow() {
                let edges = if axis == 0 {
                    [style.inset.left, style.inset.right]
                } else {
                    [style.inset.top, style.inset.bottom]
                };
                // Out-of-flow alignment is physical, even in a flex parent.
                // Other alignments use fit-content despite two definite insets.
                let alignment = [style.justify_self, style.align_self][axis]
                    .unwrap_or(taffy::AlignSelf::NORMAL);
                use taffy::style::AlignItemsKeyword::{Normal, Stretch};
                return if auto
                    && matches!(alignment.keyword, Normal | Stretch)
                    && self.active_axes[axis]
                    && known[axis].is_some()
                    && edges.iter().all(|edge| !edge.is_auto())
                {
                    ResolvedAllocation { implicit: false }
                } else {
                    intrinsic
                };
            }
            if main == Some(axis)
                && style.flex_grow > 0.
                && !style.flex_basis.is_auto()
                && known[axis].is_none()
            {
                return PendingFraction;
            }
            // A wrapped line may depend on its contents. Its final explicit
            // stretch still locks layout, without supplying a query extent.
            if input.run_mode == RunMode::PerformLayout
                && main == Some(1 - axis)
                && stretched[axis]
                && self_align[axis] == Some(taffy::AlignSelf::STRETCH)
                && known[axis].is_some()
                && (!parent_axes[axis] || !definite[axis])
            {
                return SettledStretch;
            }
            if !parent_axes[axis] || !(auto || fractional) {
                return intrinsic;
            }
            if container.is_none() {
                if fractional
                    && let Some(px) = constraints.axes[axis].resolve(known[axis], available[axis])
                {
                    if axis == 0 {
                        input.known_dimensions.width = Some(px);
                    } else {
                        input.known_dimensions.height = Some(px);
                    }
                    return ResolvedAllocation { implicit: false };
                }
                return intrinsic;
            }
            // A flex basis or a line measured from descendants is not an allocation.
            // In particular, the solver marks even a content-based width definite.
            if known[axis].is_none() || !definite[axis] {
                return intrinsic;
            }
            if main == Some(axis) {
                return if fractional {
                    ResolvedAllocation { implicit: false }
                } else {
                    intrinsic
                };
            }
            if stretched[axis] {
                ResolvedAllocation {
                    implicit: auto && self_align[axis] != Some(taffy::AlignSelf::STRETCH),
                }
            } else {
                intrinsic
            }
        });
        if let Some(ratio) = self.authored.layout_aspect_ratio(node) {
            // A ratio determines an auto flex basis. Once the parent has distributed
            // free space, preserve its final main size, even after shrink. Only
            // a proven ratio basis makes the assigned auto dimension queryable.
            if input.run_mode == RunMode::PerformLayout
                && let Some(axis) = main
                && !style.position.is_out_of_flow()
                && known[axis].is_some()
                && sources[1 - axis].drives(sources[axis])
            {
                sources[axis] = RatioDerived;
            } else {
                constraints.lock_aspect_ratio(ratio, &mut sources, input);
            }
        }
        (sources, stretched)
    }

    fn hide_branch(&mut self, root: TaffyId) -> LayoutOutput {
        let mut pending = SmallVec::<[TaffyId; 16]>::new();
        pending.push(root);
        while let Some(id) = pending.pop() {
            let node = node_id(id);
            if self.nodes[node].flags.contains(LayoutFlags::EXITING) {
                continue;
            }
            self.nodes[node]
                .flags
                .remove(LayoutFlags::EXTRINSIC_WIDTH | LayoutFlags::EXTRINSIC_HEIGHT);
            self.natural_boxes.remove(node);
            self.cache_clear(id);
            self.set_unrounded_layout(id, &Layout::with_order(0));
            pending.extend(self.children(id).iter().copied().map(taffy_id));
        }
        LayoutOutput::HIDDEN
    }

    fn grid_participant(&self, child: NodeId) -> bool {
        let style = self.outer_style(child);
        style.display != TaffyDisplay::None
            && !self.nodes[child].flags.contains(LayoutFlags::EXITING)
            && !style.position.is_out_of_flow()
    }

    fn intrinsic_repeat_floor(&mut self, id: TaffyId, probe: super::grid::IntrinsicProbe) -> f32 {
        use taffy::style::GridPlacement as Placement;
        use taffy::util::{MaybeMath, MaybeResolve};
        let mut floor = 1.0_f32;
        for index in 0..self.child_count(id) {
            let child = node_id(self.get_child_id(id, index));
            if !self.grid_participant(child) {
                continue;
            }
            let style = self.outer_style(child);
            let placement = if probe.axis == 0 {
                &style.grid_column
            } else {
                &style.grid_row
            };
            let span = match (&placement.start, &placement.end) {
                (Placement::NamedSpan(..) | Placement::NamedLine(..), _)
                | (_, Placement::NamedSpan(..) | Placement::NamedLine(..)) => continue,
                (Placement::Line(start), Placement::Line(end)) => {
                    let (start, end) = (start.as_i16(), end.as_i16());
                    if start.signum() != end.signum() {
                        continue;
                    }
                    start.abs_diff(end).max(1)
                }
                (Placement::Span(n), _) | (_, Placement::Span(n)) => (*n).max(1),
                _ => 1,
            };
            // As in collect_item_groups, percentages on inline margins
            // resolve against zero, block margins use the grid area's width.
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            let margin = if probe.axis == 0 {
                style.margin.left.resolve_or_zero(Some(0.), calc)
                    + style.margin.right.resolve_or_zero(Some(0.), calc)
            } else {
                style.margin.top.resolve_or_zero(probe.area.width, calc)
                    + style.margin.bottom.resolve_or_zero(probe.area.width, calc)
            };
            let ratio = style.aspect_ratio;
            let min = style
                .min_size()
                .maybe_resolve(probe.area, calc)
                .maybe_apply_aspect_ratio(ratio);
            let max = style
                .max_size()
                .maybe_resolve(probe.area, calc)
                .maybe_apply_aspect_ratio(ratio);
            let known = style
                .size()
                .maybe_resolve(probe.area, calc)
                .maybe_apply_aspect_ratio(ratio)
                .maybe_clamp(min, max);
            let extent = if let Some(length) = [known.width, known.height][probe.axis] {
                length
            } else {
                // Keyword sizing and dependent aspect ratios require the solver's
                // full item context. Keep the universal floor for those items.
                if ratio.is_some()
                    || style.size().width.is_sizing_keyword()
                    || style.size().height.is_sizing_keyword()
                {
                    continue;
                }
                let margins = style
                    .margin()
                    .resolve_or_zero(probe.area.width, calc)
                    .sum_axes();
                let out = self.compute_child_layout(
                    taffy_id(child),
                    LayoutInput {
                        run_mode: RunMode::ComputeSize,
                        sizing_mode: SizingMode::InherentSize,
                        axis: if probe.axis == 0 {
                            taffy::RequestedAxis::Horizontal
                        } else {
                            taffy::RequestedAxis::Vertical
                        },
                        known_dimensions: known,
                        known_dimensions_are_definite: Size {
                            width: true,
                            height: true,
                        },
                        parent_size: probe.area,
                        available_space: Size {
                            width: probe.area.width.map_or(AvailableSpace::MinContent, |v| {
                                AvailableSpace::Definite((v - margins.width).max(0.))
                            }),
                            height: probe.area.height.map_or(AvailableSpace::MinContent, |v| {
                                AvailableSpace::Definite((v - margins.height).max(0.))
                            }),
                        },
                        vertical_margins_are_collapsible: taffy::Line::FALSE,
                    },
                );
                [out.size.width, out.size.height][probe.axis]
            };
            if extent.is_finite() {
                floor = floor.max(probe.contribution(extent, margin, span));
            }
        }
        floor
    }

    fn layout_node(
        &mut self,
        id: TaffyId,
        node: NodeId,
        input: LayoutInput,
        locked: [Option<f32>; 2],
    ) -> LayoutOutput {
        #[cfg(test)]
        {
            self.caches.misses += 1;
            self.caches.text_misses += usize::from(matches!(self.kinds[node], NodeKind::Text(_)));
        }
        // A flex/grid parent consults the child style before compute_child_layout.
        // Install handles before that first read, also for fixed-size leaves.
        if !self.layout_calcs.is_empty() {
            for index in 0..self.children(id).len() {
                let child = self.children(id)[index];
                self.project_border_lengths(child);
            }
        }
        let display = self.style(node).display;
        let contents = self.nodes[node].contents;
        if display != TaffyDisplay::None {
            self.pre_resolve_direct_split_lead_children(node);
        }
        let mut result = match (display, self.child_count(id) > 0) {
            (TaffyDisplay::None, _) => self.hide_branch(id),
            (TaffyDisplay::Flex, true) => self.layout_flex(id, node, input),
            (TaffyDisplay::Grid | TaffyDisplay::GridLanes, true) => {
                let style = self.container_style(node);
                let mut children = self
                    .children(id)
                    .iter()
                    .copied()
                    .filter(|&child| self.grid_participant(child));
                self.active_grid_auto_fit = match display {
                    TaffyDisplay::GridLanes => {
                        // Auto-placed items stack indefinitely. Only grid-axis
                        // placements that can add implicit tracks affect supply.
                        let axis = super::grid::lanes_axis(&style);
                        children.all(|child| {
                            let child = self.outer_style(child);
                            let placement = if axis == 0 {
                                &child.grid_column
                            } else {
                                &child.grid_row
                            };
                            *placement == Default::default()
                        })
                    }
                    TaffyDisplay::Grid if self.active_cell.is_none() => {
                        super::grid::auto_placement_fits(&style, children.clone().count())
                            && children.all(|child| {
                                let child = self.outer_style(child);
                                child.grid_column == Default::default()
                                    && child.grid_row == Default::default()
                            })
                    }
                    _ => false,
                };
                let (mut budgets, probe) = if display == TaffyDisplay::GridLanes
                    || self.flags[node].topology == Some(ContainerTopology::Grid)
                {
                    super::grid::repeat_budgets(
                        &self.container_style(node),
                        input,
                        None,
                        |handle, basis| self.resolve_calc_value(handle, basis),
                    )
                } else {
                    ([RepeatBudget::Native; 2], None)
                };
                if let Some(probe) = probe {
                    let floor = self.intrinsic_repeat_floor(id, probe);
                    budgets = super::grid::repeat_budgets(
                        &self.container_style(node),
                        input,
                        Some(floor),
                        |handle, basis| self.resolve_calc_value(handle, basis),
                    )
                    .0;
                }
                let previous = std::mem::replace(&mut self.grid_repeat_budgets, budgets);
                let result = if display == TaffyDisplay::GridLanes {
                    taffy::compute_grid_lanes_layout(self, id, input)
                } else {
                    compute_grid_layout(self, id, input)
                };
                self.grid_repeat_budgets = previous;
                result
            }
            (_, false) if contents => LayoutOutput::HIDDEN,
            _ => {
                let envelope_slot = if input.run_mode == RunMode::PerformLayout
                    && self.native_text
                    && matches!(self.kinds[node], NodeKind::Text(_))
                    && self.reveals_absent(node)
                {
                    self.caches
                        .entries
                        .next_final_slot(self.nodes[node].cache_id)
                } else {
                    0
                };
                self.measure_leaf(node, input, envelope_slot)
            }
        };
        // Conditional padding may overflow the natural box. Isolate its size
        // before out-of-flow positioning and before reveal interpolation.
        if self.work.deferred.is_none() {
            result.size.width = locked[0].unwrap_or(result.size.width);
            result.size.height = locked[1].unwrap_or(result.size.height);
        }
        sanitize_output(&mut result);
        if input.run_mode == RunMode::PerformLayout && self.work.deferred.is_none() {
            compute_oof_layout(self, id, &mut result);
            sanitize_output(&mut result);
        }
        result
    }

    fn measure_leaf(
        &mut self,
        node: NodeId,
        input: LayoutInput,
        envelope_slot: usize,
    ) -> LayoutOutput {
        let (resolved, calcs) = (&*self.styles, self.layout_calcs);
        let style = self.queries.container_style(
            node,
            resolved.solver_style(node, self.nodes[node].style, self.root),
        );
        (self.measure)(
            input,
            super::LeafProbe {
                id: node,
                validating: false,
                envelope_slot,
                flags: self.nodes[node].flags,
                single_lines: &mut self.caches.single_lines,
            },
            &style,
            &|handle, basis| resolved.calc(calcs, handle, basis),
        )
    }

    fn layout_flex(&mut self, id: TaffyId, node: NodeId, mut input: LayoutInput) -> LayoutOutput {
        let style = self.container_style(node);
        let column = !super::horizontal(style.flex_direction);
        let calc = |handle, basis| self.resolve_calc_value(handle, basis);
        if column && input.known_dimensions.width.is_none() {
            // The minimum may widen an auto column beyond the incoming space. Measure
            // wrapped children against that width before calculating the column's height.
            let min = style
                .min_size
                .width
                .maybe_resolve(input.parent_size.width, calc);
            if let (Some(width), Some(min)) = (input.available_space.width.into_option(), min) {
                input.available_space.width = AvailableSpace::Definite(width.max(min));
            }
        }
        let (main, known, available) = if column {
            (
                style.size.height,
                input.known_dimensions.height,
                &mut input.available_space.height,
            )
        } else {
            (
                style.size.width,
                input.known_dimensions.width,
                &mut input.available_space.width,
            )
        };
        if known.is_none()
            && main.is_auto()
            && available.is_definite()
            && style.flex_wrap == FlexWrap::NoWrap
            && self.children(id).iter().any(|&child| {
                let style = self.outer_style(child);
                style.display != TaffyDisplay::None
                    && !style.position.is_out_of_flow()
                    && style.flex_grow > 0.0
                    && style.flex_basis.into_option().is_some()
            })
        {
            // A soft limit does not supply free space to an auto-sized container.
            // The intrinsic algorithm accounts for content contributions above a grow item's basis.
            *available = AvailableSpace::MaxContent;
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.caches.reference_flex {
            return compute_flexbox_layout(self, id, input);
        }
        if let Some(output) = single_line::compute(self, id, input) {
            #[cfg(any(test, feature = "test-support"))]
            {
                self.caches.fast_flex += 1;
            }
            return output;
        }
        compute_flexbox_layout(self, id, input)
    }

    // A parent may pass the interpolated size back as a known dimension.
    // Recover the natural input before resolving ratios and query breakpoints.
    fn prepare_reveal(&self, node: NodeId, input: &mut LayoutInput) {
        let reveal = &self.styles.reveals[node];
        let (_, [width, height], parent_row) = reveal.key;
        let flex_allocation = reveal.flex_allocation;
        if width < 1.0 && flex_allocation != Some(0) {
            input.known_dimensions.width = None;
        }
        if height < 1.0 && flex_allocation != Some(1) {
            input.known_dimensions.height = None;
        }
        if let Some(row) = parent_row.filter(|_| flex_allocation.is_none()) {
            let style = self.style(node);
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            if row && width < 1.0 {
                input.known_dimensions.width = style
                    .flex_basis
                    .maybe_resolve(input.parent_size.width, calc);
            } else if !row && height < 1.0 {
                input.known_dimensions.height = style
                    .flex_basis
                    .maybe_resolve(input.parent_size.height, calc);
            }
        }
        input.sizing_mode = SizingMode::InherentSize;
    }

    fn layout_reveal(
        &mut self,
        id: TaffyId,
        node: NodeId,
        input: LayoutInput,
        locked: [Option<f32>; 2],
    ) -> LayoutOutput {
        let Reveal {
            key,
            start,
            flex_allocation,
            ..
        } = self.styles.reveals[node];
        let run_mode = input.run_mode;
        let (_, mut factors, _) = key;
        if let Some(axis) = flex_allocation
            && run_mode == RunMode::ComputeSize
        {
            factors[axis] = 1.0;
        }
        let [width, height] = factors;
        let previous = self.natural_node.replace(node);
        let mut result = self.layout_node(id, node, input, locked);
        self.natural_node = previous;
        if run_mode == RunMode::PerformLayout && self.work.deferred.is_none() {
            let style = self.queries.container_style(node, self.style(node));
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            let padding = style
                .padding()
                .resolve_or_zero(input.parent_size.width, calc);
            let border = style
                .border()
                .resolve_or_zero(input.parent_size.width, calc);
            let natural = RevealBox {
                size: result.size,
                padding,
                border,
            };
            // Cached children retain natural placements. Publish the clip offset
            // even when no child needed another solve.
            if self.nodes[node].direction.unwrap_or_default().is_rtl() && width < 1.0 {
                for &child in solver_children(self.children, self.flattened, node) {
                    self.nodes[child].queue_post(child, self.changed);
                }
            }
            if self.natural_boxes.get(node) != Some(&natural) {
                self.natural_boxes.insert(node, natural);
                self.nodes[node].queue_post(node, self.changed);
            }
        }
        let extent = |natural: f32, factor, start: Option<f32>| {
            start.map_or(natural * factor, |start| start + (natural - start) * factor)
        };
        result.size.width = extent(result.size.width, width, start[0]);
        result.size.height = extent(result.size.height, height, start[1]);
        result.baselines.first = result
            .baselines
            .first
            .map(|baseline| baseline.min(result.size.height));
        result
    }

    /// Reuses the parent's constraints and placement instead of treating a contained node as
    /// a viewport root. Only its internal geometry and scroll extent can change.
    pub(super) fn compute_contained(&mut self, node: NodeId, parent: ContainedInput) -> bool {
        let id = taffy_id(node);
        self.active_axes = parent.axes;
        self.active_cell = parent.cell;
        self.active_grid_auto_fit = parent.grid_auto_fit;
        let output = self.compute_child_layout(id, parent.input);
        let mut old = self.nodes[node].measured;
        if let Some(&base) = self.nodes.origins.get(node) {
            old.location = base;
        }
        let style = self.outer_style(node);
        let overflow = |layout: Layout| {
            if style.contain.contains_scrollable_overflow()
                || style.overflow.x.is_scroll_container()
                || style.overflow.y.is_scroll_container()
            {
                return [0.0; 4];
            }
            let rect = layout.scrollable_overflow_rect.rect();
            let x = style.overflow.x == Overflow::Visible;
            let y = style.overflow.y == Overflow::Visible;
            [
                if x {
                    (rect.left + layout.border.left).min(0.0)
                } else {
                    0.0
                },
                if x {
                    (rect.right + layout.border.left).max(layout.size.width)
                } else {
                    0.0
                },
                if y {
                    (rect.top + layout.border.top).min(0.0)
                } else {
                    0.0
                },
                if y {
                    (rect.bottom + layout.border.top).max(layout.size.height)
                } else {
                    0.0
                },
            ]
        };
        let layout = Layout {
            scrollable_overflow_rect: output.scrollable_overflow_rect,
            ..old
        };
        let parent_affected = output.size != old.size
            || !output.oof_candidates.is_empty()
            || overflow(old) != overflow(layout);
        self.set_unrounded_layout(id, &layout);
        parent_affected
    }

    fn is_boundary(&self, node: NodeId, input: LayoutInput, axes: [bool; 2]) -> bool {
        if self.split.contains(node) {
            return false;
        }
        let Some(parent) = self.box_parent(node) else {
            return false;
        };
        let style = self.outer_style(node);
        let fixed = style.proofs.fixed;
        // A non-fixed leaf cannot contain descendant edits. Reject it before
        // walking the ancestor chain for forwarded baseline dependencies.
        let leaf = self.children(taffy_id(node)).is_empty();
        if !fixed && leaf {
            return false;
        }
        let parent_style = self.container_style(parent);
        if style.contain == Contain::LAYOUT && fixed {
            // Layout containment suppresses overflow and baselines, not the
            // min-content contribution of an in-flow flex item.
            return flex_minimum_is_independent(style, &parent_style);
        }
        if self.nodes.baseline_dependency(node)
            || self.flags[node].auto_scroll_axes().contains(&true)
            || !self.reveals_absent(node)
            || input.known_dimensions.width.is_none()
            || input.known_dimensions.height.is_none()
        {
            return false;
        }
        if fixed
            && (style.position.is_out_of_flow()
                || self.flags[parent].display() == Display::Flex
                    && style.flex_shrink == 0.0
                    && style.flex_grow == 0.0
                    && style.flex_basis.is_auto())
        {
            return true;
        }
        // A final flex allocation alone is not proof: both the basis and
        // automatic minimum can depend on descendants. Use the same supply
        // proof as container queries and exclude intrinsic minimums.
        if axes != [true; 2] || self.authored.layout_aspect_ratio(node).is_some() || leaf {
            return false;
        }
        let clipped = self.flags[node].clip_axes() == [true; 2];
        match parent_style.display {
            TaffyDisplay::Flex => {
                flex_minimum_is_independent(style, &parent_style)
                    && (clipped || style.flex_basis.into_option().is_some() || fixed)
            }
            TaffyDisplay::Grid => {
                fixed
                    || matches!(
                        self.flags[parent].topology,
                        Some(
                            ContainerTopology::Stack
                                | ContainerTopology::Frame
                                | ContainerTopology::Grid
                        )
                    ) && self.parent_supplies(node, Some(parent)) == [true; 2]
            }
            _ => false,
        }
    }

    fn cache_key(&self, node: NodeId, input: LayoutInput) -> LayoutInput {
        self.nodes[node].cache_input(
            input,
            !self.reveals_absent(node),
            self.native_text
                && matches!(self.kinds[node], NodeKind::Text(_))
                && !self.children.contains_key(node),
        )
    }

    fn reveals_absent(&self, node: NodeId) -> bool {
        self.styles.reveals.is_empty() || !self.styles.reveals.contains_key(node)
    }

    fn compact_box(&self, node: NodeId, input: LayoutInput) -> bool {
        if !matches!(self.kinds[node], NodeKind::Box)
            || self.children.contains_key(node)
            || self.nodes[node].contents
        {
            return false;
        }
        let style = self.style(node);
        matches!(
            style.display,
            TaffyDisplay::Flex | TaffyDisplay::Grid | TaffyDisplay::GridLanes
        ) && (style.proofs.fixed
            || (input.run_mode == RunMode::PerformLayout
                && self.nodes[node].cache_id == NO_SLOT
                && self.reveals_absent(node)
                && !self.caches.fixed.contains_key(node)))
    }
}

pub(super) fn flex_minimum_is_independent(item: &Style, container: &Style) -> bool {
    if container.display != TaffyDisplay::Flex || item.position.is_out_of_flow() {
        return true;
    }
    if item.flex_basis.dimension().is_sizing_keyword() {
        return false;
    }
    let (size, min, overflow) = if super::horizontal(container.flex_direction) {
        (item.size.width, item.min_size.width, item.overflow.x)
    } else {
        (item.size.height, item.min_size.height, item.overflow.y)
    };
    // Flexbox §4.5 caps the content minimum at the specified main size.
    // Even a non-shrinking item can be raised to that minimum if its basis
    // is smaller. Auto basis takes the specified size directly.
    overflow.is_scroll_container()
        || min.into_option().is_some()
        || item.flex_shrink == 0.
            && size.into_option().is_some_and(|preferred| {
                item.flex_basis.is_auto()
                    || item
                        .flex_basis
                        .into_option()
                        .is_some_and(|b| b >= preferred)
            })
}

fn first_item_baseline(first: Option<f32>, height: f32, overflow: Overflow) -> f32 {
    let baseline = first.unwrap_or(height);
    if overflow.is_scroll_container() {
        baseline.min(height).max(0.)
    } else {
        baseline
    }
}

// Flex basis sums each box separately. The final border-box floor instead
// adds the edges first, which can round differently for fractional insets.
fn basis_insets(padding: Edges<f32>, border: Edges<f32>) -> Size<f32> {
    padding.sum_axes() + border.sum_axes()
}

// Single-line subset of the Taffy 0.17 flex algorithm. Keep arithmetic in
// solver order (notably gap sums and fractional flex factors). All admission
// checks precede child probes, so fallback never repeats a measurement.
mod single_line {
    use super::*;
    use horizontal::{Column, Plan};
    use taffy::tree::OofPositioningArea;
    use taffy::{
        AlignContent as Pack, AlignItems as Align, Baselines, FlexDirection, MaybeMath,
        MaybeResolve, Point, RequestedAxis,
    };

    #[derive(Debug)]
    pub(super) struct Item {
        id: TaffyId,
        basis: f32,
        inner: f32,
        grow: f32,
        shrink: f32,
        minimum: f32,
        maximum: Option<f32>,
        main: f32,
        cross: f32,
        margin: f32,
        hypothetical: f32,
        violation: f32,
        frozen: bool,
        definite_height: bool,
        cross_size: Option<f32>,
        bounds: CrossBounds,
        stretch: bool,
    }

    #[derive(Clone, Copy, Debug)]
    struct CrossBounds {
        min: Option<f32>,
        max: Option<f32>,
        floor: f32,
        margin: f32,
    }

    impl Item {
        fn column(&self) -> Column {
            Column {
                id: self.id,
                main: self.main,
                cross: self.cross,
                margin: self.margin,
                definite_height: self.definite_height,
                basis: self.basis,
                grow: self.grow,
                minimum: self.minimum,
                maximum: self.maximum,
                hypothetical: self.hypothetical,
                rigid: self.shrink == 0. || self.inner == 0. || self.basis <= self.minimum,
            }
        }

        fn occupied(&self) -> f32 {
            (if self.frozen { self.main } else { self.basis }) + self.margin
        }
    }

    // Freeze the items violating the active bound and redistribute only the
    // remaining space. A grow/shrink sum below one leaves some space unused.
    fn distribute(items: &mut [Item], space: f32, gaps: f32, total: f32) -> f32 {
        if total == space {
            return 0.;
        }
        let grow = total < space;
        let mut all_frozen = true;
        for i in items.iter_mut() {
            i.frozen = i.grow == 0. && i.shrink == 0.
                || if grow {
                    i.basis > i.main
                } else {
                    i.basis < i.main
                };
            all_frozen &= i.frozen;
        }
        if all_frozen {
            return space - total;
        }
        let initial = space - (gaps + items.iter().map(Item::occupied).sum::<f32>());
        loop {
            let mut live = false;
            let (mut used, mut factor, mut scaled) = (0., 0., 0.);
            for i in items.iter() {
                used += i.occupied();
                if !i.frozen {
                    live = true;
                    factor += if grow { i.grow } else { i.shrink };
                    scaled += i.inner * i.shrink;
                }
            }
            let mut free = space - (gaps + used);
            if !live {
                return free;
            }
            if factor < 1. {
                free = if grow {
                    (initial * factor).min(free)
                } else {
                    (initial * factor).max(free)
                };
            }
            let mut violation = 0.;
            for i in items.iter_mut().filter(|i| !i.frozen) {
                if free.is_normal() && factor > 0. && (grow || scaled > 0.) {
                    let share = if grow {
                        i.grow / factor
                    } else {
                        (i.inner * i.shrink) / scaled
                    };
                    i.main = i.basis + free * share;
                }
                let target = i.main.maybe_clamp(Some(i.minimum), i.maximum).max(0.);
                i.violation = target - i.main;
                i.main = target;
                violation += i.violation;
            }
            for i in items.iter_mut().filter(|i| !i.frozen) {
                i.frozen = if violation > 0. {
                    i.violation > 0.
                } else if violation < 0. {
                    i.violation < 0.
                } else {
                    true
                };
            }
        }
    }

    // Width is the main dimension inside this module. Transpose only at the
    // adapter boundary; child layout inputs and all physical edges stay XY.
    #[derive(Clone, Copy)]
    struct Axis {
        row: bool,
        rtl: bool,
    }
    impl Axis {
        fn size<T: Copy>(self, size: Size<T>) -> Size<T> {
            if self.row {
                size
            } else {
                Size {
                    width: size.height,
                    height: size.width,
                }
            }
        }
        fn edges(self, edges: Edges<f32>) -> Edges<f32> {
            if self.row { edges } else { edges.transpose() }
        }
        fn main(self) -> RequestedAxis {
            if self.row {
                RequestedAxis::Horizontal
            } else {
                RequestedAxis::Vertical
            }
        }
    }

    pub(super) fn supported_align(align: Align) -> bool {
        matches!(
            align,
            Align::START
                | Align::FLEX_START
                | Align::END
                | Align::FLEX_END
                | Align::CENTER
                | Align::STRETCH
                | Align::NORMAL
        )
    }

    // Query hosts are eligible here. Their item style is independent of self
    // padding, and compute_node projects the inner style before line admission.
    fn simple(tree: &Solve<'_>, id: NodeId) -> bool {
        tree.authored.layout_aspect_ratio(id).is_none()
            && !tree.layout_calcs.contains_key(id)
            && tree.reveals_absent(id)
            && !tree.split.contains(id)
    }

    pub(super) fn child_supported(tree: &Solve<'_>, id: NodeId) -> bool {
        tree.outer_style(id).proofs.simple_child && simple(tree, id)
    }

    fn no_calc(_: CalcHandle, _: f32) -> f32 {
        unreachable!("mixed-unit lengths use the full solver")
    }

    struct Line {
        axis: Axis,
        inner: Size<Option<f32>>,
        // Percentage edges resolve before the intrinsic main size is known.
        edge_basis: Option<f32>,
        basis_parent: Size<Option<f32>>,
        available: Size<AvailableSpace>,
        align: Align,
        definite_main: bool,
    }

    impl Line {
        fn align(&self, s: &Style) -> Align {
            match s.align_self.unwrap_or(self.align) {
                Align::NORMAL => Align::STRETCH,
                v => v,
            }
        }

        fn item(&self, tree: &mut Solve<'_>, child: NodeId) -> Item {
            let a = self.axis;
            let id = taffy_id(child);
            let s = tree.outer_style(child);
            let parent = a.size(self.basis_parent);
            let size = a.size(s.size().maybe_resolve(parent, no_calc));
            let min = a.size(s.min_size().maybe_resolve(parent, no_calc));
            let max = a.size(s.max_size().maybe_resolve(parent, no_calc));
            let width = self.edge_basis;
            let (padding, border) = if s.proofs.zero_insets {
                (Edges::ZERO, Edges::ZERO)
            } else {
                (
                    s.padding().resolve_or_zero(width, no_calc),
                    s.border().resolve_or_zero(width, no_calc),
                )
            };
            let margin = if s.proofs.zero_margin {
                Size::ZERO
            } else {
                a.size(s.margin().resolve_or_zero(width, no_calc).sum_axes())
            };
            let floor = a.size((padding + border).sum_axes()).width;
            let pb = a.size(basis_insets(padding, border)).width;
            let stretch = self.align(s) == Align::STRETCH && a.size(s.size).height.is_auto();
            let cross_space = match self.available.height {
                AvailableSpace::Definite(v) => AvailableSpace::Definite(
                    (self.inner.height.unwrap_or(v) - margin.height)
                        .max(0.)
                        .maybe_clamp(min.height, max.height),
                ),
                AvailableSpace::MinContent => min
                    .height
                    .map_or(AvailableSpace::MinContent, AvailableSpace::Definite),
                AvailableSpace::MaxContent => max
                    .height
                    .map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
            };
            let basis = s
                .flex_basis
                .maybe_resolve(self.basis_parent.width, no_calc)
                .or(size.width.filter(|_| s.flex_basis.is_auto()));
            let grow = s.flex_grow;
            let shrink = s.flex_shrink;
            let scroll = s.overflow.map(Overflow::is_scroll_container);
            let scroll_main = if a.row { scroll.x } else { scroll.y };
            let align = self.align(s);
            let row_height = if !a.row
                && basis.is_none()
                && min.width.is_none()
                && max.width.is_none()
                && size.width.is_none()
                && !tree.caches.rows.is_empty()
            {
                size.height
                    .maybe_clamp(min.height, max.height)
                    .and_then(|width| Plan::probe_height(tree, child, width))
            } else {
                None
            };
            let mut probe = |main, cross: AvailableSpace, parent| {
                if let Some(height) = row_height {
                    return height;
                }
                let known = size.height.maybe_clamp(min.height, max.height).or_else(|| {
                    (align == Align::STRETCH)
                        .then(|| cross.into_option())
                        .flatten()
                });
                let output = tree.compute_child_layout(
                    id,
                    LayoutInput {
                        run_mode: RunMode::ComputeSize,
                        sizing_mode: SizingMode::ContentSize,
                        axis: a.main(),
                        known_dimensions: a.size(Size {
                            width: None,
                            height: known,
                        }),
                        known_dimensions_are_definite: Size {
                            width: true,
                            height: true,
                        },
                        parent_size: a.size(parent),
                        available_space: a.size(Size {
                            width: main,
                            height: cross,
                        }),
                        vertical_margins_are_collapsible: taffy::Line::FALSE,
                    },
                );
                a.size(output.size).width
            };
            let parent = Size {
                width: None,
                height: self.inner.height,
            };
            let natural = if self.available.width == AvailableSpace::MinContent {
                AvailableSpace::MinContent
            } else {
                AvailableSpace::MaxContent
            };
            let base = basis
                .unwrap_or_else(|| probe(natural, cross_space, parent))
                .max(pb);
            // The automatic minimum is capped by the specified main size.
            // An inflexible item whose basis already covers that cap cannot
            // be raised by its contents or participate in redistribution.
            // Intrinsic contributions with margins still need the exact clamp
            // after the add/subtract round trip in the flex fraction below.
            let fixed_basis = grow == 0.
                && shrink == 0.
                && (self.inner.width.is_some()
                    || self.available.width.is_definite()
                    || margin.width == 0.)
                && size.width.is_some_and(|preferred| preferred <= base);
            let minimum = min.width.or(scroll_main.then_some(0.)).unwrap_or_else(|| {
                if fixed_basis {
                    return floor;
                }
                probe(AvailableSpace::MinContent, cross_space, parent)
                    .maybe_min(size.width)
                    .maybe_min(max.width)
                    .max(floor)
            });
            let main = base.maybe_clamp(Some(minimum.max(floor)), max.width);
            let mut item = Item {
                id,
                basis: base,
                inner: base - pb,
                grow,
                shrink,
                minimum,
                maximum: max.width,
                main,
                cross: 0.,
                margin: margin.width,
                cross_size: size.height,
                bounds: CrossBounds {
                    min: min.height,
                    max: max.height,
                    floor: a.size((padding + border).sum_axes()).height,
                    margin: margin.height,
                },
                hypothetical: main,
                violation: 0.,
                frozen: false,
                stretch,
                definite_height: if a.row {
                    stretch || size.height.is_some()
                } else {
                    self.definite_main || basis.is_some()
                },
            };
            if self.inner.width.is_none() {
                // Reuse the cross-size slot for the intrinsic main contribution
                // until the line has its main size and can measure cross sizes.
                item.cross = if self.available.width.is_definite() {
                    (base.maybe_max(min.width) + margin.width).max(floor)
                } else {
                    let bound = if a.row {
                        base.maybe_max(size.width)
                    } else {
                        base
                    };
                    let lo = if shrink == 0. {
                        minimum.max(bound)
                    } else {
                        minimum
                    };
                    let hi = if grow == 0. {
                        bound.maybe_min(max.width)
                    } else {
                        max.width.unwrap_or(f32::INFINITY)
                    };
                    let contribution = match size.width {
                        Some(pref) if hi <= lo || hi <= pref => pref.min(hi).max(lo) + margin.width,
                        _ if hi <= lo => lo + margin.width,
                        _ if scroll.x || scroll.y => base + margin.width,
                        pref => {
                            let value = pref.map_or_else(
                                || {
                                    let cross = self
                                        .available
                                        .height
                                        .map_definite_value(|v| {
                                            (self.inner.height.unwrap_or(v) - margin.height).max(0.)
                                        })
                                        .maybe_clamp(min.height, max.height);
                                    probe(self.available.width, cross, self.inner)
                                },
                                |v| v.max(pb),
                            );
                            ((if a.row { value } else { value.max(base) }) + margin.width)
                                .maybe_clamp(min.width, max.width)
                        }
                    };
                    let delta = contribution - margin.width - base;
                    let factor = if delta > 0. {
                        grow.max(1.)
                    } else {
                        shrink.max(1.) * item.inner
                    };
                    let change = if factor == 0. || delta > 0. && grow == 0. {
                        0.
                    } else {
                        factor * (delta / factor)
                    };
                    (base + change).maybe_clamp(Some(minimum), max.width) + margin.width
                };
            }
            item
        }

        fn cross(
            &self,
            tree: &mut Solve<'_>,
            i: &mut Item,
            outer_main: f32,
            known: Option<f32>,
        ) -> f32 {
            let a = self.axis;
            let CrossBounds {
                min,
                max,
                margin,
                floor,
            } = i.bounds;
            if let Some(line) = known
                && i.stretch
            {
                // Percentage constraints resolve again against the final inner size.
                let max = if self.inner.height == self.basis_parent.height {
                    max
                } else {
                    let s = tree.outer_style(node_id(i.id));
                    a.size(s.max_size().maybe_resolve(a.size(self.inner), no_calc))
                        .height
                };
                i.cross = (line - margin).max(0.).maybe_clamp(min, max);
            } else {
                let value = i.cross_size.unwrap_or_else(|| {
                    self.intrinsic_cross(tree, i.column(), outer_main, i.bounds)
                });
                i.cross = value.maybe_clamp(min, max).max(floor);
            }
            i.cross + margin
        }

        fn intrinsic_cross(
            &self,
            tree: &mut Solve<'_>,
            i: Column,
            outer_main: f32,
            bounds: CrossBounds,
        ) -> f32 {
            let a = self.axis;
            let CrossBounds {
                min,
                max,
                margin,
                floor,
            } = bounds;
            let available = self
                .available
                .height
                .map_definite_value(|v| (v - margin).max(0.))
                .maybe_clamp(min, max)
                .maybe_max(floor);
            let output = tree.compute_child_layout(
                i.id,
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    sizing_mode: SizingMode::ContentSize,
                    axis: if a.row {
                        RequestedAxis::Vertical
                    } else {
                        RequestedAxis::Horizontal
                    },
                    known_dimensions: a.size(Size {
                        width: Some(i.main),
                        height: None,
                    }),
                    known_dimensions_are_definite: Size {
                        width: true,
                        height: i.definite_height,
                    },
                    parent_size: a.size(self.inner),
                    available_space: a.size(Size {
                        width: AvailableSpace::Definite((outer_main - i.margin).max(0.)),
                        height: available,
                    }),
                    vertical_margins_are_collapsible: taffy::Line::FALSE,
                },
            );
            a.size(output.size).height
        }
    }

    enum Reuse<'a> {
        None,
        Row(&'a mut horizontal::Placement),
        Header {
            height: f32,
            overflow: Edges<f32>,
            baseline: Option<f32>,
        },
    }

    struct Container {
        line: Line,
        border: Edges<f32>,
        inset: Edges<f32>,
        min: Size<Option<f32>>,
        max: Size<Option<f32>>,
        gap: f32,
        pack: Pack,
        stretch_content: bool,
        scroll: bool,
        suppress: bool,
    }

    impl Container {
        fn solve(
            &mut self,
            tree: &mut Solve<'_>,
            id: TaffyId,
            input: LayoutInput,
            items: &mut Vec<Item>,
            known: Size<Option<f32>>,
        ) -> LayoutOutput {
            let a = self.line.axis;
            let insets = a.size(self.inset.sum_axes());
            let n = tree.children(id).len();
            items.reserve(n);
            for index in 0..n {
                let child = tree.children(id)[index];
                items.push(self.line.item(tree, child));
            }
            let mut gaps = self.gap * (n - 1) as f32;
            let main = known.width.unwrap_or_else(|| {
                let sum = items.iter().map(|i| i.cross).sum::<f32>() + gaps;
                let size = if self.line.available.width.is_definite() {
                    sum
                } else {
                    sum.max(0.)
                };
                let outer = (size + insets.width)
                    .maybe_clamp(self.min.width, self.max.width)
                    .max(insets.width);
                let inner = (outer - insets.width).max(0.);
                self.line.inner.width = Some(inner);
                self.gap = a
                    .size(tree.container_style(node_id(id)).gap)
                    .width
                    .resolve_or_zero(Some(inner), no_calc);
                gaps = self.gap * (n - 1) as f32;
                outer
            });
            if input.run_mode == RunMode::ComputeSize && input.axis == a.main() {
                return LayoutOutput::from_outer_size(a.size(Size {
                    width: main,
                    height: 0.,
                }));
            }
            let specified = known.height.maybe_clamp(self.min.height, self.max.height);
            // With both outer dimensions settled, neither flex distribution
            // nor a child's cross measurement contributes to a size-only probe.
            if input.run_mode == RunMode::ComputeSize
                && let Some(height) = specified
            {
                return LayoutOutput::from_outer_size(a.size(Size {
                    width: main,
                    height: height.max(insets.height),
                }));
            }
            // Preserve the exact decision boundary before distribution overwrites main.
            // Summing padding and border per edge can round differently from the basis.
            let hypothetical = gaps + items.iter().map(|i| i.main + i.margin).sum::<f32>();
            let free = distribute(
                items,
                self.line.inner.width.unwrap_or_default(),
                gaps,
                hypothetical,
            );
            let line = specified.map(|h| (h - insets.height).max(0.));
            let mut largest = 0f32;
            for i in items.iter_mut() {
                largest = largest.max(self.line.cross(tree, i, main, line));
            }
            let cross = line.unwrap_or_else(|| {
                // A max smaller than the insets can produce a negative line.
                // Only align-content: stretch expands it to the inner minimum.
                let cross = largest.maybe_clamp(
                    self.min.height.maybe_sub(insets.height),
                    self.max.height.maybe_sub(insets.height),
                );
                if self.stretch_content {
                    cross.max(0.)
                } else {
                    cross
                }
            });
            let height = known
                .height
                .unwrap_or(cross + insets.height)
                .maybe_clamp(self.min.height, self.max.height)
                .max(insets.height);
            let size = a.size(Size {
                width: main,
                height,
            });
            if input.run_mode == RunMode::ComputeSize {
                return LayoutOutput::from_outer_size(size);
            }
            if line.is_none() {
                for i in items.iter_mut().filter(|i| i.stretch) {
                    self.line.cross(tree, i, main, Some(cross));
                }
            }
            let output = self.place(
                tree,
                items.iter().map(Item::column),
                size,
                free,
                cross,
                Reuse::None,
            );
            if a.row
                && known.width.is_some()
                && self.line.definite_main
                && items.iter().any(|i| i.grow > 0.)
                && items.iter().any(|i| i.grow == 0.)
                && tree.work.deferred.is_none()
                && output.oof_candidates.is_empty()
            {
                Plan::record(
                    tree,
                    node_id(id),
                    items.iter().map(Item::column),
                    size,
                    gaps,
                    hypothetical,
                    output.baselines,
                );
            }
            output
        }

        // The row already measured the leaf at this exact border-box width.
        // Eliminate distribution only when the fixed header and natural body
        // leave exactly zero space to redistribute. The header's block size
        // is independent of width, but its inline size and overflow may change.
        fn place_natural(
            &self,
            tree: &mut Solve<'_>,
            id: TaffyId,
            known: Size<Option<f32>>,
            proof: horizontal::NaturalBody,
        ) -> Option<LayoutOutput> {
            let body_height = proof.height;
            let width = known.width?;
            let height = known.height?;
            let &[header, body] = tree.children(id) else {
                return None;
            };
            let head = tree.outer_style(header);
            let header_height = head.size.height.into_option()?;
            if self.scroll
                || self.inset != Edges::ZERO
                || self.line.axis.row
                || self.min.height.is_some_and(|min| width < min)
                || self.max.height.is_some_and(|max| width > max)
                || !head.size.width.is_auto()
                || !head.min_size.width.is_auto()
                || !head.max_size.width.is_auto()
                || !tree.outer_style(body).proofs.zero_insets
                || header_height + body_height + self.gap != height
            {
                return None;
            }
            let leaf = Column {
                id: taffy_id(body),
                main: body_height,
                cross: width,
                margin: 0.,
                definite_height: self.line.definite_main,
                basis: body_height,
                grow: 0.,
                minimum: body_height,
                maximum: None,
                hypothetical: body_height,
                rigid: true,
            };
            #[cfg(test)]
            {
                tree.caches.placed_columns += 1;
            }
            let size = Size { width, height };
            let head = tree.outer_style(header);
            let prior = tree.nodes[header].measured;
            if proof.fixed_header
                && !self.line.axis.rtl
                && matches!(self.line.align(head), Align::START | Align::FLEX_START)
                && prior.size.width <= width
                && prior.size.height == header_height
                && prior.size.width <= tree.nodes[node_id(id)].measured.size.width
                && prior.location == Point::ZERO
                && !head.contain.contains_scrollable_overflow()
                && let Some(first) = tree
                    .caches
                    .entries
                    .first_baseline(tree.nodes[header].cache_id)
            {
                let start = Reuse::Header {
                    height: header_height,
                    overflow: self.contribution(prior, Point { x: true, y: true }, width),
                    baseline: (!self.suppress).then_some(first),
                };
                return Some(self.place(tree, [leaf].into_iter(), size, 0., width, start));
            }
            let mut head = self.line.item(tree, header);
            self.line.cross(tree, &mut head, height, Some(width));
            Some(self.place(
                tree,
                [head.column(), leaf].into_iter(),
                size,
                0.,
                width,
                Reuse::None,
            ))
        }

        fn place(
            &self,
            tree: &mut Solve<'_>,
            items: impl ExactSizeIterator<Item = Column>,
            size: Size<f32>,
            free: f32,
            cross: f32,
            reuse: Reuse<'_>,
        ) -> LayoutOutput {
            let a = self.line.axis;
            let insets = a.edges(self.inset);
            let reverse_main = a.row && a.rtl;
            let reverse_cross = !a.row && a.rtl;
            let mut cursor = if reverse_main {
                size.width - insets.right
            } else {
                insets.left
            };
            let origin = if reverse_cross {
                size.width - insets.bottom - cross
            } else {
                insets.top
            };
            let mut offset = match self.pack {
                Pack::END | Pack::FLEX_END => free,
                Pack::CENTER => free / 2.,
                _ => 0.,
            };
            let gap = if self.pack == Pack::SPACE_BETWEEN && items.len() > 1 {
                self.gap + free.max(0.) / (items.len() - 1) as f32
            } else {
                self.gap
            };
            let area = size - self.border.sum_axes();
            let mut output = LayoutOutput::from_outer_size(size);
            output.oof_positioning_area = Some(OofPositioningArea {
                size: area,
                offset: Point {
                    x: self.border.left,
                    y: self.border.top,
                },
            });
            let mut overflow = Edges::ZERO;
            let mut first_order = 0;
            let mut reused = match reuse {
                Reuse::None => None,
                Reuse::Row(plan) => Some(plan),
                Reuse::Header {
                    height,
                    overflow: ink,
                    baseline,
                } => {
                    first_order = 1;
                    cursor = height;
                    offset = gap;
                    overflow = ink;
                    output.baselines = Baselines::from_first(baseline);
                    None
                }
            };
            let auto = reused.as_ref().is_some_and(|plan| plan.auto);
            let mut start = 0;
            if let Some(plan) = reused.as_deref()
                && let Some(prefix) = plan.prefix
            {
                start = prefix.len;
                cursor = prefix.cursor;
                overflow = prefix.overflow;
                output.baselines = Baselines::from_first(plan.baseline);
                offset = gap;
            }
            for (order, mut i) in items.enumerate().skip(start) {
                let order = order + first_order;
                if i.grow > 0.
                    && order > 0
                    && !auto
                    && !reverse_main
                    && matches!(self.pack, Pack::START | Pack::FLEX_START | Pack::NORMAL)
                    && let Some(plan) = reused.as_deref_mut()
                    && order == plan.first_flex
                    && plan.prefix.is_none()
                {
                    plan.prefix = Some(horizontal::Prefix {
                        len: order,
                        cursor,
                        overflow,
                    });
                }
                let child = node_id(i.id);
                let s = tree.outer_style(child);
                let axes = s.overflow;
                let propagate = !s.contain.contains_scrollable_overflow()
                    && !axes.x.is_scroll_container()
                    && !axes.y.is_scroll_container();
                let visible = axes.map(|axis| propagate && axis == Overflow::Visible);
                // A clamped flex item in a fixed-height row has the same
                // constraints as a fixed column. Only its origin can change.
                if let Some(plan) = reused.as_deref().filter(|_| {
                    i.grow == 0.
                        || (!auto && i.main == tree.nodes[child].measured.size.width && order != 0)
                }) {
                    let mut layout = tree.nodes[child].measured;
                    let x = if reverse_main {
                        cursor - offset - layout.margin.right - layout.size.width
                    } else {
                        cursor + offset + layout.margin.left
                    };
                    let mut y = layout.location.y;
                    if auto {
                        let remaining =
                            cross - (i.cross + (layout.margin.top + layout.margin.bottom));
                        let shift = match self.line.align(s) {
                            Align::CENTER => remaining / 2.,
                            Align::END | Align::FLEX_END => remaining,
                            _ => 0.,
                        };
                        y = origin + shift + layout.margin.top;
                    }
                    if layout.location != (Point { x, y }) {
                        layout.location = Point { x, y };
                        tree.set_unrounded_layout(i.id, &layout);
                    }
                    if order == 0 {
                        output.baselines = if auto && !self.suppress {
                            Baselines::from_first(plan.baseline.map(|baseline| y + baseline))
                        } else {
                            Baselines::from_first(plan.baseline)
                        };
                    }
                    let advance = offset + i.margin + layout.size.width;
                    if reverse_main {
                        cursor -= advance;
                    } else {
                        cursor += advance;
                    }
                    offset = gap;
                    overflow = overflow.union(self.contribution(layout, visible, area.width));
                    continue;
                }
                let parent = a.size(self.line.inner);
                let width = self.line.edge_basis;
                let padding = s.padding().resolve_or_zero(width, no_calc);
                let border = s.border().resolve_or_zero(width, no_calc);
                let margin = s.margin().resolve_or_zero(width, no_calc);
                let edges = a.edges(margin);
                let align = self.line.align(s);
                // The row plan already settled main sizes. Probe only the intrinsic
                // height of a growing column, with the same constraints as a cold line.
                if auto && i.definite_height {
                    i.cross = (cross - (edges.top + edges.bottom)).max(0.);
                } else if reused.is_some() && !auto && !i.definite_height {
                    let bounds = CrossBounds {
                        min: s.min_size.height.into_option(),
                        max: s.max_size.height.into_option(),
                        floor: (padding + border).sum_axes().height,
                        margin: edges.top + edges.bottom,
                    };
                    i.cross = self
                        .line
                        .intrinsic_cross(tree, i, size.width, bounds)
                        .maybe_clamp(bounds.min, bounds.max)
                        .max(bounds.floor);
                }
                let remaining = cross - (i.cross + (edges.top + edges.bottom));
                let shift = match align {
                    Align::CENTER => remaining / 2.,
                    Align::END | Align::FLEX_END if !reverse_cross => remaining,
                    Align::END | Align::FLEX_END => 0.,
                    _ if reverse_cross => remaining,
                    _ => 0.,
                };
                // Scope the proof to this final request. Cache hits and
                // deferred solves must not leak it to another container.
                let body = reused
                    .as_deref()
                    .and_then(|p| p.body)
                    .filter(|b| usize::from(b.index) == order);
                if let Some(body) = body {
                    tree.work.natural_body = Some((i.id, body));
                }
                let mut result = tree.compute_child_layout(
                    i.id,
                    LayoutInput {
                        run_mode: RunMode::PerformLayout,
                        sizing_mode: SizingMode::ContentSize,
                        axis: RequestedAxis::Both,
                        known_dimensions: a.size(Size {
                            width: Some(i.main),
                            height: Some(i.cross),
                        }),
                        known_dimensions_are_definite: Size {
                            width: true,
                            height: i.definite_height,
                        },
                        parent_size: parent,
                        available_space: (size - margin.sum_axes())
                            .map(|v| AvailableSpace::Definite(v.max(0.))),
                        vertical_margins_are_collapsible: taffy::Line::FALSE,
                    },
                );
                if body.is_some() {
                    tree.work.natural_body = None;
                }
                let main = if reverse_main {
                    cursor - offset - edges.right - result.size.width
                } else {
                    cursor + offset + edges.left
                };
                let cross = origin + shift + edges.top;
                let location = if a.row {
                    Point { x: main, y: cross }
                } else {
                    Point { x: cross, y: main }
                };
                if order == 0 && !self.suppress {
                    let baseline =
                        first_item_baseline(result.baselines.first, result.size.height, axes.y);
                    output.baselines = Baselines::from_first(Some(location.y + baseline));
                }
                let layout = Layout {
                    order: order as u32,
                    size: result.size,
                    scrollable_overflow_rect: result.scrollable_overflow_rect,
                    location,
                    margin,
                    padding,
                    border,
                    scrollbar_size: Size::ZERO,
                };
                tree.set_unrounded_layout(i.id, &layout);
                if !result.oof_candidates.is_empty() {
                    result.oof_candidates.translate(location);
                    output.oof_candidates.append(&mut result.oof_candidates);
                }
                let advance = offset + i.margin + a.size(result.size).width;
                if reverse_main {
                    cursor -= advance;
                } else {
                    cursor += advance;
                }
                offset = gap;
                overflow = overflow.union(self.contribution(layout, visible, area.width));
            }
            let width = area.width.max(0.);
            if a.rtl {
                overflow.right = overflow.right.max(width);
            }
            if self.scroll {
                if a.rtl {
                    overflow.left = overflow
                        .left
                        .min(width - (self.inset.left - self.border.left));
                    overflow.right = width;
                } else {
                    overflow.left = 0.;
                    overflow.right = overflow.right.max(self.inset.right - self.border.right);
                }
                overflow.top = 0.;
                overflow.bottom = overflow.bottom.max(self.inset.bottom - self.border.bottom);
            }
            output.scrollable_overflow_rect = ScrollableOverflow::new(
                overflow,
                Point {
                    x: self.scroll && a.rtl,
                    y: false,
                },
            );
            output
        }

        fn contribution(&self, layout: Layout, visible: Point<bool>, width: f32) -> Edges<f32> {
            let x = layout.location.x - self.border.left;
            let y = layout.location.y - self.border.top;
            let mut rect = Edges {
                left: 0.,
                top: 0.,
                right: layout.size.width,
                bottom: layout.size.height,
            };
            let ink = layout.scrollable_overflow_rect.rect();
            if visible.x {
                rect.left = rect.left.min(ink.left + layout.border.left);
                rect.right = rect.right.max(ink.right + layout.border.left);
            }
            if visible.y {
                rect.top = rect.top.min(ink.top + layout.border.top);
                rect.bottom = rect.bottom.max(ink.bottom + layout.border.top);
            }
            if rect.right <= 0. || rect.bottom <= 0. {
                return Edges::ZERO;
            }
            rect.left += x;
            rect.right += x;
            rect.top += y;
            rect.bottom += y;
            if self.scroll {
                if rect.bottom <= 0.
                    || if self.line.axis.rtl {
                        rect.left >= width
                    } else {
                        rect.right <= 0.
                    }
                {
                    return Edges::ZERO;
                }
                if self.line.axis.rtl {
                    rect.left = rect
                        .left
                        .min(x - (self.inset.left - self.border.left + layout.margin.left).max(0.));
                } else {
                    rect.right = rect.right.max(
                        x + layout.size.width
                            + (self.inset.right - self.border.right + layout.margin.right).max(0.),
                    );
                }
                rect.bottom = rect.bottom.max(
                    y + layout.size.height
                        + (self.inset.bottom - self.border.bottom + layout.margin.bottom).max(0.),
                );
            }
            rect
        }
    }

    pub(super) fn compute(
        tree: &mut Solve<'_>,
        id: TaffyId,
        input: LayoutInput,
    ) -> Option<LayoutOutput> {
        let node = node_id(id);
        let s = tree.container_style(node);
        if !s.proofs.simple_container || !simple(tree, node) {
            return None;
        }
        let axis = Axis {
            row: s.flex_direction == FlexDirection::Row,
            rtl: s.direction.is_rtl(),
        };
        let padding = s
            .padding()
            .resolve_or_zero(input.parent_size.width, no_calc);
        let border = s.border().resolve_or_zero(input.parent_size.width, no_calc);
        let inset = padding + border;
        let min = s.min_size().maybe_resolve(input.parent_size, no_calc);
        let max = s.max_size().maybe_resolve(input.parent_size, no_calc);
        let preferred = if input.sizing_mode == SizingMode::InherentSize {
            s.size()
                .maybe_resolve(input.parent_size, no_calc)
                .maybe_clamp(min, max)
        } else {
            Size::NONE
        };
        let fixed = min.zip_map(max, |lo, hi| lo.filter(|&lo| hi.is_some_and(|hi| hi <= lo)));
        let known = input.known_dimensions.or(fixed
            .or(preferred)
            .maybe_max(padding.sum_axes() + border.sum_axes()));
        let min = axis.size(min);
        let max = axis.size(max);
        if input.run_mode == RunMode::ComputeSize
            && known.width.is_some()
            && (known.height.is_some() || input.axis == RequestedAxis::Horizontal)
        {
            let mut size = axis.size(known);
            size.height = size
                .height
                .maybe_clamp(min.height, max.height)
                .maybe_max(axis.size(inset.sum_axes()).height);
            return Some(LayoutOutput::from_outer_size(
                axis.size(size).unwrap_or(Size::ZERO),
            ));
        }
        let definite = input
            .known_dimensions_are_definite
            .zip_map(input.known_dimensions, |def, v| def || v.is_none());
        let inner = known.maybe_sub(inset.sum_axes());
        let available = known
            .zip_map(input.available_space, |v, space| {
                v.map_or(space, AvailableSpace::Definite)
            })
            .maybe_sub(inset.sum_axes())
            .maybe_max(Size::ZERO);
        let gap = axis
            .size(s.gap)
            .width
            .resolve_or_zero(Some(axis.size(inner).width.unwrap_or(0.)), no_calc);
        let mut container = Container {
            line: Line {
                axis,
                inner: axis.size(inner),
                edge_basis: inner.width,
                basis_parent: axis.size(inner.zip_map(definite, |v, def| v.filter(|_| def))),
                align: s.align_items,
                available: axis.size(available),
                definite_main: axis.size(definite).width && axis.size(known).width.is_some(),
            },
            border,
            inset,
            min,
            max,
            gap,
            pack: s.justify_content,
            stretch_content: matches!(s.align_content, Pack::NORMAL | Pack::STRETCH),
            scroll: s.overflow.x.is_scroll_container() || s.overflow.y.is_scroll_container(),
            suppress: s.contain.suppresses_baseline(),
        };
        if let Some((column, body_height)) = tree.work.natural_body
            && column == id
            && input.run_mode == RunMode::PerformLayout
            && let Some(output) = container.place_natural(tree, id, known, body_height)
        {
            return Some(output);
        }
        if axis.row
            && let Some(mut plan) = tree.caches.rows.get_mut(node).map(std::mem::take)
        {
            if container.line.definite_main
                && let Some((size, free)) =
                    plan.resize(tree, node, input, known, inner, inset.sum_axes().height)
            {
                if input.run_mode == RunMode::ComputeSize {
                    tree.caches.rows.insert(node, plan);
                    return Some(LayoutOutput::from_outer_size(size));
                }
                let cross = plan.line_height(known.height, inset.sum_axes().height);
                #[cfg(test)]
                {
                    tree.caches.resized_rows += 1;
                }
                let output = container.place(
                    tree,
                    plan.columns.iter().copied(),
                    size,
                    free,
                    cross,
                    Reuse::Row(&mut plan.placement),
                );
                if tree.work.deferred.is_some() || !output.oof_candidates.is_empty() {
                    plan.columns.clear();
                }
                tree.caches.rows.insert(node, plan);
                return Some(output);
            }
            // Speculative probes never revoke the published final.
            if input.run_mode == RunMode::PerformLayout {
                plan.columns.clear();
            }
            tree.caches.rows.insert(node, plan);
        }
        if !tree
            .children(id)
            .iter()
            .all(|&child| child_supported(tree, child))
        {
            return None;
        }
        // A recursive child takes the next buffer. On unwind the widest outer
        // line returns to the top, ready for the next viewport change.
        let mut items = tree.caches.flex_lines.pop().unwrap_or_default();
        let result = container.solve(tree, id, input, &mut items, axis.size(known));
        items.clear();
        tree.caches.flex_lines.push(items);
        Some(result)
    }
}

impl TraversePartialTree for Solve<'_> {
    type ChildIter<'a>
        = std::iter::Map<std::iter::Copied<std::slice::Iter<'a, NodeId>>, fn(NodeId) -> TaffyId>
    where
        Self: 'a;

    fn child_ids(&self, id: TaffyId) -> Self::ChildIter<'_> {
        self.children(id).iter().copied().map(taffy_id)
    }

    fn child_count(&self, id: TaffyId) -> usize {
        self.children(id).len()
    }

    fn get_child_id(&self, id: TaffyId, index: usize) -> TaffyId {
        taffy_id(self.children(id)[index])
    }
}

impl LayoutPartialTree for Solve<'_> {
    type CustomIdent = String;
    type CoreContainerStyle<'a>
        = ContainerStyle<'a>
    where
        Self: 'a;

    fn get_core_container_style(&self, id: TaffyId) -> ContainerStyle<'_> {
        self.container_style(node_id(id))
    }

    fn resolve_calc_value(&self, handle: CalcHandle, basis: f32) -> f32 {
        self.styles.calc(self.layout_calcs, handle, basis)
    }

    fn set_unrounded_layout(&mut self, id: TaffyId, layout: &Layout) {
        if self.work.deferred.is_some() {
            return;
        }
        let id = node_id(id);
        if self.nodes[id].contents || self.nodes[id].flags.contains(LayoutFlags::EXITING) {
            return;
        }
        let mut layout = *layout;
        layout.location = layout.location.map(|value| solver_length(value, false));
        // Placement is applied only to the published result. Both cached and clean
        // solves read the same offset without feeding it into Taffy constraints.
        let offsets = &self.authored.sizing.virtual_offsets;
        if !offsets.is_empty()
            && let Some(&offset) = offsets.get(id)
        {
            self.nodes.origins.insert(id, layout.location);
            layout.location = translated(layout.location, offset);
        } else if !self.nodes.origins.is_empty() {
            self.nodes.origins.remove(id);
        }
        layout.size = layout.size.map(|value| solver_length(value, true));
        layout.scrollable_overflow_rect = sanitize_overflow(layout.scrollable_overflow_rect);
        if layout.size != Size::ZERO
            && let Some(&extent) = self.scroll_content_extents.get(id)
        {
            extend_scroll_content(&mut layout, extent, self.flags[id].scroll_axes());
        }
        let axes = self.flags[id].auto_scroll_axes();
        if let Some(changes) = self.gutter_changes.as_deref_mut()
            && axes.contains(&true)
            && !matches!(
                self.scroll_modes.get(id),
                Some(ScrollMode::Always | ScrollMode::Reserve)
            )
        {
            let next = auto_gutters(layout, axes, self.scale_factor);
            let active = gutters(layout);
            let current = std::array::from_fn(|axis| axes[axis] && active[axis]);
            if next != current && layout.size != Size::ZERO {
                changes.insert(id, next);
            } else if !changes.is_empty() {
                changes.remove(&id);
            }
        }
        if let Some(index) = self.query_boxes.iter().position(|(node, _)| *node == id) {
            let (_, query) = self.query_boxes.swap_remove(index);
            layout.padding = query.padding;
            layout.size.width = query.locked[0].unwrap_or(layout.size.width);
            layout.size.height = query.locked[1].unwrap_or(layout.size.height);
        }
        if let Some(natural) = self.natural_boxes.get(id) {
            layout.padding = natural.padding;
            layout.border = natural.border;
        }
        let node = &mut self.nodes[id];
        if node.measured == layout {
            return;
        }
        let old = std::mem::replace(&mut node.measured, layout);
        if node.post == PostState::Clean {
            node.queue_post(id, self.changed);
        }
        if self.flags[id].scrolls() {
            let previous = ScrollGeometry::from(old);
            if previous != ScrollGeometry::from(layout) {
                if let Some(overlay) = &mut self.overlay_scroll_geometry {
                    overlay.entry(id).or_insert(previous);
                } else {
                    node.post = PostState::ScrollChanged;
                    self.a11y_changes.record(id, A11yChange::Transform);
                }
            }
        }
    }

    fn compute_child_layout(&mut self, id: TaffyId, mut input: LayoutInput) -> LayoutOutput {
        if self.work.deferred.is_some() {
            return LayoutOutput::HIDDEN;
        }
        let node = node_id(id);
        #[cfg(test)]
        if let Some(count) = self.caches.watched_probes.get_mut(&node) {
            *count += 1;
        }
        if self.nodes[node].flags.contains(LayoutFlags::EXITING) {
            return LayoutOutput::HIDDEN;
        }
        if input.run_mode == RunMode::PerformHiddenLayout {
            return self.hide_branch(id);
        }
        let depth = self.work.depth;
        sanitize_input(&mut input);
        if depth == 0 {
            return self.solve_segments(self.layout_request(id, input));
        }
        if depth == LAYOUT_SEGMENT_DEPTH {
            let request = self.layout_request(id, input);
            if let Some((_, output)) = self
                .work
                .completed
                .get(&id)
                .and_then(|entries| entries.iter().find(|(key, _)| *key == request))
            {
                return output.clone();
            }
            self.work.deferred = Some(request);
            return LayoutOutput::HIDDEN;
        }
        self.work.depth = depth + 1;
        let output = self.compute_node(id, node, input);
        self.work.depth = depth;
        output
    }
}

impl Solve<'_> {
    // Carry border expressions into the same solver percentage path as padding.
    // Only the affected style changes, and its handles survive parent-only resizes.
    fn project_border_lengths(&mut self, node: NodeId) {
        let Some([uniform, left, right, top, bottom, start, end]) = self
            .layout_calcs
            .get(node)
            .and_then(|t| t.border_lengths(node))
        else {
            return;
        };
        let row = &mut self.nodes[node];
        let direction = row.direction.unwrap_or_default();
        let lengths = |widths: [Option<f32>; 4]| widths.map(|v| v.map(LengthPercentage::length));
        let mut sides = lengths(
            self.authored
                .border_width_overrides(node)
                .copied()
                .unwrap_or_default(),
        );
        for (edge, value) in sides.iter_mut().zip([left, right, top, bottom]) {
            *edge = value.or(*edge);
        }
        let [a, b] = self
            .authored
            .border_inline_widths(node)
            .copied()
            .unwrap_or_default()
            .map(|v| v.map(LengthPercentage::length));
        self.authored
            .border_edge_precedence(node)
            .resolve_overrides(&mut sides, [start.or(a), end.or(b)], direction);
        let previous = self.styles.style(row.style);
        let [left, right, top, bottom] = sides.map(|v| {
            v.or(uniform)
                .unwrap_or_else(|| {
                    LengthPercentage::length(self.authored.visual[node].border_width)
                })
                .into()
        });
        let border = Edges {
            left,
            right,
            top,
            bottom,
        };
        if previous.border != border {
            let mut style = previous.clone();
            style.border = border;
            style.refresh_proofs();
            row.sync_dependencies(&style);
            row.include_padding_dependencies(*self.queries.container_style(node, &style).padding);
            row.style = self
                .styles
                .sync_projection(node, row.style, style, self.split.is_lead(node))
                .0;
        }
    }

    fn compute_node(&mut self, id: TaffyId, node: NodeId, mut input: LayoutInput) -> LayoutOutput {
        #[cfg(test)]
        {
            self.caches.probes += 1;
        }
        if node == self.root && !self.layout_calcs.is_empty() {
            self.project_border_lengths(node);
        }
        let mut on_split_spine = self.split.contains(node);
        let style = self.style(node);
        let visible = style.display != TaffyDisplay::None;
        if visible && self.styles.has_reveal(node) {
            self.prepare_reveal(node, &mut input);
        }
        let sizing = self.authored.axis_sizing(node, self.queries.value(node));
        let calc = |handle, basis| self.resolve_calc_value(handle, basis);
        let mut constraints = BorderBoxConstraints::resolve(style, input, calc);
        let query_host = visible && self.queries.is_host(node);
        let (sources, stretched) =
            self.resolve_axis_dimensions(node, style, sizing, &constraints, &mut input);
        let axes = sources.map(AxisSizingProvenance::supplies);
        let settled = input.run_mode == RunMode::PerformLayout;
        if settled {
            if let Some(uniform) = self
                .layout_calcs
                .get(node)
                .and_then(|t| t.border_lengths(node))
                .and_then(|edges| edges[0])
            {
                self.nodes[node].uniform_border = uniform
                    .resolve_or_zero(input.parent_size.width, |handle, basis| {
                        self.resolve_calc_value(handle, basis)
                    })
                    .max(0.0);
            }
            let has_box = visible && !self.nodes[node].contents;
            let flags = &mut self.nodes[node].flags;
            flags.set(LayoutFlags::EXTRINSIC_WIDTH, has_box && axes[0]);
            flags.set(LayoutFlags::EXTRINSIC_HEIGHT, has_box && axes[1]);
        }
        let mut locked = [None; 2];
        if query_host {
            let known = [input.known_dimensions.width, input.known_dimensions.height];
            let available = [input.available_space.width, input.available_space.height]
                .map(AvailableSpace::into_option);
            let size = std::array::from_fn(|axis| {
                axes[axis]
                    .then(|| constraints.axes[axis].resolve(known[axis], available[axis]))
                    .flatten()
            });
            // Self queries arrange children inside these same dimensions on every probe.
            [input.known_dimensions.width, input.known_dimensions.height] =
                std::array::from_fn(|axis| size[axis].or(known[axis]));
            input.known_dimensions_are_definite.width |= size[0].is_some();
            input.known_dimensions_are_definite.height |= size[1].is_some();
            if self.evaluate_container_queries(node, size, settled) {
                let calc = |handle, basis| self.resolve_calc_value(handle, basis);
                constraints = BorderBoxConstraints::resolve(self.style(node), input, calc);
                on_split_spine = self.split.contains(node);
            }
            if self.queries.has_self_padding(node) {
                locked = size;
            }
        }
        let style = self.style(node);
        let calc = |handle, basis| self.resolve_calc_value(handle, basis);
        let padding = || {
            self.queries
                .container_style(node, style)
                .padding()
                .resolve_or_zero(input.parent_size.width, calc)
        };
        let query_padding = (settled && query_host).then(padding);
        let cell = matches!(
            self.flags[node].topology,
            Some(ContainerTopology::Stack | ContainerTopology::Frame)
        )
        .then(|| {
            std::array::from_fn(|axis| {
                let dimension = [style.size.width, style.size.height][axis];
                let capped =
                    stretched[axis] || sizing[axis].is_none() && dimension.uses_percentage();
                sizing[axis]
                    .unwrap_or(AxisSizing::Auto)
                    .cell_track(axes[axis], capped)
            })
        });
        let frame = if on_split_spine && visible && !self.nodes[node].contents {
            if let Some(config) = self.split.scope(node) {
                let allow_available = self.box_parent(node).is_none_or(|parent| {
                    let parent = self.style(parent);
                    parent.display != TaffyDisplay::Flex
                        || !super::horizontal(parent.flex_direction)
                        || !(style.flex_grow > 0.0 && !style.flex_basis.is_auto())
                });
                SplitFrame::enter(
                    config,
                    style,
                    constraints.axes[0],
                    query_padding.unwrap_or_else(padding),
                    &mut input,
                    allow_available,
                )
            } else {
                self.active_split_frame.map(|active| {
                    active.descend(style, query_padding.unwrap_or_else(padding), calc)
                })
            }
        } else if visible && self.nodes[node].contents {
            self.active_split_frame
        } else {
            None
        };
        input.available_space.width =
            constraints.axes[0].clamp_available(input.available_space.width);
        input.available_space.height =
            constraints.axes[1].clamp_available(input.available_space.height);
        // A different speculative split can have changed a lead's projected width, even
        // when this probe's original solver inputs still have a cached result.
        if on_split_spine {
            self.split.sync_cache(node, frame, || {
                self.caches.clear(node, &mut self.nodes[node]);
            });
        }
        if input.run_mode == RunMode::PerformLayout && self.nodes[node].parent.is_some() {
            if self.is_boundary(node, input, axes) {
                self.caches
                    .contained
                    .insert(node, self.contained_input(input));
            } else if !self.caches.contained.is_empty() {
                self.caches.contained.remove(node);
            }
        }
        let previous_axes = std::mem::replace(&mut self.active_axes, axes);
        let previous_cell = std::mem::replace(&mut self.active_cell, cell);
        let output = compute_cached_layout(self, id, input, |tree, id, input| {
            let previous = std::mem::replace(&mut tree.active_split_frame, frame);
            let previous_grid_auto_fit = std::mem::take(&mut tree.active_grid_auto_fit);
            let output = if tree.styles.reveals.contains_key(node) && visible {
                tree.layout_reveal(id, node, input, locked)
            } else {
                if !tree.natural_boxes.is_empty()
                    && input.run_mode != RunMode::ComputeSize
                    && tree.natural_boxes.remove(node).is_some()
                {
                    tree.nodes[node].queue_post(node, tree.changed);
                    for &child in solver_children(tree.children, tree.flattened, node) {
                        tree.nodes[child].queue_post(child, tree.changed);
                    }
                }
                tree.layout_node(id, node, input, locked)
            };
            tree.active_split_frame = previous;
            tree.active_grid_auto_fit = previous_grid_auto_fit;
            output
        });
        self.active_axes = previous_axes;
        self.active_cell = previous_cell;
        if let Some(padding) = query_padding
            && self.work.deferred.is_none()
        {
            // Parent placement must publish the interpolated size on cache hits too.
            let query = QueryBox {
                padding,
                locked: [
                    locked[0].map(|_| output.size.width),
                    locked[1].map(|_| output.size.height),
                ],
            };
            if let Some((_, slot)) = self.query_boxes.iter_mut().find(|(id, _)| *id == node) {
                *slot = query;
            } else {
                self.query_boxes.push((node, query));
            }
        }
        output
    }
}

impl CacheTree for Solve<'_> {
    fn cache_get(&self, id: TaffyId, input: &LayoutInput) -> Option<LayoutOutput> {
        let node = node_id(id);
        let entry = &self.nodes[node];
        let input = self.cache_key(node, *input);
        let supply = SupplyKey::new(self.active_axes, self.active_cell);
        if entry.cache_id != NO_SLOT {
            return self.caches.entries.find(entry.cache_id, input, supply);
        }
        self.caches.get_fixed(node, input, supply)
    }

    fn cache_store(&mut self, id: TaffyId, input: &LayoutInput, output: LayoutOutput) {
        if self.work.deferred.is_some() {
            return;
        }
        let node = node_id(id);
        let supply = SupplyKey::new(self.active_axes, self.active_cell);
        let compact =
            self.compact_box(node, *input) && super::cache::compact_box_output(*input, &output);
        let leaf = self.child_count(id) == 0 && !self.nodes[node].contents;
        let can_replay_final = leaf && self.reveals_absent(node);
        let input = self.cache_key(node, *input);
        let replay_compact = compact && !self.style(node).proofs.fixed;
        let entry = &mut self.nodes[node];
        if compact {
            entry.flags.set(LayoutFlags::LEAF_PROBES, replay_compact);
            self.caches.entries.clear(&mut entry.cache_id);
            self.caches.store_fixed(node, input, &output, supply);
        } else {
            // A second distinct constraint promotes a single-probe box to the
            // ordinary replay clock. Preserve its first final for A/B resizes.
            if can_replay_final
                && entry.cache_id == NO_SLOT
                && let Some(keys) = self.caches.fixed.get(node)
                && let Some(first) = self.caches.results.get(keys.0[1])
            {
                let prior = LayoutOutput::from_sizes(first.size, first.overflow);
                self.caches.entries.store(
                    &mut entry.cache_id,
                    first.input,
                    &prior,
                    true,
                    first.supply,
                );
            }
            self.caches.remove_fixed(node);
            entry.flags.set(LayoutFlags::LEAF_PROBES, leaf);
            if self.caches.entries.store(
                &mut entry.cache_id,
                input,
                &output,
                can_replay_final,
                supply,
            ) {
                entry.flags.insert(LayoutFlags::PROBES_DISCARDED);
            }
        }
    }

    fn cache_clear(&mut self, id: TaffyId) {
        let node = node_id(id);
        self.caches.clear_hidden(node, &mut self.nodes[node]);
    }
}

impl LayoutContainingBlock for Solve<'_> {
    type OofItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_oof_item_style(&self, id: TaffyId) -> &Style {
        self.outer_style(node_id(id))
    }

    // Layout uses logical pixels. Taffy's separate rounding walk is not scheduled.
    fn clear_hoisted_children(&mut self, _: TaffyId) {}
    fn add_hoisted_children(&mut self, _: TaffyId, _: &[TaffyId]) {}

    fn get_detailed_layout_info(&self, id: TaffyId) -> &DetailedLayoutInfo {
        self.caches
            .details
            .get(node_id(id))
            .unwrap_or(&DetailedLayoutInfo::None)
    }
}

impl LayoutFlexboxContainer for Solve<'_> {
    type FlexboxContainerStyle<'a>
        = ContainerStyle<'a>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, id: TaffyId) -> ContainerStyle<'_> {
        self.container_style(node_id(id))
    }

    fn get_flexbox_child_style(&self, id: TaffyId) -> &Style {
        self.outer_style(node_id(id))
    }
}

impl LayoutGridContainer for Solve<'_> {
    type GridContainerStyle<'a>
        = GridStyleRef<'a>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, id: TaffyId) -> GridStyleRef<'_> {
        GridStyleRef {
            style: self.container_style(node_id(id)),
            cell: self.active_cell,
            budgets: self.grid_repeat_budgets,
            tracks_counted: std::cell::Cell::new(false),
        }
    }

    fn get_grid_child_style(&self, id: TaffyId) -> &Style {
        self.outer_style(node_id(id))
    }

    fn set_detailed_grid_lanes_info(&mut self, id: TaffyId, info: taffy::DetailedGridLanesInfo) {
        if self.work.deferred.is_none() {
            self.caches
                .details
                .insert(node_id(id), DetailedLayoutInfo::GridLanes(Box::new(info)));
        }
    }

    fn set_detailed_grid_info(&mut self, id: TaffyId, info: DetailedGridInfo) {
        if self.work.deferred.is_none() {
            self.caches
                .details
                .insert(node_id(id), DetailedLayoutInfo::Grid(Box::new(info)));
        }
    }
}

pub(super) fn has_enclosing_solve(
    nodes: &LayoutNodes,
    id: NodeId,
    candidates: &rustc_hash::FxHashSet<NodeId>,
) -> bool {
    successors(nodes[id].parent, |&parent| nodes[parent].parent)
        .any(|parent| candidates.contains(&parent))
}

#[cfg(test)]
mod reveal_tests {
    use crate::{
        HitMode, NodeKind, NodeStyle, UiTree,
        layout::{Direction, LayoutPass, Length, ViewportMetrics},
    };

    #[test]
    fn rtl_width_reveal_shifts_text_without_changing_shaping_width() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let label = tree
            .spawn_child(
                root,
                NodeKind::Text("Project settings".into()),
                NodeStyle {
                    width: Length::Px(240.0),
                    height: Length::Px(32.0),
                    reveal_width: Some(0.0),
                    ..Default::default()
                },
            )
            .unwrap();
        tree.set_reveal_start_extent(label, 0, Some(48.0));
        for direction in [Direction::Rtl, Direction::Ltr] {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([320., 32.])).with_direction(direction),
            );
            let outer = tree.bounds(label).unwrap();
            let text = tree.text_content_bounds_in(label, outer);
            assert_eq!(outer.width, 48.0);
            assert_eq!(text.width, 240.0);
            assert_eq!(
                text.x,
                outer.x + if direction.is_rtl() { -192.0 } else { 0.0 }
            );
        }
    }

    #[test]
    fn rtl_width_reveal_keeps_start_child_under_pointer() {
        let mut tree = UiTree::new();
        let sized = |width| NodeStyle {
            width: Length::Px(width),
            height: Length::Px(32.0),
            ..Default::default()
        };
        let root = tree.spawn(NodeKind::Box, sized(320.0));
        let panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle {
                    reveal_width: Some(0.0),
                    ..sized(240.0)
                },
            )
            .unwrap();
        let icon = tree.spawn_child(panel, NodeKind::Box, sized(16.0)).unwrap();
        tree.set_hit_mode(icon, HitMode::Bounds).unwrap();
        for width in [240., 48., 96., 48.] {
            tree.set_reveal_start_extent(panel, 0, Some(width));
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([320., 32.])).with_direction(Direction::Rtl),
            );
            let clip = tree.bounds(panel).unwrap();
            let bounds = tree.bounds(icon).unwrap();
            assert_eq!(clip.width, width);
            assert_eq!(bounds.x, clip.x + width - 16.);
            assert_eq!(tree.paint_bounds(icon), Some(bounds));
            assert_eq!(tree.hit_test(root, [bounds.x + 8., 16.]), Some(icon));
        }
    }
}

#[cfg(test)]
impl crate::UiTree {
    pub(crate) fn take_resized_rows(&mut self) -> usize {
        std::mem::take(&mut self.layout.caches.resized_rows)
    }

    pub(crate) fn watch_layout_probes(&mut self, id: NodeId) {
        self.layout.caches.watched_probes.insert(id, 0);
    }

    pub(crate) fn assert_no_watched_probes(&self) {
        for (node, &count) in &self.layout.caches.watched_probes {
            assert_eq!(count, 0, "unexpected layout probe for {node:?}");
        }
    }
}

#[cfg(test)]
mod flex_parity {
    mod messages;

    use crate::{
        NodeKind, NodeStyle, UiTree,
        layout::{
            AlignContent, AlignItems, Direction, EdgeInsets, FlexDirection, JustifyContent,
            LayoutPass, Length, Overflow, RootSizing, ViewportMetrics,
        },
        text::TextLayoutCache,
    };

    fn resize_oracle(
        build: impl Fn() -> (UiTree, crate::NodeId),
        viewports: impl IntoIterator<Item = [f32; 2]>,
        mut check: impl FnMut(&UiTree, crate::NodeId, &TextLayoutCache, [f32; 2]),
    ) {
        let (mut tree, row) = build();
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(font_test_data::AHEM);
        for (step, viewport) in viewports.into_iter().enumerate() {
            let metrics = ViewportMetrics::new(viewport);
            tree.layout(LayoutPass::new(metrics).with_text(&mut text, 1.));
            let (mut oracle, _) = build();
            oracle.layout.caches.reference_flex = true;
            let mut cold = TextLayoutCache::with_budget(0);
            cold.register_font_bytes(font_test_data::AHEM);
            oracle.layout(LayoutPass::new(metrics).with_text(&mut cold, 1.));
            for id in tree.node_ids() {
                let baseline = |t: &UiTree| {
                    t.layout
                        .caches
                        .entries
                        .final_baseline(t.layout.nodes[id].cache_id)
                };
                assert_eq!(
                    layout_bits(tree.layout.nodes[id].measured),
                    layout_bits(oracle.layout.nodes[id].measured),
                    "{viewport:?} {id:?}"
                );
                assert_eq!(baseline(&tree), baseline(&oracle), "{viewport:?} {id:?}");
            }
            assert_eq!(
                tree.take_resized_rows(),
                usize::from(step != 0),
                "{viewport:?} {:?}",
                tree.layout.caches.rows.get(row)
            );
            check(&tree, row, &text, viewport);
            tree.clear_dirty();
        }
    }

    fn auto_row(stretched: bool, fixed_height: f32) -> (UiTree, crate::NodeId) {
        use crate::layout::AxisSizing;
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.flex_direction = if stretched {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                };
                s.align_items = AlignItems::STRETCH;
            }),
        );
        let row = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.flex_direction = FlexDirection::Row;
                    s.flex_shrink = 0.;
                    s.align_items = AlignItems::START;
                    if stretched {
                        s.padding = EdgeInsets::all(Length::Px(4.));
                        s.border_width = 2.;
                    }
                }),
            )
            .unwrap();
        tree.spawn_child(
            row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.w = Some(AxisSizing::Length(Length::Px(16.)));
                s.height = Length::Px(fixed_height);
                s.overflow_y = Overflow::Hidden;
                s.flex_direction = FlexDirection::Column;
            }),
        )
        .unwrap();
        tree.spawn_child(
            row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.w = Some(AxisSizing::Fr(1.));
                s.flex_direction = FlexDirection::Column;
            }),
        )
        .unwrap();
        if !stretched {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.height = Length::Px(1.)),
            )
            .unwrap();
        }
        (tree, row)
    }

    #[test]
    fn natural_column_clamps_the_sum_before_cross_alignment() {
        for align in [AlignItems::END, AlignItems::CENTER] {
            resize_oracle(
                || {
                    let (mut tree, row) = auto_row(false, 36.);
                    let avatar = tree.children(row)[0];
                    let column = tree.children(row)[1];
                    for id in [avatar, column] {
                        tree.node_mut(id)
                            .unwrap()
                            .edit_style(|s| s.align_self = Some(align))
                            .unwrap();
                    }
                    tree.node_mut(column)
                        .unwrap()
                        .edit_style(|s| s.gap = Length::Px(6e11))
                        .unwrap();
                    tree.spawn_child(
                        column,
                        NodeKind::Box,
                        NodeStyle::default().with(|s| s.height = Length::Px(6e11)),
                    )
                    .unwrap();
                    tree.spawn_child(
                        column,
                        NodeKind::Text("wrapped text".into()),
                        NodeStyle::default().with(|s| s.width = Length::Percent(100.)),
                    )
                    .unwrap();
                    (tree, row)
                },
                [640., 641., 1200., 640.].map(|width| [width, 800.]),
                |tree, row, _, _| assert_eq!(tree.layout.nodes[row].measured.size.height, 1e12),
            );
        }
    }

    #[test]
    fn stretched_auto_row_preserves_outer_inset_floor() {
        for height in [8., 12., 24.] {
            resize_oracle(
                || {
                    let (mut tree, row) = auto_row(true, 4.);
                    let column = tree.children(row)[1];
                    tree.spawn_child(column, NodeKind::Text("abc".into()), NodeStyle::default())
                        .unwrap();
                    (tree, row)
                },
                (160..180)
                    .chain((160..179).rev())
                    .map(|w| [w as f32, height]),
                |tree, row, _, _| {
                    assert_eq!(tree.layout.nodes[row].measured.size.height, height.max(12.));
                },
            );
        }
    }

    #[test]
    fn hidden_first_item_clamps_both_baseline_extremes() {
        for negative in [false, true] {
            resize_oracle(
                || {
                    let (mut tree, row) = auto_row(false, 10.);
                    let fixed = tree.children(row)[0];
                    let column = tree.children(row)[1];
                    tree.node_mut(fixed)
                        .unwrap()
                        .edit_style(|s| {
                            if negative {
                                s.justify_content = JustifyContent::END;
                            }
                        })
                        .unwrap();
                    let inner = tree
                        .spawn_child(
                            fixed,
                            NodeKind::Box,
                            NodeStyle::default().with(|s| {
                                s.height = Length::Px(80.);
                                s.flex_shrink = 0.;
                            }),
                        )
                        .unwrap();
                    if negative {
                        tree.spawn_child(
                            inner,
                            NodeKind::Box,
                            NodeStyle::default().with(|s| s.height = Length::Px(1.)),
                        )
                        .unwrap();
                    }
                    tree.spawn_child(column, NodeKind::Text("abc".into()), NodeStyle::default())
                        .unwrap();
                    (tree, row)
                },
                (160..164).map(|w| [w as f32, 200.]),
                |tree, row, _, _| {
                    let first = tree.children(row)[0];
                    let baseline = tree
                        .layout
                        .caches
                        .entries
                        .first_baseline(tree.layout.nodes[first].cache_id)
                        .unwrap();
                    assert!(
                        if negative {
                            baseline < 0.
                        } else {
                            baseline > 10.
                        },
                        "{baseline}"
                    );
                },
            );
        }
    }

    #[test]
    fn nested_text_basis_rounds_padding_and_border_separately() {
        use crate::text::{LineHeight, TextStyle};
        resize_oracle(
            || {
                let (mut tree, row) = auto_row(false, 0.);
                let column = tree.children(row)[1];
                let body = tree
                    .spawn_child(
                        column,
                        NodeKind::Text("x".into()),
                        NodeStyle::default().with(|s| {
                            s.padding.top = Length::Px(1.1);
                            s.padding.bottom = Length::Px(1.2);
                            s.border_width = 0.1;
                        }),
                    )
                    .unwrap();
                tree.set_text_style(
                    body,
                    Some(TextStyle::default().with(|s| s.line_height = LineHeight::Absolute(0.))),
                )
                .unwrap();
                (tree, row)
            },
            (160..164).map(|w| [w as f32, 200.]),
            |tree, row, _, _| {
                let height = (1.1f32 + 1.2) + (0.1 + 0.1);
                assert_eq!(
                    tree.layout.nodes[row].measured.size.height.to_bits(),
                    height.to_bits()
                );
                let sibling = tree.children(tree.layout.nodes[row].parent.unwrap())[1];
                assert_eq!(
                    tree.layout.nodes[sibling].measured.location.y.to_bits(),
                    height.to_bits()
                );
            },
        );
    }

    #[test]
    fn retained_breaks_match_uncached_flex_at_adjacent_widths() {
        use crate::text::{TextStyle, WordBreak};
        let widths = (8..=16)
            .flat_map(|n| {
                let exact = 16. + n as f32 * 10. - 0.001;
                [exact.next_down(), exact, exact.next_up()]
            })
            .collect::<Vec<_>>();
        resize_oracle(
            || {
                let (mut tree, row) = auto_row(false, 1.);
                let column = tree.children(row)[1];
                let body = tree
                    .spawn_child(
                        column,
                        NodeKind::Text("x".repeat(160).into()),
                        NodeStyle::default(),
                    )
                    .unwrap();
                tree.set_text_style(
                    body,
                    Some(TextStyle::default().with(|s| {
                        s.font_family = "Ahem".into();
                        s.font_size = Length::Px(10.);
                        s.word_break = WordBreak::BreakAll;
                    })),
                )
                .unwrap();
                (tree, row)
            },
            widths
                .iter()
                .chain(widths.iter().rev().skip(1))
                .map(|&w| [w, 800.]),
            |tree, row, text, _| {
                let body = tree.children(tree.children(row)[1])[0];
                assert!(text.has_break_units((tree.id(), body)));
            },
        );
    }

    #[test]
    fn retained_rows_match_taffy_through_continuous_resize() {
        use crate::layout::AxisSizing;
        use crate::text::{TextDirection, TextStyle};
        for auto in [false, true] {
            for direction in [Direction::Ltr, Direction::Rtl] {
                for align in [
                    AlignItems::START,
                    AlignItems::END,
                    AlignItems::CENTER,
                    AlignItems::STRETCH,
                ] {
                    let build = || {
                        let mut tree = UiTree::new();
                        let root = tree.spawn(
                            NodeKind::Box,
                            NodeStyle::default().with(|s| {
                                s.width = Length::Percent(100.);
                                s.height = Length::Percent(100.);
                                s.flex_direction = FlexDirection::Column;
                                s.overflow_y = Overflow::Scroll;
                            }),
                        );
                        let row = tree
                            .spawn_child(
                                root,
                                NodeKind::Box,
                                NodeStyle::default().with(|s| {
                                    s.width = Length::Percent(100.);
                                    if !auto {
                                        s.height = Length::Px(52.);
                                    }
                                    s.flex_direction = FlexDirection::Row;
                                    s.flex_shrink = 0.;
                                    s.align_items = align;
                                    s.padding =
                                        EdgeInsets::all(Length::Px(if auto { 4. } else { 0. }));
                                }),
                            )
                            .unwrap();
                        let widths: &[f32] = if auto {
                            &[36., 0.]
                        } else {
                            &[116., 300., 160., 0., 120.]
                        };
                        for &w in widths {
                            let cell = tree
                                .spawn_child(
                                    row,
                                    NodeKind::Box,
                                    NodeStyle::default().with(|s| {
                                        s.w = Some(if w == 0. {
                                            AxisSizing::Fr(1.)
                                        } else {
                                            AxisSizing::Length(Length::Px(w))
                                        });
                                        if w > 0. {
                                            s.height = Length::Px(36.);
                                        }
                                        s.flex_direction = FlexDirection::Column;
                                    }),
                                )
                                .unwrap();
                            if auto && w == 0. {
                                tree.spawn_child(
                                    cell,
                                    NodeKind::Box,
                                    NodeStyle::default().with(|s| s.height = Length::Px(20.)),
                                )
                                .unwrap();
                                let message = "The road winds across a quiet valley before reaching a small town beside the river. ".repeat(2);
                                let body = tree
                                    .spawn_child(
                                        cell,
                                        NodeKind::Text(message.as_str().into()),
                                        NodeStyle::default(),
                                    )
                                    .unwrap();
                                tree.set_text_style(
                                    body,
                                    Some(TextStyle::default().with(|s| {
                                        s.font_size = Length::Px(11.);
                                        s.direction = TextDirection::Ltr;
                                    })),
                                )
                                .unwrap();
                            }
                        }
                        tree.spawn_child(
                            root,
                            NodeKind::Box,
                            NodeStyle::default().with(|s| s.height = Length::Px(12.)),
                        )
                        .unwrap();
                        let mut text = TextLayoutCache::new();
                        text.register_font_bytes(ttf_noto_sans::REGULAR);
                        (tree, text, row)
                    };
                    let (mut tree, mut text, row) = build();
                    let (mut oracle, mut cold, _) = build();
                    oracle.layout.caches.reference_flex = true;
                    let ids = tree.node_ids().collect::<Vec<_>>();
                    let (lo, hi) = if auto { (640, 1200) } else { (320, 1400) };
                    let layout = |tree: &mut UiTree, text: &mut TextLayoutCache, w| {
                        tree.layout(
                            LayoutPass::new(ViewportMetrics::new([w as f32, 50.]))
                                .with_direction(direction)
                                .with_text(text, 1.),
                        );
                        tree.clear_dirty();
                    };
                    for w in (hi + 1..=hi + 12).chain(lo - 12..lo) {
                        layout(&mut tree, &mut text, w);
                    }
                    tree.take_resized_rows();
                    let avatar = tree.children(row)[0];
                    let content = tree.children(row)[1];
                    tree.watch_layout_probes(avatar);
                    if auto {
                        tree.watch_layout_probes(content);
                    }
                    let mut heights = [false; 2];
                    for w in (lo..=hi).chain((lo..hi).rev()) {
                        let alloc = allocation_counter::measure(|| layout(&mut tree, &mut text, w));
                        assert_eq!(
                            tree.take_resized_rows(),
                            1,
                            "{auto} {direction:?} {align:?} {w} {:?}",
                            tree.layout.caches.rows.get(row)
                        );
                        assert_eq!(alloc.bytes_total, 0, "{auto} {direction:?} {align:?} {w}");
                        assert_eq!(tree.layout.caches.watched_probes[&avatar], 0);
                        if auto {
                            assert_eq!(
                                std::mem::take(
                                    tree.layout.caches.watched_probes.get_mut(&content).unwrap()
                                ),
                                1,
                                "{direction:?} {align:?} {w}"
                            );
                        }
                        for &id in &ids {
                            oracle.layout.caches.clear(id, &mut oracle.layout.nodes[id]);
                        }
                        layout(&mut oracle, &mut cold, w);
                        heights[usize::from(tree.local_bounds(row).unwrap().height > 44.)] = true;
                        for &id in &ids {
                            let a = tree.layout.nodes[id].measured;
                            let b = oracle.layout.nodes[id].measured;
                            assert_eq!(a, b, "{auto} {direction:?} {align:?} {w} {id:?}");
                            assert_eq!(layout_bits(a), layout_bits(b));
                            assert_eq!(tree.scroll_limit(id), oracle.scroll_limit(id));
                            let baseline = |t: &UiTree| {
                                t.layout
                                    .caches
                                    .entries
                                    .final_baseline(t.layout.nodes[id].cache_id)
                            };
                            assert_eq!(baseline(&tree), baseline(&oracle), "{w} {id:?}");
                        }
                    }
                    if auto {
                        assert_eq!(heights, [true, true]);
                    }
                }
            }
        }
    }
    #[test]
    fn compact_leaf_keeps_its_original_axis_supply_on_promotion() {
        use super::{NO_SLOT, SupplyKey};
        use crate::layout::FlexWrap;

        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.width = Length::Px(200.);
                s.height = Length::Px(100.);
            }),
        );
        let leaf = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(40.);
                    s.min_height = Length::Px(0.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        let pass = || LayoutPass::new(ViewportMetrics::new([200., 100.]));
        tree.layout(pass());
        let before = tree.local_bounds(leaf).unwrap();
        let caches = &tree.layout.caches;
        let first = caches.results.get(caches.fixed[leaf].0[1]).unwrap().input;
        let supplied = SupplyKey::new([true, true], None);
        let wrapped = SupplyKey::new([false, true], None);
        assert!(caches.get_fixed(leaf, first, supplied).is_some());
        assert!(caches.get_fixed(leaf, first, wrapped).is_none());

        // The pixels stay the same, but a wrapped line cannot supply the cross axis.
        tree.node_mut(root)
            .unwrap()
            .edit_style(|s| s.flex_wrap = FlexWrap::Wrap)
            .unwrap();
        tree.layout(pass());
        assert_eq!(tree.local_bounds(leaf), Some(before));
        let head = tree.layout.nodes[leaf].cache_id;
        assert_ne!(head, NO_SLOT);
        let caches = &tree.layout.caches;
        assert!(!caches.fixed.contains_key(leaf));
        assert!(caches.entries.find(head, first, supplied).is_some());
    }

    #[test]
    fn single_line_matches_clean_taffy() {
        let mut texts = [TextLayoutCache::new(), TextLayoutCache::new()];
        for text in &mut texts {
            text.register_font_bytes(ttf_noto_sans::REGULAR);
        }
        for seed in 0..1024u32 {
            let mut random = seed + 1;
            let mut sample = || {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                ((random >> 12) % 3000) as f32 / 47.
            };
            let axis = if seed & 1 == 0 {
                FlexDirection::Row
            } else {
                FlexDirection::Column
            };
            let direction = if seed & 2 == 0 {
                Direction::Ltr
            } else {
                Direction::Rtl
            };
            let scale = [1., 1.25, 1.5, 1.75][seed as usize % 4];
            let sizing = match seed / 256 {
                0 => RootSizing::Surface,
                1 => RootSizing::Pane,
                _ => RootSizing::Intrinsic { max: None },
            };
            let root_style = NodeStyle::default().with(|s| {
                s.flex_direction = axis;
                s.width = Length::Px(40. + sample() * 5.);
                s.height = Length::Px(40. + sample() * 3.);
                if seed >= 512 {
                    s.width = Length::Auto;
                    s.height = Length::Auto;
                }
                s.gap = Length::Px(sample() / 8.);
                s.padding = EdgeInsets::all(Length::Px(sample() / 10.));
                s.border_width = sample() / 24.;
                s.align_items = [
                    AlignItems::START,
                    AlignItems::END,
                    AlignItems::CENTER,
                    AlignItems::STRETCH,
                ][(seed as usize >> 2) % 4];
                s.justify_content = [
                    JustifyContent::START,
                    JustifyContent::END,
                    JustifyContent::CENTER,
                    JustifyContent::SPACE_BETWEEN,
                ][(seed as usize >> 4) % 4];
                if seed & 64 != 0 {
                    s.overflow_y = Overflow::Hidden;
                }
                if seed >= 768 {
                    s.align_content = Some(
                        [
                            AlignContent::START,
                            AlignContent::FLEX_START,
                            AlignContent::NORMAL,
                            AlignContent::STRETCH,
                        ][(seed as usize >> 4) % 4],
                    );
                    s.padding = EdgeInsets::all(Length::Px(8.));
                    if axis == FlexDirection::Row {
                        s.max_height = Length::Px(4.);
                        if seed & 64 != 0 {
                            s.min_height = Length::Px(25.);
                        }
                    } else {
                        s.max_width = Length::Px(4.);
                        if seed & 64 != 0 {
                            s.min_width = Length::Px(25.);
                        }
                    }
                }
            });
            let mut fast = UiTree::new();
            let mut reference = UiTree::new();
            reference.layout.caches.reference_flex = true;
            let roots = [
                fast.spawn(NodeKind::Box, root_style.clone()),
                reference.spawn(NodeKind::Box, root_style),
            ];
            for n in 0..5 {
                let style = NodeStyle::default().with(|s| {
                    if n != 1 {
                        s.width = Length::Px(sample());
                    }
                    if n != 1 && n != 3 {
                        s.height = Length::Px(sample());
                    }
                    s.flex_grow = if seed & 128 != 0 { sample() / 32. } else { 0. };
                    s.flex_shrink = sample() / 37.;
                    s.margin = EdgeInsets::all(Length::Px(sample() / 17.));
                    s.padding = EdgeInsets::all(Length::Px(sample() / 25.));
                    s.border_width = sample() / 40.;
                    if n == 2 {
                        s.padding.left = Some(Length::Percent(2.));
                        s.margin.bottom = Length::Percent(1.);
                    }
                    if n % 2 == 0 {
                        s.flex_basis = Length::Px(sample());
                        s.min_width = Length::Px(sample() / 2.);
                        s.max_height = Length::Px(sample());
                    }
                    if n == 3 {
                        s.min_height = Length::Px(sample() / 3.);
                        s.max_width = Length::Px(sample());
                    }
                });
                let kind = if n == 1 {
                    NodeKind::Text(
                        "Some long words here
and here"
                            .into(),
                    )
                } else {
                    NodeKind::Box
                };
                let left = fast
                    .spawn_child(roots[0], kind.clone(), style.clone())
                    .unwrap();
                let right = reference.spawn_child(roots[1], kind, style).unwrap();
                if seed >= 896 && n == 3 {
                    for _ in 0..2 {
                        let child = NodeStyle::default().with(|s| {
                            s.width = Length::Px(sample());
                            s.height = Length::Px(sample());
                            s.margin = EdgeInsets::all(Length::Percent(3.));
                            s.padding = EdgeInsets::all(Length::Percent(5.));
                            s.min_width = Length::Px(20.);
                            s.max_width = Length::Px(12.);
                        });
                        fast.spawn_child(left, NodeKind::Box, child.clone())
                            .unwrap();
                        reference.spawn_child(right, NodeKind::Box, child).unwrap();
                    }
                }
            }
            for ((tree, text), root) in [&mut fast, &mut reference]
                .into_iter()
                .zip(&mut texts)
                .zip(roots)
            {
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([370., 230.]))
                        .for_root(root, sizing)
                        .with_direction(direction)
                        .with_text(text, scale),
                );
            }
            assert!(fast.layout.caches.fast_flex > 0, "fallback at seed {seed}");
            for (a, b) in fast.node_ids().zip(reference.node_ids()) {
                let left = fast.layout.nodes[a].measured;
                let right = reference.layout.nodes[b].measured;
                assert_eq!(left, right, "seed {seed}, {a:?}");
                assert_eq!(fast.bounds(a), reference.bounds(b));
            }
        }
    }

    #[test]
    fn warmed_flex_list_resizes_without_allocations() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.align_items = AlignItems::STRETCH;
            }),
        );
        for _ in 0..200 {
            let row = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.height = Length::Px(18.);
                        s.min_height = Length::Px(0.);
                        s.gap = Length::Px(2.);
                    }),
                )
                .unwrap();
            for _ in 0..3 {
                tree.spawn_child(
                    row,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(20.);
                        s.height = Length::Px(15.);
                        s.flex_grow = 1.;
                        s.min_width = Length::Px(0.);
                    }),
                )
                .unwrap();
            }
        }
        let mut resize = |width| {
            tree.layout(LayoutPass::new(ViewportMetrics::new([width, 3600.])));
            assert_eq!(tree.bounds(root).unwrap().width, width);
            tree.clear_dirty();
        };
        // Warm all nine retained intrinsic probe slots before measuring a
        // sequence of previously unseen widths (not an A/B cache toggle).
        for step in 0..12 {
            resize(310. + 10. * step as f32);
        }
        let report = allocation_counter::measure(|| {
            for width in [450., 460., 470., 480.] {
                resize(width);
            }
        });
        assert!(tree.layout.caches.fast_flex >= 16 * 201);
        assert_eq!(report.count_total, 0, "{report:?}");
    }

    #[test]
    fn cold_fixed_rows_share_projections_without_skipping_placement() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
            }),
        );
        let row = NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Px(40.);
            s.flex_shrink = 0.;
        });
        let cell = NodeStyle::default().with(|s| {
            s.width = Length::Px(64.);
            s.height = Length::Px(32.);
            s.flex_shrink = 0.;
        });
        let mut last = root;
        for _ in 0..3000 {
            let parent = tree.spawn_child(root, NodeKind::Box, row.clone()).unwrap();
            for _ in 0..12 {
                last = tree
                    .spawn_child(parent, NodeKind::Box, cell.clone())
                    .unwrap();
            }
        }
        tree.layout(LayoutPass::new(ViewportMetrics::new([800., 600.])));
        let caches = &tree.layout.caches;
        assert_eq!(caches.style_reuses, 38998);
        assert_eq!(caches.fast_flex, 3001);
        assert_eq!(caches.probes, 39001);
        assert_eq!(tree.bounds(last).unwrap().x, 704.);
        assert_eq!(tree.scroll_limit(root), [0., 119400.]);
    }

    #[test]
    fn cold_projections_match_full_flex_for_nested_wrapped_rows() {
        use crate::layout::AxisSizing;
        let build = || {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_direction = FlexDirection::Column;
                    s.overflow_y = Overflow::Scroll;
                    s.width = Length::Percent(100.);
                    s.height = Length::Percent(100.);
                }),
            );
            for i in 0..64 {
                let row = tree
                    .spawn_child(
                        root,
                        NodeKind::Box,
                        NodeStyle::default().with(|s| {
                            s.width = Length::Percent(100.);
                            s.flex_shrink = 0.;
                            s.min_height = Length::Px(36.);
                            s.max_height = Length::Px(160.);
                            s.gap = Length::Px(4.);
                            s.padding =
                                EdgeInsets::all(Length::Px(if i % 5 == 0 { 6. } else { 2. }));
                        }),
                    )
                    .unwrap();
                for width in [Length::Px(24.), Length::Percent(20.)] {
                    tree.spawn_child(
                        row,
                        NodeKind::Box,
                        NodeStyle::default().with(|s| {
                            s.width = width;
                            s.height = Length::Px(24.);
                            s.flex_shrink = 0.;
                        }),
                    )
                    .unwrap();
                }
                let column = tree
                    .spawn_child(
                        row,
                        NodeKind::Box,
                        NodeStyle::default().with(|s| {
                            s.w = Some(AxisSizing::Fr(1.));
                            s.flex_direction = FlexDirection::Column;
                        }),
                    )
                    .unwrap();
                tree.spawn_child(
                    column,
                    NodeKind::Text(
                        "The quick brown fox crosses the field and returns home before sunset."
                            .into(),
                    ),
                    NodeStyle::default(),
                )
                .unwrap();
                tree.spawn_child(
                    column,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Percent(60.);
                        s.height = Length::Px(6.);
                        s.min_width = Length::Px(48.);
                        s.max_width = Length::Px(120.);
                    }),
                )
                .unwrap();
            }
            (tree, root)
        };
        let mutate = |tree: &mut UiTree, root, round: usize| {
            use crate::layout::LayoutDirection;
            for (i, row) in tree.children(root).to_vec().into_iter().enumerate() {
                if round == 3 && i % 7 == 0 {
                    assert!(tree.remove_subtree(row));
                    continue;
                }
                if !(i + round).is_multiple_of(3) {
                    continue;
                }
                tree.node_mut(row)
                    .unwrap()
                    .edit_style(|s| {
                        s.padding.start = Length::Px(3.5 + round as f32);
                        s.padding.end = Length::Px(1.25);
                        s.direction = [
                            LayoutDirection::Ltr,
                            LayoutDirection::Rtl,
                            LayoutDirection::Inherit,
                        ][(i / 3) % 3];
                        s.align_items = if i % 2 == 0 {
                            AlignItems::START
                        } else {
                            AlignItems::STRETCH
                        };
                    })
                    .unwrap();
                let child = tree.children(row)[0];
                tree.node_mut(child)
                    .unwrap()
                    .edit_style(|s| {
                        s.margin.start = Length::Px(2.75);
                        s.margin.end = Length::Percent(1.);
                        s.width = Length::Px(22. + round as f32);
                    })
                    .unwrap();
                // Cold projection under different retained parents.
                if round == 2 {
                    tree.spawn_child(
                        row,
                        NodeKind::Box,
                        NodeStyle::default().with(|s| {
                            s.width = Length::Px(9.);
                            s.margin.start = Length::Px(1.5);
                        }),
                    )
                    .unwrap();
                }
            }
        };
        let (mut tree, root) = build();
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        let metrics = ViewportMetrics::new([412., 240.]);
        use Direction::{Ltr, Rtl};
        for (round, direction) in [Ltr, Ltr, Rtl, Rtl, Ltr].into_iter().enumerate() {
            if round != 0 {
                mutate(&mut tree, root, round);
            }
            tree.layout(
                LayoutPass::new(metrics)
                    .with_direction(direction)
                    .with_text(&mut text, 1.25),
            );

            // Replay edits on a fresh tree so no retained result can mask a stale projection.
            let (mut reference, root_id) = build();
            reference.layout.caches.reference_flex = true;
            for edit in 1..=round {
                mutate(&mut reference, root_id, edit);
            }
            let mut uncached = TextLayoutCache::with_budget(0);
            uncached.register_font_bytes(ttf_noto_sans::REGULAR);
            reference.layout(
                LayoutPass::new(metrics)
                    .with_direction(direction)
                    .with_text(&mut uncached, 1.25),
            );
            assert!(
                tree.layout.caches.style_reuses >= 200,
                "{}",
                tree.layout.caches.style_reuses
            );
            assert_eq!(reference.layout.caches.style_reuses, 0);
            assert_eq!(reference.layout.caches.fast_flex, 0);
            assert!(tree.scroll_limit(root)[1] > 0.);
            assert!(tree.node_ids().eq(reference.node_ids()));
            for id in tree.node_ids() {
                assert_eq!(
                    tree.resolved_layout_direction(id),
                    reference.resolved_layout_direction(id),
                    "round {round}, {id:?}"
                );
                let actual = tree.layout.nodes[id].measured;
                let expected = reference.layout.nodes[id].measured;
                assert_eq!(actual, expected, "round {round}, {id:?}");
                assert_eq!(
                    layout_bits(actual),
                    layout_bits(expected),
                    "round {round}, {id:?}"
                );
                let bounds = |tree: &UiTree| {
                    tree.bounds(id)
                        .map(|r| [r.x, r.y, r.width, r.height].map(f32::to_bits))
                };
                assert_eq!(bounds(&tree), bounds(&reference), "round {round}, {id:?}");
                assert_eq!(
                    tree.scroll_limit(id).map(f32::to_bits),
                    reference.scroll_limit(id).map(f32::to_bits),
                    "round {round}, {id:?}"
                );
            }
        }
    }

    fn layout_bits(layout: super::Layout) -> ([u32; 6], [[u32; 4]; 4]) {
        let geometry = [
            layout.location.x,
            layout.location.y,
            layout.size.width,
            layout.size.height,
            layout.scrollbar_size.width,
            layout.scrollbar_size.height,
        ];
        let edges = [
            layout.border,
            layout.padding,
            layout.margin,
            layout.scrollable_overflow_rect.rect(),
        ];
        (
            geometry.map(f32::to_bits),
            edges.map(|e| [e.left, e.right, e.top, e.bottom].map(f32::to_bits)),
        )
    }

    #[test]
    fn row_plan_preserves_the_exact_padding_and_border_floor() {
        let build = || {
            let mut tree = UiTree::new();
            let row = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(50.);
                    s.flex_direction = FlexDirection::Row;
                    s.gap = Length::Px(0.);
                }),
            );
            let first = tree
                .spawn_child(
                    row,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.flex_basis = Length::Px(0.);
                        s.flex_grow = 1.;
                        s.min_width = Length::Px(0.);
                        s.padding.left = Some(Length::Px(1.3));
                        s.padding.right = Some(Length::Px(14.9));
                        s.border_width = 2.1;
                    }),
                )
                .unwrap();
            let last = tree
                .spawn_child(
                    row,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(39.6);
                        s.flex_grow = 0.;
                        s.flex_shrink = 0.;
                    }),
                )
                .unwrap();
            (tree, row, first, last)
        };
        let (mut tree, row, first, last) = build();
        let mut cold = TextLayoutCache::new();
        for width in [120., 60., 120.] {
            let metrics = ViewportMetrics::new([width, 50.]);
            tree.layout(LayoutPass::new(metrics));
            if width == 120. {
                assert_eq!(tree.layout.caches.rows[row].columns.len(), 2);
            } else {
                assert_eq!(
                    tree.layout.nodes[first].measured.size.width.to_bits(),
                    0x41a33333
                );
                assert_eq!(
                    tree.layout.nodes[last].measured.location.x.to_bits(),
                    0x41a33333
                );
            }
            for (id, rect) in tree.clean_layout_rects(Some(row), metrics, &mut cold, 1.) {
                let actual = tree.local_bounds(id).unwrap();
                assert_eq!(
                    [actual.x, actual.y, actual.width, actual.height].map(f32::to_bits),
                    [rect.x, rect.y, rect.width, rect.height].map(f32::to_bits),
                    "{width} {id:?}"
                );
            }
            // The bounds oracle does not include scrollable overflow.
            let (mut reference, ..) = build();
            reference.layout.caches.reference_flex = true;
            reference.layout(LayoutPass::new(metrics));
            for id in [row, first, last] {
                let actual = tree.layout.nodes[id].measured;
                let expected = reference.layout.nodes[id].measured;
                assert_eq!(actual, expected, "{width} {id:?}");
                assert_eq!(layout_bits(actual), layout_bits(expected), "{width} {id:?}");
            }
        }
    }

    #[test]
    fn viewport_column_and_style_edits_reuse_row_storage() {
        let mut tree = UiTree::new();
        let row = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Px(50.);
                s.flex_direction = FlexDirection::Row;
            }),
        );
        let fixed = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Vw(10.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        let flex = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_basis = Length::Px(0.);
                    s.flex_grow = 1.;
                    s.min_width = Length::Px(0.);
                }),
            )
            .unwrap();
        let mut resize = |width: f32, minimum| {
            if let Some(px) = minimum {
                tree.node_mut(flex)
                    .unwrap()
                    .edit_style(|s| s.min_width = Length::Px(px))
                    .unwrap();
            }
            tree.layout(LayoutPass::new(ViewportMetrics::new([width, 50.])));
            assert_eq!(tree.layout.caches.rows[row].columns.len(), 2);
            assert_eq!(tree.bounds(fixed).unwrap().width, width / 10.);
            assert_eq!(tree.bounds(flex).unwrap().width, width - width / 10.);
            tree.clear_dirty();
        };
        let mut cycle = || {
            resize(400., None);
            resize(500., None);
            resize(500., Some(10.));
            resize(500., Some(0.));
        };
        for _ in 0..12 {
            cycle();
        }
        let report = allocation_counter::measure(|| {
            for _ in 0..16 {
                cycle();
            }
        });
        assert_eq!(
            (report.count_total, report.bytes_total),
            (0, 0),
            "{report:?}"
        );
        let capacity = tree.layout.caches.rows[row].columns.capacity();
        tree.layout
            .caches
            .clear_hidden(row, &mut tree.layout.nodes[row]);
        let columns = &tree.layout.caches.rows[row].columns;
        assert!(columns.is_empty());
        assert_eq!(columns.capacity(), capacity);
        assert!(tree.remove_subtree(row));
        assert!(!tree.layout.caches.rows.contains_key(row));
    }

    #[test]
    fn leading_flex_item_never_enters_the_fixed_prefix() {
        let build = || {
            let mut tree = UiTree::new();
            let row = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(40.);
                    s.flex_direction = FlexDirection::Row;
                    s.gap = Length::Px(1.25);
                }),
            );
            for grow in [1., 0., 2.] {
                tree.spawn_child(
                    row,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        if grow == 0. {
                            s.width = Length::Px(100.);
                            s.flex_shrink = 0.;
                        } else {
                            s.flex_grow = grow;
                            s.flex_basis = Length::Px(12. * grow);
                            s.min_width = Length::Px(12. * grow);
                        }
                    }),
                )
                .unwrap();
            }
            tree
        };
        let mut tree = build();
        for (step, width) in [300., 301., 310., 138.5, 100., 200.25, 303.]
            .into_iter()
            .enumerate()
        {
            let viewport = ViewportMetrics::new([width, 40.]);
            tree.layout(LayoutPass::new(viewport));
            assert_eq!(tree.take_resized_rows(), usize::from(step != 0));
            let mut oracle = build();
            oracle.layout.caches.reference_flex = true;
            oracle.layout(LayoutPass::new(viewport));
            for id in tree.node_ids() {
                assert_eq!(
                    layout_bits(tree.layout.nodes[id].measured),
                    layout_bits(oracle.layout.nodes[id].measured),
                    "{width} {id:?}"
                );
            }
        }
    }

    #[test]
    fn fractional_columns_cross_clamps_and_invalidate_on_edits() {
        let mut tree = UiTree::new();
        let row = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Px(50.);
                s.flex_direction = FlexDirection::Row;
            }),
        );
        let fixed = tree
            .spawn_child(
                row,
                NodeKind::Text("fixed".into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(80.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        for grow in [1., 2.] {
            tree.spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_basis = Length::Px(0.);
                    s.flex_grow = grow;
                    s.min_width = Length::Px(40.);
                    s.max_width = Length::Px(200.);
                }),
            )
            .unwrap();
        }
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        for (pass, width) in [300., 301., 199., 200., 301., 390., 300., 303., 305., 310.]
            .into_iter()
            .enumerate()
        {
            match pass {
                7 => tree.set_text(fixed, "a much longer line of text").unwrap(),
                8 => tree
                    .node_mut(fixed)
                    .unwrap()
                    .edit_style(|s| s.width = Length::Px(95.))
                    .unwrap(),
                9 => {
                    let mut order = tree.children(row).to_vec();
                    order.reverse();
                    tree.reorder_children(row, &order).unwrap();
                }
                _ => {}
            }
            let metrics = ViewportMetrics::new([width, 50.]);
            tree.layout(LayoutPass::new(metrics).with_text(&mut text, 1.));
            if pass == 0 {
                assert!(tree.layout.caches.rows.contains_key(row));
            }
            let mut cold = TextLayoutCache::new();
            cold.register_font_bytes(ttf_noto_sans::REGULAR);
            for (id, rect) in tree.clean_layout_rects(Some(row), metrics, &mut cold, 1.) {
                assert_eq!(tree.local_bounds(id), Some(rect), "{pass} {id:?}");
            }
        }
    }

    #[test]
    fn auto_height_columns_match_full_flex_across_wrap_and_clamp() {
        use crate::layout::AxisSizing;
        for direction in [Direction::Ltr, Direction::Rtl] {
            for align in [
                AlignItems::START,
                AlignItems::CENTER,
                AlignItems::END,
                AlignItems::STRETCH,
            ] {
                let build = || {
                    let mut tree = UiTree::new();
                    let root = tree.spawn(
                        NodeKind::Box,
                        NodeStyle::default().with(|s| {
                            s.flex_direction = FlexDirection::Column;
                            s.width = Length::Percent(100.);
                            s.height = Length::Percent(100.);
                            s.overflow_y = Overflow::Scroll;
                        }),
                    );
                    let mut wrapping = root;
                    for header in [true, false] {
                        let row = tree
                            .spawn_child(
                                root,
                                NodeKind::Box,
                                NodeStyle::default().with(|s| {
                                    s.width = Length::Percent(100.);
                                    s.height = Length::Px(if header { 44. } else { 52. });
                                    s.flex_shrink = 0.;
                                    s.flex_direction = FlexDirection::Row;
                                    s.align_items = if header { AlignItems::CENTER } else { align };
                                    s.padding.left = Some(Length::Px(24.));
                                    s.padding.right = Some(Length::Px(24.));
                                    s.border_width_overrides[3] = Some(1.);
                                }),
                            )
                            .unwrap();
                        for w in [116., 300., 160., 0., 120.] {
                            let kind = if header && w == 300. {
                                NodeKind::Box
                            } else if w == 0. {
                                NodeKind::Text(
                                    "The quick brown fox crosses the field before sunset".into(),
                                )
                            } else {
                                NodeKind::Text("Order".into())
                            };
                            let cell = tree
                                .spawn_child(
                                    row,
                                    kind,
                                    NodeStyle::default().with(|s| {
                                        s.w = Some(if w == 0. {
                                            AxisSizing::Fr(1.)
                                        } else {
                                            AxisSizing::Length(Length::Px(w))
                                        });
                                        if !header {
                                            s.margin = EdgeInsets::all(Length::Px(1.25));
                                        }
                                    }),
                                )
                                .unwrap();
                            if header && w == 300. {
                                tree.spawn_child(
                                    cell,
                                    NodeKind::Text("Sort by account".into()),
                                    NodeStyle::default(),
                                )
                                .unwrap();
                            }
                            if !header && w == 0. {
                                wrapping = cell;
                            }
                        }
                    }
                    (tree, root, wrapping)
                };
                let (mut tree, root, wrapping) = build();
                let mut text = TextLayoutCache::new();
                text.register_font_bytes(ttf_noto_sans::REGULAR);
                let mut wide = 0.;
                for width in [1280., 860., 320., 1200., 861.] {
                    let metrics = ViewportMetrics::new([width, 80.]);
                    tree.layout(
                        LayoutPass::new(metrics)
                            .with_direction(direction)
                            .with_text(&mut text, 1.),
                    );
                    let height = tree.local_bounds(wrapping).unwrap().height;
                    if width == 1280. {
                        wide = height;
                    }
                    if width != 1280. {
                        assert_eq!(
                            tree.take_resized_rows(),
                            2,
                            "{direction:?} {align:?} {width}"
                        );
                        if width == 860. || width == 861. {
                            assert_eq!(height > wide, align != AlignItems::STRETCH);
                        }
                    } else {
                        assert_eq!(tree.take_resized_rows(), 0);
                    }
                    let (mut reference, ..) = build();
                    reference.layout.caches.reference_flex = true;
                    let mut cold = TextLayoutCache::new();
                    cold.register_font_bytes(ttf_noto_sans::REGULAR);
                    reference.layout(
                        LayoutPass::new(metrics)
                            .with_direction(direction)
                            .with_text(&mut cold, 1.),
                    );
                    for (id, rect) in tree.clean_layout_rects(Some(root), metrics, &mut cold, 1.) {
                        let actual = tree.layout.nodes[id].measured;
                        let expected = reference.layout.nodes[id].measured;
                        assert_eq!(tree.local_bounds(id), Some(rect));
                        assert_eq!(actual, expected, "{direction:?} {align:?} {width} {id:?}");
                        assert_eq!(layout_bits(actual), layout_bits(expected));
                        assert_eq!(
                            actual.scrollable_overflow_rect.is_reversed(),
                            expected.scrollable_overflow_rect.is_reversed()
                        );
                        assert_eq!(tree.scroll_limit(id), reference.scroll_limit(id));
                        let baseline = |tree: &UiTree| {
                            tree.layout
                                .caches
                                .entries
                                .final_baseline(tree.layout.nodes[id].cache_id)
                        };
                        assert_eq!(
                            baseline(&tree),
                            baseline(&reference),
                            "{direction:?} {align:?} {width} {id:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn fixed_flex_cells_reuse_layout_across_resize() {
        use crate::layout::AxisSizing;
        const ROWS: usize = 64;
        println!("LayoutNode size = {} B", size_of::<super::LayoutNode>());
        assert!(size_of::<super::LayoutNode>() <= 120);
        let build = || {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Percent(100.);
                    s.flex_direction = FlexDirection::Column;
                    s.overflow_y = Overflow::Scroll;
                }),
            );
            for _ in 0..ROWS {
                let row = tree
                    .spawn_child(
                        root,
                        NodeKind::Box,
                        NodeStyle::default().with(|s| {
                            s.width = Length::Percent(100.);
                            s.height = Length::Px(52.);
                            s.flex_direction = FlexDirection::Row;
                            s.flex_shrink = 0.;
                        }),
                    )
                    .unwrap();
                for w in [116., 300., 160., 0., 120.] {
                    let kind = if w == 0. || w == 300. {
                        NodeKind::Box
                    } else {
                        NodeKind::Text("Pending".into())
                    };
                    let cell = tree
                        .spawn_child(
                            row,
                            kind,
                            NodeStyle::default().with(|s| {
                                s.w = Some(if w == 0. {
                                    AxisSizing::Fr(1.)
                                } else {
                                    AxisSizing::Length(Length::Px(w))
                                });
                            }),
                        )
                        .unwrap();
                    if w == 300. {
                        tree.spawn_child(
                            cell,
                            NodeKind::Box,
                            NodeStyle::default().with(|s| {
                                s.width = Length::Px(28.);
                                s.height = Length::Px(28.);
                            }),
                        )
                        .unwrap();
                        tree.spawn_child(
                            cell,
                            NodeKind::Text("Account".into()),
                            NodeStyle::default(),
                        )
                        .unwrap();
                    }
                }
            }
            tree
        };
        let mut tree = build();
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        for (pass, size) in [
            [1280., 800.],
            [1200., 720.],
            [1201., 720.],
            [1250., 720.],
            [1280., 800.],
        ]
        .into_iter()
        .enumerate()
        {
            let before = text.shape_count();
            let metrics = ViewportMetrics::new(size);
            tree.layout(LayoutPass::new(metrics).with_text(&mut text, 1.));
            let c = &mut tree.layout.caches;
            if pass == 0 {
                assert!(c.probes <= 1 + ROWS * 11, "{} cold probes", c.probes);
            } else {
                // Only the root, rows and fractional cells need new layouts.
                assert!(c.probes <= 1 + ROWS * 2, "{} resize probes", c.probes);
                assert!(c.misses <= 1 + ROWS * 2, "{} cache misses", c.misses);
                assert_eq!(c.text_misses, 0);
                assert_eq!(text.shape_count(), before);
            }
            c.probes = 0;
            c.misses = 0;
            c.text_misses = 0;
            let mut reference = build();
            reference.layout.caches.reference_flex = true;
            let mut cold = TextLayoutCache::new();
            cold.register_font_bytes(ttf_noto_sans::REGULAR);
            reference.layout(LayoutPass::new(metrics).with_text(&mut cold, 1.));
            for id in tree.node_ids() {
                let actual = tree.layout.nodes[id].measured;
                let expected = reference.layout.nodes[id].measured;
                assert_eq!(actual, expected, "{size:?} {id:?}");
                assert_eq!(
                    layout_bits(actual),
                    layout_bits(expected),
                    "{size:?} {id:?}"
                );
                assert_eq!(tree.bounds(id), reference.bounds(id));
                let baseline = |tree: &UiTree| {
                    tree.layout
                        .caches
                        .entries
                        .final_baseline(tree.layout.nodes[id].cache_id)
                };
                assert_eq!(baseline(&tree), baseline(&reference), "{size:?} {id:?}");
            }
        }
    }
}
