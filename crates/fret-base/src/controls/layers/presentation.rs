use crate::controls::surface_high_contrast;
use fret_core::{
    CoreEditProposal, EditPhase, FocusMode,
    behaviors::{Layer, PlacementAdjustments, PlacementSize, PlacementTarget},
    input::{AuthoredEventInput, ControlKeys},
};
use fret_data::{
    frame::SettlementOutcome,
    patch::{EventRoute, SubtreeBindings},
};
use fret_render::Affine2d;

use crate::{
    OverlayOpenState,
    overlay::{self, FloatingRequest},
    projector::activation,
};

use super::{
    projection::{SubtreeVisit, find_in_subtree},
    swipe::{retarget_spring_c1, start_snap_spring},
    *,
};
use crate::overlay::DismissalInvalidation;

fn has_deliverable_exit_event(
    layers: &Layers,
    tree: &UiTree,
    store: Option<&DataStore>,
    node: NodeId,
    event: &EventKind,
) -> bool {
    store.map_or_else(
        || layers.has_exit_event(tree, node, event),
        |store| live_exit_event(tree, store, node, event),
    )
}

pub(in crate::runtime) fn live_exit_event(
    tree: &UiTree,
    store: &DataStore,
    node: NodeId,
    event: &EventKind,
) -> bool {
    if tree.authored_handler(node, event).is_some() {
        store.has_deliverable_event(tree, node, event)
    } else {
        tree.has_node_event(node, event)
    }
}

fn modal_close_editable(tree: &UiTree, node: NodeId, content: NodeId) -> bool {
    tree.interaction_mount_live(node)
        && std::iter::successors(Some(node), |&current| tree.parent(current)).all(|current| {
            let state = tree.pseudo_state(current);
            !state.intersects(P::DISABLED | P::READ_ONLY | P::EXITING)
                && !tree
                    .semantic_flags(current)
                    .intersects(Flags::DISABLED | Flags::READ_ONLY)
                && (current == content
                    || !tree.layers().is_layer_root(current)
                    || tree.eligibility(current).is_a11y_projected())
        })
}

impl Layers {
    pub(super) fn presented(&self, tree: &UiTree) -> bool {
        self.content.is_some_and(|node| layer_live(tree, node))
    }

    pub(super) fn is_moving(&self) -> bool {
        self.swipe.is_some_and(|swipe| swipe.claimed)
            || self.recovery.is_some()
            || self.release.is_some()
    }

    pub(super) fn depth_effects_suppressed(
        &self,
        tree: &UiTree,
        root: NodeId,
        content: NodeId,
    ) -> bool {
        tree.reduced_motion()
            || self.env_high_contrast
            || tree.theme_high_contrast(root)
            || tree.theme_high_contrast(content)
    }

    fn clear_snap_clip(&mut self, tree: &mut UiTree) {
        if let Some(mut clip) = self.snap_clip.take()
            && clip.clear_all(tree)
        {
            self.snap_clip_remeasure_after = Some(tree.settled_layout_revision());
        }
    }

    pub(in crate::runtime) fn sync_modal_exit_bindings(
        &self,
        tree: &UiTree,
        parts: &[crate::PartBinding],
        mount: &fret_data::runtime::MountedBundle,
        store: &mut DataStore,
    ) {
        if self.modal()
            && let Some(content) = self.content
        {
            // An exit's wrapper, handle, or wrapped close button can become available while the modal is parked.
            let has_dynamic_exit_part = parts.iter().any(|part| {
                (part.owner.part == CLOSE && Self::is_display_contents(tree, part.node))
                    || (self.handle_only && part.owner.part == HANDLE)
            });
            let policy = if self.requested_open
                && !self.has_exit
                && (!self.exit_handlers.is_empty() || has_dynamic_exit_part)
            {
                SubtreeBindings::KeepActive
            } else {
                SubtreeBindings::FollowVisibility
            };
            mount.set_subtree_bindings(store, content, policy);
        }
    }

