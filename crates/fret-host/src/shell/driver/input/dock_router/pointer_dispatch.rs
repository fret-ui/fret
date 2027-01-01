use super::*;

impl<A: HostApp> Driver<A> {
    pub(super) fn dock_pointer_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &mut InputEvent,
        stamp: InputStamp,
    ) -> Option<(SurfaceId, InputEvent)> {
        let id = HostWindowId::PRIMARY;
        let source = event.pointer_id()?;
        let contact = (stamp.device().unwrap_or_default(), source);
        let press = stamp.press();
        let scroll_sample = stamp.scroll(event);
        let modal = self.session.modal_input_lock();
        let scope = self.session.dock_modal_scope(modal);
        let chrome_blocked = scope.blocks(None);
        let overlay_excluded = modal.is_some_and(|lock| {
            self.session
                .overlay_surface()
                .is_some_and(|overlay_surface| {
                    lock.blocks_target(&self.session, id, Some(overlay_surface))
                })
        });
        let now = self.session.dock.as_ref()?.input_clock.elapsed();
        let button = match *event {
            InputEvent::PointerDown { button, .. } | InputEvent::PointerUp { button, .. } => button,
            _ => PointerButton::Primary,
        };
        let sample = dock_sample(self.dock_input_tree(), contact, button, now);
        let leaving = matches!(event, InputEvent::PointerLeave { .. })
            .then(|| dock_sample(self.dock_input_tree(), contact, PointerButton::Middle, now));
        if matches!(
            event,
            InputEvent::PointerDown { .. }
                | InputEvent::PointerCancel { .. }
                | InputEvent::PointerLeave { .. }
        ) {
            let titles = &mut self.session.dock.as_mut()?.titles;
            let repaint = if source == PointerId::Mouse {
                titles.clear_hover()
            } else {
                titles.dismiss_tooltip()
            };
            if repaint {
                self.request_dock_redraw();
            }
        }
        let dock = self.session.dock.as_mut()?;
        if button == PointerButton::Primary
            && dock.dock_presses.contains(&contact)
            && !dock.input.owns_press(sample)
            || button == PointerButton::Middle
                && dock.middle_press == Some(contact)
                && !dock.middle_input.owns_press(sample)
        {
            return None;
        }
        if let Some(press) = press.filter(|press| press.button == PointerButton::Primary) {
            if matches!(event, InputEvent::PointerDown { .. }) {
                dock.physical_presses.insert(contact, press);
            } else if dock.physical_presses.get(&contact) != Some(&press) {
                return None;
            }
        }
        if let InputEvent::PointerUp { button, .. } = *event
            && let Some(capture) = dock.captures.get(&contact)
            && capture.owns(button)
        {
            let surface = dock.surface(capture.pane.placement().item());
            if scope.blocks(Some(surface)) {
                self.dispatch_to(
                    event_loop,
                    id,
                    Some(surface),
                    InputEvent::PointerCancel { id: source }.into(),
                    stamp,
                );
                self.retire_dock_pointer(event_loop, contact, press);
                self.finish_dock_touch(event_loop, id, surface, source);
                return None;
            }
        }
        let (phase, mut point) = match *event {
            InputEvent::PointerMove { point, delta, .. } => (Mouse::Move(delta), point),
            InputEvent::PointerDown { point, button, .. } => (Mouse::Down(button), point),
            InputEvent::PointerUp { point, button, .. } => (Mouse::Up(button), point),
            InputEvent::Wheel {
                point,
                delta,
                modifiers,
                ..
            } => (Mouse::Wheel(delta, modifiers), point),
            InputEvent::TrackpadScroll {
                point,
                delta,
                modifiers,
                phase,
                ..
            } => (Mouse::TrackpadScroll(delta, modifiers, phase), point),
            InputEvent::Pinch {
                position,
                delta,
                phase,
                ..
            } => (Mouse::Pinch(delta, phase), position),
            InputEvent::Rotate {
                position,
                delta,
                phase,
                ..
            } => (Mouse::Rotate(delta, phase), position),
            InputEvent::DoubleTap { position, .. } => (Mouse::DoubleTap, position),
            InputEvent::PointerCancel { .. } => {
                return self
                    .retire_dock_pointer(event_loop, contact, press)
                    .map(|surface| (surface, event.clone()));
            }
            InputEvent::PointerLeave { .. } => {
                if leaving.is_some_and(|press| dock.middle_input.owns_press(press)) {
                    dock.forget_middle_press(contact);
                }
                if source == PointerId::Mouse
                    && !dock.has_active_manipulation()
                    && let Some(window) = self.session.windows.get_mut(&id)
                {
                    window.set_dock_cursor(None);
                }
                return dock
                    .hovered
                    .remove(&contact)
                    .map(|item| (dock.surface(item), event.clone()));
            }
            _ => return None,
        };
        let mut desktop = (source == PointerId::Mouse
            && matches!(phase, Mouse::Move(_) | Mouse::Up(PointerButton::Primary))
            && dock.dock_presses.contains(&contact)
            && dock.input.needs_desktop_drag(&dock.dock))
        .then(|| self.session.dock_desktop_drag())
        .flatten();
        let dock = self.session.dock.as_mut()?;
        if matches!(phase, Mouse::Down(PointerButton::Primary)) {
            dock.swallowed_release.remove(&contact);
        }
        if source == PointerId::Mouse && matches!(phase, Mouse::Up(PointerButton::Primary)) {
            let outside = stamp.device().map_or_else(
                || {
                    self.session
                        .windows
                        .get(&id)
                        .is_some_and(|window| window.cursor_outside)
                },
                |device| self.session.drag.native.cursor(id, device).outside,
            );
            if outside
                && desktop.is_none()
                && dock.dock_presses.contains(&contact)
                && dock.has_active_manipulation()
            {
                self.retire_dock_pointer(event_loop, contact, press);
                return None;
            }
        }
        if matches!(phase, Mouse::Up(PointerButton::Primary))
            && dock.swallowed_release.remove(&contact)
        {
            dock.physical_presses.remove(&contact);
            return None;
        }
        let position = dock_pointer_position(phase, point, desktop.as_ref());
        if let Some(position) = position {
            if let Some(desktop) = &mut desktop
                && dock.presented.as_ref()?.surface.classify_drag(position).1
            {
                desktop.hovered_surface = None;
                desktop.hovered_local_pos = None;
                desktop.over_own_chrome = true;
            }
            point = [position.x() as f32, position.y() as f32];
            if let InputEvent::PointerUp {
                point: released, ..
            } = event
            {
                *released = point;
            }
        }
        if matches!(phase, Mouse::Down(_) | Mouse::Up(_))
            && self.route_overlay_menu_outside_press_with_point(
                event_loop,
                id,
                contact,
                phase,
                position.map(|_| point),
            )
        {
            if let Some(dock) = self.session.dock.as_mut() {
                dock.physical_presses.remove(&contact);
                if matches!(phase, Mouse::Down(PointerButton::Primary))
                    && contact.1 != PointerId::Mouse
                {
                    dock.swallowed_release.insert(contact);
                }
            }
            return None;
        }
        let window = self.session.windows.get_mut(&id)?;
        let dock = self.session.dock.as_mut()?;
        let overlay = position.and_then(|_| {
            dock.overlay_hit_allowed(&self.session.surfaces, contact, point, |_| {
                !overlay_excluded
            })
        });
        let clearance = {
            let frame = dock.presented.as_ref()?;
            let in_bounds = !window.occluded && frame.mapping.contains_logical_point(point);
            if !in_bounds {
                PointerClearance::Blocked
            } else {
                overlay
                    .map(|hit| (hit.placement(), hit.local()))
                    .or_else(|| position.and_then(|pos| frame.surface.pane_hit(pos)))
                    .map(|(pane, local)| {
                        let surface = dock.surface(pane.item());
                        if !dock.is_primary_item(pane.item()) || scope.blocks(Some(surface)) {
                            return PointerClearance::Blocked;
                        }
                        self.session
                            .surfaces
                            .get(&surface)
                            .map_or(PointerClearance::Blocked, |(ui, _)| {
                                self.app.pointer_clearance(surface, ui, local)
                            })
                    })
                    .unwrap_or(PointerClearance::Unobstructed)
            }
        };

        let overlay_route = overlay.map(|hit| {
            if clearance == PointerClearance::Unobstructed {
                PointerRoute::Pane {
                    item: hit.placement().item(),
                    local: hit.local(),
                    raise_floating: None,
                }
            } else {
                PointerRoute::Blocked
            }
        });
        let scroll_delta = match phase {
            Mouse::Wheel(delta, _) | Mouse::TrackpadScroll(delta, ..) => Some(delta),
            _ => None,
        };
        if let Some(delta) = scroll_delta {
            let existing_receiver = scroll_sample.and_then(|s| dock.scroll.sample(s))?;
            let frame = dock.presented.as_ref()?;
            let mut repaint = false;
            let mut route = match existing_receiver {
                Some(ScrollReceiver::Dock) => {
                    if !chrome_blocked
                        && let Some(pos) = position
                        && !matches!(
                            phase,
                            Mouse::TrackpadScroll(.., ScrollPhase::Ended | ScrollPhase::Cancelled)
                        )
                    {
                        let (_, r) = dock.input.pointer_scroll(
                            &mut dock.chrome,
                            &frame.surface,
                            pos,
                            delta,
                            clearance,
                        );
                        repaint = r;
                    }
                    PointerRoute::Dock
                }
                Some(ScrollReceiver::Pane(capture)) => {
                    let item = capture.placement().item();
                    let placement = frame.surface.placement(item)?;
                    let local =
                        position.map_or(capture.local(), |_| placement.captured_point(point));
                    PointerRoute::Pane {
                        item,
                        local,
                        raise_floating: None,
                    }
                }
                Some(ScrollReceiver::Blocked) => PointerRoute::Blocked,
                None => {
                    if let Some(route) = overlay_route {
                        route
                    } else if let Some(pos) = position {
                        if chrome_blocked || frame.surface.bar_hit(pos).is_some() {
                            match frame.surface.pane_hit(pos) {
                                Some((placement, local))
                                    if clearance == PointerClearance::Unobstructed =>
                                {
                                    PointerRoute::Pane {
                                        item: placement.item(),
                                        local,
                                        raise_floating: None,
                                    }
                                }
                                _ => PointerRoute::Blocked,
                            }
                        } else {
                            let (r, rp) = dock.input.pointer_scroll(
                                &mut dock.chrome,
                                &frame.surface,
                                pos,
                                delta,
                                clearance,
                            );
                            repaint = rp;
                            r
                        }
                    } else {
                        PointerRoute::Blocked
                    }
                }
            };
            if matches!(route, PointerRoute::Pane { item, .. } if !dock.is_primary_item(item)) {
                route = PointerRoute::Blocked;
            }
            if chrome_blocked {
                route = match route {
                    PointerRoute::Pane { item, .. }
                        if !scope.blocks(Some(dock.surface(item)))
                            || matches!(
                                phase,
                                Mouse::TrackpadScroll(
                                    ..,
                                    ScrollPhase::Ended | ScrollPhase::Cancelled
                                )
                            ) =>
                    {
                        route
                    }
                    _ => PointerRoute::Blocked,
                };
            }
            if let Some(scroll_sample) = scroll_sample {
                let frame = dock.presented.as_ref()?;
                let receiver = match route {
                    PointerRoute::Dock => ScrollReceiver::Dock,
                    PointerRoute::Pane { item, local, .. } => {
                        frame.surface.placement(item).map_or_else(
                            || existing_receiver.unwrap_or(ScrollReceiver::Blocked),
                            |placement| ScrollReceiver::Pane(PaneCapture::new(placement, local)),
                        )
                    }
                    PointerRoute::Blocked => ScrollReceiver::Blocked,
                };
                dock.scroll.remember(scroll_sample, receiver);
                if matches!(receiver, ScrollReceiver::Blocked)
                    && let Some(now) = self
                        .session
                        .drag
                        .native
                        .instant_at(scroll_sample.sample.time_ns())
                {
                    window
                        .trackpad
                        .retire_source(scroll_sample.sample.source(), now);
                }
            }
            if repaint {
                self.request_dock_redraw();
            }
            return match route {
                PointerRoute::Pane { item, local, .. } => {
                    let surface = self.session.dock.as_ref()?.surface(item);
                    Some((surface, phase.at(source, local)))
                }
                PointerRoute::Dock | PointerRoute::Blocked => None,
            };
        }

        if let Some((gesture_kind, gesture_phase)) = match phase {
            Mouse::Pinch(_, gesture_phase) => Some((DockGestureKind::Pinch, gesture_phase)),
            Mouse::Rotate(_, gesture_phase) => Some((DockGestureKind::Rotate, gesture_phase)),
            _ => None,
        } {
            let now_instant = Instant::now();
            // Retire modal-blocked gestures before sampling so the previous pane receives a
            // Cancelled receipt instead of being silently overwritten with Blocked.
            self.retire_blocked_scrolls(event_loop, now_instant);
            if gesture_phase == ScrollPhase::Started
                && let Some(replaced) = self
                    .session
                    .dock
                    .as_mut()
                    .and_then(|dock| dock.gestures.take_active(contact, gesture_kind))
            {
                self.retire_dock_gesture_streams(event_loop, vec![replaced], now_instant);
            }
            let dock = self.session.dock.as_mut()?;
            let existing = dock.gestures.sample(contact, gesture_kind, gesture_phase);
            let frame = dock.presented.as_ref()?;
            let mut route = match existing {
                Some(ScrollReceiver::Pane(capture)) => {
                    let item = capture.placement().item();
                    let placement = frame.surface.placement(item)?;
                    let local =
                        position.map_or(capture.local(), |_| placement.captured_point(point));
                    PointerRoute::Pane {
                        item,
                        local,
                        raise_floating: None,
                    }
                }
                Some(ScrollReceiver::Dock | ScrollReceiver::Blocked) => PointerRoute::Blocked,
                None => {
                    if let Some(route) = overlay_route {
                        route
                    } else if clearance != PointerClearance::Unobstructed {
                        PointerRoute::Blocked
                    } else if let Some(pos) = position {
                        match frame.surface.hit_test(pos) {
                            Some(SurfaceHit::Pane {
                                placement,
                                local,
                                background_floating,
                            }) => PointerRoute::Pane {
                                item: placement.item(),
                                local,
                                raise_floating: background_floating,
                            },
                            _ => PointerRoute::Blocked,
                        }
                    } else {
                        PointerRoute::Blocked
                    }
                }
            };
            if matches!(route, PointerRoute::Pane { item, .. } if !dock.is_primary_item(item)) {
                route = PointerRoute::Blocked;
            }
            if chrome_blocked {
                route = match route {
                    PointerRoute::Pane { item, .. }
                        if !scope.blocks(Some(dock.surface(item)))
                            || matches!(
                                gesture_phase,
                                ScrollPhase::Ended | ScrollPhase::Cancelled
                            ) =>
                    {
                        route
                    }
                    _ => PointerRoute::Blocked,
                };
            }
            let newly_blocked_pane = matches!(route, PointerRoute::Blocked)
                .then_some(existing)
                .flatten()
                .filter(|receiver| matches!(receiver, ScrollReceiver::Pane(_)));
            let receiver = match route {
                PointerRoute::Pane { item, local, .. } => {
                    frame.surface.placement(item).map_or_else(
                        || existing.unwrap_or(ScrollReceiver::Blocked),
                        |placement| ScrollReceiver::Pane(PaneCapture::new(placement, local)),
                    )
                }
                PointerRoute::Dock => ScrollReceiver::Dock,
                PointerRoute::Blocked => ScrollReceiver::Blocked,
            };
            dock.gestures
                .remember(contact, gesture_kind, gesture_phase, receiver);
            if let Some(old_receiver) = newly_blocked_pane {
                self.retire_dock_gesture_streams(
                    event_loop,
                    vec![DockGestureStream {
                        device: contact.0,
                        pointer: contact.1,
                        kind: gesture_kind,
                        receiver: old_receiver,
                    }],
                    now_instant,
                );
            }
            return match route {
                PointerRoute::Pane { item, local, .. } => {
                    let surface = self.session.dock.as_ref()?.surface(item);
                    Some((surface, phase.at(source, local)))
                }
                PointerRoute::Dock | PointerRoute::Blocked => None,
            };
        }

        if matches!(phase, Mouse::Up(PointerButton::Middle)) && dock.middle_press == Some(contact) {
            let Some((point, frame)) = position
                .filter(|_| !chrome_blocked)
                .zip(dock.presented.as_ref())
            else {
                dock.forget_middle_press(contact);
                return None;
            };
            dock.middle_press = None;

            match dock.middle_input.pointer_up(
                &mut dock.dock,
                &mut dock.chrome,
                &frame.surface,
                point,
                sample,
                frame.surface.pane_metrics(),
            ) {
                Ok(out) => self.apply_dock_outcome(event_loop, out),
                Err(error) => self.app.on_error(id, &error.to_string()),
            }
            return None;
        }
        let dock_press = dock.dock_presses.contains(&contact);
        let ending = matches!(phase, Mouse::Up(PointerButton::Primary));
        if dock_press && (chrome_blocked || ending && position.is_none()) {
            if ending {
                self.retire_dock_pointer(event_loop, contact, press);
            } else {
                let _ = self.cancel_dock_pointers(event_loop, id, Some(contact));
            }
            return None;
        }
        if ending {
            dock.dock_presses.remove(&contact);
        }
        let capture = dock.captures.get(&contact).map(|capture| capture.pane);

        let modifiers = DragModifiers {
            suppress_docking: window.modifiers.state().alt_key(),
            preserve_group_as_layout_tab: false,
        };

        let mut outcome = DockInputOutcome::default();
        let previous_popup = dock.chrome.open_popup_node();
        let mut route = if dock_press {
            if chrome_blocked {
                PointerRoute::Blocked
            } else {
                let frame = dock.presented.as_ref()?;
                let result = match phase {
                    Mouse::Move(_) => position
                        .map(|pos| {
                            dock.input.pointer_move_on_desktop(
                                &mut dock.dock,
                                &frame.surface,
                                pos,
                                modifiers,
                                sample,
                                frame.surface.pane_metrics(),
                                desktop,
                            )
                        })
                        .transpose(),
                    Mouse::Up(_) => position
                        .map(|point| {
                            if dock.dock.is_dragging()
                                && let Some(desktop) = desktop
                            {
                                let _ = dock.input.pointer_move_on_desktop(
                                    &mut dock.dock,
                                    &frame.surface,
                                    point,
                                    modifiers,
                                    sample,
                                    frame.surface.pane_metrics(),
                                    Some(desktop),
                                );
                            }
                            dock.input.pointer_up(
                                &mut dock.dock,
                                &mut dock.chrome,
                                &frame.surface,
                                point,
                                sample,
                                frame.surface.pane_metrics(),
                            )
                        })
                        .transpose(),
                    _ => Ok(None),
                };
                if matches!(phase, Mouse::Move(_)) && !dock.input.owns_press(sample) {
                    dock.dock_presses.remove(&contact);
                    dock.swallowed_release.insert(contact);
                }
                match result {
                    Ok(Some(out)) => outcome = out,
                    Ok(None) => {}
                    Err(error) => self.app.on_error(id, &error.to_string()),
                }
                PointerRoute::Dock
            }
        } else if let Some(cap) = capture {
            let frame = dock.presented.as_ref()?;
            let item = cap.placement().item();
            let placement = frame.surface.placement(item)?;
            let local = position.map_or(cap.local(), |_| placement.captured_point(point));
            PointerRoute::Pane {
                item,
                local,
                raise_floating: None,
            }
        } else if matches!(source, PointerId::Touch(_))
            && !matches!(phase, Mouse::Down(_))
            && !dock.has_active_manipulation()
        {
            PointerRoute::Blocked
        } else if let Some(route) = overlay_route {
            route
        } else if let Mouse::Down(button) = phase {
            let pos = position?;
            let modal_blocks_down = if chrome_blocked {
                let frame = dock.presented.as_ref()?;
                !matches!(
                    frame.surface.hit_test(pos),
                    Some(SurfaceHit::Pane { placement, .. })
                        if clearance == PointerClearance::Unobstructed
                            && !scope.blocks(Some(dock.surface(placement.item())))
                )
            } else {
                false
            };
            if modal_blocks_down {
                PointerRoute::Blocked
            } else if let Some((bar, local)) = dock.presented.as_ref()?.surface.bar_hit(pos) {
                if clearance != PointerClearance::Unobstructed {
                    PointerRoute::Blocked
                } else if dock.chrome.open_popup_node().is_some() {
                    dock.dismiss_overflow();
                    outcome.repaint = true;
                    PointerRoute::Blocked
                } else {
                    PointerRoute::Pane {
                        item: bar.item(),
                        local,
                        raise_floating: None,
                    }
                }
            } else {
                let frame = dock.presented.as_ref()?;
                let input = if button == PointerButton::Middle {
                    &mut dock.middle_input
                } else {
                    &mut dock.input
                };
                match input.pointer_down(
                    &mut dock.dock,
                    &mut dock.chrome,
                    &frame.surface,
                    pos,
                    sample,
                    clearance,
                    frame.surface.pane_metrics(),
                ) {
                    Ok((route, out)) => {
                        outcome = out;
                        if route == PointerRoute::Dock && input.owns_press(sample) {
                            if button == PointerButton::Primary {
                                dock.dock_presses.insert(contact);
                            } else if button == PointerButton::Middle {
                                dock.middle_press = Some(contact);
                            }
                        }
                        route
                    }
                    Err(error) => {
                        self.app.on_error(id, &error.to_string());
                        PointerRoute::Blocked
                    }
                }
            }
        } else if clearance != PointerClearance::Unobstructed {
            PointerRoute::Blocked
        } else {
            let frame = dock.presented.as_ref()?;
            match position.and_then(|pos| frame.surface.hit_test(pos)) {
                Some(SurfaceHit::Pane {
                    placement,
                    local,
                    background_floating,
                }) => PointerRoute::Pane {
                    item: placement.item(),
                    local,
                    raise_floating: background_floating,
                },
                Some(SurfaceHit::PopupBackdrop) | None => PointerRoute::Blocked,
                Some(_) => PointerRoute::Dock,
            }
        };

        if previous_popup != dock.chrome.open_popup_node() {
            dock.popup_highlight = None;
            dock.reveal_popup_highlight = false;
        }
        if matches!(route, PointerRoute::Pane { item, .. } if !dock.is_primary_item(item)) {
            route = PointerRoute::Blocked;
        }
        if chrome_blocked {
            route = match route {
                PointerRoute::Pane { item, .. }
                    if !scope.blocks(Some(dock.surface(item)))
                        || matches!(
                            phase,
                            Mouse::Pinch(.., ScrollPhase::Ended | ScrollPhase::Cancelled)
                                | Mouse::Rotate(.., ScrollPhase::Ended | ScrollPhase::Cancelled)
                        ) =>
                {
                    route
                }
                _ => PointerRoute::Blocked,
            };
        }

        if source == PointerId::Mouse
            && matches!(phase, Mouse::Move(_) | Mouse::Down(_) | Mouse::Up(_))
        {
            let frame = dock.presented.as_ref()?;
            let hit = position
                .filter(|_| overlay.is_none())
                .and_then(|pos| frame.surface.hit_test(pos));
            let popup_hover = match hit {
                Some(SurfaceHit::PopupClose { key, .. })
                    if !chrome_blocked && route == PointerRoute::Dock =>
                {
                    frame
                        .surface
                        .popup_id()
                        .filter(|&id| dock.chrome.popup_id() == Some(id))
                        .map(|id| (id, key))
                }
                _ => None,
            };
            let button = match phase {
                Mouse::Down(PointerButton::Primary) => Some(true),
                Mouse::Up(PointerButton::Primary) => Some(false),
                _ => None,
            };
            outcome.repaint |= dock.titles.update_popup_close(popup_hover, button);
            let splitter = match hit {
                Some(SurfaceHit::Splitter { id, .. })
                    if route == PointerRoute::Dock
                        && !chrome_blocked
                        && clearance == PointerClearance::Unobstructed =>
                {
                    Some(id)
                }
                _ => None,
            };
            let hover = match hit {
                Some(SurfaceHit::TabStrip { tabs_node, hit, .. })
                    if route == PointerRoute::Dock
                        || !chrome_blocked
                            && clearance == PointerClearance::Unobstructed
                            && matches!(phase, Mouse::Down(PointerButton::Primary))
                            && matches!(
                                hit,
                                TabStripHit::ScrollBackward | TabStripHit::ScrollForward
                            ) =>
                {
                    Some((tabs_node, hit))
                }
                _ => None,
            };
            let can_show = matches!(phase, Mouse::Move(_))
                && !dock_press
                && dock.titles.pressed.is_none()
                && !dock.has_active_manipulation()
                && !dock.chrome.has_open_popup()
                && !chrome_blocked;
            outcome.repaint |= dock.titles.update_hover(hover, splitter, now, can_show);
            if matches!(phase, Mouse::Down(_) | Mouse::Up(_)) {
                dock.titles.pressed = if matches!(phase, Mouse::Down(_)) {
                    hover
                } else {
                    None
                };
                dock.titles.focus = None;
                outcome.repaint = true;
            }
            let cursor = match route {
                PointerRoute::Dock if dock_press && !ending => window.dock_cursor,
                PointerRoute::Dock
                    if clearance == PointerClearance::Unobstructed
                        && frame.surface.matches_geometry(&dock.dock) =>
                {
                    Some(
                        position
                            .and_then(|pos| frame.surface.cursor_at(pos))
                            .unwrap_or(CursorIcon::Default),
                    )
                }
                _ => None,
            };
            window.set_dock_cursor(cursor);
        }

        if let Mouse::Up(button) = phase {
            dock.release_pane_capture(contact, Some(button));
        }
        if ending {
            dock.physical_presses.remove(&contact);
            if source != PointerId::Mouse {
                dock.hovered.remove(&contact);
            }
        }
        let target = match route {
            PointerRoute::Pane { item, .. } => Some(item),
            _ => None,
        };
        let previous = (source == PointerId::Mouse)
            .then(|| dock.hovered.remove(&contact))
            .flatten()
            .filter(|&previous| Some(previous) != target)
            .map(|item| dock.surface(item));
        if let Some(surface) = previous {
            self.leave_pointer_surface(event_loop, id, surface, contact);
        }
        match route {
            PointerRoute::Pane { item, local, .. } => {
                let dock = self.session.dock.as_ref()?;
                if !dock.is_primary_item(item) {
                    return None;
                }
                let surface = dock.surface(item);
                if matches!(phase, Mouse::Down(_))
                    && self.session.modal_blocks_target(id, Some(surface))
                {
                    return None;
                }
                let dock = self.session.dock.as_mut()?;
                let outside_release = source == PointerId::Mouse
                    && matches!(phase, Mouse::Up(_))
                    && position.is_none();
                if !outside_release
                    && (source == PointerId::Mouse || !matches!(phase, Mouse::Up(_)))
                {
                    dock.hovered.insert(contact, item);
                }
                if !outside_release {
                    let pressed = match phase {
                        Mouse::Down(button) => Some(button),
                        _ => None,
                    };
                    dock.update_pane_capture(contact, item, local, pressed);
                }
                self.apply_dock_outcome(event_loop, outcome);
                if matches!(phase, Mouse::Down(_)) {
                    let previous = self.session.active_document_context();
                    self.change_dock_focus(event_loop, Some(surface));
                    self.publish_document_change(previous);
                }
                Some((
                    surface,
                    phase.at(source, if outside_release { point } else { local }),
                ))
            }
            PointerRoute::Dock => {
                self.apply_dock_outcome(event_loop, outcome);
                None
            }
            PointerRoute::Blocked => {
                if outcome.repaint {
                    self.request_dock_redraw();
                }
                None
            }
        }
    }
}
