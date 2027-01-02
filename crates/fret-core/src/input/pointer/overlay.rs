use std::ops::ControlFlow;

use crate::{
    NodeId, OccupantId, UiTree,
    behaviors::{DismissReason, Interaction, Layer},
    input::{
        HoverTracking, InputDeviceId, InputFilters, InputPath, InputResponse, PointerButton,
        PointerCapture, PointerId, PointerInput, PointerPhase, Press, ReconcileScope,
        RoutingReason, take_by,
    },
};

use super::{DismissPress, PointerPress, PointerPressKind, PointerRouteCtx, wheel::control_wheel};

#[derive(Clone, Copy)]
pub(super) struct OverlayDismissalInput {
    pub(super) outside_press: Option<PointerPress>,
    pub(super) suppressed: bool,
    pub(super) hit: Option<NodeId>,
    pub(super) shield: Option<NodeId>,
}

#[derive(Clone, Copy)]
pub(super) struct ResolvedOverlayTarget {
    pub(super) hit: Option<NodeId>,
    pub(super) shield: bool,
    pub(super) capture: Option<PointerCapture>,
    pub(super) safe_hover: Option<NodeId>,
    pub(super) menu_opener_toggle: Option<NodeId>,
    pub(super) through_press: Option<Press>,
    pub(super) wheel_boundary: Option<NodeId>,
    pub(super) wheel_requested_dismissal: bool,
}

impl UiTree {
    /// Reports whether a held outside press has armed or already requested dismissal.
    pub fn has_pending_outside_press(&self, root: NodeId) -> bool {
        self.input.outside_presses.iter().any(|press| {
            let PointerPressKind::Dismiss(dismiss) = press.kind else {
                return false;
            };
            if self.layer_dismissal_revision(dismiss.root) != Some(dismiss.revision) {
                return false;
            }
            if dismiss.root == root
                || self
                    .logical_layer_ancestors(dismiss.root)
                    .any(|ancestor| ancestor == root)
            {
                return true;
            }
            let mut current = dismiss.root;
            for _ in 0..self.scope_tree.len() {
                let Some(opener) = self.layer_logical_opener(current) else {
                    break;
                };
                if opener.node == root || self.is_within(opener.node, root) {
                    return true;
                }
                let Some(enclosing) = self.containing_layer(opener.node) else {
                    break;
                };
                if enclosing == current {
                    break;
                }
                current = enclosing;
            }
            false
        })
    }

    /// Takes the accepted start of a middle click after Core routes its release.
    pub fn take_middle_click(&mut self, surface: NodeId, pointer: PointerId) -> Option<NodeId> {
        self.take_middle_click_for_device(surface, InputDeviceId::DEFAULT, pointer)
    }