    fn spec(
        &self,
        tree: &UiTree,
        content: NodeId,
        opener: Option<NodeId>,
        placement_anchor: Option<NodeId>,
        safe: Option<NodeId>,
        depth_suppressed: bool,
    ) -> Layer {
        let kind = match self.kind {
            ControlKind::Tooltip => LayerKind::Tooltip,
            ControlKind::HoverCard => LayerKind::HoverCard,
            ControlKind::Popover => LayerKind::Popover,
            ControlKind::Dialog | ControlKind::Drawer | ControlKind::Sheet if !self.modal() => {
                LayerKind::Popover
            }
            _ => LayerKind::Modal,
        };
        let mut placement = self.placement;
        let swipe_offset = self.swipe_offset();
        let target = if self.at_edge() {
            if let Some([width, height]) = self.edge_viewport {
                let offset = swipe_offset.unwrap_or(0.0);
                let point = match placement.side {
                    PlacementSide::Above => [width * 0.5, offset],
                    PlacementSide::Below => [width * 0.5, height + offset],
                    PlacementSide::Left => [offset, height * 0.5],
                    PlacementSide::Right => [width + offset, height * 0.5],
                };
                if offset != 0.0 {
                    placement.adjustments.remove(match placement.side {
                        PlacementSide::Above | PlacementSide::Below => {
                            PlacementAdjustments::SLIDE_Y
                        }
                        PlacementSide::Left | PlacementSide::Right => PlacementAdjustments::SLIDE_X,
                    });
                }
                placement.side = opposite(placement.side);
                placement.align = PlacementAlign::Center;
                placement
                    .adjustments
                    .remove(PlacementAdjustments::FLIP_X | PlacementAdjustments::FLIP_Y);
                PlacementTarget::Point(point)
            } else {
                PlacementTarget::ViewportCenter
            }
        } else if self.modal() || self.kind == ControlKind::Dialog {
            PlacementTarget::ViewportCenter
        } else {
            placement_anchor.map_or(PlacementTarget::ViewportCenter, PlacementTarget::Anchor)
        };
        // Keep the trigger-to-panel gap intact for pointer travel, including
        // non-portal tooltips that inherit the physical layer adjustments.
        if matches!(target, PlacementTarget::Anchor(_)) {
            placement.adjustments.remove(match placement.side {
                PlacementSide::Above | PlacementSide::Below => PlacementAdjustments::SLIDE_Y,
                PlacementSide::Left | PlacementSide::Right => PlacementAdjustments::SLIDE_X,
            });
        }
        let alert = self.alert(tree, content);
        overlay::layer(content, kind).with(|layer| {
            layer.anchor = opener.or(placement_anchor);
            layer.placement_target = Some(target);
            layer.placement = Some(placement);
            layer.initial_focus = (self.kind != ControlKind::Popover || self.auto_focus)
                .then_some(safe)
                .flatten();
            layer.initial_focus_or_root = alert;
            layer.auto_focus = self.kind != ControlKind::Popover || self.auto_focus;
            layer.dismiss_on_focus_outside = self.kind == ControlKind::Popover && self.dismiss_blur;

            layer.occlude = self.interactive;
            layer.safe_corridor =
                self.hover_kind() || self.interactive && !self.modal() && !self.at_edge();
            crate::overlay::apply_managed_layer_policy(
                layer,
                if kind == LayerKind::Popover {
                    crate::overlay::OverlayDismissMode::ClickThroughOutsidePress
                } else {
                    crate::overlay::OverlayDismissMode::SwallowOutsidePress
                },
            );
            layer.placement_size = match self.kind {
                ControlKind::Tooltip | ControlKind::HoverCard => {
                    PlacementSize::FIT_AVAILABLE_MAIN | PlacementSize::FIT_AVAILABLE_CROSS
                }
                ControlKind::Popover => PlacementSize::FIT_AVAILABLE_MAIN,
                _ => layer.placement_size,
            };
            layer.entrance_slide_px = match self.kind {
                ControlKind::Popover | ControlKind::HoverCard => 4.0,
                ControlKind::Tooltip => 3.0,
                _ => 0.0,
            };
            layer.hide_when_detached =
                !self.modal() && !self.at_edge() && placement_anchor.is_some();
            layer.dismiss_on_escape = self.dismiss_escape;
            layer.dismiss_on_backdrop = self.dismisses_on_backdrop(alert);
            layer.dismiss_on_blur = self.dismiss_blur;
            layer.dismiss_on_wheel = !alert && self.dismiss_wheel;
            if self.sloppy_outside_press {
                layer.outside_press = fret_core::behaviors::OutsidePressPolicy::Sloppy;
            }
            if self.modal() {
                layer.scrim_color = self.scrim;
                layer.backdrop_blur = self.scrim_blur;
                if let Some(offset) = swipe_offset
                    && let Some(extent) = self.swipe_extent(tree, content)
                {
                    let direction = SwipeDirection::from(self.placement.side);
                    let progress = offset * direction.sign() / extent;
                    layer.scrim_opacity = 1.0 - progress.clamp(0.0, 1.0);
                }
                let scale_p = if self.should_scale_background && !depth_suppressed {
                    self.backdrop_presence.value().clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if scale_p > 1e-4
                    && let Some([vp_w, vp_h]) = self.edge_viewport
                {
                    let axis_extent = match self.placement.side {
                        PlacementSide::Above | PlacementSide::Below => vp_w,
                        PlacementSide::Left | PlacementSide::Right => vp_h,
                    };
                    let target_scale = ((axis_extent - 28.0) / axis_extent).clamp(0.92, 0.96);
                    let target_offset = match self.placement.side {
                        PlacementSide::Below => [0.0, 14.0],
                        PlacementSide::Above => [0.0, -14.0],
                        PlacementSide::Right => [-14.0, 0.0],
                        PlacementSide::Left => [14.0, 0.0],
                    };
                    layer.backdrop_scale = 1.0 - (1.0 - target_scale) * scale_p;
                    layer.backdrop_offset =
                        [target_offset[0] * scale_p, target_offset[1] * scale_p];
                    layer.backdrop_radius = 8.0 * scale_p;
                    layer.backdrop_fill =
                        Color::from_srgb8(0, 0, 0, (255.0 * scale_p).round() as u8);
                }
            }
        })
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn wrapped_close_button_control(
        &self,
        node: NodeId,
    ) -> Option<ControlId> {
        let id = self
            .part_owner(node)
            .filter(|owner| owner.part == TRIGGER)
            .map(|owner| owner.control)
            .or_else(|| self.control(node))?;
        let control = self.controls.get(id)?;
        match control.spec.kind {
            ControlKind::Button => {
                (control.part(TRIGGER).unwrap_or(control.root) == node).then_some(id)
            }
            ControlKind::HoldButton => (control.part(TRIGGER) == Some(node)).then_some(id),
            _ => None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "SSOT modal exit predicate shared across sync, layout, and reconcile paths"
    )]
    pub(super) fn has_activatable_wrapped_close(
        &self,
        tree: &UiTree,
        store: Option<&DataStore>,
        id: ControlId,
        wrapper: NodeId,
        content: NodeId,
        writable: bool,
        content_delegates: bool,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        let direct_close =
            !layers.delegate_close && ((writable && !layers.delegate_dismiss) || content_delegates);
        self.wrapped_modal_exit(tree, wrapper, content, |node, event| {
            direct_close || has_deliverable_exit_event(layers, tree, store, node, event)
        })
    }

    pub(in crate::runtime) fn wrapped_modal_exit(
        &self,
        tree: &UiTree,
        wrapper: NodeId,
        content: NodeId,
        deliverable: impl Fn(NodeId, &EventKind) -> bool,
    ) -> bool {
        let press_event = EventKind::named("press");
        find_in_subtree(tree, wrapper, |node| {
            if tree.layers().is_layer_root(node) {
                return SubtreeVisit::SkipChildren;
            }
            if !interactive_modal_close(tree, node, content)
                || tree.focus_mode(node) == FocusMode::None
            {
                return SubtreeVisit::Descend;
            }
            if let Some(btn_id) = self.wrapped_close_button_control(node) {
                let btn = &self.controls[btn_id];
                let Behavior::Choices(choices) = &btn.behavior else {
                    return SubtreeVisit::Descend;
                };
                if choices.is_loading() || !modal_close_editable(tree, node, content) {
                    return SubtreeVisit::Descend;
                }
                let has_press = [node, btn.root]
                    .into_iter()
                    .any(|handler_node| deliverable(handler_node, &press_event));
                if has_press {
                    return SubtreeVisit::Found(());
                }
                return SubtreeVisit::Descend;
            }
            if self.control(node).is_none()
                && self.part_owner(node).is_none()
                && modal_close_editable(tree, node, content)
                && deliverable(node, &EventKind::Click)
            {
                return SubtreeVisit::Found(());
            }
            SubtreeVisit::Descend
        })
        .is_some()
    }

    fn handle_node_enabled_in_branch(tree: &UiTree, node: NodeId) -> bool {
        let eligibility = tree.eligibility(node);
        tree.kind(node).is_some()
            && eligibility.is_painted()
            && eligibility.is_cursor_visible()
            && !tree.pseudo_state(node).intersects(P::DISABLED | P::EXITING)
            && tree
                .authored_semantics(node)
                .is_none_or(|sem| !sem.flags.intersects(Flags::HIDDEN | Flags::DISABLED))
    }

    fn has_usable_handle(tree: &UiTree, control: &ControlState, content: NodeId) -> bool {
        let Some(handle) = control.part(HANDLE) else {
            return false;
        };
        if handle == content || !within(tree, handle, content) {
            return false;
        }
        if std::iter::successors(Some(handle), |&node| tree.parent(node)).find(|&node| {
            node == content
                || tree.layers().is_layer_root(node)
                || !Self::handle_node_enabled_in_branch(tree, node)
        }) != Some(content)
        {
            return false;
        }
        if !Layers::is_display_contents(tree, handle)
            && tree.eligibility(handle).is_pointer_hittable()
        {
            return true;
        }
        find_in_subtree(tree, handle, |node| {
            if tree.layers().is_layer_root(node) || !Self::handle_node_enabled_in_branch(tree, node)
            {
                return SubtreeVisit::SkipChildren;
            }
            if !Layers::is_display_contents(tree, node)
                && tree.eligibility(node).is_pointer_hittable()
            {
                return SubtreeVisit::Found(());
            }
            SubtreeVisit::Descend
        })
        .is_some()
    }

    pub(super) fn layer_has_exit(
        &self,
        tree: &UiTree,
        store: Option<&DataStore>,
        id: ControlId,
        content: NodeId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        if !layers.modal() {
            return true;
        }
        let writable = control.writable();
        let public = !control.value_state.secret;
        let delegates =
            public && has_deliverable_exit_event(layers, tree, store, content, &EventKind::Dismiss);
        let can_dismiss = (writable && !layers.delegate_dismiss) || delegates;
        let swipe_exit = layers.swipe_enabled
            && (!layers.handle_only || Self::has_usable_handle(tree, control, content));
        if can_dismiss
            && (swipe_exit
                || layers.dismiss_escape
                || layers.dismisses_on_backdrop(layers.alert(tree, content)))
        {
            return true;
        }
        // Non-edge writable modals without `handle_only` preserve existing writable semantics
        // when the author manages dismissal via `open <=> ...`; `handle_only` drawers must
        // never trap the user without a real exit interaction.
        if !layers.handle_only && writable && !layers.delegate_dismiss {
            return true;
        }
        control.parts.iter().any(|binding| {
            if binding.owner.part == CLOSE && Layers::is_display_contents(tree, binding.node) {
                self.has_activatable_wrapped_close(
                    tree,
                    store,
                    id,
                    binding.node,
                    content,
                    writable,
                    delegates,
                )
            } else {
                matches!(binding.owner.part, CLOSE | AUTHORED_CLOSE | SAFE_ACTION)
                    && (has_deliverable_exit_event(
                        layers,
                        tree,
                        store,
                        binding.node,
                        &EventKind::Click,
                    ) || can_dismiss
                        && !layers.delegate_close
                        && matches!(binding.owner.part, CLOSE | SAFE_ACTION))
                    && interactive_modal_close(tree, binding.node, content)
            }
        })
    }

    pub(in crate::runtime) fn layer_modal_exit_changed(
        &self,
        tree: &UiTree,
        store: Option<&DataStore>,
        id: ControlId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        layers.modal()
            && layers.requested_open
            && layers.content.is_some_and(|content| {
                layers.has_exit != self.layer_has_exit(tree, store, id, content)
            })
    }

    pub(in crate::runtime) fn configure_layer_parts(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        id: ControlId,
    ) -> bool {
        let (snap_port, env_high_contrast) = match &self.controls[id].behavior {
            Behavior::Layers(layers) if layers.at_edge() => {
                let root = self.controls[id].root;
                let surface = self.floating.surface(tree, root, layers.content);
                tree.watch_theme_contrast(root, false);
                if let Some(content) = self.controls[id].part(CONTENT) {
                    tree.watch_theme_contrast(content, false);
                }
                let port = ValuePort::resolve_live(tree, store, mount, root, id, ACTIVE_SNAP_POINT);
                let writer = port.writer_authority(store);
                let revision = port.revision(store);
                let hc = surface_high_contrast(tree, store, surface);
                (Some((port, writer, revision)), hc)
            }
            _ => (None, false),
        };
        let mut next_exit_handlers: SmallVec<[(NodeId, u64); 4]> = SmallVec::new();
        {
            let control = &self.controls[id];
            let press_event = EventKind::named("press");
            for part in &control.parts {
                if part.owner.part == CLOSE && Layers::is_display_contents(tree, part.node) {
                    let _ = find_in_subtree::<()>(tree, part.node, |node| {
                        if tree.layers().is_layer_root(node) {
                            return SubtreeVisit::SkipChildren;
                        }
                        if let Some(btn_id) = self.wrapped_close_button_control(node) {
                            let btn_root = self.controls[btn_id].root;
                            for handler_node in [node, btn_root] {
                                if store.has_deliverable_event(tree, handler_node, &press_event)
                                    && let Some(handler) =
                                        tree.authored_handler(handler_node, &press_event)
                                    && !next_exit_handlers.contains(&(handler_node, handler))
                                {
                                    next_exit_handlers.push((handler_node, handler));
                                }
                            }
                        } else if self.control(node).is_none()
                            && self.part_owner(node).is_none()
                            && store.has_deliverable_event(tree, node, &EventKind::Click)
                            && let Some(handler) = tree.authored_handler(node, &EventKind::Click)
                            && !next_exit_handlers.contains(&(node, handler))
                        {
                            next_exit_handlers.push((node, handler));
                        }
                        SubtreeVisit::Descend
                    });
                    continue;
                }
                let event = match part.owner.part {
                    CONTENT => EventKind::Dismiss,
                    CLOSE | AUTHORED_CLOSE | SAFE_ACTION => EventKind::Click,
                    _ => continue,
                };
                if store.has_deliverable_event(tree, part.node, &event)
                    && let Some(handler) = tree.authored_handler(part.node, &event)
                    && !next_exit_handlers.contains(&(part.node, handler))
                {
                    next_exit_handlers.push((part.node, handler));
                }
            }
        }
        let control = &mut self.controls[id];
        let content = control.part(CONTENT);
        let safe_focus = control
            .part(SAFE_ACTION)
            .map(|safe| (safe, mount.active_prop(store, safe, "focus-mode").is_some()));
        let mut exit_handlers_changed = false;
        let mut spring_dwell_changed = false;
        let mut pending_receipt = None;
        if let Behavior::Layers(layers) = &mut control.behavior {
            if layers.at_edge() {
                layers.env_high_contrast = env_high_contrast;
            }
            if let Some((port, writer, revision)) = snap_port
                && let Some(points) = &mut layers.snap_points
            {
                let rebound = points.port.as_ref().is_some_and(|prev| *prev != port)
                    || (points.port.is_some()
                        && points.writer != writer
                        && writer == WriterAuthority::ReadOnly);
                if rebound {
                    points.port_generation = points.port_generation.wrapping_add(1);
                    if let Some(pending) = points.pending.take()
                        && (pending.target - points.active).abs() > f32::EPSILON
                    {
                        points.retarget_from.get_or_insert(pending.target);
                    }
                    cancel_swipe(tree, &mut layers.swipe);
                    layers.release = None;
                }
                points.port = Some(port);
                points.writer = writer;
                points.observed_revision = revision;
                if let Some(pending) = points.pending {
                    if !points.pending_is_valid(tree, content) {
                        points.pending = None;
                        if (pending.target - points.active).abs() > f32::EPSILON {
                            points.retarget_from.get_or_insert(pending.target);
                        }
                    } else if let SnapRequestState::AppliedAwaitingReadback { applied_revision } =
                        pending.state
                        && points.readback_observed(pending, applied_revision)
                    {
                        points.pending = None;
                        if (pending.target - points.active).abs() > f32::EPSILON {
                            points.retarget_from.get_or_insert(pending.target);
                        }
                    } else if matches!(pending.state, SnapRequestState::AwaitingReceipt) {
                        pending_receipt = Some((pending.root, pending.tx));
                    }
                }
            }
            let spring = (control.spec.kind == ControlKind::Popover)
                .then(|| mount.active_prop(store, control.root, "spring-load-delay"))
                .flatten()
                .and_then(|value| scalar(&value))
                .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok())
                .filter(|dwell| !dwell.is_zero());
            spring_dwell_changed = layers.spring_dwell != spring;
            layers.spring_dwell = spring;
            if layers.exit_handlers != next_exit_handlers {
                layers.exit_handlers = next_exit_handlers;
                exit_handlers_changed = true;
            }
            let previous = std::mem::replace(&mut layers.safe_focus, safe_focus);
            if let Some((safe, authored)) = safe_focus {
                if authored {
                    tree.set_control_focus_mode(safe, None);
                    tree.set_control_activation(safe, true);
                } else if safe_focus != previous {
                    activation(tree, safe, FocusMode::All, ControlKeys::empty());
                } else {
                    tree.set_control_activation(safe, true);
                }
            }
        }
        if let Some((occ, tx)) = pending_receipt
            && let Some(receipt) = store.edit_settlement_for(occ, tx)
        {
            self.settle_layer_snap_request(
                tree,
                receipt.occupant(),
                receipt.tx(),
                receipt.outcome(),
            );
        }
        self.sync_spring_target(tree, id, spring_dwell_changed);
        exit_handlers_changed
    }

    fn sync_spring_target(&mut self, tree: &mut UiTree, id: ControlId, force_update: bool) {
        let control = &mut self.controls[id];
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some());
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let dwell = layers.spring_dwell;
        let target = dwell.and_then(|_| {
            let node = trigger?;
            if Layers::is_display_contents(tree, node) {
                layers
                    .find_wrapped_trigger(tree, Some(node))
                    .map(|wrapped| wrapped.node())
                    .or(Some(node))
            } else {
                Some(node)
            }
        });
        if layers.spring_target == target && !force_update {
            return;
        }
        if let Some(old) = layers.spring_target.filter(|old| Some(*old) != target) {
            self.index.spring_loads.remove(&old);
            tree.set_spring_load(old, None);
        }
        layers.spring_target = target;
        if let Some((target, dwell)) = target.zip(dwell) {
            self.index.spring_loads.insert(target, id);
            tree.set_spring_load(target, Some(fret_core::SpringLoad::new(dwell)));
        }
    }

