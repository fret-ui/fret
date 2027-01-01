//! Pointer drag-drop and accessible keyboard/gamepad DnD state machine for `headless::Sortable`.

use crate::controls::ControlAdmission;
use std::sync::Arc;

use fret_core::{
    ChangeSource, EventKind, InputEvent, InputRoutePolicy, KeyCode, NavDirection, NodeId,
    OccupantId, PointerButton, SeatId, SeatStamp, TransactionId, UiTree,
    behaviors::Interaction,
    input::{AuthoredEventInput, CaptureEdgeScrollOverride, PointerLease, SequencePhase},
    semantics::Orientation,
};
use fret_data::UiValue;
use fret_render::Rect;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlId, ControlState, EditOrigin, RowKey, controls::Behavior,
    runtime::RoutedInput,
};

use super::{
    Sortable,
    geometry::{
        CollisionHit, DisplacementMode, DropEdge, compute_keyboard_slot_rect,
        compute_sibling_displacements, container_transition_allowed, detect_collision,
        ensure_topology, rect_center, refresh_geometry,
    },
};

struct KeyboardLiftRequest {
    surface: NodeId,
    seat: SeatId,
    item: ItemOccupant,
    handle_identity: Option<DelegatedHandleIdentity>,
    focus_node: NodeId,
    source: ChangeSource,
}

/// Active drag modality for a live sortable drag session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DragMode {
    Pointer,
    Keyboard,
}

