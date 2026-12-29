//! Surface-space geometric collision detection, unified nearest-boundary topology indexing,
//! RTL edge resolution, virtual-slot sibling displacement, and drop-indicator placement
//! for `headless::Sortable`.
//!
//! All per-move and per-frame paths operate over reusable [`GeometryScratch`] buffers in
//! linear time so steady-state dragging allocates 0 bytes without quadratic part scanning.

use crate::controls::ControlAdmission;
use std::ops::Range;

use fret_core::{
    NodeId, OccupantId, UiTree,
    behaviors::{DragSpring2D, DragSpringConfig, Interaction},
    layout::{FlexDirection, LayoutAxis},
    semantics::Orientation,
};
use fret_render::Rect;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{PartBinding, PartId, RowKey, logical_axis::is_rtl, runtime::within};

use super::{SORTABLE_HANDLE, SORTABLE_ITEM, SORTABLE_LIST};

/// Geometric collision strategy selected by `collision_detection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CollisionStrategy {
    /// Minimum center-to-center distance (ideal for 1D lists & uniform grids).
    #[default]
    ClosestCenter,
    /// Minimum sum of corner-to-corner distances (ideal for unequal-height Kanban columns).
    ClosestCorners,
    /// Candidates physically containing the pointer, preferring smallest area.
    PointerWithin,
}

impl CollisionStrategy {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "closest_corners" => Self::ClosestCorners,
            "pointer_within" => Self::PointerWithin,
            _ => Self::ClosestCenter,
        }
    }
}

/// Visual displacement strategy selected by `displacement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DisplacementMode {
    /// Live spring-animated `set_paint_transform` offsets on siblings without layout churn.
    #[default]
    Transform,
    /// Stationary siblings with a positioned `sortable_drop_indicator` hairline.
    Indicator,
    /// State projection only (`P::DRAG_OVER` / `data-drop-target`).
    None,
}

impl DisplacementMode {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "indicator" => Self::Indicator,
            "none" => Self::None,
            _ => Self::Transform,
        }
    }
}

/// Insertion edge resolved relative to a target item or empty container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropEdge {
    /// Insert before the target item in logical order (RTL-aware horizontally).
    Before,
    /// Insert after the target item in logical order (RTL-aware horizontally).
    After,
    /// Insert into an empty `sortable_list` container.
    Inside,
}

impl DropEdge {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
            Self::Inside => "inside",
        }
    }
}

/// Structural metadata for one owned container (`sortable_list` or implicit root).
#[derive(Debug, Clone)]
pub(crate) struct OwnedListMeta {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) explicit_list: bool,
    pub(crate) key: Option<RowKey>,
    pub(crate) key_valid: bool,
    pub(crate) duplicate_key: bool,
    pub(crate) items_start: usize,
    pub(crate) items_end: usize,
}

impl OwnedListMeta {
    pub(crate) fn item_range(&self) -> Range<usize> {
        self.items_start..self.items_end
    }

    pub(crate) fn item_count(&self) -> usize {
        self.items_end.saturating_sub(self.items_start)
    }
}

/// Structural metadata for one owned `sortable_item`.
#[derive(Debug, Clone)]
pub(crate) struct OwnedItemMeta {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) list_index: usize,
    pub(crate) index_in_list: usize,
    pub(crate) handle: Option<NodeId>,
    pub(crate) key: Option<RowKey>,
    pub(crate) key_valid: bool,
    pub(crate) duplicate_key: bool,
}

/// Snapshot of one container (`sortable_list` or implicit root) in surface coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContainerGeo {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) explicit_list: bool,
    pub(crate) bounds: Rect,
    pub(crate) orientation: Orientation,
    pub(crate) rtl: bool,
    pub(crate) gap: f32,
    pub(crate) scroll_target: NodeId,
    pub(crate) eligible: bool,
    pub(crate) key_valid: bool,
    pub(crate) duplicate_key: bool,
    pub(crate) items_start: usize,
    pub(crate) items_end: usize,
}

impl ContainerGeo {
    pub(crate) fn item_range(self) -> Range<usize> {
        self.items_start..self.items_end
    }

    pub(crate) fn item_count(self) -> usize {
        self.items_end.saturating_sub(self.items_start)
    }
}

/// Snapshot of one owned `sortable_item` in surface coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ItemGeo {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) list_index: usize,
    pub(crate) index_in_list: usize,
    pub(crate) bounds: Rect,
    pub(crate) eligible: bool,
}

/// Result of one collision resolution pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CollisionHit {
    pub(crate) to_list_index: usize,
    pub(crate) to_list_node: NodeId,
    pub(crate) hovered_item_index: Option<usize>,
    pub(crate) hovered_item_node: Option<NodeId>,
    pub(crate) to_index: usize,
    pub(crate) edge: DropEdge,
}

/// Active spring state for one displaced sibling during `displacement: .Transform`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DisplacedSibling {
    pub(crate) occupant: OccupantId,
    pub(crate) spring: DragSpring2D,
    pub(crate) target: [f32; 2],
}