    pub(in crate::runtime) fn recheck_enclosing_layer(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &fret_data::runtime::MountedBundle,
        id: ControlId,
    ) {
        let handlers_changed = self.configure_layer_parts(tree, store, mount, id);
        let needs_project = handlers_changed
            || self.layer_modal_exit_changed(tree, Some(store), id)
            || self.controls.get(id).is_some_and(|control| {
                let Behavior::Layers(layers) = &control.behavior else {
                    return false;
                };
                let trigger = control
                    .part(TRIGGER)
                    .filter(|&node| tree.kind(node).is_some());
                let placement_anchor = layers.placement_anchor(tree, control, trigger);
                let opener = layers.resolved_opener(tree, trigger, placement_anchor);
                let surface = self.floating.surface(tree, control.root, layers.content);
                let rtl = tree
                    .resolved_layout_direction(placement_anchor.or(trigger).unwrap_or(control.root))
                    .is_rtl();
                let placement_changed =
                    layers.requested_open && layers.resolved_placement(rtl) != layers.placement;
                let anchor_changed = layers.requested_open
                    && !layers.modal()
                    && !layers.at_edge()
                    && (layers.anchor.is_some_and(|identity| {
                        Some(identity) != placement_anchor.and_then(|node| tree.occupant_id(node))
                    }) || layers.opener.is_some_and(|identity| {
                        Some(identity) != opener.and_then(|node| tree.occupant_id(node))
                    }) || layers.anchor_hidden
                        != placement_anchor
                            .is_some_and(|node| !anchor_visible(tree, surface, node)));
                layers.relation_targets_changed(tree, control)
                    || layers.find_wrapped_trigger(tree, trigger) != layers.wrapped_trigger
                    || placement_changed
                    || anchor_changed
            });
        if needs_project {
            self.project(tree, id);
            if let Behavior::Layers(layers) = &self.controls[id].behavior {
                layers.sync_modal_exit_bindings(tree, &self.controls[id].parts, mount, store);
                self.settle_unavailable_hover(tree, store, id);
            }
        }
    }