impl DragMode {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Pointer => "pointer",
            Self::Keyboard => "keyboard",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ItemOccupant {
    pub(super) identity: OccupantId,
    pub(super) key: RowKey,
}

impl ItemOccupant {
    pub(super) fn node(&self) -> NodeId {
        self.identity.node()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ContainerOccupant {
    pub(super) identity: OccupantId,
    pub(super) explicit_list: bool,
    pub(super) key: Option<RowKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedTarget {
    pub(super) container: ContainerOccupant,
    pub(super) to_index: usize,
    pub(super) hovered_item: Option<ItemOccupant>,
    pub(super) edge: DropEdge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DelegatedHandleIdentity {
    pub(super) handle: OccupantId,
    pub(super) target: OccupantId,
}

#[derive(Debug)]
pub(super) struct ActiveDrag {
    pub(super) surface: NodeId,
    pub(super) seat_stamp: SeatStamp,
    pub(super) mode: DragMode,
    /// Immutable transaction origin captured at initial lift.
    pub(super) origin_key: RowKey,
    pub(super) origin_container: Option<RowKey>,
    pub(super) origin_index: usize,
    pub(super) source_orientation: Orientation,
    pub(super) source_lift_origin: [f32; 2],
    /// Live layout slot of the dragged item (updates if host mutates list live on `drag_over`).
    pub(super) source: ItemOccupant,
    pub(super) live_container_node: NodeId,
    pub(super) live_container: Option<RowKey>,
    pub(super) live_index: usize,
    pub(super) source_size: [f32; 2],
    /// Delegated handle identity recorded at press/lift (validated across sync/reconcile/commit).
    pub(super) handle_identity: Option<DelegatedHandleIdentity>,
    /// Authorized focus target during keyboard drag (blurring out cancels the keyboard drag).
    pub(super) focus_anchor: Option<OccupantId>,
    /// Pointer-only state (`None` in keyboard mode).
    pub(super) lease: Option<PointerLease>,
    /// Press anchor while waiting to cross tap slop; `None` once promoted to active drag.
    pub(super) pending_anchor: Option<[f32; 2]>,
    pub(super) grab_offset: [f32; 2],
    pub(super) pointer: [f32; 2],
    pub(super) active_rect: Rect,
    /// Current valid drop destination (`None` when pointer is outside all valid targets).
    pub(super) target: Option<ResolvedTarget>,
    pub(super) last_scroll_revision: u64,
    pub(super) order_signature: u64,
    pub(super) rejected: bool,
}

impl ActiveDrag {
    pub(super) fn seat(&self) -> SeatId {
        self.seat_stamp.seat
    }

    pub(super) fn is_promoted(&self) -> bool {
        self.pending_anchor.is_none()
    }

    pub(super) fn owns_pointer(&self, input: &RoutedInput<'_>) -> bool {
        self.lease
            .is_some_and(|lease| lease.matches_input(input.pointer_route()))
    }

    /// Lightweight check used during `project(&self)` where topology is already synced.
    pub(super) fn is_live_basic(&self, tree: &UiTree, root: NodeId) -> bool {
        tree.is_seat_stamp_live(self.seat_stamp)
            && self.source.identity.is_live_in(tree)
            && tree.interaction_mount_live(self.source.node())
            && crate::runtime::within(tree, self.source.node(), root)
            && match self.lease {
                None => tree.window_has_focus(self.surface),
                Some(lease) => {
                    lease.is_pointer_live(tree) && (!self.is_promoted() || lease.has_capture(tree))
                }
            }
    }

    pub(super) fn armed_press_is_current(&self, tree: &UiTree) -> bool {
        let Some(lease) = self.lease else {
            return false;
        };
        if !lease.is_pointer_live(tree)
            || tree
                .controller_capture_token_for_device(lease.device(), lease.pointer())
                .is_some()
        {
            return false;
        }
        let gesture_ok = lease.gesture().is_none_or(|gesture| {
            tree.pointer_gesture_for_device(
                lease.surface(),
                lease.device(),
                lease.pointer(),
                lease.button(),
            ) == Some(gesture)
                && tree
                    .gesture_arena()
                    .sequence(gesture)
                    .is_some_and(|sequence| {
                        matches!(
                            sequence.phase,
                            SequencePhase::Collecting | SequencePhase::Pending
                        )
                    })
        });
        gesture_ok
            && tree
                .pointer_capture_for_device(lease.device(), lease.pointer())
                .is_some_and(|capture| capture.button == lease.button())
    }

    /// Full liveness check including lease credential, armed press sequence, handle delegation,
    /// and keyboard focus boundary.
    pub(super) fn is_live_full(
        &self,
        keys: &crate::runtime::PartKeys,
        tree: &UiTree,
        sortable: &Sortable,
        root: NodeId,
    ) -> bool {
        if !tree.is_seat_stamp_live(self.seat_stamp)
            || !self.source.identity.is_live_in(tree)
            || keys.get(&self.source.node()) != Some(&self.source.key)
            || !crate::runtime::within(tree, self.source.node(), root)
            || !ControlAdmission::Routed(self.surface, self.seat()).allows(
                tree,
                self.source.node(),
                Interaction::Pointer,
            )
        {
            return false;
        }
        if !self.handle_delegation_valid(tree, sortable) {
            return false;
        }
        match self.mode {
            DragMode::Keyboard => {
                if !tree.window_has_focus(self.surface) {
                    return false;
                }
                self.keyboard_focus_valid(tree)
            }
            DragMode::Pointer => {
                let Some(lease) = self.lease else {
                    return false;
                };
                if !lease.is_pointer_live(tree)
                    || tree.input_route_policy_for_seat(
                        self.surface,
                        self.seat(),
                        self.source.node(),
                    ) == InputRoutePolicy::EngineOnly
                {
                    return false;
                }
                if self.is_promoted() {
                    lease.has_capture(tree)
                } else {
                    self.armed_press_is_current(tree)
                }
            }
        }
    }

    pub(super) fn handle_delegation_valid(&self, tree: &UiTree, sortable: &Sortable) -> bool {
        let Some(hi) = self.handle_identity else {
            return true;
        };
        if !hi.handle.is_live_in(tree) || !hi.target.is_live_in(tree) {
            return false;
        }
        if sortable.owned_handle_for_item(self.source.node()) != Some(hi.handle.node()) {
            return false;
        }
        if Sortable::is_display_contents(tree, hi.handle.node()) {
            sortable.wrapped_handle_for(hi.handle.node()) == Some(hi.target)
        } else {
            hi.target == hi.handle
        }
    }

    pub(super) fn keyboard_focus_valid(&self, tree: &UiTree) -> bool {
        let Some(anchor) = self.focus_anchor else {
            return false;
        };
        anchor.is_live_in(tree) && tree.focused_for_seat(self.seat()) == Some(anchor.node())
    }

    pub(super) fn retire_capture(&mut self, tree: &mut UiTree) {
        if let Some(lease) = self.lease.take() {
            // Only clear edge-scroll override while capture still belongs to this lease!
            if lease.has_capture(tree) {
                let _ = tree.set_capture_edge_scroll_target(lease.device(), lease.pointer(), None);
            }
            lease.release(tree);
        }
    }

    /// True when the current valid target differs from the immutable lift origin.
    pub(super) fn has_moved(&self) -> bool {
        let Some(target) = self.target.as_ref() else {
            return false;
        };
        target.container.key != self.origin_container || target.to_index != self.origin_index
    }
}

pub(super) fn handle_aria_disabled(tree: &UiTree, start: NodeId, stop_at: NodeId) -> bool {
    let mut cur = Some(start);
    while let Some(node) = cur {
        if tree
            .control_semantics(node)
            .is_some_and(|s| s.aria_disabled)
        {
            return true;
        }
        if node == stop_at {
            break;
        }
        cur = tree.parent(node);
    }
    false
}

fn drag_start_or_cancel_payload(key: &RowKey, container: Option<&RowKey>, index: usize) -> UiValue {
    UiValue::Object(Arc::new(
        [
            (SmolStr::new_inline("key"), key.to_value()),
            (
                SmolStr::new_inline("container"),
                container.map_or(UiValue::Null, RowKey::to_value),
            ),
            (SmolStr::new_inline("index"), UiValue::I64(index as i64)),
        ]
        .into(),
    ))
}

pub(super) fn move_payload(
    key: &RowKey,
    from_container: Option<&RowKey>,
    to_container: Option<&RowKey>,
    from_index: usize,
    to_index: usize,
    edge: DropEdge,
) -> UiValue {
    UiValue::Object(Arc::new(
        [
            (SmolStr::new_inline("key"), key.to_value()),
            (
                SmolStr::new_inline("from_container"),
                from_container.map_or(UiValue::Null, RowKey::to_value),
            ),
            (
                SmolStr::new_inline("to_container"),
                to_container.map_or(UiValue::Null, RowKey::to_value),
            ),
            (
                SmolStr::new_inline("from_index"),
                UiValue::I64(from_index as i64),
            ),
            (
                SmolStr::new_inline("to_index"),
                UiValue::I64(to_index as i64),
            ),
            (SmolStr::new_inline("edge"), UiValue::from(edge.as_str())),
        ]
        .into(),
    ))
}

fn dispatch_cancel_event(
    tree: &mut UiTree,
    control: &ControlState,
    drag: &ActiveDrag,
    source: ChangeSource,
) {
    let origin = if drag.source.identity.is_live_in(tree)
        && control.keys.get(&drag.source.node()) == Some(&drag.source.key)
        && crate::runtime::within(tree, drag.source.node(), control.root)
    {
        drag.source.node()
    } else {
        control.root
    };
    let Some((owner, route)) = [origin, control.root]
        .into_iter()
        .find_map(|node| Some((node, *control.actions.get(&("cancel", node))?)))
    else {
        return;
    };
    let seat = drag.seat();
    let command_context = std::iter::successors(Some(origin), |&node| tree.parent(node))
        .find_map(|node| tree.layer_command_context(node, seat).cloned());
    route.dispatch(
        tree,
        owner,
        origin,
        &EventKind::named("cancel"),
        AuthoredEventInput {
            payload: Some(drag_start_or_cancel_payload(
                &drag.origin_key,
                drag.origin_container.as_ref(),
                drag.origin_index,
            )),
            source_kind: source,
            seat,
            surface: tree.surface_origin(drag.surface),
            tx: TransactionId::allocate(),
            point: None,
            command_context,
        },
    );
}

impl Sortable {
    pub(super) fn compute_rejected(&self, drag: &ActiveDrag) -> bool {
        if !self.preview_rejected {
            return false;
        }
        let Some(target) = drag.target.as_ref() else {
            return false;
        };
        match &self.preview_target {
            None => true,
            Some(expected) => {
                target
                    .hovered_item
                    .as_ref()
                    .is_some_and(|item| &item.key == expected)
                    || target.container.key.as_ref() == Some(expected)
                    || &drag.origin_key == expected
            }
        }
    }

    pub(super) fn apply_active_rect(
        &self,
        source_lift_origin: [f32; 2],
        source_size: [f32; 2],
        source_orientation: Orientation,
        grab_offset: [f32; 2],
        point: [f32; 2],
    ) -> Rect {
        let mut x = point[0] - grab_offset[0];
        let mut y = point[1] - grab_offset[1];
        if self.axis_lock {
            match source_orientation {
                Orientation::Vertical => x = source_lift_origin[0],
                Orientation::Horizontal => y = source_lift_origin[1],
            }
        }
        Rect::new(x, y, source_size[0], source_size[1])
    }

    pub(super) fn effective_collision_pointer(
        active_rect: Rect,
        grab_offset: [f32; 2],
    ) -> [f32; 2] {
        [
            active_rect.x + grab_offset[0],
            active_rect.y + grab_offset[1],
        ]
    }

    /// Resolves the owned `sortable_handle` (if any) directly inside `item_node` using the
    /// unified nearest-boundary topology index (`O(1)`).
    pub(super) fn owned_handle_for_item(&self, item_node: NodeId) -> Option<NodeId> {
        let &item_idx = self.scratch.item_by_node.get(&item_node)?;
        self.scratch.owned_items.get(item_idx)?.handle
    }

    /// Finds the owned `sortable_item` enclosing `node`, stopping strictly at excluded
    /// nested item/list/overlay boundaries so inner excluded parts never escape upward.
    pub(super) fn find_item_ancestor(
        &self,
        tree: &UiTree,
        root: NodeId,
        node: NodeId,
    ) -> Option<ItemOccupant> {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if current == root {
                return None;
            }
            if let Some(&item_idx) = self.scratch.item_by_node.get(&current) {
                let meta = &self.scratch.owned_items[item_idx];
                if !meta.key_valid {
                    return None;
                }
                let list = &self.scratch.owned_lists[meta.list_index];
                if list.duplicate_key {
                    return None;
                }
                return Some(ItemOccupant {
                    identity: tree.occupant_id(current)?,
                    key: meta.key.clone()?,
                });
            }
            // Stop at any non-owned structural boundary (nested item/list/overlay/indicator).
            if let Some(&part) = self.scratch.part_roles.get(&current)
                && matches!(
                    part,
                    super::SORTABLE_ITEM
                        | super::SORTABLE_LIST
                        | super::SORTABLE_OVERLAY
                        | super::SORTABLE_DROP_INDICATOR
                )
            {
                return None;
            }
            cursor = tree.parent(current);
        }
        None
    }

    /// Matches a pointer press target to an eligible owned item + optional authorized handle.
    /// Under `Display::Contents`, strictly requires the hit to be inside the authorized
    /// delegated trigger (rejecting sibling buttons under the wrapper).
    pub(super) fn item_for_handle_or_node(
        &self,
        tree: &UiTree,
        root: NodeId,
        node: NodeId,
        require_handle_if_present: bool,
    ) -> Option<(ItemOccupant, Option<DelegatedHandleIdentity>)> {
        let item = self.find_item_ancestor(tree, root, node)?;
        let handle = self.owned_handle_for_item(item.node());
        if let Some(handle_node) = handle {
            let handle_occ = tree.occupant_id(handle_node)?;
            let target_occ = if Self::is_display_contents(tree, handle_node) {
                self.wrapped_handle_for(handle_node)
                    .filter(|occ| occ.is_live_in(tree))?
            } else {
                handle_occ
            };
            if require_handle_if_present && !crate::runtime::within(tree, node, target_occ.node()) {
                return None;
            }
            Some((
                item,
                Some(DelegatedHandleIdentity {
                    handle: handle_occ,
                    target: target_occ,
                }),
            ))
        } else {
            Some((item, None))
        }
    }

    fn resolved_target_from_hit(&self, tree: &UiTree, hit: CollisionHit) -> Option<ResolvedTarget> {
        let list_meta = self.scratch.owned_lists.get(hit.to_list_index)?;
        let container = ContainerOccupant {
            identity: tree.occupant_id(list_meta.node)?,
            explicit_list: list_meta.explicit_list,
            key: if list_meta.explicit_list {
                list_meta.key.clone()
            } else {
                None
            },
        };
        let hovered_item = match hit.hovered_item_index {
            Some(item_idx) => {
                let item_meta = self.scratch.owned_items.get(item_idx)?;
                Some(ItemOccupant {
                    identity: tree.occupant_id(item_meta.node)?,
                    key: item_meta.key.clone()?,
                })
            }
            None => None,
        };
        Some(ResolvedTarget {
            container,
            to_index: hit.to_index,
            hovered_item,
            edge: hit.edge,
        })
    }

    /// Re-resolves the dragged source item's current live layout slot, recovering by stable
    /// key if the host recreated/reparented the item across columns during live reorder.
    fn sync_live_source_slot(&self, tree: &UiTree, drag: &mut ActiveDrag) -> Option<usize> {
        // 1. Direct live occupant check.
        if drag.source.identity.is_live_in(tree)
            && let Some(&item_idx) = self.scratch.item_by_node.get(&drag.source.node())
            && let Some(item_geo) = self.scratch.items.get(item_idx)
            && item_geo.eligible
            && self.scratch.owned_items[item_idx].key.as_ref() == Some(&drag.origin_key)
        {
            let list_meta = &self.scratch.owned_lists[item_geo.list_index];
            drag.live_container_node = list_meta.node;
            drag.live_container = if list_meta.explicit_list {
                list_meta.key.clone()
            } else {
                None
            };
            drag.live_index = item_geo.index_in_list;
            if item_geo.bounds.width > 0.0 && item_geo.bounds.height > 0.0 {
                drag.source_size = [item_geo.bounds.width, item_geo.bounds.height];
            }
            return Some(item_idx);
        }

        // 2. Stable-key recovery when host eagerly moved/recreated the dragged item across columns.
        let target_container_key = drag.target.as_ref().and_then(|t| t.container.key.as_ref());
        let recovered_idx = self
            .scratch
            .owned_items
            .iter()
            .enumerate()
            .find(|&(idx, meta)| {
                meta.key_valid
                    && meta.key.as_ref() == Some(&drag.origin_key)
                    && self.scratch.items.get(idx).is_some_and(|g| g.eligible)
                    && target_container_key.is_some()
                    && self.scratch.owned_lists[meta.list_index].key.as_ref()
                        == target_container_key
            })
            .or_else(|| {
                (self.scratch.global_item_key_counts.get(&drag.origin_key) == Some(&1))
                    .then(|| {
                        self.scratch
                            .owned_items
                            .iter()
                            .enumerate()
                            .find(|&(idx, meta)| {
                                meta.key_valid
                                    && meta.key.as_ref() == Some(&drag.origin_key)
                                    && self.scratch.items.get(idx).is_some_and(|g| g.eligible)
                            })
                    })
                    .flatten()
            })
            .map(|(idx, _)| idx)?;

        let meta = &self.scratch.owned_items[recovered_idx];
        let item_geo = self.scratch.items[recovered_idx];
        let list_meta = &self.scratch.owned_lists[meta.list_index];
        drag.source = ItemOccupant {
            identity: meta.occupant,
            key: drag.origin_key.clone(),
        };
        drag.live_container_node = list_meta.node;
        drag.live_container = if list_meta.explicit_list {
            list_meta.key.clone()
        } else {
            None
        };
        drag.live_index = item_geo.index_in_list;
        if item_geo.bounds.width > 0.0 && item_geo.bounds.height > 0.0 {
            drag.source_size = [item_geo.bounds.width, item_geo.bounds.height];
        }
        // Update handle identity & keyboard focus anchor for the recreated item occupant.
        if drag.handle_identity.is_some() {
            drag.handle_identity = meta.handle.and_then(|handle_node| {
                let handle_occ = tree.occupant_id(handle_node)?;
                let target_occ = if Self::is_display_contents(tree, handle_node) {
                    self.wrapped_handle_for(handle_node)
                        .filter(|occ| occ.is_live_in(tree))?
                } else {
                    handle_occ
                };
                Some(DelegatedHandleIdentity {
                    handle: handle_occ,
                    target: target_occ,
                })
            });
        }
        if drag.mode == DragMode::Keyboard {
            let focus_node = self.focus_target_for_item(tree, meta.node);
            drag.focus_anchor = tree.occupant_id(focus_node);
        }
        Some(recovered_idx)
    }

    /// Validates or recovers `drag.target` against the current live topology & geometry.
    /// Returns `Some(CollisionHit)` when the target is valid (or recovered by stable key),
    /// or `None` when the target container/item disappeared, was rekeyed away, or went out of bounds.
    fn validate_or_recover_target(
        &self,
        tree: &UiTree,
        drag: &mut ActiveDrag,
        live_list_idx: usize,
    ) -> Option<CollisionHit> {
        let target = drag.target.as_ref()?.clone();

        // 1. Resolve target container: prefer exact occupant + matching key, else recover by
        //    stable unique container key if explicit.
        let list_idx = self
            .scratch
            .owned_lists
            .iter()
            .position(|list| {
                list.occupant == target.container.identity
                    && list.explicit_list == target.container.explicit_list
                    && (!list.explicit_list || list.key == target.container.key)
            })
            .or_else(|| {
                if target.container.explicit_list {
                    let expected_key = target.container.key.as_ref()?;
                    self.scratch.owned_lists.iter().position(|list| {
                        list.explicit_list
                            && list.key_valid
                            && list.key.as_ref() == Some(expected_key)
                    })
                } else {
                    (!self.scratch.owned_lists.is_empty()
                        && !self.scratch.owned_lists[0].explicit_list)
                        .then_some(0)
                }
            })?;

        if !container_transition_allowed(&self.scratch, live_list_idx, list_idx) {
            return None;
        }
        let list_geo = self.scratch.lists[list_idx];
        let list_meta = &self.scratch.owned_lists[list_idx];
        let max_valid_index = if list_idx == live_list_idx {
            list_geo.item_count().saturating_sub(1)
        } else {
            list_geo.item_count()
        };

        // 2. Empty container case.
        if list_geo.item_count() == 0 {
            if !list_geo.explicit_list || target.to_index != 0 {
                return None;
            }
            let hit = CollisionHit {
                to_list_index: list_idx,
                to_list_node: list_geo.node,
                hovered_item_index: None,
                hovered_item_node: None,
                to_index: 0,
                edge: DropEdge::Inside,
            };
            drag.target = self.resolved_target_from_hit(tree, hit);
            return Some(hit);
        }

        // 3. Non-empty container: validate or recover hovered item & index bounds.
        if let Some(ref hov) = target.hovered_item {
            let item_idx = list_meta
                .item_range()
                .find(|&idx| {
                    let meta = &self.scratch.owned_items[idx];
                    meta.occupant == hov.identity
                        && meta.key.as_ref() == Some(&hov.key)
                        && self.scratch.items[idx].eligible
                })
                .or_else(|| {
                    list_meta.item_range().find(|&idx| {
                        let meta = &self.scratch.owned_items[idx];
                        meta.key_valid
                            && meta.key.as_ref() == Some(&hov.key)
                            && self.scratch.items[idx].eligible
                    })
                })?;

            let item_geo = self.scratch.items[item_idx];
            let to_index = super::geometry::compute_to_index(
                live_list_idx,
                drag.live_index,
                list_idx,
                item_geo.index_in_list,
                target.edge,
            );
            if to_index > max_valid_index {
                return None;
            }
            let hit = CollisionHit {
                to_list_index: list_idx,
                to_list_node: list_geo.node,
                hovered_item_index: Some(item_idx),
                hovered_item_node: Some(item_geo.node),
                to_index,
                edge: target.edge,
            };
            drag.target = self.resolved_target_from_hit(tree, hit);
            return Some(hit);
        }

        // Hovered item was `None` (was empty column) but column now has items -> out of sync!
        None
    }

    pub(super) fn reconcile_active_drag(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        let mut cancel_now = false;
        let mut needs_motion = false;
        let mut should_project = false;
        let control_root = runtime.controls[id].root;

        {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = &mut controls[id];
            let Behavior::Sortable(sortable) = behavior else {
                return;
            };
            let delta = std::mem::take(&mut sortable.config_delta);
            if sortable.active.is_none() {
                if delta.any() {
                    should_project = true;
                }
                // Nothing active to reconcile.
                if should_project {
                    // Project outside lock below.
                }
            } else {
                let mut drag = sortable.active.take().unwrap();
                if !sortable.enabled || !tree.is_seat_stamp_live(drag.seat_stamp) {
                    sortable.active = Some(drag);
                    cancel_now = true;
                } else {
                    sortable.collect_geometry(keys, tree, drag.surface, drag.seat(), *root, parts);
                    let sig = sortable.scratch.order_signature;
                    let sig_changed = sig != drag.order_signature;

                    // Attempt live source sync / cross-column key recovery before rejecting!
                    let live_item_idx = sortable.sync_live_source_slot(tree, &mut drag);
                    if let Some(live_item_idx) =
                        live_item_idx.filter(|_| drag.is_live_full(keys, tree, sortable, *root))
                    {
                        let live_list_idx = sortable.scratch.items[live_item_idx].list_index;

                        // Clear stale sibling transforms immediately on live host reorder handoff!
                        if sig_changed {
                            drag.order_signature = sig;
                            sortable.clear_displacement_transforms(tree);
                            should_project = true;
                        }

                        // Handle live config changes (`displacement`, `auto_scroll`, `edge_zone`,
                        // `axis_lock`, `preview_rejected`, `preview_target`).
                        if delta.displacement_changed {
                            if sortable.displacement != DisplacementMode::Transform {
                                sortable.clear_displacement_transforms(tree);
                            }
                            if sortable.displacement != DisplacementMode::Indicator
                                && let Some(ind) =
                                    super::part_node(parts, super::SORTABLE_DROP_INDICATOR)
                            {
                                sortable.park_indicator(tree, floating, ind);
                            }
                            should_project = true;
                        }
                        if delta.axis_lock_changed && drag.mode == DragMode::Pointer {
                            drag.active_rect = sortable.apply_active_rect(
                                drag.source_lift_origin,
                                drag.source_size,
                                drag.source_orientation,
                                drag.grab_offset,
                                drag.pointer,
                            );
                            should_project = true;
                        }

                        let mut active_hit = None;
                        if drag.is_promoted() {
                            if drag.mode == DragMode::Pointer {
                                // Re-run collision on structural or config changes so container
                                // rekeying, item rekeying, or axis_lock toggles take effect now.
                                if sig_changed || delta.any() {
                                    let eff_ptr = Self::effective_collision_pointer(
                                        drag.active_rect,
                                        drag.grab_offset,
                                    );
                                    active_hit = detect_collision(
                                        tree,
                                        sortable.collision_detection,
                                        &sortable.scratch,
                                        live_list_idx,
                                        drag.live_index,
                                        drag.active_rect,
                                        eff_ptr,
                                    );
                                    drag.target = active_hit
                                        .and_then(|h| sortable.resolved_target_from_hit(tree, h));
                                    should_project = true;
                                } else {
                                    active_hit = sortable.active_hit_from_scratch();
                                }

                                // Update capture edge-scroll override if auto_scroll/kinematics changed
                                // or target changed, ONLY while our lease still owns capture!
                                if (delta.auto_scroll_changed
                                    || delta.kinematics_changed
                                    || sig_changed)
                                    && let Some(lease) = drag.lease
                                    && lease.has_capture(tree)
                                {
                                    sortable.apply_edge_scroll_override(tree, lease, active_hit);
                                }
                            } else {
                                // Keyboard drag: validate or recover target by stable key.
                                if sig_changed || delta.any() {
                                    match sortable.validate_or_recover_target(
                                        tree,
                                        &mut drag,
                                        live_list_idx,
                                    ) {
                                        Some(hit) => {
                                            active_hit = Some(hit);
                                            if let Some(slot_rect) = compute_keyboard_slot_rect(
                                                &sortable.scratch,
                                                live_list_idx,
                                                hit,
                                                drag.source_size,
                                            ) {
                                                drag.active_rect = slot_rect;
                                            }
                                            should_project = true;
                                        }
                                        None => {
                                            // Target column deleted/rekeyed or index out-of-bounds!
                                            cancel_now = true;
                                        }
                                    }
                                } else {
                                    active_hit = sortable.active_hit_from_scratch();
                                }
                            }

                            if cancel_now {
                                sortable.active = Some(drag);
                            } else {
                                let next_rejected = sortable.compute_rejected(&drag);
                                if next_rejected != drag.rejected {
                                    drag.rejected = next_rejected;
                                    should_project = true;
                                }
                                if sig_changed || delta.any() {
                                    if sortable.displacement == DisplacementMode::Transform {
                                        if drag.rejected || active_hit.is_none() {
                                            sortable.scratch.desired_offsets.clear();
                                        } else {
                                            compute_sibling_displacements(
                                                &mut sortable.scratch,
                                                drag.source.node(),
                                                live_list_idx,
                                                drag.live_index,
                                                drag.source_size,
                                                active_hit,
                                            );
                                        }
                                        needs_motion = sortable
                                            .retarget_displacements(tree, tree.reduced_motion());
                                    }
                                    sortable.active = Some(drag);
                                    sortable.sync_overlay_and_indicator(
                                        tree, floating, parts, active_hit,
                                    );
                                } else {
                                    sortable.active = Some(drag);
                                }
                            }
                        } else {
                            sortable.active = Some(drag);
                        }
                    } else {
                        sortable.active = Some(drag);
                        cancel_now = true;
                    }
                }
            }
        }

        if cancel_now {
            let _ = Self::cancel_active(runtime, tree, id, ChangeSource::Programmatic, true);
            return;
        }
        if needs_motion {
            Self::schedule_displacement_motion(runtime, tree, id, control_root, true);
        } else if matches!(
            &runtime.controls[id].behavior,
            Behavior::Sortable(s) if s.scratch.displacements.is_empty()
        ) {
            runtime.timed.remove(&id);
        }
        if should_project {
            runtime.project(tree, id);
        }
    }

    fn apply_edge_scroll_override(
        &self,
        tree: &mut UiTree,
        lease: PointerLease,
        hit: Option<CollisionHit>,
    ) {
        if !lease.has_capture(tree) {
            return;
        }
        if self.auto_scroll {
            let scroll_node = hit.and_then(|h| {
                self.scratch
                    .lists
                    .get(h.to_list_index)
                    .map(|list| list.scroll_target)
                    .or(h.hovered_item_node)
            });
            if let Some(target) = scroll_node {
                let override_spec = CaptureEdgeScrollOverride::target(target)
                    .with_edge_zone(self.edge_zone)
                    .with_max_speed(self.max_scroll_speed);
                let _ = tree.set_capture_edge_scroll_target(
                    lease.device(),
                    lease.pointer(),
                    Some(override_spec),
                );
            } else {
                let _ = tree.set_capture_edge_scroll_target(
                    lease.device(),
                    lease.pointer(),
                    Some(CaptureEdgeScrollOverride::disabled()),
                );
            }
        } else {
            let _ = tree.set_capture_edge_scroll_target(
                lease.device(),
                lease.pointer(),
                Some(CaptureEdgeScrollOverride::disabled()),
            );
        }
    }

    pub(in crate::runtime) fn cancel_active(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        source: ChangeSource,
        announce: bool,
    ) -> bool {
        let drag = {
            let Behavior::Sortable(sortable) = &mut runtime.controls[id].behavior else {
                return false;
            };
            sortable.active.take()
        };
        let Some(mut drag) = drag else {
            return false;
        };
        let was_promoted = drag.is_promoted();
        let was_keyboard = drag.mode == DragMode::Keyboard;
        let had_focus_on_anchor = was_keyboard && drag.keyboard_focus_valid(tree);
        drag.retire_capture(tree);
        runtime.active.sortables.remove(&id);
        runtime.timed.remove(&id);
        {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                keys,
                parts,
                behavior,
                ..
            } = &mut controls[id];
            if let Behavior::Sortable(sortable) = behavior {
                sortable.clear_active_visuals(tree, floating, parts);
                if was_promoted && announce {
                    sortable.announce_if_subscribed(tree, drag.surface, |s, tree| {
                        let label = s.node_label(keys, tree, drag.source.node());
                        s.format_cancelled(&label)
                    });
                }
            }
        }
        if was_promoted {
            dispatch_cancel_event(tree, &runtime.controls[id], &drag, source);
        }
        // Only restore focus to the source handle/item if focus didn't explicitly move elsewhere
        // (e.g. Tab out of keyboard drag must leave focus on the newly focused control!).
        if was_keyboard && had_focus_on_anchor && drag.source.identity.is_live_in(tree) {
            let focus_node = match &runtime.controls[id].behavior {
                Behavior::Sortable(sortable) => {
                    sortable.focus_target_for_item(tree, drag.source.node())
                }
                _ => drag.source.node(),
            };
            let _ = tree.set_focus_for_seat(drag.surface, drag.seat(), focus_node);
        }
        runtime.project(tree, id);
        true
    }

    fn finish_drag(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        mut drag: ActiveDrag,
        source: ChangeSource,
    ) {
        drag.retire_capture(tree);
        runtime.active.sortables.remove(&id);
        runtime.timed.remove(&id);
        let was_promoted = drag.is_promoted();
        let was_keyboard = drag.mode == DragMode::Keyboard;
        let had_focus = was_keyboard && drag.keyboard_focus_valid(tree);

        if !was_promoted {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                parts, behavior, ..
            } = &mut controls[id];
            if let Behavior::Sortable(sortable) = behavior {
                sortable.clear_active_visuals(tree, floating, parts);
            }
            runtime.project(tree, id);
            return;
        }

        // Re-validate source, handle delegation, target container, hovered item, and index bounds
        // against live topology right before commit!
        let (valid_drop, rejected, payload) = {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = &mut controls[id];
            let Behavior::Sortable(sortable) = behavior else {
                return;
            };
            sortable.clear_active_visuals(tree, floating, parts);
            sortable.collect_geometry(keys, tree, drag.surface, drag.seat(), *root, parts);
            let live_item_idx = sortable.sync_live_source_slot(tree, &mut drag);
            let source_ok = sortable.enabled
                && live_item_idx.is_some()
                && drag.handle_delegation_valid(tree, sortable);
            let validated_hit = if source_ok {
                let live_list_idx = sortable.scratch.items[live_item_idx.unwrap()].list_index;
                sortable.validate_or_recover_target(tree, &mut drag, live_list_idx)
            } else {
                None
            };
            let rejected = sortable.compute_rejected(&drag) || drag.rejected;
            let can_commit = source_ok && validated_hit.is_some() && !rejected && drag.has_moved();

            if can_commit {
                let hit = validated_hit.unwrap();
                let target = drag.target.as_ref().unwrap();
                let list_geo = sortable.scratch.lists[hit.to_list_index];
                let same_as_origin = target.container.key == drag.origin_container;
                let total = if same_as_origin {
                    list_geo.item_count().max(1)
                } else {
                    let live_in_dest = list_geo.node == drag.live_container_node;
                    if live_in_dest {
                        list_geo.item_count().max(1)
                    } else {
                        list_geo.item_count() + 1
                    }
                };
                sortable.announce_if_subscribed(tree, drag.surface, |s, tree| {
                    let label = s.node_label(keys, tree, drag.source.node());
                    s.format_dropped(&label, target.to_index + 1, total)
                });
                let payload = move_payload(
                    &drag.origin_key,
                    drag.origin_container.as_ref(),
                    target.container.key.as_ref(),
                    drag.origin_index,
                    target.to_index,
                    target.edge,
                );
                (true, false, Some(payload))
            } else {
                sortable.announce_if_subscribed(tree, drag.surface, |s, tree| {
                    let label = s.node_label(keys, tree, drag.source.node());
                    if rejected {
                        s.format_rejected(&label)
                    } else {
                        s.format_cancelled(&label)
                    }
                });
                (false, rejected, None)
            }
        };

        let _ = rejected;
        if valid_drop && let Some(payload) = payload {
            let _ = runtime.emit_control_action(
                tree,
                id,
                EditOrigin {
                    target: drag.source.node(),
                    surface: drag.surface,
                    seat: drag.seat(),
                    source,
                },
                "reorder",
                Some(payload),
            );
        } else {
            dispatch_cancel_event(tree, &runtime.controls[id], &drag, source);
        }

        if was_keyboard && had_focus && drag.source.identity.is_live_in(tree) {
            let focus_node = match &runtime.controls[id].behavior {
                Behavior::Sortable(sortable) => {
                    sortable.focus_target_for_item(tree, drag.source.node())
                }
                _ => drag.source.node(),
            };
            let _ = tree.set_focus_for_seat(drag.surface, drag.seat(), focus_node);
        }
        runtime.project(tree, id);
    }

    fn begin_keyboard_lift(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        req: KeyboardLiftRequest,
    ) -> bool {
        let KeyboardLiftRequest {
            surface,
            seat,
            item,
            handle_identity,
            focus_node,
            source,
        } = req;
        if handle_aria_disabled(tree, focus_node, item.node())
            || handle_identity
                .is_some_and(|hi| handle_aria_disabled(tree, hi.target.node(), item.node()))
        {
            return false;
        }
        let wants_start_event = runtime.has_control_action(id, item.node(), "drag_start");
        let payload = {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = &mut controls[id];
            let Behavior::Sortable(sortable) = behavior else {
                return false;
            };
            // Strictly forbid clobbering ANY already-active drag (same-seat pointer or otherwise)!
            if !sortable.enabled || sortable.active.is_some() {
                return false;
            }
            sortable.collect_geometry(keys, tree, surface, seat, *root, parts);
            let Some(&item_idx) = sortable.scratch.item_by_node.get(&item.node()) else {
                return false;
            };
            let item_geo = sortable.scratch.items[item_idx];
            if !item_geo.eligible {
                return false;
            }
            let list_geo = sortable.scratch.lists[item_geo.list_index];
            let list_meta = &sortable.scratch.owned_lists[item_geo.list_index];
            let from_container = if list_geo.explicit_list {
                list_meta.key.clone()
            } else {
                None
            };
            let Some(focus_anchor) = tree.occupant_id(focus_node) else {
                return false;
            };
            let total = list_geo.item_count().max(1);
            sortable.announce_if_subscribed(tree, surface, |s, tree| {
                let label = s.node_label(keys, tree, item.node());
                s.format_picked(&label, item_geo.index_in_list + 1, total)
            });
            let payload = wants_start_event.then(|| {
                drag_start_or_cancel_payload(
                    &item.key,
                    from_container.as_ref(),
                    item_geo.index_in_list,
                )
            });
            let initial_target = ResolvedTarget {
                container: ContainerOccupant {
                    identity: list_geo.occupant,
                    explicit_list: list_geo.explicit_list,
                    key: from_container.clone(),
                },
                to_index: item_geo.index_in_list,
                hovered_item: Some(item.clone()),
                edge: DropEdge::After,
            };
            let mut drag = ActiveDrag {
                surface,
                seat_stamp: tree.seat_stamp(seat),
                mode: DragMode::Keyboard,
                origin_key: item.key.clone(),
                origin_container: from_container.clone(),
                origin_index: item_geo.index_in_list,
                source_orientation: list_geo.orientation,
                source_lift_origin: [item_geo.bounds.x, item_geo.bounds.y],
                source: item.clone(),
                live_container_node: list_geo.node,
                live_container: from_container,
                live_index: item_geo.index_in_list,
                source_size: [item_geo.bounds.width, item_geo.bounds.height],
                handle_identity,
                focus_anchor: Some(focus_anchor),
                lease: None,
                pending_anchor: None,
                grab_offset: [0.0; 2],
                pointer: rect_center(item_geo.bounds),
                active_rect: item_geo.bounds,
                target: Some(initial_target),
                last_scroll_revision: tree.scroll_revision(),
                order_signature: sortable.scratch.order_signature,
                rejected: false,
            };
            drag.rejected = sortable.compute_rejected(&drag);
            sortable.active = Some(drag);
            sortable.sync_overlay_and_indicator(tree, floating, parts, None);
            payload
        };
        runtime.active.sortables.insert(id);
        if let Some(payload) = payload {
            let _ = runtime.emit_control_action(
                tree,
                id,
                EditOrigin {
                    target: item.node(),
                    surface,
                    seat,
                    source,
                },
                "drag_start",
                Some(payload),
            );
        }
        runtime.project(tree, id);
        true
    }

    fn promote_pointer_drag(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        point: [f32; 2],
        source: ChangeSource,
    ) -> bool {
        let mut retire_armed = false;
        let promoted_info =
            {
                let ControlState {
                    keys,
                    root,
                    parts,
                    behavior,
                    ..
                } = &mut runtime.controls[id];
                let Behavior::Sortable(sortable) = behavior else {
                    return false;
                };
                let Some(mut drag) = sortable.active.take() else {
                    return false;
                };
                sortable.collect_geometry(keys, tree, drag.surface, drag.seat(), *root, parts);
                if !sortable.enabled || !drag.is_live_full(keys, tree, sortable, *root) {
                    drag.retire_capture(tree);
                    retire_armed = true;
                    None
                } else if let Some(lease) = drag.lease {
                    // Retarget pointer capture onto `root` when interactive so eager cross-column
                    // source item unmounts/recreations preserve the active capture!
                    let mut claim_lease = if ControlAdmission::Routed(drag.surface, drag.seat())
                        .allows(tree, *root, Interaction::Pointer)
                    {
                        lease.for_owner(tree, *root).unwrap_or(lease)
                    } else {
                        lease
                    };
                    if !claim_lease.claim_pointer(tree, true) {
                        // Failed claim retires the armed drag immediately WITHOUT emitting cancel!
                        drag.retire_capture(tree);
                        retire_armed = true;
                        None
                    } else {
                        drag.lease = Some(claim_lease);
                        drag.pending_anchor = None;
                        drag.pointer = point;
                        drag.last_scroll_revision = tree.scroll_revision();
                        drag.active_rect = sortable.apply_active_rect(
                            drag.source_lift_origin,
                            drag.source_size,
                            drag.source_orientation,
                            drag.grab_offset,
                            point,
                        );
                        let total = sortable
                            .scratch
                            .lists
                            .iter()
                            .find(|list| list.node == drag.live_container_node)
                            .map_or(1, |list| list.item_count().max(1));
                        sortable.announce_if_subscribed(tree, drag.surface, |s, tree| {
                            let label = s.node_label(keys, tree, drag.source.node());
                            s.format_picked(&label, drag.origin_index + 1, total)
                        });
                        let info = (
                            drag.surface,
                            drag.seat(),
                            drag.source.node(),
                            drag.origin_key.clone(),
                            drag.origin_container.clone(),
                            drag.origin_index,
                        );
                        sortable.active = Some(drag);
                        Some(info)
                    }
                } else {
                    retire_armed = true;
                    None
                }
            };

        if retire_armed {
            runtime.active.sortables.remove(&id);
            runtime.timed.remove(&id);
            return false;
        }
        let Some((surface, seat, item_node, origin_key, origin_container, origin_index)) =
            promoted_info
        else {
            return false;
        };

        runtime.active.sortables.insert(id);
        if runtime.has_control_action(id, item_node, "drag_start") {
            let payload =
                drag_start_or_cancel_payload(&origin_key, origin_container.as_ref(), origin_index);
            let _ = runtime.emit_control_action(
                tree,
                id,
                EditOrigin {
                    target: item_node,
                    surface,
                    seat,
                    source,
                },
                "drag_start",
                Some(payload),
            );
        }
        Self::update_pointer_drag(runtime, tree, id, point, source, true);
        runtime.project(tree, id);
        true
    }

    /// Updates active pointer drag collision, edge-scroll target, overlay, and sibling
    /// displacements. Steady-state pointer moves with unchanged destination (or without a
    /// `drag_over` listener) allocate 0 bytes.
    pub(super) fn update_pointer_drag(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        point: [f32; 2],
        source: ChangeSource,
        force_project: bool,
    ) {
        let mut emit_over: Option<EditOrigin> = None;
        let mut target_changed = false;
        let mut needs_motion = false;
        let mut cancel_now = false;
        let control_root = runtime.controls[id].root;

        {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = &mut controls[id];
            let Behavior::Sortable(sortable) = behavior else {
                return;
            };
            let Some(mut drag) = sortable.active.take() else {
                return;
            };
            // Verify capture credential before updating!
            if !drag.lease.is_some_and(|lease| lease.has_capture(tree)) {
                sortable.active = Some(drag);
                cancel_now = true;
            } else {
                drag.pointer = point;
                drag.last_scroll_revision = tree.scroll_revision();
                drag.active_rect = sortable.apply_active_rect(
                    drag.source_lift_origin,
                    drag.source_size,
                    drag.source_orientation,
                    drag.grab_offset,
                    point,
                );

                sortable.collect_geometry(keys, tree, drag.surface, drag.seat(), *root, parts);

                let sig = sortable.scratch.order_signature;
                let sig_changed = sig != drag.order_signature;
                if sig_changed {
                    drag.order_signature = sig;
                    sortable.clear_displacement_transforms(tree);
                }

                if let Some(live_item_idx) = sortable.sync_live_source_slot(tree, &mut drag) {
                    if !drag.handle_delegation_valid(tree, sortable) {
                        sortable.active = Some(drag);
                        cancel_now = true;
                    } else {
                        let live_list_index = sortable.scratch.items[live_item_idx].list_index;
                        let eff_ptr =
                            Self::effective_collision_pointer(drag.active_rect, drag.grab_offset);

                        let hit = detect_collision(
                            tree,
                            sortable.collision_detection,
                            &sortable.scratch,
                            live_list_index,
                            drag.live_index,
                            drag.active_rect,
                            eff_ptr,
                        );

                        // Update hover-target capture edge-scroll override (0 B!, credential-verified).
                        if let Some(lease) = drag.lease {
                            sortable.apply_edge_scroll_override(tree, lease, hit);
                        }

                        let next_target =
                            hit.and_then(|h| sortable.resolved_target_from_hit(tree, h));
                        let next_rejected = {
                            let prev_target =
                                std::mem::replace(&mut drag.target, next_target.clone());
                            let rejected = sortable.compute_rejected(&drag);
                            drag.target = prev_target;
                            rejected
                        };

                        if next_target != drag.target
                            || sig_changed
                            || next_rejected != drag.rejected
                        {
                            let emission_target_changed = next_target != drag.target || sig_changed;
                            target_changed = true;
                            drag.target = next_target;
                            drag.rejected = next_rejected;
                            if emission_target_changed && let Some(h) = hit {
                                emit_over = Some(EditOrigin {
                                    target: h.hovered_item_node.unwrap_or(h.to_list_node),
                                    surface: drag.surface,
                                    seat: drag.seat(),
                                    source,
                                });
                            }
                        }

                        if sortable.displacement == DisplacementMode::Transform {
                            if drag.rejected || hit.is_none() {
                                sortable.scratch.desired_offsets.clear();
                            } else {
                                compute_sibling_displacements(
                                    &mut sortable.scratch,
                                    drag.source.node(),
                                    live_list_index,
                                    drag.live_index,
                                    drag.source_size,
                                    hit,
                                );
                            }
                            needs_motion =
                                sortable.retarget_displacements(tree, tree.reduced_motion());
                        }

                        sortable.active = Some(drag);
                        sortable.sync_overlay_and_indicator(tree, floating, parts, hit);
                    }
                } else {
                    sortable.active = Some(drag);
                    cancel_now = true;
                }
            }
        }

        if cancel_now {
            let _ = Self::cancel_active(runtime, tree, id, source, true);
            return;
        }
        if needs_motion {
            Self::schedule_displacement_motion(runtime, tree, id, control_root, true);
        }
        // Only allocate `Arc<Object>` drag_over payload when a `drag_over` listener actually exists!
        if let Some(origin) = emit_over
            && runtime.has_control_action(id, origin.target, "drag_over")
        {
            let payload = match &runtime.controls[id].behavior {
                Behavior::Sortable(s) => s.active.as_ref().and_then(|drag| {
                    let target = drag.target.as_ref()?;
                    Some(move_payload(
                        &drag.origin_key,
                        drag.origin_container.as_ref(),
                        target.container.key.as_ref(),
                        drag.origin_index,
                        target.to_index,
                        target.edge,
                    ))
                }),
                _ => None,
            };
            if let Some(payload) = payload {
                let _ = runtime.emit_control_action(tree, id, origin, "drag_over", Some(payload));
            }
        }
        if target_changed || force_project {
            runtime.project(tree, id);
        }
    }

    fn move_keyboard_drag(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        key: &KeyCode,
        source: ChangeSource,
    ) -> bool {
        let mut emit_over: Option<EditOrigin> = None;
        let mut needs_motion = false;
        let mut cancel_now = false;
        let control_root = runtime.controls[id].root;

        let moved = {
            let (controls, floating) = (&mut runtime.controls, &mut runtime.floating);
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = &mut controls[id];
            let Behavior::Sortable(sortable) = behavior else {
                return false;
            };
            let Some(mut drag) = sortable.active.take() else {
                return false;
            };
            if !drag.keyboard_focus_valid(tree) {
                sortable.active = Some(drag);
                cancel_now = true;
                false
            } else {
                sortable.collect_geometry(keys, tree, drag.surface, drag.seat(), *root, parts);
                if let Some(live_item_idx) = sortable.sync_live_source_slot(tree, &mut drag) {
                    let live_list_idx = sortable.scratch.items[live_item_idx].list_index;
                    if let Some(cur_hit) =
                        sortable.validate_or_recover_target(tree, &mut drag, live_list_idx)
                    {
                        let cur_list_idx = cur_hit.to_list_index;
                        let cur_list = sortable.scratch.lists[cur_list_idx];
                        let vertical = cur_list.orientation == Orientation::Vertical;
                        let rtl = cur_list.rtl;

                        enum MoveOp {
                            PrimaryStep(isize),
                            Home,
                            End,
                            CrossList(isize),
                        }

                        let op = match key {
                            KeyCode::Home => Some(MoveOp::Home),
                            KeyCode::End => Some(MoveOp::End),
                            KeyCode::Arrow(NavDirection::Up) => Some(if vertical {
                                MoveOp::PrimaryStep(-1)
                            } else {
                                MoveOp::CrossList(-1)
                            }),
                            KeyCode::Arrow(NavDirection::Down) => Some(if vertical {
                                MoveOp::PrimaryStep(1)
                            } else {
                                MoveOp::CrossList(1)
                            }),
                            KeyCode::Arrow(NavDirection::Left) => {
                                let step = if rtl { 1 } else { -1 };
                                Some(if vertical {
                                    MoveOp::CrossList(step)
                                } else {
                                    MoveOp::PrimaryStep(step)
                                })
                            }
                            KeyCode::Arrow(NavDirection::Right) => {
                                let step = if rtl { -1 } else { 1 };
                                Some(if vertical {
                                    MoveOp::CrossList(step)
                                } else {
                                    MoveOp::PrimaryStep(step)
                                })
                            }
                            _ => None,
                        };

                        let Some(op) = op else {
                            sortable.active = Some(drag);
                            return false;
                        };

                        // Build unified eligible candidate slots for a list:
                        // - Same list as live source: each eligible item's original `index_in_list`
                        // - Other list: empty eligible explicit list -> `[(None, 0, Inside)]`;
                        //   non-empty eligible list -> `Before` each eligible item + `After` last eligible item!
                        let collect_list_slots = |scratch: &super::geometry::GeometryScratch,
                                                  list_idx: usize|
                         -> SmallVec<
                            [(Option<usize>, usize, DropEdge); 16],
                        > {
                            let mut slots = SmallVec::new();
                            let list = scratch.lists[list_idx];
                            if !container_transition_allowed(scratch, live_list_idx, list_idx) {
                                return slots;
                            }
                            if list.item_count() == 0 {
                                if list.explicit_list {
                                    slots.push((None, 0, DropEdge::Inside));
                                }
                                return slots;
                            }
                            let mut last_eligible: Option<(usize, usize)> = None;
                            for item_idx in list.item_range() {
                                let item = scratch.items[item_idx];
                                if !item.eligible {
                                    continue;
                                }
                                if list_idx == live_list_idx {
                                    let edge = if item.index_in_list < drag.live_index {
                                        DropEdge::Before
                                    } else {
                                        DropEdge::After
                                    };
                                    slots.push((Some(item_idx), item.index_in_list, edge));
                                } else {
                                    slots.push((
                                        Some(item_idx),
                                        item.index_in_list,
                                        DropEdge::Before,
                                    ));
                                    last_eligible = Some((item_idx, item.index_in_list));
                                }
                            }
                            if list_idx != live_list_idx
                                && let Some((last_idx, last_pos)) = last_eligible
                            {
                                slots.push((Some(last_idx), last_pos + 1, DropEdge::After));
                            }
                            slots
                        };

                        let mut next_list_idx = cur_list_idx;
                        let mut next_slot: Option<(Option<usize>, usize, DropEdge)> = None;

                        match op {
                            MoveOp::PrimaryStep(delta) => {
                                let slots = collect_list_slots(&sortable.scratch, cur_list_idx);
                                if slots.len() > 1 {
                                    let cur_pos = slots
                                        .iter()
                                        .position(|&(_, idx, _)| idx == cur_hit.to_index)
                                        .unwrap_or(0);
                                    let next_pos = if sortable.wrap_navigation {
                                        ((cur_pos as isize + delta)
                                            .rem_euclid(slots.len() as isize))
                                            as usize
                                    } else {
                                        (cur_pos as isize + delta)
                                            .clamp(0, (slots.len() - 1) as isize)
                                            as usize
                                    };
                                    if next_pos != cur_pos {
                                        next_slot = Some(slots[next_pos]);
                                    }
                                }
                            }
                            MoveOp::Home => {
                                let slots = collect_list_slots(&sortable.scratch, cur_list_idx);
                                if let Some(&first) = slots.first()
                                    && first.1 != cur_hit.to_index
                                {
                                    next_slot = Some(first);
                                }
                            }
                            MoveOp::End => {
                                let slots = collect_list_slots(&sortable.scratch, cur_list_idx);
                                if let Some(&last) = slots.last()
                                    && last.1 != cur_hit.to_index
                                {
                                    next_slot = Some(last);
                                }
                            }
                            MoveOp::CrossList(delta) => {
                                // Collect all eligible destination lists (skipping display:none /
                                // disabled / empty-of-eligible-items / invalid-key containers!).
                                let eligible_lists: SmallVec<[usize; 8]> =
                                    (0..sortable.scratch.lists.len())
                                        .filter(|&l_idx| {
                                            !collect_list_slots(&sortable.scratch, l_idx).is_empty()
                                        })
                                        .collect();
                                if eligible_lists.len() > 1
                                    && let Some(cur_pos) =
                                        eligible_lists.iter().position(|&l| l == cur_list_idx)
                                {
                                    let next_pos = if sortable.wrap_navigation {
                                        ((cur_pos as isize + delta)
                                            .rem_euclid(eligible_lists.len() as isize))
                                            as usize
                                    } else {
                                        (cur_pos as isize + delta)
                                            .clamp(0, (eligible_lists.len() - 1) as isize)
                                            as usize
                                    };
                                    if next_pos != cur_pos {
                                        next_list_idx = eligible_lists[next_pos];
                                        let slots =
                                            collect_list_slots(&sortable.scratch, next_list_idx);
                                        if !slots.is_empty() {
                                            // Pick the slot closest to current index.
                                            let chosen = slots
                                                .iter()
                                                .copied()
                                                .min_by_key(|&(_, idx, _)| {
                                                    idx.abs_diff(cur_hit.to_index)
                                                })
                                                .unwrap_or(slots[0]);
                                            next_slot = Some(chosen);
                                        }
                                    }
                                }
                            }
                        }

                        let Some((hovered_item_idx, next_index, edge)) = next_slot else {
                            sortable.active = Some(drag);
                            return true;
                        };

                        let target_list_node = sortable.scratch.lists[next_list_idx].node;
                        let scroll_node = hovered_item_idx
                            .map(|idx| sortable.scratch.items[idx].node)
                            .unwrap_or(target_list_node);

                        // 1. Reveal target FIRST so scroll offsets are updated before reading
                        //    surface geometry for `active_rect`, indicator, and displacement!
                        let _ = tree.scroll_into_view(drag.surface, scroll_node);
                        refresh_geometry(
                            tree,
                            drag.surface,
                            drag.seat(),
                            *root,
                            sortable.orientation,
                            &mut sortable.scratch,
                        );
                        drag.last_scroll_revision = tree.scroll_revision();

                        let hit = CollisionHit {
                            to_list_index: next_list_idx,
                            to_list_node: target_list_node,
                            hovered_item_index: hovered_item_idx,
                            hovered_item_node: hovered_item_idx
                                .map(|idx| sortable.scratch.items[idx].node),
                            to_index: next_index,
                            edge,
                        };
                        drag.target = sortable.resolved_target_from_hit(tree, hit);
                        if let Some(slot_rect) = compute_keyboard_slot_rect(
                            &sortable.scratch,
                            live_list_idx,
                            hit,
                            drag.source_size,
                        ) {
                            drag.active_rect = slot_rect;
                        }
                        drag.rejected = sortable.compute_rejected(&drag);

                        if sortable.displacement == DisplacementMode::Transform {
                            if drag.rejected {
                                sortable.scratch.desired_offsets.clear();
                            } else {
                                compute_sibling_displacements(
                                    &mut sortable.scratch,
                                    drag.source.node(),
                                    live_list_idx,
                                    drag.live_index,
                                    drag.source_size,
                                    Some(hit),
                                );
                            }
                            needs_motion =
                                sortable.retarget_displacements(tree, tree.reduced_motion());
                        }

                        let target_list = sortable.scratch.lists[next_list_idx];
                        let list_changed = next_list_idx != cur_list_idx;
                        let total = if next_list_idx == live_list_idx {
                            target_list.item_count().max(1)
                        } else {
                            target_list.item_count() + 1
                        };
                        sortable.announce_if_subscribed(tree, drag.surface, |s, tree| {
                            let label = s.node_label(keys, tree, drag.source.node());
                            if list_changed {
                                let container_label =
                                    s.container_label(keys, tree, target_list.node);
                                s.format_moved_container(
                                    &label,
                                    &container_label,
                                    next_index + 1,
                                    total,
                                )
                            } else {
                                s.format_moved(&label, next_index + 1, total)
                            }
                        });
                        emit_over = Some(EditOrigin {
                            target: scroll_node,
                            surface: drag.surface,
                            seat: drag.seat(),
                            source,
                        });

                        sortable.active = Some(drag);
                        sortable.sync_overlay_and_indicator(tree, floating, parts, Some(hit));
                        true
                    } else {
                        sortable.active = Some(drag);
                        cancel_now = true;
                        false
                    }
                } else {
                    sortable.active = Some(drag);
                    cancel_now = true;
                    false
                }
            }
        };

        if cancel_now {
            let _ = Self::cancel_active(runtime, tree, id, source, true);
            return false;
        }
        if needs_motion {
            Self::schedule_displacement_motion(runtime, tree, id, control_root, true);
        }
        if let Some(origin) = emit_over
            && runtime.has_control_action(id, origin.target, "drag_over")
        {
            let payload = match &runtime.controls[id].behavior {
                Behavior::Sortable(s) => s.active.as_ref().and_then(|drag| {
                    let target = drag.target.as_ref()?;
                    Some(move_payload(
                        &drag.origin_key,
                        drag.origin_container.as_ref(),
                        target.container.key.as_ref(),
                        drag.origin_index,
                        target.to_index,
                        target.edge,
                    ))
                }),
                _ => None,
            };
            if let Some(payload) = payload {
                let _ = runtime.emit_control_action(tree, id, origin, "drag_over", Some(payload));
            }
        }
        if moved {
            runtime.project(tree, id);
        }
        moved
    }

    /// Global cleanup hook called for Escape / WindowFocus(false) / PointerCancel / PointerLeave
    /// (armed pre-slop) / Cancel / PointerUp.
    pub(in crate::runtime) fn cleanup(
        runtime: &mut BaseRuntime,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        let source = match input.event {
            InputEvent::WindowFocus(false) => ChangeSource::Programmatic,
            InputEvent::Cancel { device, .. } => device.source(),
            InputEvent::PointerCancel { id, .. } | InputEvent::PointerLeave { id } => id.source(),
            InputEvent::PointerUp {
                id,
                button: PointerButton::Primary,
                ..
            } => id.source(),
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if stroke.key == KeyCode::Escape => ChangeSource::Keyboard,
            _ => return false,
        };
        let route = input.pointer_route();
        let ids: SmallVec<[ControlId; 4]> = runtime
            .active
            .sortables
            .iter()
            .copied()
            .filter(|&id| {
                matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|drag| {
                        !input.tree.is_seat_stamp_live(drag.seat_stamp)
                            || drag.surface == input.surface
                                && match input.event {
                                    InputEvent::WindowFocus(false) => true,
                                    InputEvent::PointerLeave { .. } => {
                                        drag.lease.is_some_and(|l| l.matches_cancel(route))
                                    }
                                    InputEvent::PointerCancel { .. } => drag.owns_pointer(input),
                                    InputEvent::PointerUp { .. } => {
                                        drag.owns_pointer(input)
                                            && (!drag.is_promoted()
                                                || !drag.lease.is_some_and(|l| {
                                                    l.accepts_release(
                                                        route,
                                                        input.capture_before,
                                                        l.owner().node(),
                                                    )
                                                }))
                                    }
                                    _ => drag.seat() == input.seat,
                                }
                    })
                )
            })
            .collect();
        let mut cancelled = false;
        for id in ids {
            cancelled |= Self::cancel_active(runtime, input.tree, id, source, true);
        }
        cancelled
    }