/// Reusable scratch buffers held on [`super::Sortable`] to keep pointer moves, ticks,
/// and topology sync 0-alloc and linear time once capacities warm up.
#[derive(Debug, Default)]
pub(crate) struct GeometryScratch {
    // Structural topology index (rebuilt linearly on structural/part/key changes).
    pub(crate) part_roles: FxHashMap<NodeId, PartId>,
    pub(crate) owned_lists: Vec<OwnedListMeta>,
    pub(crate) owned_items: Vec<OwnedItemMeta>,
    pub(crate) owned_handles: Vec<(NodeId, usize)>,
    pub(crate) list_by_node: FxHashMap<NodeId, usize>,
    pub(crate) item_by_node: FxHashMap<NodeId, usize>,
    pub(crate) handle_by_node: FxHashMap<NodeId, usize>,
    list_key_counts: FxHashMap<RowKey, u32>,
    item_key_counts: FxHashMap<(usize, RowKey), u32>,
    pub(crate) global_item_key_counts: FxHashMap<RowKey, u32>,
    raw_items: Vec<(NodeId, OccupantId, usize)>,
    list_cursors: Vec<usize>,
    pub(crate) order_signature: u64,
    pub(crate) topology_parts_fingerprint: u64,

    // Per-pass surface geometry snapshot.
    pub(crate) lists: Vec<ContainerGeo>,
    pub(crate) items: Vec<ItemGeo>,

    // Spring displacement scratch (O(N) lookup without quadratic scans).
    pub(crate) desired_offsets: Vec<(OccupantId, [f32; 2])>,
    pub(crate) desired_map: FxHashMap<OccupantId, [f32; 2]>,
    pub(crate) displaced_set: FxHashSet<OccupantId>,
    pub(crate) displacements: Vec<DisplacedSibling>,

    // Reusable controller sync scratch (prevents SmallVec spills on >8 handles/items).
    pub(crate) desired_handles: Vec<(NodeId, OccupantId)>,
    pub(crate) stale_handles: Vec<OccupantId>,
    pub(crate) next_logical_focus: Vec<NodeId>,
    pub(crate) next_touch_drag: Vec<NodeId>,
}

pub(crate) fn displacement_spring_config() -> DragSpringConfig {
    let mut config = DragSpringConfig::default();
    config.response = 0.22;
    config.damping = 1.0;
    config
}

fn nearest_boundary_ancestor(
    tree: &UiTree,
    root: NodeId,
    node: NodeId,
    part_roles: &FxHashMap<NodeId, PartId>,
) -> Option<(NodeId, PartId)> {
    let mut cursor = tree.parent(node);
    while let Some(ancestor) = cursor {
        if ancestor == root {
            return None;
        }
        if let Some(&part) = part_roles.get(&ancestor) {
            return Some((ancestor, part));
        }
        cursor = tree.parent(ancestor);
    }
    None
}