    /// Returns accepted open intent and the current presentation of an overlay control.
    pub fn overlay_state(&self, tree: &UiTree, id: ControlId) -> Option<OverlayOpenState> {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return None;
        }
        let Behavior::Layers(layers) = &self.controls.get(id)?.behavior else {
            return None;
        };
        Some(OverlayOpenState {
            requested_open: layers.requested_open,
            presented: layers.presented(tree),
        })
    }

    pub(in crate::runtime) fn sync_layers(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &self.controls[id];
        if let Behavior::Layers(layers) = &control.behavior
            && let Some(pending) = layers.pending_close.get()
            && control
                .edit_key()
                .is_some_and(|key| pending.matches_key(&key))
        {
            let surface = self.floating.surface(tree, control.root, layers.content);
            let content = control.part(CONTENT);
            let trigger = control
                .part(TRIGGER)
                .filter(|&node| tree.kind(node).is_some());
            let placement_anchor = layers.placement_anchor(tree, control, trigger);
            let opener = layers.resolved_opener(tree, trigger, placement_anchor);
            let anchor_changed = !layers.modal()
                && !layers.at_edge()
                && (layers.anchor != placement_anchor.and_then(|node| tree.occupant_id(node))
                    || layers.trigger != trigger.and_then(|node| tree.occupant_id(node))
                    || layers.opener != opener.and_then(|node| tree.occupant_id(node))
                    || placement_anchor.is_some_and(|node| !anchor_visible(tree, surface, node)));
            let invalidation = pending.invalidation(tree, surface, content, control.generation);
            if layers.content != content
                || anchor_changed
                || invalidation.is_some()
                || tree
                    .semantic_flags(control.root)
                    .intersects(Flags::HIDDEN | Flags::DISABLED)
            {
                self.cancel_layer_close(
                    tree,
                    id,
                    invalidation == Some(DismissalInvalidation::Blocked),
                );
            }
        }
        let blocked = self
            .tooltip_shared_anchor(tree, id)
            .is_some_and(|anchor| self.anchor_has_open_popover(tree, anchor));
        let now = self.timed.now(tree);
        let control = &mut self.controls[id];
        let root = control.root;
        let content = control.part(CONTENT);
        let arrow = control.part(ARROW);
        let handle = control.part(HANDLE);
        let scroll_viewport_part = control.part(SCROLL_VIEWPORT);
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some());
        let anchor_part = (control.spec.kind == ControlKind::Popover)
            .then(|| {
                control
                    .part(POPOVER_ANCHOR)
                    .filter(|&node| tree.kind(node).is_some())
            })
            .flatten();
        let placement_anchor_part = anchor_part.or(trigger);
        let safe = control
            .part(SAFE_ACTION)
            .filter(|&node| content.is_some_and(|content| within(tree, node, content)));
        let mut requested = control.controlled_value().accepted.as_bool() == Some(true);
        let revision = control.revision;
        let generation = control.generation;
        let key = control.edit_key();
        let issue = control.issue.is_some();
        let draft_busy = hover::hover_draft_busy(control);
        let bound = matches!(control.port, crate::ValuePort::TwoWay { .. });
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let placement_anchor = placement_anchor_part.map(|node| {
            layers.resolved_layout_anchor_with(tree, node, Some(node) == trigger, layers.anchor)
        });
        let opener = layers.resolved_opener(tree, trigger, placement_anchor);
        layers.resolve_placement(
            tree.resolved_layout_direction(placement_anchor.or(trigger).unwrap_or(root))
                .is_rtl(),
        );
        let was_presented = layers
            .content
            .and_then(|node| self.floating.expected_opening(node))
            .is_some();
        let was_requested = layers.requested_open;
        let mut unregistered_live = false;
        if layers.content != content {
            layers.snap_clip_scroll_restore = None;
            layers.clear_snap_clip(tree);
            if let Some(previous) = layers.content {
                unregistered_live = was_presented || layer_live(tree, previous);
                if layers.retreat.applied {
                    tree.set_paint_transform(previous, None);
                }
                layers.retreat = NestedRetreat::default();
                tree.set_control_description_anchor(previous, None);
                self.floating.unregister(tree, previous);
            }
            if let Some(points) = &mut layers.snap_points {
                points.pending = None;
                points.retarget_from = None;
            }
            layers.content = content;
            layers.reset_swipe(tree);
            if !layers.close_delay.is_zero() {
                layers.hover = Hover::default();
            }
        }
        let Some(content) = content else {
            let queue_hover = if layers.hover_kind() {
                layers.hover.lock = TooltipLock::default();
                layers.hover.progress = 0.0;
                layers.mark_hover_outputs_if_changed(tree)
            } else {
                false
            };
            layers.reconcile_swipe(tree, None, now);
            layers.projected_title = None;
            layers.projected_description = None;
            if queue_hover {
                self.queue_value_output(id);
            }
            self.index.anchored_overlays.remove(&id);
            self.timed.remove(&id);
            self.sync_wrapped_trigger(tree, id);
            self.sync_spring_target(tree, id, false);
            if unregistered_live {
                self.reproject_cascade_closed_hover_layers(tree, id);
            }
            return;
        };
        let surface = self.floating.surface(tree, root, layers.content);
        if layers.at_edge() {
            tree.watch_theme_contrast(root, false);
            tree.watch_theme_contrast(content, false);
        }
        let edge_geometry_changed = if layers.at_edge() {
            let next_viewport = edge_viewport(tree, surface);
            let next_font_size = edge_font_size(tree, surface);
            let viewport_changed =
                layers.edge_viewport.is_some() && layers.edge_viewport != next_viewport;
            let font_changed =
                layers.edge_font_size.is_some() && layers.edge_font_size != next_font_size;
            layers.edge_viewport = next_viewport;
            layers.edge_font_size = next_font_size;
            viewport_changed || font_changed
        } else {
            false
        };
        if edge_geometry_changed {
            if let Some(clip) = &layers.snap_clip
                && clip.viewport_occ.is_live_in(tree)
            {
                let viewport = clip.viewport_occ.node();
                let offset = tree.scroll_offset_f64(viewport);
                if offset != [0.0; 2] {
                    layers.snap_clip_scroll_restore = Some(SnapScrollRestore {
                        viewport_occ: clip.viewport_occ,
                        user_scroll_revision: tree.user_scroll_revision(viewport),
                        offset,
                        cap_applied_layout_revision: None,
                    });
                }
            }
            layers.clear_snap_clip(tree);
        }
        if let Some(points) = &mut layers.snap_points
            && let Some(pending) = points.pending
            && !points.pending_is_valid(tree, Some(content))
        {
            points.pending = None;
            if (pending.target - points.active).abs() > f32::EPSILON {
                points.retarget_from.get_or_insert(pending.target);
            }
        }
        layers.reconcile_swipe(tree, Some(content), now);
        let trigger_identity = trigger.and_then(|node| tree.occupant_id(node));
        let anchor_identity = placement_anchor.and_then(|node| tree.occupant_id(node));
        let opener_identity = opener.and_then(|node| tree.occupant_id(node));
        let has_anchor = trigger.is_some() || placement_anchor.is_some();
        let live = tree.layer_surface(content) == Some(surface) && layer_live(tree, content);
        if let Some(pending) = layers
            .pending_close
            .take_if(|pending| issue || !live || !key.is_some_and(|key| pending.matches_key(&key)))
        {
            let accepted = key.is_none() && !requested && !issue;
            let accept = accepted
                && pending
                    .invalidation(tree, surface, Some(content), generation)
                    .is_none();
            let committed = pending
                .payload
                .dismissal
                .settle(tree, surface, generation, accept);
            if layers
                .hover
                .pending_instant_close_key
                .is_some_and(|pending_key| pending.matches_key(&pending_key))
            {
                layers.hover.pending_instant_close_key = None;
                layers.hover.instant_close = committed;
            }
            if committed && let Some(attempt) = pending.payload.dismissal.attempt {
                self.menus.popup_dismissed(attempt);
            }
            if accepted && !committed && live {
                control.value_state.source = pending.payload.previous_source;
                control.value_state.reason = pending.payload.previous_reason;
                layers.guarded_revision = Some(revision);
            }
            if !committed && let Some(release) = layers.release.take() {
                layers.recover_swipe(tree, Some(release));
            }
            if issue && layers.hover_kind() && layers.hover.automatic && !layers.hover.interested()
            {
                layers.hover.close_attempted = true;
            }
        }
        if !requested && let Some(dismissal) = layers.close_readback.take() {
            let delegated_instant =
                std::mem::take(&mut layers.hover.pending_delegated_instant_close);
            if dismissal.settle(tree, surface, generation, true) {
                if delegated_instant {
                    layers.hover.instant_close = true;
                }
                if let Some(attempt) = dismissal.attempt {
                    self.menus.popup_dismissed(attempt);
                }
            } else if live {
                layers.guarded_revision = Some(revision);
                layers.hover.instant_close = false;
            }
        }
        if requested
            && (layers.hover.interested()
                || (layers.pending_close.is_none() && layers.close_readback.is_none()))
        {
            layers.hover.clear_instant_close();
        }
        if layers.guarded_revision != Some(revision) {
            layers.guarded_revision = None;
        } else {
            self.delta.retract_close(
                id,
                revision,
                &mut control.value_state.accepted,
                &mut layers.guarded_revision,
            );
            requested = true;
        }
        let live = tree.layer_surface(content) == Some(surface) && layer_live(tree, content);
        // A settled dismissal can start the exit in Core before this projection.
        // Keep ownership of that exact opening until park records it as closed.
        if !live
            && let Some(expected) = self.floating.expected_opening(content)
            && (requested || tree.retained_opening_id(content) != Some(expected))
            && tree.controlled_portal(content).is_none()
        {
            let previous = self.floating.previous_surface(content);
            let attached = previous.is_some_and(|previous| {
                previous != surface
                    && within(tree, root, previous)
                    && within(tree, previous, surface)
            });
            layers.retired = requested
                && !attached
                && (layers.modal()
                    || layers.at_edge()
                    || layers.trigger != trigger_identity
                    || layers.anchor != anchor_identity
                    || layers.opener != opener_identity);
            self.floating.forget(content);
        }
        if !requested {
            layers.retired = false;
            layers.trigger = None;
            layers.anchor = None;
            layers.opener = None;
            if was_requested || !draft_busy {
                layers.opening_seat = None;
            }
            if was_requested && layers.hover_kind() {
                layers.hover.automatic = false;
                layers.hover.unavailable_close = false;
                layers.hover.suppressed = layers.hover.interested();
                if !layers.close_delay.is_zero() {
                    layers.hover.clear_close_timing();
                }
            }
        } else if !layers.modal()
            && !layers.at_edge()
            && (layers.trigger.is_some() && layers.trigger != trigger_identity
                || layers.anchor.is_some() && layers.anchor != anchor_identity
                || layers.opener.is_some() && layers.opener != opener_identity)
        {
            layers.retired = true;
        }
        if (requested
            || layers.truncation.is_some()
            || layers.hover.waiting_for_group
            || layers.hover.suppressed
            || layers.hover.interested()
            || layers.is_trigger_wrapper(tree, trigger))
            && !layers.retired
            && (layers.modal() || layers.at_edge() || !layers.requires_trigger() || has_anchor)
        {
            self.index.anchored_overlays.insert(id);
        } else {
            self.index.anchored_overlays.remove(&id);
        }
        let available = !tree
            .semantic_flags(root)
            .intersects(Flags::HIDDEN | Flags::DISABLED)
            && (layers.modal()
                || layers.at_edge()
                || trigger.is_none_or(|node| {
                    !tree
                        .semantic_flags(node)
                        .intersects(Flags::HIDDEN | Flags::DISABLED)
                }));
        if !available && layers.hover_kind() && layers.hover.automatic {
            layers.hover.lose_trigger();
        } else if available
            && requested
            && layers.hover.unavailable_close
            && layers.trigger.is_some()
            && layers.trigger == trigger_identity
            && !draft_busy
        {
            layers.hover.unavailable_close = false;
        }
        layers.anchor_hidden = requested
            && !layers.modal()
            && !layers.at_edge()
            && !layers.retired
            && placement_anchor.is_some_and(|node| !anchor_visible(tree, surface, node));
        layers.requested_open = requested;
        for binding in &control.parts {
            match binding.owner.part {
                TRIGGER if layers.is_trigger_wrapper(tree, Some(binding.node)) => {
                    tree.set_control_activation(binding.node, false);
                    tree.set_control_focus_mode(binding.node, None);
                }
                TRIGGER if layers.kind != ControlKind::Tooltip => {
                    activation(tree, binding.node, FocusMode::All, ControlKeys::empty())
                }
                TRIGGER if tree.focus_mode(binding.node) == FocusMode::None => {
                    tree.set_control_focus_mode(binding.node, Some(FocusMode::All));
                }
                CLOSE if Layers::is_display_contents(tree, binding.node) => {
                    tree.set_control_activation(binding.node, false);
                    tree.set_control_focus_mode(binding.node, None);
                }
                CLOSE | AUTHORED_CLOSE => {
                    activation(tree, binding.node, FocusMode::All, ControlKeys::empty());
                }
                _ => {}
            }
        }
        let has_exit = self.layer_has_exit(tree, None, id, content);
        let control = &mut self.controls[id];
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        layers.has_exit = has_exit;
        // Placement can advance the layout revision without changing the trigger text.
        // Keep a live opening while waiting for a current text measurement.
        let permitted = layers
            .truncation_allows_presentation(tree, trigger)
            .unwrap_or(live);
        if !permitted {
            layers.hover.clear_dwell();
        }
        let depth_suppressed = layers.depth_effects_suppressed(tree, root, content);
        layers.depth_effects_suppressed = depth_suppressed;
        let mut presented_layer_request = None;
        if requested
            && !blocked
            && layers.has_exit
            && available
            && !layers.hover.unavailable_close
            && permitted
            && !layers.retired
            && !layers.anchor_hidden
            && (layers.modal() || !layers.requires_trigger() || has_anchor)
        {
            if !live && layers.release.is_some() {
                let release = layers.release.take();
                if tree.pseudo_state(content).contains(P::EXITING) {
                    layers.recover_swipe(tree, release);
                }
            }
            if live
                && layers.swipe.is_none()
                && layers.release.is_none()
                && let Some(prev) = layers
                    .snap_points
                    .as_mut()
                    .and_then(|points| points.retarget_from.take())
            {
                let target = layers.target_resting_offset();
                if tree.reduced_motion() {
                    layers.recovery = None;
                } else if let Some(existing) = layers.recovery {
                    layers.recovery = retarget_spring_c1(existing, target);
                } else if let Some(points) = &layers.snap_points {
                    let from = points.resting_offset_for(prev, layers.placement.side);
                    layers.recovery = start_snap_spring(from, target);
                }
                if layers.recovery.is_some()
                    && let Some(clip) = &mut layers.snap_clip
                {
                    clip.clear_viewport_cap(tree);
                }
            } else if let Some(points) = &mut layers.snap_points {
                points.retarget_from = None;
            }
            if layers.modal() && layers.should_scale_background {
                if depth_suppressed {
                    layers.backdrop_presence = ValueSmoother::new(0.0, BACKDROP_RESPONSE);
                } else if live {
                    layers.backdrop_presence.retarget(1.0);
                }
            } else {
                layers.backdrop_presence = ValueSmoother::new(0.0, BACKDROP_RESPONSE);
            }
            let mut layer = layers.spec(
                tree,
                content,
                opener,
                placement_anchor,
                safe,
                depth_suppressed,
            );
            layer.arrow = arrow;
            if layers.modal()
                && layers.delegate_open
                && bound
                && layers.has_exit_event(tree, content, &EventKind::Dismiss)
            {
                layer.dismiss_open_target = Some(root);
            }
            let seat = layers.opening_seat.unwrap_or_else(|| {
                self.floating
                    .seat_for_request(tree, content, SeatId::PRIMARY)
            });
            let mut request = FloatingRequest::new(surface, seat, layer);
            request.anchor = layers.cursor_anchor();
            if self.floating.present(tree, request).is_ok() {
                presented_layer_request = Some((seat, arrow));
                layers.trigger = trigger_identity;
                layers.anchor = anchor_identity;
                layers.opener = opener_identity;
                if !live && layers.modal() && layers.should_scale_background && !depth_suppressed {
                    layers.backdrop_presence.retarget(1.0);
                }
                if !live && layers.hover_kind() {
                    layers.hover.clear_dwell();
                    layers.hover.patient_after = Some(now.saturating_add(PATIENT_CLICK));
                }
            }
        } else {
            if live
                && !requested
                && layers.hover.instant_close
                && let Some(projector) = &self.projector
            {
                projector.set_state_attr(tree, content, "data-instant", Some("group"));
            }
            let exiting = live && !requested && self.floating.retire(tree, content);
            if !exiting {
                self.floating.park(tree, content);
            }
            cancel_swipe(tree, &mut layers.swipe);
            if !tree.pseudo_state(content).contains(P::EXITING) {
                layers.release = None;
            }
            layers.recovery = None;
            layers.backdrop_presence = ValueSmoother::new(0.0, BACKDROP_RESPONSE);
            if layers.retreat.applied {
                tree.set_paint_transform(content, None);
            }
            layers.retreat = NestedRetreat::default();
            if let Some(points) = &mut layers.snap_points {
                points.pending = None;
                points.retarget_from = None;
                if !requested && !points.is_controlled() {
                    points.active = points.default_active;
                }
            }
        }
        let presented = layers.presented(tree);
        if layers.hover_kind() {
            let hovered = tree
                .presentation_seat(content)
                .is_some_and(|seat| layers.hover.hovering(seat, layers.interactive));
            let now_ns = hover::nanos(now);
            layers
                .hover
                .lock
                .sample(now_ns, layers.lock_delay.filter(|_| presented), hovered);
            layers.hover.progress = layers.hover.lock.progress(now_ns);
        }
        layers.sync_snap_viewport_clip(tree, content, scroll_viewport_part, presented);
        if !layers.requested_open && key.is_none() {
            layers.hover.warm_open = false;
        }
        if !presented {
            layers.hover.clear_instant_close();
        }
        if was_presented && !presented && layers.hover_kind() {
            if !requested && (layers.kind == ControlKind::Tooltip || layers.close_delay.is_zero()) {
                self.floating.remember_hover_close(
                    tree,
                    (surface, root),
                    layers.kind,
                    &layers.warm_group,
                    (self.timed.hover_elapsed(tree), layers.skip_delay),
                );
            }
            layers.hover.clear_close_timing();
            layers.hover.patient_after = None;
        }
        let drag_node = if layers.handle_only {
            handle.filter(|&node| within(tree, node, content))
        } else {
            handle
                .filter(|&node| within(tree, node, content))
                .or(Some(content))
        };
        let touch_target = drag_node.filter(|_| layers.swipe_enabled && presented);
        if layers.touch_target != touch_target {
            if let Some(node) = layers.touch_target {
                tree.set_touch_drag(node, false);
            }
            if let Some(node) = touch_target {
                tree.set_touch_drag(node, true);
            }
            layers.touch_target = touch_target;
        }
        let needs_frame = layers.recovery.is_some()
            || layers.backdrop_presence.is_active()
            || layers.retreat.smoother.is_active();
        if needs_frame {
            if self.timed.insert(tree, id, root) {
                tree.request_anim_frame(root);
            } else {
                layers.recovery = None;
                layers.backdrop_presence = ValueSmoother::new(
                    if layers.modal()
                        && layers.should_scale_background
                        && presented
                        && !depth_suppressed
                    {
                        1.0
                    } else {
                        0.0
                    },
                    BACKDROP_RESPONSE,
                );
                let final_retreat = if depth_suppressed {
                    0.0
                } else {
                    f32::from(layers.retreat.depth)
                };
                layers.retreat.smoother = ValueSmoother::new(final_retreat, BACKDROP_RESPONSE);
                apply_retreat_transform(
                    tree,
                    content,
                    layers.placement.side,
                    &mut layers.retreat,
                    depth_suppressed,
                );
                if let Some((seat, arrow)) = presented_layer_request {
                    let mut snapped = layers.spec(
                        tree,
                        content,
                        opener,
                        placement_anchor,
                        safe,
                        depth_suppressed,
                    );
                    snapped.arrow = arrow;
                    if layers.modal()
                        && layers.delegate_open
                        && bound
                        && layers.has_exit_event(tree, content, &EventKind::Dismiss)
                    {
                        snapped.dismiss_open_target = Some(root);
                    }
                    let mut request = FloatingRequest::new(surface, seat, snapped);
                    request.anchor = layers.cursor_anchor();
                    let _ = self.floating.present(tree, request);
                }
            }
        } else {
            if !layers.close_delay.is_zero() {
                if draft_busy && layers.pending_close.get().is_some() {
                    layers.hover.clear_close_timing();
                }
                layers.reconcile_hover_close_deadline(tree, now, draft_busy);
            }
            layers.schedule_hover(&mut self.timed, tree, id, root, now, draft_busy);
        }
        let is_drawer = layers.kind == ControlKind::Drawer;
        if layers.modal() && presented && !live {
            self.validate_pending_layer_closes(tree, surface);
        }
        let relations = {
            let control = &self.controls[id];
            match &control.behavior {
                Behavior::Layers(layers) => layers.relation_targets(tree, control),
                _ => (None, None),
            }
        };
        if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
            layers.projected_title = relations.0;
            layers.projected_description = relations.1;
        }
        self.sync_wrapped_trigger(tree, id);
        self.sync_spring_target(tree, id, false);
        self.sync_wrapped_close_buttons(tree, id);
        if is_drawer {
            self.sync_nested_drawer_retreat(tree, surface);
        }
        if self.controls[id].spec.kind == ControlKind::Popover
            && self.controls[id].decorator_anchor.is_none()
            && (presented || was_presented)
        {
            self.sync_sibling_tooltips(tree, id);
        }
        if (was_presented && !presented) || unregistered_live {
            self.reproject_cascade_closed_hover_layers(tree, id);
        }
    }

    fn reproject_cascade_closed_hover_layers(&mut self, tree: &mut UiTree, closed: ControlId) {
        let mut affected: SmallVec<[ControlId; 4]> = SmallVec::new();
        for &candidate in &self.index.anchored_overlays {
            if candidate == closed {
                continue;
            }
            let Some(control) = self.controls.get(candidate) else {
                continue;
            };
            let Behavior::Layers(layers) = &control.behavior else {
                continue;
            };
            if !layers.hover_kind() {
                continue;
            }
            let cascade_closed = layers.content.is_some_and(|node| {
                self.floating.expected_opening(node).is_some()
                    && self.floating.opening(tree, node) != self.floating.expected_opening(node)
            });
            if cascade_closed {
                affected.push(candidate);
            }
        }
        for child in affected {
            self.project(tree, child);
        }
    }

    /// Reconciles overlay anchors after the surface's scroll or layout geometry changes.
    pub fn sync_overlay_layout(&mut self, tree: &mut UiTree, surface: NodeId) {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        self.validate_pending_layer_closes(tree, surface);
        self.sync_overlay_anchors(tree, Some(surface));
    }

    pub(in crate::runtime) fn sync_overlay_anchors(
        &mut self,
        tree: &mut UiTree,
        surface: Option<NodeId>,
    ) {
        self.sync_layer_hover_interest(tree, surface, true);
        let mut changed = std::mem::take(&mut self.scratch.overlay_anchor);
        changed.clear();
        changed.extend(
            self.index
                .anchored_overlays
                .iter()
                .chain(&self.floating.collections)
                .filter_map(|&id| {
                    let control = self.controls.get(id)?;
                    let owner = match &control.behavior {
                        Behavior::Layers(layers) => {
                            self.floating.surface(tree, control.root, layers.content)
                        }
                        _ => tree.interaction_root(control.root),
                    };
                    if surface.is_some_and(|surface| owner != surface) {
                        return None;
                    }
                    let Behavior::Layers(layers) = &control.behavior else {
                        let collection_relation = matches!(
                            &control.behavior,
                            Behavior::Collection(collection)
                                if collection.relation_targets_changed(tree, control)
                        );
                        return (self.menu_presence_changed(tree, id)
                            || self.detached_collection(tree, id)
                            || collection_relation)
                            .then_some(id);
                    };
                    let trigger = control
                        .part(TRIGGER)
                        .filter(|&node| tree.kind(node).is_some());
                    let placement_anchor = layers.placement_anchor(tree, control, trigger);
                    let opener = layers.resolved_opener(tree, trigger, placement_anchor);
                    let rtl = tree
                        .resolved_layout_direction(
                            placement_anchor.or(trigger).unwrap_or(control.root),
                        )
                        .is_rtl();
                    let placement_changed =
                        layers.requested_open && layers.resolved_placement(rtl) != layers.placement;
                    let opening_changed = layers.content.is_some_and(|node| {
                        self.floating.opening(tree, node) != self.floating.expected_opening(node)
                    });
                    let anchor_changed = layers.requested_open
                        && !layers.modal()
                        && !layers.at_edge()
                        && (layers.trigger.is_some_and(|identity| {
                            Some(identity) != trigger.and_then(|node| tree.occupant_id(node))
                        }) || layers.anchor.is_some_and(|identity| {
                            Some(identity)
                                != placement_anchor.and_then(|node| tree.occupant_id(node))
                        }) || layers.opener.is_some_and(|identity| {
                            Some(identity) != opener.and_then(|node| tree.occupant_id(node))
                        }) || layers.anchor_hidden
                            != placement_anchor
                                .is_some_and(|node| !anchor_visible(tree, owner, node)));
                    let snap_extent_changed = layers.swipe_enabled
                        && layers.content.is_some_and(|content| {
                            layer_live(tree, content)
                                && (layers.swipe_extent_changed(tree, content)
                                    || layers.needs_snap_viewport_sync(
                                        tree,
                                        content,
                                        control.part(SCROLL_VIEWPORT),
                                    ))
                        });
                    let edge_geometry_changed = layers.at_edge()
                        && layers.presented(tree)
                        && (layers.edge_viewport != edge_viewport(tree, owner)
                            || layers.edge_font_size != edge_font_size(tree, owner));
                    let depth_pref_changed = layers.at_edge()
                        && layers.content.is_some_and(|content| {
                            layers.depth_effects_suppressed
                                != layers.depth_effects_suppressed(tree, control.root, content)
                        });
                    (opening_changed
                        || layers.find_wrapped_trigger(tree, trigger) != layers.wrapped_trigger
                        || self.layer_modal_exit_changed(tree, None, id)
                        || layers.relation_targets_changed(tree, control)
                        || layers.lost_swipe_capture(tree)
                        || snap_extent_changed
                        || edge_geometry_changed
                        || depth_pref_changed
                        || placement_changed
                        || anchor_changed)
                        .then_some(id)
                }),
        );
        for &id in &changed {
            self.project(tree, id);
        }
        changed.clear();
        if self.scratch.overlay_anchor.capacity() < changed.capacity() {
            self.scratch.overlay_anchor = changed;
        }
    }

    pub(super) fn tooltip_shared_anchor(&self, tree: &UiTree, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        if control.spec.kind != ControlKind::Tooltip {
            return None;
        }
        if let Some(anchor) = control.decorator_anchor {
            return Some(anchor);
        }
        let Behavior::Layers(layers) = &control.behavior else {
            return None;
        };
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some())?;
        if layers.is_trigger_wrapper(tree, Some(trigger)) {
            layers
                .wrapped_trigger
                .filter(|target| target.is_live_in(tree))
                .map(|target| target.node())
                .or_else(|| {
                    layers
                        .find_wrapped_trigger(tree, Some(trigger))
                        .map(|target| target.node())
                })
        } else {
            Some(trigger)
        }
    }

    fn popover_shared_anchor(&self, tree: &UiTree, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        if control.spec.kind != ControlKind::Popover {
            return None;
        }
        if let Some(anchor) = control.decorator_anchor {
            return Some(anchor);
        }
        let Behavior::Layers(layers) = &control.behavior else {
            return None;
        };
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some())?;
        if layers.is_trigger_wrapper(tree, Some(trigger)) {
            layers
                .wrapped_trigger
                .filter(|target| target.is_live_in(tree))
                .map(|target| target.node())
        } else {
            Some(trigger)
        }
    }

    pub(in crate::runtime) fn anchor_has_open_popover(
        &self,
        tree: &UiTree,
        anchor: NodeId,
    ) -> bool {
        let is_open_popover = |id: ControlId| {
            matches!(&self.controls[id].behavior, Behavior::Layers(layers)
                if layers.kind == ControlKind::Popover && layers.presented(tree))
        };
        if self
            .part_decorators(anchor)
            .iter()
            .copied()
            .any(is_open_popover)
        {
            return true;
        }
        if self
            .part_owner(anchor)
            .filter(|owner| owner.part == TRIGGER)
            .is_some_and(|owner| is_open_popover(owner.control))
        {
            return true;
        }
        std::iter::successors(tree.parent(anchor), |&node| tree.parent(node)).any(|node| {
            self.part_owner(node)
                .filter(|owner| owner.part == TRIGGER)
                .is_some_and(|owner| {
                    matches!(&self.controls[owner.control].behavior, Behavior::Layers(layers)
                    if layers.kind == ControlKind::Popover
                        && layers.presented(tree)
                        && layers.wrapped_trigger.is_some_and(|target| {
                            target.node() == anchor && target.is_live_in(tree)
                        }))
                })
        })
    }

    pub(in crate::runtime) fn sync_sibling_tooltips(&mut self, tree: &mut UiTree, id: ControlId) {
        let Some(anchor) = self.popover_shared_anchor(tree, id) else {
            return;
        };
        self.sync_sibling_tooltips_for_anchor(tree, anchor);
    }

    fn sync_sibling_tooltips_for_anchor(&mut self, tree: &mut UiTree, anchor: NodeId) {
        let popover_open = self.anchor_has_open_popover(tree, anchor);
        let mut tips: SmallVec<[_; 2]> = self
            .part_decorators(anchor)
            .iter()
            .copied()
            .filter(|&sibling| self.controls[sibling].spec.kind == ControlKind::Tooltip)
            .collect();
        if let Some(owner) = self
            .part_owner(anchor)
            .filter(|owner| owner.part == TRIGGER)
            && self.controls[owner.control].spec.kind == ControlKind::Tooltip
            && !tips.contains(&owner.control)
        {
            tips.push(owner.control);
        }
        for node in std::iter::successors(tree.parent(anchor), |&node| tree.parent(node)) {
            if let Some(owner) = self.part_owner(node).filter(|owner| owner.part == TRIGGER)
                && matches!(&self.controls[owner.control].behavior, Behavior::Layers(layers)
                if layers.kind == ControlKind::Tooltip
                    && layers.wrapped_trigger.is_some_and(|target| {
                        target.node() == anchor && target.is_live_in(tree)
                    }))
                && !tips.contains(&owner.control)
            {
                tips.push(owner.control);
            }
        }
        for sibling in tips {
            if !popover_open {
                let needs_project = self.controls.get(sibling).is_some_and(|control| {
                    matches!(&control.behavior, Behavior::Layers(layers)
                        if layers.requested_open && !layers.presented(tree))
                });
                if needs_project {
                    self.project(tree, sibling);
                }
                continue;
            }
            let control = &mut self.controls[sibling];
            let mut changed = false;
            if let Behavior::Layers(layers) = &mut control.behavior {
                let was_presented = layers.presented(tree);
                let had_dwell = layers.hover.has_dwell();
                let was_suppressed = layers.hover.suppressed;
                layers.hover.clear_dwell();
                if layers.hover.interested() {
                    layers.hover.suppressed = true;
                }
                let mut value_changed = false;
                if matches!(control.value_state.port, crate::ValuePort::Local(_))
                    && control.value_state.accepted != UiValue::Bool(false)
                {
                    control.value_state.accepted = UiValue::Bool(false);
                    value_changed = true;
                }
                changed = was_presented
                    || had_dwell
                    || layers.hover.suppressed != was_suppressed
                    || value_changed;
            }
            if changed {
                self.project(tree, sibling);
            }
        }
    }

    pub(in crate::runtime) fn retire_layers(&mut self, tree: &mut UiTree, id: ControlId) {
        self.index.anchored_overlays.remove(&id);
        let sibling_anchor = self
            .controls
            .get(id)
            .filter(|control| {
                control.spec.kind == ControlKind::Popover
                    && matches!(&control.behavior, Behavior::Layers(layers) if layers.presented(tree))
            })
            .and_then(|_| self.popover_shared_anchor(tree, id));
        let drawer_surface = self
            .controls
            .get(id)
            .filter(|control| control.spec.kind == ControlKind::Drawer)
            .and_then(|control| match &control.behavior {
                Behavior::Layers(layers) => {
                    Some(self.floating.surface(tree, control.root, layers.content))
                }
                _ => None,
            });
        let mut wrapped_popup = None;
        if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
            layers.projected_title = None;
            layers.projected_description = None;
            layers.spring_dwell = None;
            layers.anchor = None;
            layers.opener = None;
            let wrapped_trigger = layers.wrapped_trigger.take();
            if layers.kind != ControlKind::Tooltip {
                wrapped_popup = wrapped_trigger;
            }
            if let Some(target) = layers.spring_target.take() {
                self.index.spring_loads.remove(&target);
                tree.set_spring_load(target, None);
            }
            cancel_swipe(tree, &mut layers.swipe);
            layers.snap_clip_scroll_restore = None;
            layers.clear_snap_clip(tree);
            if let Some(points) = &mut layers.snap_points {
                points.pending = None;
                points.retarget_from = None;
                points.port_generation = points.port_generation.wrapping_add(1);
            }
            if let Some(node) = layers.touch_target {
                tree.set_touch_drag(node, false);
            }
            if let Some(content) = layers.content {
                if layers.retreat.applied {
                    tree.set_paint_transform(content, None);
                }
                layers.retreat = NestedRetreat::default();
                tree.set_control_description_anchor(content, None);
                self.floating.unregister(tree, content);
            }
        }
        self.sync_wrapped_close_buttons(tree, id);
        if let Some(target) = wrapped_popup {
            self.clear_wrapped_popup(tree, target);
        }
        if let Some(anchor) = sibling_anchor {
            self.sync_sibling_tooltips_for_anchor(tree, anchor);
        }
        if let Some(surface) = drawer_surface {
            self.sync_nested_drawer_retreat(tree, surface);
        }
        self.timed.remove(&id);
    }

    pub(in crate::runtime) fn retire_stale_layer_snap_requests(&mut self, tree: &mut UiTree) {
        let mut stale = std::mem::take(&mut self.scratch.layer_pref);
        stale.clear();
        for &id in &self.index.anchored_overlays {
            let Some(control) = self.controls.get(id) else {
                continue;
            };
            let content = control.part(CONTENT);
            if let Behavior::Layers(layers) = &control.behavior
                && let Some(points) = &layers.snap_points
                && points.pending.is_some()
                && !points.pending_is_valid(tree, content)
            {
                stale.push(id);
            }
        }
        for &id in &stale {
            if let Some(control) = self.controls.get_mut(id)
                && let Behavior::Layers(layers) = &mut control.behavior
                && let Some(points) = &mut layers.snap_points
                && let Some(pending) = points.pending.take()
                && (pending.target - points.active).abs() > f32::EPSILON
            {
                points.retarget_from.get_or_insert(pending.target);
            }
            self.project(tree, id);
        }
        stale.clear();
        if self.scratch.layer_pref.capacity() < stale.capacity() {
            self.scratch.layer_pref = stale;
        }
    }

    pub(in crate::runtime) fn sync_layer_accessibility_preferences(
        &mut self,
        tree: &mut UiTree,
        store: Option<&DataStore>,
    ) {
        let mut changed = std::mem::take(&mut self.scratch.layer_pref);
        changed.clear();
        for &id in &self.index.anchored_overlays {
            let Some(control) = self.controls.get_mut(id) else {
                continue;
            };
            let root = control.root;
            let Behavior::Layers(layers) = &mut control.behavior else {
                continue;
            };
            if !layers.at_edge() {
                continue;
            }
            let Some(content) = layers.content else {
                continue;
            };
            if let Some(store) = store {
                let surface = self.floating.surface(tree, root, layers.content);
                layers.env_high_contrast = surface_high_contrast(tree, store, surface);
            }
            let suppressed = layers.depth_effects_suppressed(tree, root, content);
            if layers.depth_effects_suppressed != suppressed {
                changed.push(id);
            }
        }
        for &id in &self.index.ranges {
            let Some(control) = self.controls.get_mut(id) else {
                continue;
            };
            let root = control.root;
            let Behavior::Range(range) = &mut control.behavior else {
                continue;
            };
            if range.sync_overlay_contrast(tree, store, root) {
                changed.push(id);
            }
        }
        for &id in &changed {
            self.project(tree, id);
        }
        changed.clear();
        if self.scratch.layer_pref.capacity() < changed.capacity() {
            self.scratch.layer_pref = changed;
        }
    }

    pub(super) fn settle_drawer_snap(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        release: SwipeRelease,
    ) {
        let Some(control) = self.controls.get_mut(id) else {
            return;
        };
        let root = control.root;
        let content = control.part(CONTENT);
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        if release.cancelled {
            layers.recover_swipe(tree, Some(release));
            return;
        }
        let side = layers.placement.side;
        let Some(points) = &mut layers.snap_points else {
            layers.recover_swipe(tree, Some(release));
            return;
        };
        let Some(next_active) = points.select_target(
            release.offset() * release.direction.sign(),
            release.velocity() * release.direction.sign(),
        ) else {
            layers.recover_swipe(tree, Some(release));
            return;
        };
        if !points.is_controlled() {
            points.active = next_active;
            layers.recover_swipe(tree, Some(release));
            return;
        }
        if (next_active - points.active).abs() <= f32::EPSILON && points.pending.is_none() {
            layers.recover_swipe(tree, Some(release));
            return;
        }
        let Some(content) = content else {
            layers.recover_swipe(tree, Some(release));
            return;
        };
        let target_offset = points.resting_offset_for(next_active, side);
        let proposal = propose_layer_snap(
            tree,
            root,
            content,
            points,
            (
                release.lease.surface(),
                release.lease.seat(),
                release.lease.pointer().source(),
            ),
            next_active,
        );
        match proposal {
            SnapProposal::AwaitingReceipt => {
                layers.recover_swipe_to(tree, Some(release), target_offset);
            }
            SnapProposal::AuthoredEvent | SnapProposal::None => {
                layers.recover_swipe(tree, Some(release));
            }
        }
    }

    /// Delivers a terminal receipt for a controlled edge overlay's `active-snap-point` request.
    /// Safe in either receipt-before-readback or readback-before-receipt order.
    pub fn settle_layer_snap_request(
        &mut self,
        tree: &mut UiTree,
        occupant: OccupantId,
        tx: TransactionId,
        outcome: SettlementOutcome,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        let Some(id) = self.control(occupant.node()) else {
            return false;
        };
        let root = self.controls[id].root;
        let content = self.controls[id].part(CONTENT);
        let needs_project = {
            let Behavior::Layers(layers) = &mut self.controls[id].behavior else {
                return false;
            };
            let side = layers.placement.side;
            let from_offset = layers.swipe_offset();
            let Some(points) = &mut layers.snap_points else {
                return false;
            };
            let Some(pending) = points.pending.filter(|pending| {
                pending.tx == tx
                    && pending.root == occupant
                    && matches!(pending.state, SnapRequestState::AwaitingReceipt)
            }) else {
                return false;
            };
            if !points.pending_is_valid(tree, content) {
                points.pending = None;
                return false;
            }
            match outcome {
                SettlementOutcome::Applied { revision } => {
                    if !points.readback_observed(pending, revision) {
                        if let Some(slot) = &mut points.pending {
                            slot.state = SnapRequestState::AppliedAwaitingReadback {
                                applied_revision: revision,
                            };
                        }
                        return true;
                    }
                    // Authoritative readback already arrived: settle cleanly in one step.
                    points.pending = None;
                    let target = points.resting_offset(side);
                    if (points.active - pending.target).abs() > f32::EPSILON
                        && layers.swipe.is_none()
                        && layers.release.is_none()
                    {
                        if tree.reduced_motion() {
                            layers.recovery = None;
                        } else if let Some(existing) = layers.recovery {
                            layers.recovery = retarget_spring_c1(existing, target);
                        } else if let Some(current) = from_offset {
                            layers.recovery = start_snap_spring(current, target);
                        }
                        if layers.recovery.is_some()
                            && let Some(clip) = &mut layers.snap_clip
                        {
                            clip.clear_viewport_cap(tree);
                        }
                    }
                    true
                }
                SettlementOutcome::Rejected
                | SettlementOutcome::Superseded
                | SettlementOutcome::Retired => {
                    points.pending = None;
                    let target = points.resting_offset(side);
                    if layers.swipe.is_none() && layers.release.is_none() {
                        if tree.reduced_motion() {
                            layers.recovery = None;
                        } else if let Some(existing) = layers.recovery {
                            layers.recovery = retarget_spring_c1(existing, target);
                        } else if let Some(current) = from_offset {
                            layers.recovery = start_snap_spring(current, target);
                        }
                        if layers.recovery.is_some()
                            && let Some(clip) = &mut layers.snap_clip
                        {
                            clip.clear_viewport_cap(tree);
                        }
                    }
                    true
                }
            }
        };
        if needs_project {
            if matches!(
                &self.controls[id].behavior,
                Behavior::Layers(layers) if layers.recovery.is_some()
            ) && self.timed.insert(tree, id, root)
            {
                tree.request_anim_frame(root);
            }
            self.project(tree, id);
        }
        true
    }

    pub(super) fn sync_nested_drawer_retreat(&mut self, tree: &mut UiTree, surface: NodeId) {
        let mut stack = std::mem::take(&mut self.scratch.drawer_retreat);
        stack.clear();
        for layer in tree.surface_layers(surface) {
            if !layer_live(tree, layer.root) {
                continue;
            }
            let Some(owner) = self.part_owner(layer.root) else {
                continue;
            };
            if owner.part != CONTENT {
                continue;
            }
            let Some(control) = self.controls.get(owner.control) else {
                continue;
            };
            if control.spec.kind != ControlKind::Drawer {
                continue;
            }
            let Behavior::Layers(layers) = &control.behavior else {
                continue;
            };
            let side = layers.placement.side;
            let progress = layers
                .swipe_offset()
                .zip(layers.swipe_extent(tree, layer.root))
                .map_or(0.0, |(offset, extent)| {
                    let rest = layers
                        .snap_points
                        .as_ref()
                        .map_or(0.0, |points| points.presented_offset(side));
                    let sign = SwipeDirection::from(side).sign();
                    let remaining = (extent - rest * sign).max(1.0);
                    ((offset - rest) * sign / remaining).clamp(0.0, 1.0)
                });
            let swiping = layers.swipe.is_some_and(|swipe| swipe.claimed);
            stack.push(DrawerStackEntry {
                id: owner.control,
                content: layer.root,
                side,
                progress,
                swiping,
                modal: layers.modal(),
                local_scope: tree.layer_modal_scope(layer.root),
                portal_panel: tree.layer_portal_panel(layer.root),
            });
        }
        for i in 0..stack.len() {
            let entry = stack[i];
            let DrawerStackEntry {
                id, content, side, ..
            } = entry;
            let mut depth: u16 = 0;
            let mut frontmost_progress = 0.0_f32;
            let mut frontmost_swiping = false;
            for &other in &stack[i + 1..] {
                if other.side != side {
                    continue;
                }
                let parent_of = |node: NodeId| {
                    tree.surface_layers(surface)
                        .find(|layer| layer.root == node)
                        .and_then(|layer| layer.parent_layer)
                };
                let nested_ancestor =
                    std::iter::successors(parent_of(other.content), |&parent| parent_of(parent))
                        .any(|parent| parent == content);
                let same_destination = other.local_scope == entry.local_scope
                    && other.portal_panel == entry.portal_panel;
                if nested_ancestor || (other.modal && same_destination) {
                    depth = depth.saturating_add(1);
                    frontmost_progress = other.progress;
                    frontmost_swiping = other.swiping;
                }
            }
            let target_d_eff = if depth == 0 {
                0.0
            } else {
                (f32::from(depth) - frontmost_progress).max(0.0)
            };
            let root = self.controls[id].root;
            let (attr_changed, needs_frame, suppressed) = {
                let Behavior::Layers(layers) = &mut self.controls[id].behavior else {
                    continue;
                };
                let suppressed = layers.depth_effects_suppressed(tree, root, content);
                let prev_depth = layers.retreat.depth;
                let prev_swiping = layers.retreat.child_swiping;
                layers.retreat.depth = depth;
                layers.retreat.child_swiping = frontmost_swiping;
                if suppressed {
                    layers.retreat.smoother = ValueSmoother::new(0.0, BACKDROP_RESPONSE);
                } else if frontmost_swiping {
                    layers.retreat.smoother = ValueSmoother::new(target_d_eff, BACKDROP_RESPONSE);
                } else {
                    layers.retreat.smoother.retarget(target_d_eff);
                }
                apply_retreat_transform(tree, content, side, &mut layers.retreat, suppressed);
                (
                    prev_depth != depth || prev_swiping != frontmost_swiping,
                    layers.retreat.smoother.is_active(),
                    suppressed,
                )
            };
            if attr_changed && let Some(projector) = &self.projector {
                let control = &self.controls[id];
                control.behavior.project(projector, tree, control);
            }
            if needs_frame {
                if self.timed.insert(tree, id, root) {
                    tree.request_anim_frame(root);
                } else if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
                    let final_d = if suppressed { 0.0 } else { target_d_eff };
                    layers.retreat.smoother = ValueSmoother::new(final_d, BACKDROP_RESPONSE);
                    apply_retreat_transform(tree, content, side, &mut layers.retreat, suppressed);
                }
            }
        }
        stack.clear();
        if self.scratch.drawer_retreat.capacity() < stack.capacity() {
            self.scratch.drawer_retreat = stack;
        }
    }
}