    /// Pre-choice routing hook:
    /// - Pointer events route STRICTLY by `(surface, seat, device, pointer)` + live lease ownership.
    /// - Keyboard/gamepad/Confirm/Cancel/Navigate route by `(surface, seat)` + keyboard mode +
    ///   strict focus boundary (moving focus away via Tab or programmatically cancels the drag).
    pub(in crate::runtime) fn route_priority(
        runtime: &mut BaseRuntime,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        // Retire any keyboard drag whose seat focus has already left its focus anchor (e.g. Tab
        // or programmatic focus change) so the newly focused control receives input normally!
        if !runtime.active.sortables.is_empty()
            && !matches!(input.event, InputEvent::WindowFocus(false))
        {
            let blurred_kb: SmallVec<[ControlId; 2]> = runtime
                .active
                .sortables
                .iter()
                .copied()
                .filter(|&id| {
                    matches!(
                        &runtime.controls[id].behavior,
                        Behavior::Sortable(s) if s.active.as_ref().is_some_and(|drag| {
                            drag.mode == DragMode::Keyboard
                                && drag.surface == input.surface
                                && drag.seat() == input.seat
                                && !drag.keyboard_focus_valid(input.tree)
                        })
                    )
                })
                .collect();
            for id in blurred_kb {
                let _ =
                    Self::cancel_active(runtime, input.tree, id, ChangeSource::Programmatic, true);
            }
        }

        // WindowFocus(false) is handled across ALL active sortables in `cleanup`.
        if matches!(input.event, InputEvent::WindowFocus(false)) {
            return false;
        }

        // 1. Pointer event family: match EXACTLY by pointer contact `(surface, seat, device, pointer)`.
        let is_pointer_event = matches!(
            input.event,
            InputEvent::PointerDown { .. }
                | InputEvent::PointerMove { .. }
                | InputEvent::PointerUp { .. }
                | InputEvent::PointerCancel { .. }
                | InputEvent::PointerLeave { .. }
        );
        if is_pointer_event {
            if !runtime.active.sortables.is_empty() {
                let owner_id = runtime.active.sortables.iter().copied().find(|&id| {
                    matches!(
                        &runtime.controls[id].behavior,
                        Behavior::Sortable(s) if s.active.as_ref().is_some_and(|drag| drag.owns_pointer(input))
                    )
                });
                if let Some(id) = owner_id {
                    return Self::route(runtime, id, input);
                }
            }
            if matches!(
                input.event,
                InputEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                }
            ) && let Some(hit) = input.target
                && let Some(id) = runtime.enclosing_sortable_for_node(input.tree, hit)
            {
                return Self::route(runtime, id, input);
            }
            return false;
        }

