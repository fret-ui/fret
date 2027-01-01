use super::*;

impl<A: HostApp> Driver<A> {
    fn ime_blocks_dock_key(&self, event: &InputEvent) -> bool {
        self.keyboard_surface(HostWindowId::PRIMARY)
            .is_some_and(|ui| ui.ime_owns_input(event) || ui.has_active_ime())
    }

    pub(super) fn handle_dock_popup_key_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &InputEvent,
    ) -> bool {
        if matches!(event, InputEvent::KeyDown { .. }) && self.ime_blocks_dock_key(event) {
            return false;
        }
        self.validate_presented_splitter();
        let identity =
            |stroke: &fret_core::KeyStroke| stroke.physical_key.ok_or_else(|| stroke.key.clone());
        let Some(dock) = self.session.dock.as_mut() else {
            return false;
        };
        let stroke = match event {
            InputEvent::KeyUp { stroke } => return dock.resize_keys.remove(&identity(stroke)),
            InputEvent::KeyDown { stroke, repeat } => {
                if stroke.key == fret_core::KeyCode::Escape && dock.titles.dismiss_tooltip() {
                    dock.resize_keys.insert(identity(stroke));
                    self.request_dock_redraw();
                    return true;
                }
                if *repeat {
                    if !dock.resize_keys.contains(&identity(stroke))
                        && !dock.chrome.has_open_popup()
                    {
                        return false;
                    }
                    if dock.resize_keys.contains(&identity(stroke))
                        && (dock.input.focused_splitter().is_none()
                            || !matches!(stroke.key, fret_core::KeyCode::Arrow(_)))
                    {
                        return true;
                    }
                } else {
                    dock.resize_keys.remove(&identity(stroke));
                }
                stroke
            }
            _ => return false,
        };
        if !dock.chrome.has_open_popup() {
            let Some(frame) = &dock.presented else {
                return false;
            };
            let active = self
                .session
                .windows
                .get(&HostWindowId::PRIMARY)
                .and_then(|w| w.active)
                .unwrap_or(SurfaceId::ROOT);
            if self.session.surfaces.get(&active).is_some_and(|(ui, _)| {
                ui.tree.layers().paint_order().any(|layer| {
                    matches!(
                        layer.kind,
                        fret_core::behaviors::LayerKind::Menu
                            | fret_core::behaviors::LayerKind::Modal
                    )
                })
            }) {
                return false;
            }
            let result = dock.input.handle_stroke(
                &mut dock.dock,
                &mut dock.chrome,
                &frame.surface,
                fret_core::SeatId::PRIMARY,
                stroke,
            );
            let repaint = match result {
                Ok(Some(out)) => out.repaint,
                Ok(None) if dock.input.focused_splitter().is_some() => false,
                Ok(None) => return false,
                Err(error) => {
                    dock.input.cancel(&mut dock.dock, &mut dock.chrome);
                    self.app.on_error(HostWindowId::PRIMARY, &error.to_string());
                    true
                }
            };
            dock.resize_keys.insert(identity(stroke));
            self.sync_splitter_focus();
            if repaint {
                self.request_dock_redraw();
            }
            return true;
        }
        let Some(popup) = dock
            .presented
            .as_ref()
            .and_then(|frame| frame.surface.popup())
            .filter(|popup| dock.chrome.open_popup_node() == Some(popup.tabs_node()))
        else {
            return false;
        };
        let tabs_node = popup.tabs_node();
        let rows = &popup.menu().rows;
        if rows.is_empty() {
            return false;
        }
        let current_idx = dock
            .popup_highlight
            .and_then(|key| rows.iter().position(|row| row.key == key))
            .or_else(|| rows.iter().position(|row| row.selected))
            .unwrap_or(0);
        // Navigation previews a row without changing the document or stealing pane focus.
        let index = match stroke.key {
            fret_core::KeyCode::Arrow(fret_core::NavDirection::Down) => {
                Some((current_idx + 1) % rows.len())
            }
            fret_core::KeyCode::Arrow(fret_core::NavDirection::Up) => {
                Some((current_idx + rows.len() - 1) % rows.len())
            }
            fret_core::KeyCode::Home => Some(0),
            fret_core::KeyCode::End => Some(rows.len() - 1),
            _ => None,
        };
        if let Some(index) = index {
            dock.popup_highlight = Some(rows[index].key);
            dock.reveal_popup_highlight = true;
            dock.titles.focus = Some((
                tabs_node,
                fret_dockspace::dockspace_chrome::TabStripHit::OverflowMenu,
            ));
            self.request_dock_redraw();
            return true;
        }
        match stroke.key {
            fret_core::KeyCode::Enter
            | fret_core::KeyCode::NumpadEnter
            | fret_core::KeyCode::Space => {
                let key = rows[current_idx].key;
                let _ = dock.dock.select_tab(tabs_node, key);
                if let Some(strip) = dock
                    .presented
                    .as_ref()
                    .and_then(|frame| frame.surface.strip(tabs_node))
                {
                    dock.chrome.ensure_tab_visible(tabs_node, key, strip);
                }
                dock.dismiss_overflow();
                dock.titles.focus = Some((
                    tabs_node,
                    fret_dockspace::dockspace_chrome::TabStripHit::TabBody(key),
                ));
                self.finish_dock_tab_activation(event_loop, key);
                true
            }
            fret_core::KeyCode::Escape => {
                dock.dismiss_overflow();
                self.request_dock_redraw();
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_dock_tab_cycle_key_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &InputEvent,
    ) -> bool {
        let InputEvent::KeyDown { stroke, .. } = event else {
            return false;
        };
        let mods = stroke.modifiers;
        if !mods.ctrl || mods.alt || mods.meta || self.ime_blocks_dock_key(event) {
            return false;
        }
        let step: isize = match stroke.key {
            fret_core::KeyCode::Tab => {
                if mods.shift {
                    -1
                } else {
                    1
                }
            }
            fret_core::KeyCode::PageDown if !mods.shift => 1,
            fret_core::KeyCode::PageUp if !mods.shift => -1,
            _ => return false,
        };
        let active_surface = self
            .session
            .windows
            .get(&HostWindowId::PRIMARY)
            .and_then(|window| window.active);
        let Some(dock) = self.session.dock.as_mut() else {
            return false;
        };
        let Some(frame) = dock.presented.as_ref() else {
            return false;
        };
        let active_item = active_surface.and_then(|surface| dock.bound_item(surface));
        let tabs = active_item
            .and_then(|item| {
                let target_key = dockspace::TabKey::Item(item);
                frame
                    .surface
                    .layout()
                    .all_tabs()
                    .find(|group| group.members.iter().any(|member| member.key == target_key))
            })
            .or_else(|| frame.surface.layout().all_tabs().next());
        let Some(group) = tabs else {
            return false;
        };
        if group.members.len() < 2 {
            return false;
        }
        let tabs_node = group.node;
        let current = group
            .members
            .iter()
            .position(|member| member.selected)
            .unwrap_or(0);
        let len = group.members.len() as isize;
        let next = (current as isize + step).rem_euclid(len) as usize;
        let next_key = group.members[next].key;
        if dock.dock.select_tab(tabs_node, next_key).is_err() {
            return false;
        }
        if let Some(strip) = frame.surface.strip(tabs_node) {
            dock.chrome.ensure_tab_visible(tabs_node, next_key, strip);
        }
        dock.titles.focus = Some((
            tabs_node,
            fret_dockspace::dockspace_chrome::TabStripHit::TabBody(next_key),
        ));
        self.finish_dock_tab_activation(event_loop, next_key);
        true
    }
}