fn apply_retreat_transform(
    tree: &mut UiTree,
    content: NodeId,
    side: PlacementSide,
    retreat: &mut NestedRetreat,
    suppressed: bool,
) {
    if suppressed {
        if retreat.applied {
            tree.set_paint_transform(content, None);
            retreat.applied = false;
        }
        return;
    }
    let d_eff = retreat.smoother.value().max(0.0);
    if d_eff <= 1e-4 && !retreat.smoother.is_active() {
        if retreat.applied {
            tree.set_paint_transform(content, None);
            retreat.applied = false;
        }
    } else if let Some(bounds) = tree.bounds(content)
        && bounds.width > 0.0
        && bounds.height > 0.0
    {
        let placement_offset = tree.visual_bounds(content).map_or([0.0; 2], |visual| {
            [visual.x - bounds.x, visual.y - bounds.y]
        });
        let affine =
            nested_retreat_affine(bounds.width, bounds.height, placement_offset, side, d_eff);
        tree.set_paint_transform(content, Some(affine));
        retreat.applied = true;
    }
}

enum SnapProposal {
    AwaitingReceipt,
    AuthoredEvent,
    None,
}

fn propose_layer_snap(
    tree: &mut UiTree,
    root: NodeId,
    content: NodeId,
    points: &mut SnapPoints,
    (surface, seat, source): (NodeId, SeatId, ChangeSource),
    target: f32,
) -> SnapProposal {
    let (Some(route), Some(root_occ), Some(content_occ), Some(surface_occ), Some(opening)) = (
        points.snap_route(),
        tree.occupant_id(root),
        tree.occupant_id(content),
        tree.occupant_id(surface),
        tree.layer_open_generation(content),
    ) else {
        return SnapProposal::None;
    };
    let tx = TransactionId::allocate();
    let value = UiValue::F64(f64::from(target));
    let origin = tree.surface_origin(surface_occ.node());
    let proposal = CoreEditProposal::absolute(
        tx,
        EditPhase::Commit,
        value.clone(),
        ChangeReason::Drag,
        seat,
        origin,
    )
    .with_occupant(root_occ)
    .with_writer(points.writer);
    let request = AuthoredEventInput::new(source, seat, origin, tx).with_payload(Some(value));
    let pending_entry = PendingSnapRequest {
        tx,
        root: root_occ,
        content: content_occ,
        opening,
        port_generation: points.port_generation,
        baseline_revision: points.observed_revision,
        baseline_authored: points.authored_snap,
        target,
        state: SnapRequestState::AwaitingReceipt,
    };
    match route {
        WriteRoute::LocalPath(path) => {
            let begin = proposal.clone().with_phase(EditPhase::Begin);
            let queued = tree.queue_path_proposal(root_occ, path, None, source, begin, false)
                && tree.queue_path_proposal(root_occ, path, None, source, proposal, true);
            if queued {
                points.pending = Some(pending_entry);
                SnapProposal::AwaitingReceipt
            } else {
                SnapProposal::None
            }
        }
        WriteRoute::HostPath(path) => {
            if tree.queue_path_proposal(root_occ, path, None, source, proposal, false) {
                points.pending = Some(pending_entry);
                SnapProposal::AwaitingReceipt
            } else {
                SnapProposal::None
            }
        }
        WriteRoute::AuthoredRequest { event, generation } => {
            if EventRoute::Authored(generation).dispatch_proposal(
                tree,
                root_occ.node(),
                root_occ.node(),
                &EventKind::named(event),
                request,
                proposal,
            ) {
                SnapProposal::AuthoredEvent
            } else {
                SnapProposal::None
            }
        }
        WriteRoute::Local => SnapProposal::None,
    }
}