        // 2. Keyboard / Gamepad / Confirm / Cancel / Navigate family.
        if !runtime.active.sortables.is_empty() {
            // Active keyboard drag on this `(surface, seat)` takes priority while focused.
            let active_kb = runtime.active.sortables.iter().copied().find(|&id| {
                matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|drag| {
                        drag.mode == DragMode::Keyboard
                            && drag.surface == input.surface
                            && drag.seat() == input.seat
                            && drag.keyboard_focus_valid(input.tree)
                    })
                )
            });
            if let Some(id) = active_kb {
                return Self::route(runtime, id, input);
            }
            // Escape / Cancel on this `(surface, seat)` cancels an active promoted pointer drag.
            if matches!(
                input.event,
                InputEvent::Cancel { .. }
                    | InputEvent::KeyDown {
                        stroke: fret_core::KeyStroke {
                            key: KeyCode::Escape,
                            ..
                        },
                        repeat: false,
                    }
            ) {
                let active_ptr = runtime.active.sortables.iter().copied().find(|&id| {
                    matches!(
                        &runtime.controls[id].behavior,
                        Behavior::Sortable(s) if s.active.as_ref().is_some_and(|drag| {
                            drag.is_promoted()
                                && drag.surface == input.surface
                                && drag.seat() == input.seat
                        })
                    )
                });
                if let Some(id) = active_ptr {
                    return Self::route(runtime, id, input);
                }
            }
        }

        // 3. Idle lift keys on a focused sortable item or (wrapped) sortable handle.
        let focus_or_hit = match input.event {
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if matches!(
                stroke.key,
                KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter
            ) && !stroke.modifiers.shortcut() =>
            {
                input.before.or(input.target)
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                ..
            }
            | InputEvent::Confirm { .. } => input.before.or(input.target),
            _ => None,
        };
        if let Some(node) = focus_or_hit
            && let Some(id) = runtime.enclosing_sortable_for_node(input.tree, node)
        {
            return Self::route(runtime, id, input);
        }
        false
    }

    /// Main input router for one `Sortable` controller.
    pub(in crate::runtime) fn route(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        if !matches!(&runtime.controls[id].behavior, Behavior::Sortable(s) if s.enabled) {
            return false;
        }
        // Retire dead seat or expired armed-press before routing new events.
        let stale_active = matches!(
            &runtime.controls[id].behavior,
            Behavior::Sortable(s) if s.active.as_ref().is_some_and(|drag| {
                !input.tree.is_seat_stamp_live(drag.seat_stamp)
                    || (!drag.is_promoted() && !drag.armed_press_is_current(input.tree))
            })
        );
        if stale_active {
            let _ = Self::cancel_active(runtime, input.tree, id, ChangeSource::Programmatic, true);
        }

        let surface = input.surface;
        let seat = input.seat;
        let route = input.pointer_route();

        match input.event {
            InputEvent::WindowFocus(false) => {
                Self::cancel_active(runtime, input.tree, id, ChangeSource::Programmatic, true)
            }
            InputEvent::Cancel { device, .. } => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| d.surface == surface && d.seat() == seat)
                );
                owns && Self::cancel_active(runtime, input.tree, id, device.source(), true)
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut() => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| d.surface == surface && d.seat() == seat)
                );
                owns && Self::cancel_active(runtime, input.tree, id, ChangeSource::Keyboard, true)
            }
            InputEvent::PointerCancel { id: pointer, .. } => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| d.owns_pointer(input))
                );
                owns && Self::cancel_active(runtime, input.tree, id, pointer.source(), true)
            }
            InputEvent::PointerLeave { id: pointer } => {
                let retire_armed = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| {
                        !d.is_promoted() && d.lease.is_some_and(|l| l.matches_cancel(route))
                    })
                );
                if retire_armed {
                    let _ = Self::cancel_active(runtime, input.tree, id, pointer.source(), false);
                }
                false
            }
            _ if input.cleanup_only => false,
            InputEvent::PointerDown {
                button: PointerButton::Primary,
                point,
                ..
            } => {
                let Some(hit) = input.target else {
                    return false;
                };
                if matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.is_some()
                ) {
                    return false;
                }
                let matched = {
                    let ControlState {
                        keys,
                        root,
                        parts,
                        behavior,
                        ..
                    } = &mut runtime.controls[id];
                    let Behavior::Sortable(sortable) = behavior else {
                        return false;
                    };
                    ensure_topology(input.tree, *root, parts, keys, &mut sortable.scratch);
                    sortable.item_for_handle_or_node(input.tree, *root, hit, true)
                };
                let Some((item, handle_identity)) = matched else {
                    return false;
                };
                let anchor_node = handle_identity
                    .map(|hi| hi.target.node())
                    .unwrap_or_else(|| item.node());
                if handle_aria_disabled(input.tree, hit, item.node())
                    || handle_aria_disabled(input.tree, anchor_node, item.node())
                    || !ControlAdmission::Routed(surface, seat).allows(
                        input.tree,
                        anchor_node,
                        Interaction::Pointer,
                    )
                    || input
                        .tree
                        .input_route_policy_for_seat(surface, seat, anchor_node)
                        == InputRoutePolicy::EngineOnly
                {
                    return false;
                }
                let Some(lease) = PointerLease::new_pointer_with_button(
                    input.tree,
                    route,
                    hit,
                    PointerButton::Primary,
                ) else {
                    return false;
                };
                let item_bounds = input.tree.visual_bounds(item.node()).unwrap_or_default();
                let grab_offset = [
                    (point[0] - item_bounds.x).clamp(0.0, item_bounds.width.max(0.0)),
                    (point[1] - item_bounds.y).clamp(0.0, item_bounds.height.max(0.0)),
                ];

                let armed = {
                    let ControlState {
                        keys,
                        root,
                        parts,
                        behavior,
                        ..
                    } = &mut runtime.controls[id];
                    let Behavior::Sortable(sortable) = behavior else {
                        return false;
                    };
                    sortable.collect_geometry(keys, input.tree, surface, seat, *root, parts);
                    let Some(&item_idx) = sortable.scratch.item_by_node.get(&item.node()) else {
                        return false;
                    };
                    let item_geo = sortable.scratch.items[item_idx];
                    if !item_geo.eligible {
                        return false;
                    }
                    let list_geo = sortable.scratch.lists[item_geo.list_index];
                    let list_meta = &sortable.scratch.owned_lists[item_geo.list_index];
                    let from_container = if list_geo.explicit_list {
                        list_meta.key.clone()
                    } else {
                        None
                    };
                    sortable.active = Some(ActiveDrag {
                        surface,
                        seat_stamp: input.tree.seat_stamp(seat),
                        mode: DragMode::Pointer,
                        origin_key: item.key.clone(),
                        origin_container: from_container.clone(),
                        origin_index: item_geo.index_in_list,
                        source_orientation: list_geo.orientation,
                        source_lift_origin: [item_bounds.x, item_bounds.y],
                        source: item,
                        live_container_node: list_geo.node,
                        live_container: from_container,
                        live_index: item_geo.index_in_list,
                        source_size: [item_bounds.width, item_bounds.height],
                        handle_identity,
                        focus_anchor: None,
                        lease: Some(lease),
                        pending_anchor: Some(*point),
                        grab_offset,
                        pointer: *point,
                        active_rect: item_bounds,
                        target: None,
                        last_scroll_revision: input.tree.scroll_revision(),
                        order_signature: sortable.scratch.order_signature,
                        rejected: false,
                    });
                    true
                };
                if armed {
                    runtime.active.sortables.insert(id);
                }
                // Do not consume PointerDown before slop so child buttons & focus clicks work normally.
                false
            }
            InputEvent::PointerMove {
                id: pointer, point, ..
            } => {
                let state = match &runtime.controls[id].behavior {
                    Behavior::Sortable(s) => s
                        .active
                        .as_ref()
                        .filter(|drag| drag.owns_pointer(input))
                        .map(|drag| {
                            (
                                drag.pending_anchor,
                                drag.is_promoted(),
                                drag.lease.is_some_and(|l| l.has_capture(input.tree)),
                                drag.armed_press_is_current(input.tree),
                            )
                        }),
                    _ => None,
                };
                let Some((pending_anchor, promoted, has_capture, armed_current)) = state else {
                    return false;
                };
                if !promoted {
                    if !armed_current {
                        let _ =
                            Self::cancel_active(runtime, input.tree, id, pointer.source(), false);
                        return false;
                    }
                    let Some(anchor) = pending_anchor else {
                        return false;
                    };
                    let slop = f64::from(input.tree.gesture_slop(*pointer));
                    let dist = (f64::from(point[0]) - f64::from(anchor[0]))
                        .hypot(f64::from(point[1]) - f64::from(anchor[1]));
                    if !dist.is_finite() || dist <= slop {
                        return false;
                    }
                    return Self::promote_pointer_drag(
                        runtime,
                        input.tree,
                        id,
                        *point,
                        pointer.source(),
                    );
                }
                if !has_capture {
                    let _ = Self::cancel_active(runtime, input.tree, id, pointer.source(), true);
                    return false;
                }
                Self::update_pointer_drag(runtime, input.tree, id, *point, pointer.source(), false);
                true
            }
            InputEvent::PointerUp {
                id: pointer,
                button: PointerButton::Primary,
                point,
            } => {
                let release_state = match &runtime.controls[id].behavior {
                    Behavior::Sortable(s) => s
                        .active
                        .as_ref()
                        .filter(|drag| drag.owns_pointer(input))
                        .map(|drag| {
                            let accepts = drag.lease.is_some_and(|lease| {
                                lease.accepts_release(
                                    route,
                                    input.capture_before,
                                    lease.owner().node(),
                                )
                            });
                            (drag.is_promoted(), accepts)
                        }),
                    _ => None,
                };
                let Some((promoted, accepts_release)) = release_state else {
                    return false;
                };
                if !promoted {
                    // Armed pre-slop click release: quietly retire without emitting cancel.
                    let _ = Self::cancel_active(runtime, input.tree, id, pointer.source(), false);
                    return false;
                }
                if !accepts_release {
                    // Lost capture credential before PointerUp -> cancel, never commit!
                    let _ = Self::cancel_active(runtime, input.tree, id, pointer.source(), true);
                    return false;
                }
                // Note: Core already removed capture during PointerUp dispatch, so refresh the
                // final target at `point` without requiring `has_capture` on the final update.
                Self::update_pointer_drag_final(runtime, input.tree, id, *point, pointer.source());
                let drag = match &mut runtime.controls[id].behavior {
                    Behavior::Sortable(s) => s.active.take(),
                    _ => None,
                };
                if let Some(drag) = drag {
                    Self::finish_drag(runtime, input.tree, id, drag, pointer.source());
                }
                true
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if !stroke.modifiers.shortcut() => {
                let active_keyboard = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| {
                        d.mode == DragMode::Keyboard
                            && d.surface == surface
                            && d.seat() == seat
                            && d.keyboard_focus_valid(input.tree)
                    })
                );
                if active_keyboard {
                    match stroke.key {
                        KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter => {
                            if let Behavior::Sortable(s) = &mut runtime.controls[id].behavior
                                && let Some(drag) = s.active.take()
                            {
                                Self::finish_drag(
                                    runtime,
                                    input.tree,
                                    id,
                                    drag,
                                    ChangeSource::Keyboard,
                                );
                            }
                            return true;
                        }
                        KeyCode::Arrow(_) | KeyCode::Home | KeyCode::End => {
                            return Self::move_keyboard_drag(
                                runtime,
                                input.tree,
                                id,
                                &stroke.key,
                                ChangeSource::Keyboard,
                            );
                        }
                        _ => return false,
                    }
                }

                // Not currently keyboard-dragging: forbid clobbering any active drag!
                if matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.is_some()
                ) {
                    return false;
                }

                let is_space = stroke.key == KeyCode::Space;
                let is_enter = matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter);
                if !is_space && !is_enter {
                    return false;
                }
                let Some(focused) = input.before.or(input.target) else {
                    return false;
                };
                let lift_target = {
                    let ControlState {
                        keys,
                        root,
                        parts,
                        behavior,
                        ..
                    } = &mut runtime.controls[id];
                    let Behavior::Sortable(sortable) = behavior else {
                        return false;
                    };
                    ensure_topology(input.tree, *root, parts, keys, &mut sortable.scratch);
                    sortable.lift_target_for_focus(input.tree, *root, focused)
                };
                let Some((item, handle_identity)) = lift_target else {
                    return false;
                };
                Self::begin_keyboard_lift(
                    runtime,
                    input.tree,
                    id,
                    KeyboardLiftRequest {
                        surface,
                        seat,
                        item,
                        handle_identity,
                        focus_node: focused,
                        source: ChangeSource::Keyboard,
                    },
                )
            }
            InputEvent::KeyDown {
                stroke,
                repeat: true,
            } if matches!(stroke.key, KeyCode::Arrow(_) | KeyCode::Home | KeyCode::End) => {
                let active_keyboard = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| {
                        d.mode == DragMode::Keyboard
                            && d.surface == surface
                            && d.seat() == seat
                            && d.keyboard_focus_valid(input.tree)
                    })
                );
                active_keyboard
                    && Self::move_keyboard_drag(
                        runtime,
                        input.tree,
                        id,
                        &stroke.key,
                        ChangeSource::Keyboard,
                    )
            }
            InputEvent::Navigate { direction, .. } => {
                let active_keyboard = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| {
                        d.mode == DragMode::Keyboard
                            && d.surface == surface
                            && d.seat() == seat
                            && d.keyboard_focus_valid(input.tree)
                    })
                );
                active_keyboard
                    && Self::move_keyboard_drag(
                        runtime,
                        input.tree,
                        id,
                        &KeyCode::Arrow(*direction),
                        input.source(),
                    )
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                ..
            }
            | InputEvent::Confirm { .. } => {
                let source = match input.event {
                    InputEvent::Confirm { device, .. } => device.source(),
                    _ => ChangeSource::Gamepad,
                };
                let active_keyboard = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.as_ref().is_some_and(|d| {
                        d.mode == DragMode::Keyboard
                            && d.surface == surface
                            && d.seat() == seat
                            && d.keyboard_focus_valid(input.tree)
                    })
                );
                if active_keyboard {
                    if let Behavior::Sortable(s) = &mut runtime.controls[id].behavior
                        && let Some(drag) = s.active.take()
                    {
                        Self::finish_drag(runtime, input.tree, id, drag, source);
                    }
                    return true;
                }
                if matches!(
                    &runtime.controls[id].behavior,
                    Behavior::Sortable(s) if s.active.is_some()
                ) {
                    return false;
                }
                let Some(focused) = input.before.or(input.target) else {
                    return false;
                };
                let lift_target = {
                    let ControlState {
                        keys,
                        root,
                        parts,
                        behavior,
                        ..
                    } = &mut runtime.controls[id];
                    let Behavior::Sortable(sortable) = behavior else {
                        return false;
                    };
                    ensure_topology(input.tree, *root, parts, keys, &mut sortable.scratch);
                    sortable.lift_target_for_focus(input.tree, *root, focused)
                };
                let Some((item, handle_identity)) = lift_target else {
                    return false;
                };
                Self::begin_keyboard_lift(
                    runtime,
                    input.tree,
                    id,
                    KeyboardLiftRequest {
                        surface,
                        seat,
                        item,
                        handle_identity,
                        focus_node: focused,
                        source,
                    },
                )
            }
            _ => false,
        }
    }

    /// Final pointer-release target refresh at `point` after Core has already validated and
    /// removed the capture on `PointerUp`.
    fn update_pointer_drag_final(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        point: [f32; 2],
        _source: ChangeSource,
    ) {
        let ControlState {
            keys,
            root,
            parts,
            behavior,
            ..
        } = &mut runtime.controls[id];
        let Behavior::Sortable(sortable) = behavior else {
            return;
        };
        let Some(mut drag) = sortable.active.take() else {
            return;
        };
        drag.pointer = point;
        drag.active_rect = sortable.apply_active_rect(
            drag.source_lift_origin,
            drag.source_size,
            drag.source_orientation,
            drag.grab_offset,
            point,
        );
        sortable.collect_geometry(keys, tree, drag.surface, drag.seat(), *root, parts);
        if let Some(live_item_idx) = sortable.sync_live_source_slot(tree, &mut drag) {
            let live_list_index = sortable.scratch.items[live_item_idx].list_index;
            let eff_ptr = Self::effective_collision_pointer(drag.active_rect, drag.grab_offset);
            let hit = detect_collision(
                tree,
                sortable.collision_detection,
                &sortable.scratch,
                live_list_index,
                drag.live_index,
                drag.active_rect,
                eff_ptr,
            );
            drag.target = hit.and_then(|h| sortable.resolved_target_from_hit(tree, h));
            drag.rejected = sortable.compute_rejected(&drag);
        } else {
            drag.target = None;
        }
        sortable.active = Some(drag);
    }

    pub(in crate::runtime) fn activate_semantic(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        target: NodeId,
        seat: SeatId,
    ) -> bool {
        // Strictly verify `target` is an authorized lift/drop handle or handleless item of THIS
        // Sortable BEFORE deciding to commit or lift, so unrelated buttons inside cards keep
        // their normal semantic routing even during an active keyboard drag!
        let (authorized_target, active_for_target) = {
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = &mut runtime.controls[id];
            let Behavior::Sortable(sortable) = behavior else {
                return false;
            };
            if !sortable.enabled {
                return false;
            }
            ensure_topology(tree, *root, parts, keys, &mut sortable.scratch);
            let lifted = sortable.lift_target_for_focus(tree, *root, target);
            let is_active_anchor = sortable.active.as_ref().is_some_and(|drag| {
                drag.mode == DragMode::Keyboard
                    && drag.surface == surface
                    && drag.seat() == seat
                    && (drag.focus_anchor.is_some_and(|a| a.node() == target)
                        || lifted
                            .as_ref()
                            .is_some_and(|(item, _)| item.identity == drag.source.identity))
            });
            (lifted, is_active_anchor)
        };

        if active_for_target {
            if let Behavior::Sortable(s) = &mut runtime.controls[id].behavior
                && let Some(drag) = s.active.take()
            {
                Self::finish_drag(runtime, tree, id, drag, ChangeSource::Programmatic);
            }
            return true;
        }

        // If `target` is not an authorized handle/handleless item of this Sortable, fall through!
        let Some((item, handle_identity)) = authorized_target else {
            return false;
        };

        // Do not clobber another active drag.
        if matches!(
            &runtime.controls[id].behavior,
            Behavior::Sortable(s) if s.active.is_some()
        ) {
            return false;
        }

        let _ = tree.set_focus_for_seat(surface, seat, target);
        Self::begin_keyboard_lift(
            runtime,
            tree,
            id,
            KeyboardLiftRequest {
                surface,
                seat,
                item,
                handle_identity,
                focus_node: target,
                source: ChangeSource::Programmatic,
            },
        )
    }

    /// Resolves an authorized lift target for keyboard/gamepad/semantic activation on `focused`.
    /// - When the item owns a `sortable_handle`, `focused` must be the authorized handle target
    ///   (either the handle itself when non-contents, or its live delegated trigger when contents).
    /// - When the item has NO handle, `focused` must be strictly the item itself (both Space and
    ///   Enter lift the focused item directly while leaving inner buttons/editors untouched).
    fn lift_target_for_focus(
        &self,
        tree: &UiTree,
        root: NodeId,
        focused: NodeId,
    ) -> Option<(ItemOccupant, Option<DelegatedHandleIdentity>)> {
        let item = self.find_item_ancestor(tree, root, focused)?;
        if let Some(handle_node) = self.owned_handle_for_item(item.node()) {
            let handle_occ = tree.occupant_id(handle_node)?;
            let target_occ = if Self::is_display_contents(tree, handle_node) {
                self.wrapped_handle_for(handle_node)
                    .filter(|occ| occ.is_live_in(tree))?
            } else {
                handle_occ
            };
            (focused == target_occ.node()).then_some((
                item,
                Some(DelegatedHandleIdentity {
                    handle: handle_occ,
                    target: target_occ,
                }),
            ))
        } else {
            (focused == item.node()).then_some((item, None))
        }
    }
}