/// Fast `O(P)` fingerprint of the current `parts` slice + live occupants + `keys` map so
/// steady-state frames can skip full topology rebuilding when nothing structurally changed.
fn compute_parts_fingerprint(
    tree: &UiTree,
    root: NodeId,
    parts: &[PartBinding],
    keys: &FxHashMap<NodeId, RowKey>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    root.hash(&mut hasher);
    tree.occupant_id(root).hash(&mut hasher);
    parts.len().hash(&mut hasher);
    for part in parts {
        part.owner.part.0.hash(&mut hasher);
        part.node.hash(&mut hasher);
        tree.occupant_id(part.node).hash(&mut hasher);
        tree.parent(part.node).hash(&mut hasher);
        if let Some(key) = keys.get(&part.node) {
            1u8.hash(&mut hasher);
            key.hash(&mut hasher);
        } else {
            0u8.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Rebuilds the unified nearest-boundary ownership topology in linear `O(P * depth)` time
/// using reusable scratch buffers (0 B once warmed up).
///
/// Enforces:
/// - Nested `sortable_list` inside another list/item/overlay/indicator is excluded along with all
///   items and handles inside it (never escaping to outer lists/items).
/// - Nested `sortable_item` inside another item/overlay/indicator is excluded along with its handles.
/// - Explicit containers require non-missing, unique keys to participate in cross-container moves;
///   duplicate-key explicit containers are marked `duplicate_key = true`.
/// - Duplicate item keys within the same container are isolated (`key_valid = false`, `duplicate_key = true`).
pub(crate) fn ensure_topology(
    tree: &UiTree,
    root: NodeId,
    parts: &[PartBinding],
    keys: &FxHashMap<NodeId, RowKey>,
    scratch: &mut GeometryScratch,
) {
    let fp = compute_parts_fingerprint(tree, root, parts, keys);
    if fp == scratch.topology_parts_fingerprint && !scratch.owned_lists.is_empty() {
        return;
    }
    rebuild_topology(tree, root, parts, keys, scratch, fp);
}

pub(crate) fn rebuild_topology(
    tree: &UiTree,
    root: NodeId,
    parts: &[PartBinding],
    keys: &FxHashMap<NodeId, RowKey>,
    scratch: &mut GeometryScratch,
    fingerprint: u64,
) {
    scratch.topology_parts_fingerprint = fingerprint;
    scratch.part_roles.clear();
    scratch.owned_lists.clear();
    scratch.owned_items.clear();
    scratch.owned_handles.clear();
    scratch.list_by_node.clear();
    scratch.item_by_node.clear();
    scratch.handle_by_node.clear();
    scratch.list_key_counts.clear();
    scratch.item_key_counts.clear();
    scratch.global_item_key_counts.clear();
    scratch.raw_items.clear();
    scratch.list_cursors.clear();

    for part in parts {
        if tree.kind(part.node).is_some() && within(tree, part.node, root) {
            scratch.part_roles.insert(part.node, part.owner.part);
        }
    }

    // Pass 1: Owned explicit `sortable_list` containers (nearest structural boundary must be root).
    let mut has_explicit_lists = false;
    for part in parts {
        if part.owner.part != SORTABLE_LIST || !scratch.part_roles.contains_key(&part.node) {
            continue;
        }
        if nearest_boundary_ancestor(tree, root, part.node, &scratch.part_roles).is_some() {
            continue;
        }
        let Some(occupant) = tree.occupant_id(part.node) else {
            continue;
        };
        has_explicit_lists = true;
        let key = keys.get(&part.node).cloned();
        if let Some(ref k) = key {
            *scratch.list_key_counts.entry(k.clone()).or_insert(0) += 1;
        }
        let idx = scratch.owned_lists.len();
        scratch.list_by_node.insert(part.node, idx);
        scratch.owned_lists.push(OwnedListMeta {
            node: part.node,
            occupant,
            explicit_list: true,
            key,
            key_valid: true,
            duplicate_key: false,
            items_start: 0,
            items_end: 0,
        });
    }

    if !has_explicit_lists {
        if let Some(occupant) = tree.occupant_id(root) {
            scratch.list_by_node.insert(root, 0);
            scratch.owned_lists.push(OwnedListMeta {
                node: root,
                occupant,
                explicit_list: false,
                key: None,
                key_valid: true,
                duplicate_key: false,
                items_start: 0,
                items_end: 0,
            });
        }
    } else {
        for list in &mut scratch.owned_lists {
            match &list.key {
                None => {
                    list.key_valid = false;
                    list.duplicate_key = false;
                }
                Some(k) => {
                    let count = scratch.list_key_counts.get(k).copied().unwrap_or(0);
                    list.duplicate_key = count > 1;
                    list.key_valid = count == 1;
                }
            }
        }
    }

    // Pass 2: Owned `sortable_item` nodes grouped linearly into contiguous per-list slices.
    scratch.list_cursors.resize(scratch.owned_lists.len(), 0);
    for part in parts {
        if part.owner.part != SORTABLE_ITEM || !scratch.part_roles.contains_key(&part.node) {
            continue;
        }
        let nearest = nearest_boundary_ancestor(tree, root, part.node, &scratch.part_roles);
        let list_index = if has_explicit_lists {
            match nearest {
                Some((anc, SORTABLE_LIST)) => match scratch.list_by_node.get(&anc).copied() {
                    Some(idx) => idx,
                    None => continue,
                },
                _ => continue,
            }
        } else if nearest.is_none() && !scratch.owned_lists.is_empty() {
            0
        } else {
            continue;
        };
        let Some(occupant) = tree.occupant_id(part.node) else {
            continue;
        };
        scratch.list_cursors[list_index] += 1;
        scratch.raw_items.push((part.node, occupant, list_index));
    }

    // Compute contiguous slice ranges per list in O(L).
    let mut offset = 0usize;
    for (list_idx, list) in scratch.owned_lists.iter_mut().enumerate() {
        let count = scratch.list_cursors[list_idx];
        list.items_start = offset;
        list.items_end = offset + count;
        scratch.list_cursors[list_idx] = offset;
        offset += count;
    }

    // Place items into their contiguous per-list slots in O(N) while preserving authored order.
    let placeholder_occ = scratch
        .owned_lists
        .first()
        .map(|l| l.occupant)
        .unwrap_or_else(|| {
            tree.occupant_id(root)
                .expect("sortable root occupant must exist")
        });
    scratch.owned_items.resize(
        offset,
        OwnedItemMeta {
            node: root,
            occupant: placeholder_occ,
            list_index: 0,
            index_in_list: 0,
            handle: None,
            key: None,
            key_valid: false,
            duplicate_key: false,
        },
    );
    for idx in 0..scratch.raw_items.len() {
        let (item_node, occupant, list_index) = scratch.raw_items[idx];
        let slot = scratch.list_cursors[list_index];
        scratch.list_cursors[list_index] += 1;
        let index_in_list = slot - scratch.owned_lists[list_index].items_start;
        let key = keys.get(&item_node).cloned();
        if let Some(ref k) = key {
            *scratch
                .item_key_counts
                .entry((list_index, k.clone()))
                .or_insert(0) += 1;
            *scratch.global_item_key_counts.entry(k.clone()).or_insert(0) += 1;
        }
        scratch.owned_items[slot] = OwnedItemMeta {
            node: item_node,
            occupant,
            list_index,
            index_in_list,
            handle: None,
            key,
            key_valid: false,
            duplicate_key: false,
        };
        scratch.item_by_node.insert(item_node, slot);
    }

    for item in &mut scratch.owned_items {
        match &item.key {
            None => {
                item.key_valid = false;
                item.duplicate_key = false;
            }
            Some(k) => {
                let count = scratch
                    .item_key_counts
                    .get(&(item.list_index, k.clone()))
                    .copied()
                    .unwrap_or(0);
                item.duplicate_key = count > 1;
                item.key_valid = count == 1;
            }
        }
    }

    // Pass 3: Owned `sortable_handle` nodes (strictly whose nearest boundary is an owned item).
    for part in parts {
        if part.owner.part != SORTABLE_HANDLE || !scratch.part_roles.contains_key(&part.node) {
            continue;
        }
        let Some((anc, SORTABLE_ITEM)) =
            nearest_boundary_ancestor(tree, root, part.node, &scratch.part_roles)
        else {
            continue;
        };
        let Some(&item_idx) = scratch.item_by_node.get(&anc) else {
            continue;
        };
        if scratch.owned_items[item_idx].handle.is_none() {
            scratch.owned_items[item_idx].handle = Some(part.node);
            scratch.owned_handles.push((part.node, item_idx));
            scratch.handle_by_node.insert(part.node, item_idx);
        }
    }

    // Pre-reserve per-drag scratch buffers to `owned_lists.len()` / `owned_items.len()` so
    // steady-state cross-row dragging & auto-scroll NEVER resize or allocate on the hot path!
    let list_cap = scratch.owned_lists.len();
    let item_cap = scratch.owned_items.len();
    if scratch.lists.capacity() < list_cap {
        scratch.lists.reserve(list_cap - scratch.lists.len());
    }
    if scratch.items.capacity() < item_cap {
        scratch.items.reserve(item_cap - scratch.items.len());
    }
    if scratch.desired_offsets.capacity() < item_cap {
        scratch
            .desired_offsets
            .reserve(item_cap - scratch.desired_offsets.len());
    }
    if scratch.displacements.capacity() < item_cap {
        scratch
            .displacements
            .reserve(item_cap - scratch.displacements.len());
    }
    if scratch.desired_map.capacity() < item_cap {
        scratch
            .desired_map
            .reserve(item_cap - scratch.desired_map.len());
    }
    if scratch.displaced_set.capacity() < item_cap {
        scratch
            .displaced_set
            .reserve(item_cap - scratch.displaced_set.len());
    }

    // Pass 4: Compute linear structural order signature over owned lists & items.
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    for list in &scratch.owned_lists {
        0u8.hash(&mut hasher);
        list.node.hash(&mut hasher);
        list.occupant.hash(&mut hasher);
        list.key.hash(&mut hasher);
    }
    for item in &scratch.owned_items {
        1u8.hash(&mut hasher);
        item.list_index.hash(&mut hasher);
        item.node.hash(&mut hasher);
        item.occupant.hash(&mut hasher);
        item.key.hash(&mut hasher);
    }
    scratch.order_signature = hasher.finish();
}

/// Resolves the actual scrollable host node for edge auto-scroll when hovering `list_node`.
/// Supports all 3 Kanban scroll topologies:
/// 1. `scroll_view > SortableList` (ancestor scroll -> returns ancestor `scroll_view`)
/// 2. `scroll_view(part sortable_list)` (self scroll -> returns `list_node`)
/// 3. `SortableList > scroll_view` (descendant scroll -> returns descendant `scroll_view`)
pub(crate) fn resolve_list_scroll_target(tree: &UiTree, root: NodeId, list_node: NodeId) -> NodeId {
    if tree.scroll_axes(list_node) != [false, false] {
        return list_node;
    }
    // Check if an ancestor inside or at `root` scrolls, returning that actual scrollable ancestor!
    let mut cursor = tree.parent(list_node);
    while let Some(ancestor) = cursor {
        if tree.scroll_axes(ancestor) != [false, false] {
            return ancestor;
        }
        if ancestor == root {
            break;
        }
        cursor = tree.parent(ancestor);
    }
    // Otherwise check direct / shallow descendant scroll_view (depth <= 2, 0-alloc).
    for &child in tree.children(list_node) {
        if tree.scroll_axes(child) != [false, false] {
            return child;
        }
        for &grandchild in tree.children(child) {
            if tree.scroll_axes(grandchild) != [false, false] {
                return grandchild;
            }
        }
    }
    list_node
}

/// Resolves a container's main-axis orientation from `effective_flow_axis` (honoring container
/// queries), falling back to flex direction when untopologized, then `default`.
pub(crate) fn container_orientation(
    tree: &UiTree,
    node: NodeId,
    default: Orientation,
) -> Orientation {
    if let Some(axis) = tree.effective_flow_axis(node) {
        return match axis {
            LayoutAxis::X => Orientation::Horizontal,
            LayoutAxis::Y => Orientation::Vertical,
        };
    }
    if let Some(style) = tree.style(node)
        && style.topology.is_none()
    {
        return match style.flex_direction {
            FlexDirection::Row | FlexDirection::RowReverse => Orientation::Horizontal,
            FlexDirection::Column | FlexDirection::ColumnReverse => Orientation::Vertical,
        };
    }
    default
}

pub(crate) fn refresh_geometry(
    tree: &UiTree,
    surface: NodeId,
    seat: fret_core::SeatId,
    root: NodeId,
    default_orientation: Orientation,
    scratch: &mut GeometryScratch,
) {
    scratch.lists.clear();
    scratch.items.clear();

    for meta in &scratch.owned_lists {
        let bounds = tree.visual_bounds(meta.node).unwrap_or_default();
        let orientation = container_orientation(tree, meta.node, default_orientation);
        let rtl = is_rtl(tree, meta.node);
        let scroll_target = resolve_list_scroll_target(tree, root, meta.node);
        let eligible = !meta.duplicate_key
            && tree.is_painted(meta.node)
            && ControlAdmission::Routed(surface, seat).allows(
                tree,
                meta.node,
                Interaction::Pointer,
            );
        let resolved_gap = tree
            .effective_layout_gap(meta.node)
            .map(|[col_gap, row_gap]| match orientation {
                Orientation::Vertical => row_gap,
                Orientation::Horizontal => col_gap,
            })
            .unwrap_or(0.0);
        scratch.lists.push(ContainerGeo {
            node: meta.node,
            occupant: meta.occupant,
            explicit_list: meta.explicit_list,
            bounds,
            orientation,
            rtl,
            gap: resolved_gap,
            scroll_target,
            eligible,
            key_valid: meta.key_valid,
            duplicate_key: meta.duplicate_key,
            items_start: meta.items_start,
            items_end: meta.items_end,
        });
    }

    for meta in &scratch.owned_items {
        let list_eligible = scratch
            .lists
            .get(meta.list_index)
            .is_some_and(|list| list.eligible);
        let eligible = meta.key_valid
            && list_eligible
            && tree.is_painted(meta.node)
            && ControlAdmission::Routed(surface, seat).allows(
                tree,
                meta.node,
                Interaction::Pointer,
            );
        let bounds = tree.visual_bounds(meta.node).unwrap_or_default();
        scratch.items.push(ItemGeo {
            node: meta.node,
            occupant: meta.occupant,
            list_index: meta.list_index,
            index_in_list: meta.index_in_list,
            bounds,
            eligible,
        });
    }

    // Refine each list's main-axis gap: prefer actual resolved layout gap, falling back to
    // adjacent item spacing when the layout gap is zero (e.g. margin-separated items).
    for list_idx in 0..scratch.lists.len() {
        let list = scratch.lists[list_idx];
        if list.gap == 0.0 && list.item_count() >= 2 {
            let first = scratch.items[list.items_start].bounds;
            let second = scratch.items[list.items_start + 1].bounds;
            let sampled = match list.orientation {
                Orientation::Vertical => (second.y - (first.y + first.height)).max(0.0),
                Orientation::Horizontal => {
                    if list.rtl {
                        (first.x - (second.x + second.width)).max(0.0)
                    } else {
                        (second.x - (first.x + first.width)).max(0.0)
                    }
                }
            };
            scratch.lists[list_idx].gap = sampled;
        }
    }
}

/// Checks whether a cross-container transition between `from_list` and `to_list` is allowed
/// under key-uniqueness isolation rules.
pub(crate) fn container_transition_allowed(
    scratch: &GeometryScratch,
    from_list_index: usize,
    to_list_index: usize,
) -> bool {
    let Some(from_list) = scratch.lists.get(from_list_index) else {
        return false;
    };
    let Some(to_list) = scratch.lists.get(to_list_index) else {
        return false;
    };
    if !to_list.eligible {
        return false;
    }
    if from_list_index == to_list_index {
        !from_list.duplicate_key
    } else {
        from_list.key_valid && to_list.key_valid
    }
}

pub(crate) fn rect_center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn rect_corners(rect: Rect) -> [[f32; 2]; 4] {
    [
        [rect.x, rect.y],
        [rect.x + rect.width, rect.y],
        [rect.x, rect.y + rect.height],
        [rect.x + rect.width, rect.y + rect.height],
    ]
}

fn dist_sq(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn corners_distance(a: Rect, b: Rect) -> f32 {
    let ac = rect_corners(a);
    let bc = rect_corners(b);
    let mut sum = 0.0_f32;
    for i in 0..4 {
        let dx = ac[i][0] - bc[i][0];
        let dy = ac[i][1] - bc[i][1];
        sum += dx.hypot(dy);
    }
    sum
}

/// Tests whether an item has at least one visible point inside ancestor clips/scroll viewports.
pub(crate) fn item_visible_in_clips(tree: &UiTree, item: ItemGeo) -> bool {
    let r = item.bounds;
    if r.width <= 0.0 || r.height <= 0.0 {
        return false;
    }
    let cx = r.x + r.width * 0.5;
    let cy = r.y + r.height * 0.5;
    if tree.point_passes_clips(item.node, [cx, cy]) {
        return true;
    }
    let eps_x = (r.width * 0.1).clamp(0.25, 1.0);
    let eps_y = (r.height * 0.1).clamp(0.25, 1.0);
    let probes = [
        [cx, r.y + eps_y],
        [cx, r.y + r.height - eps_y],
        [r.x + eps_x, cy],
        [r.x + r.width - eps_x, cy],
        [r.x + eps_x, r.y + eps_y],
        [r.x + r.width - eps_x, r.y + eps_y],
        [r.x + eps_x, r.y + r.height - eps_y],
        [r.x + r.width - eps_x, r.y + r.height - eps_y],
    ];
    probes
        .into_iter()
        .any(|pt| tree.point_passes_clips(item.node, pt))
}

/// Card-sized virtual insertion slot inside an empty container so tall empty columns
/// compete fairly against cards in adjacent columns under ClosestCenter / ClosestCorners.
fn empty_list_virtual_slot(list: ContainerGeo, active_rect: Rect, sample: [f32; 2]) -> Rect {
    let slot_w = if active_rect.width > 0.0 {
        active_rect.width.min(list.bounds.width.max(1.0))
    } else {
        list.bounds.width.clamp(1.0, 180.0)
    };
    let slot_h = if active_rect.height > 0.0 {
        active_rect.height.min(list.bounds.height.max(1.0))
    } else {
        list.bounds.height.clamp(1.0, 48.0)
    };
    let max_x = (list.bounds.x + list.bounds.width - slot_w).max(list.bounds.x);
    let max_y = (list.bounds.y + list.bounds.height - slot_h).max(list.bounds.y);
    let x = (sample[0] - slot_w * 0.5).clamp(list.bounds.x, max_x);
    let y = (sample[1] - slot_h * 0.5).clamp(list.bounds.y, max_y);
    Rect::new(x, y, slot_w, slot_h)
}

/// Resolves RTL-aware `Before` / `After` edge along a container's main axis.
pub(crate) fn resolve_edge(list: ContainerGeo, item_rect: Rect, sample: [f32; 2]) -> DropEdge {
    match list.orientation {
        Orientation::Vertical => {
            let mid = item_rect.y + item_rect.height * 0.5;
            if sample[1] < mid {
                DropEdge::Before
            } else {
                DropEdge::After
            }
        }
        Orientation::Horizontal => {
            let mid = item_rect.x + item_rect.width * 0.5;
            let before = if list.rtl {
                sample[0] > mid
            } else {
                sample[0] < mid
            };
            if before {
                DropEdge::Before
            } else {
                DropEdge::After
            }
        }
    }
}

/// Computes destination index for host `remove(from_index); insert(to_index)` semantics
/// relative to the item's current live layout slot (`live_list_index`, `live_index`).
pub(crate) fn compute_to_index(
    live_list_index: usize,
    live_index: usize,
    to_list_index: usize,
    target_item_index: usize,
    edge: DropEdge,
) -> usize {
    if edge == DropEdge::Inside {
        return 0;
    }
    if live_list_index == to_list_index {
        if target_item_index == live_index {
            return live_index;
        }
        if target_item_index > live_index {
            match edge {
                DropEdge::Before => target_item_index.saturating_sub(1),
                DropEdge::After | DropEdge::Inside => target_item_index,
            }
        } else {
            match edge {
                DropEdge::Before | DropEdge::Inside => target_item_index,
                DropEdge::After => target_item_index + 1,
            }
        }
    } else {
        match edge {
            DropEdge::Before | DropEdge::Inside => target_item_index,
            DropEdge::After => target_item_index + 1,
        }
    }
}

fn list_has_eligible_items(scratch: &GeometryScratch, list: ContainerGeo) -> bool {
    scratch.items[list.item_range()]
        .iter()
        .any(|item| item.eligible)
}

fn list_accepts_empty_drop(
    scratch: &GeometryScratch,
    from_list_index: usize,
    list_idx: usize,
    list: ContainerGeo,
) -> bool {
    list.explicit_list
        && list.item_count() == 0
        && container_transition_allowed(scratch, from_list_index, list_idx)
}

fn containing_visible_list(
    tree: &UiTree,
    scratch: &GeometryScratch,
    from_list_index: usize,
    point: [f32; 2],
) -> Option<usize> {
    let mut best_area = f32::INFINITY;
    let mut best_idx = None;
    for (list_idx, &list) in scratch.lists.iter().enumerate() {
        if !container_transition_allowed(scratch, from_list_index, list_idx)
            || !list.bounds.contains(point[0], point[1])
            || !tree.point_passes_clips(list.node, point)
        {
            continue;
        }
        let area = list.bounds.width.max(0.0) * list.bounds.height.max(0.0);
        if area < best_area {
            best_area = area;
            best_idx = Some(list_idx);
        }
    }
    best_idx
}

/// Resolves the best drop target in surface coordinates using the configured strategy.
/// `effective_pointer` already incorporates `axis_lock` constraints so collision and visual
/// preview never diverge.
#[allow(clippy::too_many_arguments)]
pub(crate) fn detect_collision(
    tree: &UiTree,
    strategy: CollisionStrategy,
    scratch: &GeometryScratch,
    live_list_index: usize,
    live_index: usize,
    active_rect: Rect,
    effective_pointer: [f32; 2],
) -> Option<CollisionHit> {
    let sample = if active_rect.width > 0.0 || active_rect.height > 0.0 {
        rect_center(active_rect)
    } else {
        effective_pointer
    };

    match strategy {
        CollisionStrategy::ClosestCenter | CollisionStrategy::ClosestCorners => {
            let active = if active_rect.width > 0.0 || active_rect.height > 0.0 {
                active_rect
            } else {
                Rect::new(effective_pointer[0], effective_pointer[1], 1.0, 1.0)
            };
            let score_rect = |target: Rect| match strategy {
                CollisionStrategy::ClosestCenter => dist_sq(sample, rect_center(target)),
                CollisionStrategy::ClosestCorners => corners_distance(active, target),
                CollisionStrategy::PointerWithin => unreachable!(),
            };

            // 1. Container-first check: when the dragged sample is physically inside an eligible
            //    visible container, resolve within that container so tall empty columns never
            //    lose to items in adjacent columns.
            if let Some(list_idx) = containing_visible_list(tree, scratch, live_list_index, sample)
            {
                let list = scratch.lists[list_idx];
                if list.item_count() == 0 && list.explicit_list {
                    return Some(CollisionHit {
                        to_list_index: list_idx,
                        to_list_node: list.node,
                        hovered_item_index: None,
                        hovered_item_node: None,
                        to_index: 0,
                        edge: DropEdge::Inside,
                    });
                }
                if list_has_eligible_items(scratch, list) {
                    let mut best_score = f32::INFINITY;
                    let mut best: Option<CollisionHit> = None;
                    for item_idx in list.item_range() {
                        let item = scratch.items[item_idx];
                        if !item.eligible || !item_visible_in_clips(tree, item) {
                            continue;
                        }
                        let score = score_rect(item.bounds);
                        if score < best_score {
                            best_score = score;
                            let edge = resolve_edge(list, item.bounds, sample);
                            let to_index = compute_to_index(
                                live_list_index,
                                live_index,
                                list_idx,
                                item.index_in_list,
                                edge,
                            );
                            best = Some(CollisionHit {
                                to_list_index: list_idx,
                                to_list_node: list.node,
                                hovered_item_index: Some(item_idx),
                                hovered_item_node: Some(item.node),
                                to_index,
                                edge,
                            });
                        }
                    }
                    if best.is_some() {
                        return best;
                    }
                }
            }

            // 2. Global fallback across all eligible visible items and empty columns (using
            //    card-sized virtual slots for empty columns so tall columns stay fair).
            let mut best_score = f32::INFINITY;
            let mut best: Option<CollisionHit> = None;

            for (item_idx, &item) in scratch.items.iter().enumerate() {
                if !item.eligible
                    || !container_transition_allowed(scratch, live_list_index, item.list_index)
                    || !item_visible_in_clips(tree, item)
                {
                    continue;
                }
                let score = score_rect(item.bounds);
                if score < best_score {
                    best_score = score;
                    let list = scratch.lists[item.list_index];
                    let edge = resolve_edge(list, item.bounds, sample);
                    let to_index = compute_to_index(
                        live_list_index,
                        live_index,
                        item.list_index,
                        item.index_in_list,
                        edge,
                    );
                    best = Some(CollisionHit {
                        to_list_index: item.list_index,
                        to_list_node: list.node,
                        hovered_item_index: Some(item_idx),
                        hovered_item_node: Some(item.node),
                        to_index,
                        edge,
                    });
                }
            }

            for (list_idx, &list) in scratch.lists.iter().enumerate() {
                if !list_accepts_empty_drop(scratch, live_list_index, list_idx, list) {
                    continue;
                }
                let slot = empty_list_virtual_slot(list, active, sample);
                let score = score_rect(slot);
                if score < best_score {
                    best_score = score;
                    best = Some(CollisionHit {
                        to_list_index: list_idx,
                        to_list_node: list.node,
                        hovered_item_index: None,
                        hovered_item_node: None,
                        to_index: 0,
                        edge: DropEdge::Inside,
                    });
                }
            }
            best
        }
        CollisionStrategy::PointerWithin => {
            let mut best_area = f32::INFINITY;
            let mut best_item: Option<CollisionHit> = None;

            for (item_idx, &item) in scratch.items.iter().enumerate() {
                if !item.eligible
                    || !container_transition_allowed(scratch, live_list_index, item.list_index)
                    || !item
                        .bounds
                        .contains(effective_pointer[0], effective_pointer[1])
                    || !tree.point_passes_clips(item.node, effective_pointer)
                {
                    continue;
                }
                let area = item.bounds.width.max(0.0) * item.bounds.height.max(0.0);
                if area < best_area {
                    best_area = area;
                    let list = scratch.lists[item.list_index];
                    let edge = resolve_edge(list, item.bounds, effective_pointer);
                    let to_index = compute_to_index(
                        live_list_index,
                        live_index,
                        item.list_index,
                        item.index_in_list,
                        edge,
                    );
                    best_item = Some(CollisionHit {
                        to_list_index: item.list_index,
                        to_list_node: list.node,
                        hovered_item_index: Some(item_idx),
                        hovered_item_node: Some(item.node),
                        to_index,
                        edge,
                    });
                }
            }
            if best_item.is_some() {
                return best_item;
            }

            // Fall back to enclosing eligible visible container (including implicit root list for
            // gap/trailing nearest-item snapping inside visible content bounds).
            let list_idx =
                containing_visible_list(tree, scratch, live_list_index, effective_pointer)?;
            let list = scratch.lists[list_idx];
            if list.item_count() == 0 {
                return list.explicit_list.then_some(CollisionHit {
                    to_list_index: list_idx,
                    to_list_node: list.node,
                    hovered_item_index: None,
                    hovered_item_node: None,
                    to_index: 0,
                    edge: DropEdge::Inside,
                });
            }
            let mut nearest_dist = f32::INFINITY;
            let mut nearest: Option<CollisionHit> = None;
            for item_idx in list.item_range() {
                let item = scratch.items[item_idx];
                if !item.eligible || !item_visible_in_clips(tree, item) {
                    continue;
                }
                let score = dist_sq(effective_pointer, rect_center(item.bounds));
                if score < nearest_dist {
                    nearest_dist = score;
                    let edge = resolve_edge(list, item.bounds, effective_pointer);
                    let to_index = compute_to_index(
                        live_list_index,
                        live_index,
                        list_idx,
                        item.index_in_list,
                        edge,
                    );
                    nearest = Some(CollisionHit {
                        to_list_index: list_idx,
                        to_list_node: list.node,
                        hovered_item_index: Some(item_idx),
                        hovered_item_node: Some(item.node),
                        to_index,
                        edge,
                    });
                }
            }
            nearest
        }
    }
}

fn axis_step_vector(list: ContainerGeo, step: f32) -> [f32; 2] {
    match list.orientation {
        Orientation::Vertical => [0.0, step],
        Orientation::Horizontal => [if list.rtl { -step } else { step }, 0.0],
    }
}

/// Computes target visual displacement offsets for every displaced sibling into
/// `scratch.desired_offsets` without allocating.
pub(crate) fn compute_sibling_displacements(
    scratch: &mut GeometryScratch,
    source_node: NodeId,
    live_list_index: usize,
    live_index: usize,
    source_size: [f32; 2],
    hit: Option<CollisionHit>,
) {
    scratch.desired_offsets.clear();
    let Some(hit) = hit else {
        return;
    };
    let Some(&from_list) = scratch.lists.get(live_list_index) else {
        return;
    };
    let Some(&to_list) = scratch.lists.get(hit.to_list_index) else {
        return;
    };

    let from_extent = match from_list.orientation {
        Orientation::Vertical => source_size[1],
        Orientation::Horizontal => source_size[0],
    };
    let to_extent = match to_list.orientation {
        Orientation::Vertical => source_size[1],
        Orientation::Horizontal => source_size[0],
    };
    let from_step = from_extent + from_list.gap;
    let to_step = to_extent + to_list.gap;

    if live_list_index == hit.to_list_index {
        let to_index = hit.to_index;
        if to_index == live_index {
            return;
        }
        let delta = if to_index > live_index {
            axis_step_vector(from_list, -from_step)
        } else {
            axis_step_vector(from_list, from_step)
        };
        let range = if to_index > live_index {
            (live_index + 1)..=to_index
        } else {
            to_index..=(live_index.saturating_sub(1))
        };
        for item_idx in from_list.item_range() {
            let item = scratch.items[item_idx];
            if item.node != source_node && range.contains(&item.index_in_list) {
                scratch.desired_offsets.push((item.occupant, delta));
            }
        }
    } else {
        // Close gap in source list for items after `live_index`.
        let close_delta = axis_step_vector(from_list, -from_step);
        for item_idx in from_list.item_range() {
            let item = scratch.items[item_idx];
            if item.node != source_node && item.index_in_list > live_index {
                scratch.desired_offsets.push((item.occupant, close_delta));
            }
        }
        // Open slot in destination list for items at or after `hit.to_index`.
        let open_delta = axis_step_vector(to_list, to_step);
        for item_idx in to_list.item_range() {
            let item = scratch.items[item_idx];
            if item.node != source_node && item.index_in_list >= hit.to_index {
                scratch.desired_offsets.push((item.occupant, open_delta));
            }
        }
    }
}

/// Computes the surface-space insertion slot rectangle for keyboard preview positioning,
/// honoring trailing `After` append slots (`last_extent + gap`) and horizontal RTL.
pub(crate) fn compute_keyboard_slot_rect(
    scratch: &GeometryScratch,
    live_list_index: usize,
    hit: CollisionHit,
    source_size: [f32; 2],
) -> Option<Rect> {
    let list = *scratch.lists.get(hit.to_list_index)?;
    let [w, h] = source_size;
    if hit.edge == DropEdge::Inside || hit.hovered_item_index.is_none() {
        let x = match list.orientation {
            Orientation::Horizontal if list.rtl => list.bounds.x + list.bounds.width - w,
            _ => list.bounds.x,
        };
        return Some(Rect::new(x, list.bounds.y, w, h));
    }
    let item_idx = hit.hovered_item_index?;
    let item = scratch.items[item_idx];
    let rect = item.bounds;
    let is_cross_list_append = hit.to_list_index != live_list_index
        && hit.edge == DropEdge::After
        && hit.to_index >= list.item_count();
    if is_cross_list_append {
        return Some(match list.orientation {
            Orientation::Vertical => Rect::new(rect.x, rect.y + rect.height + list.gap, w, h),
            Orientation::Horizontal => {
                let x = if list.rtl {
                    rect.x - list.gap - w
                } else {
                    rect.x + rect.width + list.gap
                };
                Rect::new(x, rect.y, w, h)
            }
        });
    }
    let x = match list.orientation {
        Orientation::Horizontal if list.rtl => rect.x + rect.width - w,
        _ => rect.x,
    };
    Some(Rect::new(x, rect.y, w, h))
}

/// Computes the surface-space rectangle for `sortable_drop_indicator` in `displacement: .Indicator`.
pub(crate) fn compute_indicator_rect(
    scratch: &GeometryScratch,
    hit: CollisionHit,
    thickness: f32,
) -> Option<Rect> {
    let list = *scratch.lists.get(hit.to_list_index)?;
    let thickness = if thickness.is_finite() && thickness > 0.0 {
        thickness.clamp(1.0, 8.0)
    } else {
        2.0
    };
    if hit.edge == DropEdge::Inside || hit.hovered_item_index.is_none() {
        let inset = 8.0_f32
            .min(list.bounds.width * 0.25)
            .min(list.bounds.height * 0.25);
        return Some(match list.orientation {
            Orientation::Vertical => Rect::new(
                list.bounds.x + inset,
                list.bounds.y + inset,
                (list.bounds.width - inset * 2.0).max(thickness),
                thickness,
            ),
            Orientation::Horizontal => {
                let x = if list.rtl {
                    list.bounds.x + list.bounds.width - inset - thickness
                } else {
                    list.bounds.x + inset
                };
                Rect::new(
                    x,
                    list.bounds.y + inset,
                    thickness,
                    (list.bounds.height - inset * 2.0).max(thickness),
                )
            }
        });
    }

    let item_idx = hit.hovered_item_index?;
    let item = scratch.items[item_idx];
    let rect = item.bounds;
    match list.orientation {
        Orientation::Vertical => {
            let edge_y = match hit.edge {
                DropEdge::Before => {
                    if item.index_in_list > 0 {
                        let prev = scratch.items[item_idx - 1].bounds;
                        (prev.y + prev.height + rect.y) * 0.5
                    } else {
                        rect.y
                    }
                }
                DropEdge::After | DropEdge::Inside => {
                    if item_idx + 1 < list.items_end {
                        let next = scratch.items[item_idx + 1].bounds;
                        (rect.y + rect.height + next.y) * 0.5
                    } else {
                        rect.y + rect.height
                    }
                }
            };
            Some(Rect::new(
                rect.x,
                edge_y - thickness * 0.5,
                rect.width.max(thickness),
                thickness,
            ))
        }
        Orientation::Horizontal => {
            let leading = if list.rtl {
                rect.x + rect.width
            } else {
                rect.x
            };
            let trailing = if list.rtl {
                rect.x
            } else {
                rect.x + rect.width
            };
            let edge_x = match hit.edge {
                DropEdge::Before => {
                    if item.index_in_list > 0 {
                        let prev = scratch.items[item_idx - 1].bounds;
                        let prev_trailing = if list.rtl {
                            prev.x
                        } else {
                            prev.x + prev.width
                        };
                        (prev_trailing + leading) * 0.5
                    } else {
                        leading
                    }
                }
                DropEdge::After | DropEdge::Inside => {
                    if item_idx + 1 < list.items_end {
                        let next = scratch.items[item_idx + 1].bounds;
                        let next_leading = if list.rtl {
                            next.x + next.width
                        } else {
                            next.x
                        };
                        (trailing + next_leading) * 0.5
                    } else {
                        trailing
                    }
                }
            };
            Some(Rect::new(
                edge_x - thickness * 0.5,
                rect.y,
                thickness,
                rect.height.max(thickness),
            ))
        }
    }
}