fn nested_retreat_affine(
    width: f32,
    height: f32,
    [dx, dy]: [f32; 2],
    side: PlacementSide,
    d_eff: f32,
) -> Affine2d {
    let scale = (1.0 - d_eff * 0.05).clamp(0.80, 1.0);
    let peek = (d_eff * 14.0).min(42.0);
    let ([px, py], [tx, ty]) = match side {
        PlacementSide::Below => ([dx + width * 0.5, dy], [0.0, -peek]),
        PlacementSide::Above => ([dx + width * 0.5, dy + height], [0.0, peek]),
        PlacementSide::Right => ([dx, dy + height * 0.5], [-peek, 0.0]),
        PlacementSide::Left => ([dx + width, dy + height * 0.5], [peek, 0.0]),
    };
    Affine2d::from_cols(
        [scale, 0.0],
        [0.0, scale],
        [(1.0 - scale) * px + tx, (1.0 - scale) * py + ty],
    )
}

fn locate_scroll_viewport(
    tree: &UiTree,
    content: NodeId,
    explicit: Option<NodeId>,
) -> Option<NodeId> {
    if let Some(node) =
        explicit.filter(|&node| within(tree, node, content) && tree.kind(node).is_some())
    {
        return Some(node);
    }
    find_in_subtree(tree, content, |node| {
        if tree.layers().is_layer_root(node) {
            return SubtreeVisit::SkipChildren;
        }
        let axes = tree.scroll_axes(node);
        let is_scroll = axes[0]
            || axes[1]
            || tree
                .authored_semantics(node)
                .is_some_and(|sem| sem.role == Role::ScrollView);
        if is_scroll {
            SubtreeVisit::Found(node)
        } else {
            SubtreeVisit::Descend
        }
    })
}