    /// Takes the accepted middle click for this physical device after its release.
    pub fn take_middle_click_for_device(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<NodeId> {
        let press = take_by(&mut self.input.outside_presses, |press| {
            press.device == device
                && press.pointer == pointer
                && press.surface == surface
                && matches!(press.kind, PointerPressKind::Middle { released: true, .. })
        })?;
        match press.kind {
            PointerPressKind::Middle {
                target,
                released: true,
                ..
            } if self.middle_target_live(surface, device, target) => Some(target.node),
            _ => None,
        }
    }

    pub(crate) fn has_pending_middle_press_for_device(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> bool {
        self.input.outside_presses.iter().any(|press| {
            press.device == device
                && press.pointer == pointer
                && press.surface == surface
                && matches!(
                    press.kind,
                    PointerPressKind::Middle {
                        released: false,
                        ..
                    }
                )
        })
    }

    pub(crate) fn is_active_middle_press_for_device(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> bool {
        self.has_pending_middle_press_for_device(surface, device, pointer)
            && self.input.buttons.last().is_some_and(|press| {
                press.device == device
                    && press.key == (pointer, PointerButton::Middle)
                    && press.surface == Some(surface)
                    && press.state == crate::input::ButtonState::Held
            })
    }

    pub(super) fn middle_target_live(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        target: OccupantId,
    ) -> bool {
        target.is_live_in(self)
            && !ReconcileScope::Unavailable.rejects_pointer(
                self,
                surface,
                self.pointer_device_seat(device),
                target.node,
            )
    }

    pub(super) fn take_middle_press(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<PointerPress> {
        take_by(&mut self.input.outside_presses, |press| {
            press.device == device
                && press.pointer == pointer
                && press.surface == surface
                && matches!(press.kind, PointerPressKind::Middle { .. })
        })
    }

    /// Reports whether a press inside a swipe surface belongs to an interactive descendant.
    pub fn swipe_press_reserved(&self, target: NodeId, owner: NodeId) -> bool {
        self.ancestors(target)
            .take_while(|&node| self.is_within(node, owner))
            .any(|node| {
                self.activation_owner(&[node]).is_some()
                    || self.selection_edit(node).is_some()
                    || self.drag_source(node).is_some()
            })
    }

    fn blocks_outside_press(
        root: NodeId,
        layer: Layer,
        hit: Option<NodeId>,
        shield: Option<NodeId>,
    ) -> bool {
        layer.needs_dismiss_receipt()
            && (layer.kind != crate::behaviors::LayerKind::Popover
                || hit.is_none_or(|hit| hit == root))
            || !layer.click_through_dismiss
            || hit.is_none() && shield.is_some()
    }

    pub(super) fn resolve_overlay_dismissal(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: &InputFilters<'_, '_>,
        prelude: super::route::RoutePrelude,
        input: OverlayDismissalInput,
    ) -> ControlFlow<InputResponse, ResolvedOverlayTarget> {
        use PointerPhase::{Down, Move, Up};
        let OverlayDismissalInput {
            outside_press,
            suppressed,
            mut hit,
            mut shield,
        } = input;
        let capture = prelude.capture;
        let routed = capture.map(|capture| capture.target).or(hit);
        if (routed.is_some() || shield.is_none())
            && !self
                .pointer_route_policy_at(ctx.root, ctx.seat, routed, ctx.point)
                .allows_ui()
        {
            if prelude.track_position {
                self.hover_at_for(ctx.key, ctx.point, None);
            }
            return ControlFlow::Break(self.pass_engine_pointer(ctx.root, ctx.device, event));
        }
        let safe_hover = if matches!(ctx.phase, Move(_)) && capture.is_none() {
            self.safe_corridor_hover(ctx.key, prelude.previous, ctx.point, hit, filters.hit)
        } else {
            None
        };
        if let Some(safe) = safe_hover {
            hit = Some(safe);
        }
        let underlay = if hit.is_none()
            && (outside_press.is_some()
                || capture.is_none() && (ctx.wheel_event || matches!(ctx.phase, Down(_)))
                || matches!(ctx.phase, Up(PointerButton::Primary)))
        {
            shield.and_then(|menu| {
                self.hit_below_menu(ctx.root, ctx.seat, menu, ctx.point, filters.hit)
            })
        } else {
            None
        };
        let dismissal_hit = hit.or(underlay);
        let mut through_press = None;
        let mut wheel_requested_dismissal = false;
        if let Up(_) = ctx.phase
            && let Some(PointerPress {
                surface,
                kind: PointerPressKind::Dismiss(press),
                ..
            }) = outside_press
        {
            if !press.issued
                && surface == ctx.root
                && self.layer_dismissal_revision(press.root) == Some(press.revision)
                && let Some(layer) =
                    self.outside_dismissal_layer(ctx.root, dismissal_hit, shield, ctx.point, false)
                && layer.root == press.root
                && self.dismiss_layer(
                    layer,
                    layer.outside_dismiss_reason(),
                    ctx.source,
                    self.event_seat(),
                )
            {
                (hit, shield) = self.dispatch_hit(ctx.root, ctx.point, filters.hit);
                through_press = press.through.and_then(|(owner, press)| {
                    (owner.is_live_in(self)
                        && self.can_interact_for_seat(
                            ctx.root,
                            ctx.seat,
                            owner.node,
                            Interaction::Pointer,
                        ))
                    .then_some(press)
                });
            }
            if press.blocked || suppressed {
                if self.is_tracing() && press.blocked {
                    self.trace_decision(RoutingReason::OverlayBoundary, Some(press.root), None);
                }
                return ControlFlow::Break(InputResponse::routed(None, true));
            }
        } else if let Down(button) = ctx.phase
            && capture.is_none()
            && let Some(layer) =
                self.outside_dismissal_layer(ctx.root, dismissal_hit, shield, ctx.point, false)
            && (button == PointerButton::Primary
                || layer.kind != crate::behaviors::LayerKind::Modal)
            && (!ctx.touch
                || !self.input.buttons.iter().any(|press| {
                    press.surface == Some(ctx.root)
                        && press.key.0 != ctx.id
                        && matches!(press.key.0, PointerId::Touch(_))
                }))
        {
            // Secondary and middle presses have no primary activation to qualify
            // on release. A context invoker must see the dismissal on this down.
            let intentional =
                button == PointerButton::Primary && !layer.outside_press.dismisses_on_down(ctx.id);
            self.break_pointer_clicks(ctx.root, ctx.device, ctx.id, Some(button));
            if intentional {
                let blocked = Self::blocks_outside_press(ctx.root, layer, dismissal_hit, shield);
                if let Some(revision) = self.layer_dismissal_revision(layer.root) {
                    let through = underlay
                        .filter(|_| !blocked && button == PointerButton::Primary)
                        .and_then(|target| {
                            self.route(ctx.root, target, path);
                            self.stop_pointer_bubble(path);
                            let owner = self.activation_owner(path).unwrap_or(target);
                            Some((
                                self.occupant_id(target)?,
                                self.new_press(
                                    ctx.root, ctx.device, ctx.id, button, owner, ctx.point,
                                ),
                            ))
                        });
                    self.input.outside_presses.push(PointerPress {
                        device: ctx.device,
                        pointer: ctx.id,
                        button,
                        surface: ctx.root,
                        kind: PointerPressKind::Dismiss(DismissPress {
                            root: layer.root,
                            revision,
                            issued: false,
                            blocked,
                            through,
                        }),
                    });
                    if underlay.is_some() && !blocked {
                        return ControlFlow::Break(InputResponse::routed(underlay, true));
                    }
                }
                if blocked {
                    if self.is_tracing() {
                        self.trace_decision(RoutingReason::OverlayBoundary, Some(layer.root), None);
                    }
                    self.suppress_for(ctx.device, ctx.id, button);
                    return ControlFlow::Break(InputResponse::routed(None, true));
                }
            } else {
                if let Some(revision) = self.layer_dismissal_revision(layer.root)
                    && self.dismiss_layer(
                        layer,
                        layer.outside_dismiss_reason(),
                        ctx.source,
                        self.event_seat(),
                    )
                    && self.layer_dismissal_revision(layer.root) == Some(revision)
                {
                    self.input.outside_presses.push(PointerPress {
                        device: ctx.device,
                        pointer: ctx.id,
                        button,
                        surface: ctx.root,
                        kind: PointerPressKind::Dismiss(DismissPress {
                            root: layer.root,
                            revision,
                            issued: true,
                            blocked: false,
                            through: None,
                        }),
                    });
                }
                (hit, shield) = self.dispatch_hit(ctx.root, ctx.point, filters.hit);
                if Self::blocks_outside_press(ctx.root, layer, hit, shield) {
                    if self.is_tracing() {
                        self.trace_decision(RoutingReason::OverlayBoundary, Some(layer.root), None);
                    }
                    self.suppress_for(ctx.device, ctx.id, button);
                    return ControlFlow::Break(InputResponse::routed(None, true));
                }
            }
        } else if ctx.wheel_event
            && !control_wheel(ctx.phase)
            && capture.is_none()
            && !self.wheel_hits_modal_scrim(hit, shield)
            && let Some(layer) =
                self.outside_dismissal_layer(ctx.root, dismissal_hit, shield, ctx.point, true)
        {
            wheel_requested_dismissal =
                self.dismiss_layer(layer, DismissReason::Wheel, ctx.source, self.event_seat());
            (hit, shield) = self.dispatch_hit(ctx.root, ctx.point, filters.hit);
        }
        let menu_opener_toggle = matches!(
            ctx.phase,
            Down(PointerButton::Primary) | Up(PointerButton::Primary)
        )
        .then(|| {
            if hit.is_some() || outside_press.is_some() {
                return None;
            }
            let menu = shield?;
            underlay.filter(|&target| self.is_menu_toggle_opener(menu, target))
        })
        .flatten();
        if let Some(opener) = menu_opener_toggle {
            hit = Some(opener);
        }
        let wheel_boundary = if ctx.wheel_event {
            self.overlay_wheel_boundary(hit, shield)
        } else {
            None
        };
        if ctx.smooth && wheel_boundary.is_some() {
            self.set_wheel_origin(ctx.root, ctx.id, None, wheel_boundary);
        }
        let capture = capture.filter(|capture| {
            wheel_boundary.is_none_or(|boundary| self.is_within(capture.target, boundary))
        });
        if capture.is_none() && hit.is_none() && shield.is_some() {
            if self.is_tracing() {
                let reason = if ctx.wheel_event {
                    RoutingReason::OverlayBoundary
                } else if self.active_modal(ctx.root).is_some() {
                    RoutingReason::ModalTrap
                } else {
                    RoutingReason::OverlayBoundary
                };
                self.trace_decision(reason, shield, None);
            }
            if let Down(button) = ctx.phase {
                self.break_pointer_clicks(ctx.root, ctx.device, ctx.id, Some(button));
                self.suppress_for(ctx.device, ctx.id, button);
            }
            if matches!(ctx.phase, Move(_)) && filters.hover != HoverTracking::Preserve {
                if !prelude.track_position {
                    self.remember_pointer(ctx.key, ctx.point, filters.hit.is_some());
                }
                self.hover_at_for(ctx.key, ctx.point, None);
            }
            return ControlFlow::Break(InputResponse::routed(None, true));
        }
        ControlFlow::Continue(ResolvedOverlayTarget {
            hit,
            shield: shield.is_some(),
            capture,
            safe_hover,
            menu_opener_toggle,
            through_press,
            wheel_boundary,
            wheel_requested_dismissal,
        })
    }
}