impl Layers {
    fn needs_snap_viewport_sync(
        &self,
        tree: &UiTree,
        content: NodeId,
        explicit_viewport: Option<NodeId>,
    ) -> bool {
        let Some(points) = &self.snap_points else {
            return self.snap_clip.is_some();
        };
        if self.is_moving() {
            return self.snap_clip.as_ref().is_some_and(|clip| {
                clip.applied_snap.is_some() || !clip.content_lock_current(tree)
            });
        }
        let presented_snap = points.presented_fraction();
        if presented_snap >= 1.0 - 1e-4 {
            return self.snap_clip.is_some();
        }
        if let Some(stale_rev) = self.snap_clip_remeasure_after {
            return tree.settled_layout_revision() != stale_rev;
        }
        if let Some(restore) = self.snap_clip_scroll_restore
            && let Some(cap_rev) = restore.cap_applied_layout_revision
            && tree.settled_layout_revision() != cap_rev
        {
            return true;
        }
        if let Some(clip) = &self.snap_clip {
            let viewport_changed = locate_scroll_viewport(tree, content, explicit_viewport)
                .and_then(|node| tree.occupant_id(node))
                != Some(clip.viewport_occ);
            return clip.side != self.placement.side
                || clip.applied_snap != Some(presented_snap)
                || viewport_changed
                || !clip.is_current(tree);
        }
        self.swipe_extent(tree, content).is_some()
            && locate_scroll_viewport(tree, content, explicit_viewport).is_some()
    }

    fn sync_snap_viewport_clip(
        &mut self,
        tree: &mut UiTree,
        content: NodeId,
        explicit_viewport: Option<NodeId>,
        presented: bool,
    ) {
        if self.snap_points.is_none() || !presented {
            self.snap_clip_scroll_restore = None;
            self.clear_snap_clip(tree);
            return;
        }
        let side = self.placement.side;
        if self
            .snap_clip
            .as_ref()
            .is_some_and(|clip| clip.side != side)
        {
            self.snap_clip_scroll_restore = None;
            self.clear_snap_clip(tree);
        }
        if self.is_moving() {
            self.snap_clip_scroll_restore = None;
            if let Some(clip) = &mut self.snap_clip {
                clip.clear_viewport_cap(tree);
                if let Some(content_occ) = tree.occupant_id(content) {
                    let axis_field = SnapClip::axis_field(side);
                    LayoutOverride::apply(
                        &mut clip.content_size_lock,
                        tree,
                        Some(content_occ),
                        axis_field,
                        Some(AxisSizing::Length(Length::Px(clip.full_extent))),
                    );
                }
            }
            return;
        }
        let active = self
            .snap_points
            .as_ref()
            .map_or(1.0, |points| points.presented_fraction());
        if active >= 1.0 - 1e-4 {
            self.snap_clip_scroll_restore = None;
            self.clear_snap_clip(tree);
            return;
        }
        let Some(viewport) = locate_scroll_viewport(tree, content, explicit_viewport) else {
            self.snap_clip_scroll_restore = None;
            self.clear_snap_clip(tree);
            return;
        };
        let (Some(content_occ), Some(viewport_occ)) =
            (tree.occupant_id(content), tree.occupant_id(viewport))
        else {
            return;
        };
        if let Some(clip) = &self.snap_clip {
            if clip.viewport_occ != viewport_occ {
                self.snap_clip_scroll_restore = None;
                self.clear_snap_clip(tree);
            } else {
                match clip.status(tree) {
                    OverrideStatus::Applied => {}
                    OverrideStatus::AuthoredUnchanged => {
                        // Unrelated pseudo-state or animation updates can re-project the
                        // unchanged authored sizing onto content/viewport. Re-apply the active
                        // overrides in place without running an uncapped remeasure pass that
                        // would clamp away the live scroll offset.
                        clip.reapply_overrides(tree);
                    }
                    OverrideStatus::Invalidated => {
                        let offset = tree.scroll_offset_f64(viewport);
                        if offset != [0.0; 2] {
                            self.snap_clip_scroll_restore = Some(SnapScrollRestore {
                                viewport_occ,
                                user_scroll_revision: tree.user_scroll_revision(viewport),
                                offset,
                                cap_applied_layout_revision: None,
                            });
                        }
                        self.clear_snap_clip(tree);
                    }
                }
            }
        }
        if let Some(stale_rev) = self.snap_clip_remeasure_after {
            if tree.settled_layout_revision() == stale_rev {
                return;
            }
            self.snap_clip_remeasure_after = None;
        }
        let (Some(content_rect), Some(content_inner), Some(vp_rect)) = (
            tree.bounds(content),
            tree.content_bounds(content),
            tree.bounds(viewport),
        ) else {
            return;
        };
        let vertical = matches!(side, PlacementSide::Above | PlacementSide::Below);
        let measured_extent = if vertical {
            content_rect.height
        } else {
            content_rect.width
        };
        if !measured_extent.is_finite() || measured_extent <= 0.0 {
            return;
        }
        let clip = self.snap_clip.get_or_insert_with(|| {
            let (vp_start, vp_end) = if vertical {
                let start = (vp_rect.y - content_rect.y).max(0.0);
                let end =
                    (vp_rect.y + vp_rect.height - content_rect.y).clamp(start, measured_extent);
                (start, end)
            } else {
                let start = (vp_rect.x - content_rect.x).max(0.0);
                let end =
                    (vp_rect.x + vp_rect.width - content_rect.x).clamp(start, measured_extent);
                (start, end)
            };
            let content_pad_top = (content_inner.y - content_rect.y).max(0.0);
            let content_pad_bottom = ((content_rect.y + content_rect.height)
                - (content_inner.y + content_inner.height))
                .max(0.0);
            let content_pad_left = (content_inner.x - content_rect.x).max(0.0);
            let content_pad_right = ((content_rect.x + content_rect.width)
                - (content_inner.x + content_inner.width))
                .max(0.0);
            let base_margin = tree
                .style(viewport)
                .map_or(EdgeInsets::ZERO, |style| style.margin);
            Box::new(SnapClip {
                side,
                viewport_occ,
                full_extent: measured_extent,
                vp_start,
                vp_end,
                content_pad_top,
                content_pad_bottom,
                content_pad_left,
                content_pad_right,
                base_margin,
                content_size_lock: None,
                viewport_size_cap: None,
                viewport_margin_cap: None,
                applied_snap: None,
            })
        });
        if clip.applied_snap == Some(active) && clip.is_current(tree) {
            if let Some(restore) = self.snap_clip_scroll_restore
                && let Some(cap_rev) = restore.cap_applied_layout_revision
                && tree.settled_layout_revision() != cap_rev
            {
                self.snap_clip_scroll_restore = None;
                if restore.viewport_occ == viewport_occ
                    && tree.user_scroll_revision(viewport) == restore.user_scroll_revision
                {
                    let _ = tree.set_scroll_offset_for_reveal_f64(viewport, restore.offset);
                }
            }
            return;
        }
        let full_extent = clip.full_extent;
        let axis_field = SnapClip::axis_field(side);
        LayoutOverride::apply(
            &mut clip.content_size_lock,
            tree,
            Some(content_occ),
            axis_field,
            Some(AxisSizing::Length(Length::Px(full_extent))),
        );
        let hidden = (1.0 - active) * full_extent;
        let (visible, margin_override) = match side {
            PlacementSide::Below => {
                let vis_end = (active * full_extent - clip.content_pad_bottom).max(0.0);
                let inter_end = clip.vp_end.min(vis_end);
                ((inter_end - clip.vp_start).max(0.0), None)
            }
            PlacementSide::Above => {
                let vis_start = (hidden + clip.content_pad_top).min(full_extent);
                let inter_start = clip.vp_start.max(vis_start);
                let visible = (clip.vp_end - inter_start).max(0.0);
                let shift_top = (inter_start - clip.vp_start).max(0.0);
                let margin = (shift_top > 0.0).then(|| {
                    let mut margin = clip.base_margin;
                    let base_top = match margin.top {
                        Length::Px(px) => px,
                        _ => 0.0,
                    };
                    margin.top = Length::Px(base_top + shift_top);
                    margin
                });
                (visible, margin)
            }
            PlacementSide::Right => {
                let vis_end = (active * full_extent - clip.content_pad_right).max(0.0);
                let inter_end = clip.vp_end.min(vis_end);
                let visible = (inter_end - clip.vp_start).max(0.0);
                let shift_right = (clip.vp_end - inter_end).max(0.0);
                let margin = (shift_right > 0.0).then(|| {
                    let mut margin = clip.base_margin;
                    let base_right = match margin.right {
                        Some(Length::Px(px)) => px,
                        _ => 0.0,
                    };
                    margin.right = Some(Length::Px(base_right + shift_right));
                    margin
                });
                (visible, margin)
            }
            PlacementSide::Left => {
                let vis_start = (hidden + clip.content_pad_left).min(full_extent);
                let inter_start = clip.vp_start.max(vis_start);
                let visible = (clip.vp_end - inter_start).max(0.0);
                let shift_left = (inter_start - clip.vp_start).max(0.0);
                let margin = (shift_left > 0.0).then(|| {
                    let mut margin = clip.base_margin;
                    let base_left = match margin.left {
                        Some(Length::Px(px)) => px,
                        _ => 0.0,
                    };
                    margin.left = Some(Length::Px(base_left + shift_left));
                    margin
                });
                (visible, margin)
            }
        };
        LayoutOverride::apply(
            &mut clip.viewport_size_cap,
            tree,
            Some(viewport_occ),
            axis_field,
            Some(AxisSizing::Length(Length::Px(visible))),
        );
        if let Some(margin) = margin_override {
            LayoutOverride::apply(
                &mut clip.viewport_margin_cap,
                tree,
                Some(viewport_occ),
                |style| &mut style.margin,
                margin,
            );
        } else {
            LayoutOverride::clear(&mut clip.viewport_margin_cap, tree, |style| {
                &mut style.margin
            });
        }
        clip.applied_snap = Some(active);
        if let Some(restore) = &mut self.snap_clip_scroll_restore {
            if restore.viewport_occ == viewport_occ {
                restore.cap_applied_layout_revision = Some(tree.settled_layout_revision());
            } else {
                self.snap_clip_scroll_restore = None;
            }
        }
    }
}

pub(super) fn layer_live(tree: &UiTree, node: NodeId) -> bool {
    tree.layer_open_generation(node).is_some()
}

fn edge_viewport(tree: &UiTree, surface: NodeId) -> Option<[f32; 2]> {
    tree.surface_mapping(surface)
        .map(|mapping| mapping.logical_size())
        .or_else(|| {
            tree.bounds(surface)
                .map(|bounds| [bounds.width, bounds.height])
        })
        .filter(|extent| extent.iter().all(|value| *value > 0.0 && value.is_finite()))
}

fn edge_font_size(tree: &UiTree, surface: NodeId) -> Option<f32> {
    tree.layout_view(surface)
        .map(|view| view.root_font_size())
        .filter(|size| *size > 0.0 && size.is_finite())
}

fn anchor_visible(tree: &UiTree, surface: NodeId, anchor: NodeId) -> bool {
    if tree.interaction_root(anchor) != surface || !tree.is_available(anchor) {
        return false;
    }
    tree.local_bounds(anchor).is_none() || tree.overlay_anchor_bounds(surface, anchor).is_some()
}
