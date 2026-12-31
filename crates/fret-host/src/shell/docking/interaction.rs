//! Pointer capture, overflow dismissal and splitter actions.

use super::*;
use fret_core::PointerButton;
use std::collections::hash_map::Entry;

pub(in crate::session) struct DockPaneCapture {
    pub(in crate::session) pane: PaneCapture,
    primary: bool,
    middle: bool,
}

impl DockPaneCapture {
    fn new(pane: PaneCapture, button: PointerButton) -> Self {
        Self {
            pane,
            primary: button == PointerButton::Primary,
            middle: button == PointerButton::Middle,
        }
    }

    pub(in crate::session) fn owns(&self, button: PointerButton) -> bool {
        match button {
            PointerButton::Primary => self.primary,
            PointerButton::Middle => self.middle,
            _ => false,
        }
    }

    fn set_pressed(&mut self, button: PointerButton, pressed: bool) {
        match button {
            PointerButton::Primary => self.primary = pressed,
            PointerButton::Middle => self.middle = pressed,
            _ => {}
        }
    }
}

impl DockContainer {
    pub(in crate::session) fn dismiss_overflow(&mut self) {
        self.chrome.close_popup();
        self.popup_highlight = None;
        self.reveal_popup_highlight = false;
        self.titles.popup_hover = None;
        self.titles.popup_pressed = None;
        self.titles.popup_id = None;
        self.titles.popup = None;
        self.titles.highlight = None;
        // Keyboard preview never moved the pane focus or the active selection.
        if matches!(
            self.titles.focus,
            Some((
                _,
                fret_dockspace::dockspace_chrome::TabStripHit::OverflowMenu
            ))
        ) {
            self.titles.focus = None;
        }
    }

    pub(in crate::session) fn has_active_manipulation(&self) -> bool {
        self.input.has_active_gesture(&self.dock)
    }

    pub(in crate::session) fn forget_middle_press(&mut self, contact: DockContact) -> bool {
        self.middle_input
            .pointer_leave_for(DOCK_SURFACE, contact.0, contact.1);
        self.middle_press
            .take_if(|owner| *owner == contact)
            .is_some()
    }

    pub(in crate::session) fn has_pointer_capture(&self, contact: DockContact) -> bool {
        self.captures.contains_key(&contact)
            || self.dock_presses.contains(&contact)
            || self.middle_press == Some(contact)
    }

    pub(in crate::session) fn dispatch_splitter(
        &mut self,
        id: dockspace::SplitterId,
        request: &accesskit::ActionRequest,
        text: &mut TextLayoutCache,
    ) -> Result<bool, dockspace::DockError> {
        use accesskit::{Action, ActionData};
        use dockspace::{Axis, SplitterAdjustment};
        use fret_core::{KeyCode, NavDirection, SeatId};

        let Some(frame) = &self.presented else {
            return Ok(false);
        };
        let surface = frame.surface.dock.clone();
        let layout = surface.layout();
        let Some(split) = layout
            .all_splitters()
            .find(|s| s.id == id && s.operable)
            .copied()
        else {
            return Ok(false);
        };
        if !surface.matches_geometry(&self.dock)
            || !self.dock.policy().allow_resizing
            || self.chrome.has_open_popup()
            || self.middle_press.is_some()
            || self.dock.has_active_gesture() && self.input.focused_splitter().is_none()
        {
            return Ok(false);
        }
        let metrics = surface.pane_metrics();
        let Some(range) = surface.splitter_range(id) else {
            return Ok(false);
        };
        let seat = SeatId::PRIMARY;
        let scale = frame.mapping.scale();
        let key = match (request.action, &request.data) {
            (Action::Focus, None) => {
                return self
                    .input
                    .focus_splitter(&mut self.dock, &surface, seat, id);
            }
            (Action::Increment | Action::Decrement, None) => {
                let increment = request.action == Action::Increment;
                let direction = match split.axis {
                    Axis::Horizontal if increment != (layout.direction == LayoutDirection::Rtl) => {
                        NavDirection::Right
                    }
                    Axis::Horizontal => NavDirection::Left,
                    Axis::Vertical if increment => NavDirection::Down,
                    Axis::Vertical => NavDirection::Up,
                };
                Some(KeyCode::Arrow(direction))
            }
            (Action::SetValue, Some(ActionData::NumericValue(value))) if value.is_finite() => None,
            _ => return Ok(false),
        };
        if !self
            .input
            .focus_splitter(&mut self.dock, &surface, seat, id)?
        {
            return Ok(false);
        }
        if let Some(key) = key {
            if self
                .input
                .handle_key(&mut self.dock, &mut self.chrome, &surface, seat, &key)?
                .is_none()
            {
                return Ok(false);
            }
            self.input.handle_key(
                &mut self.dock,
                &mut self.chrome,
                &surface,
                seat,
                &KeyCode::Enter,
            )?;
        } else if let Some(ActionData::NumericValue(value)) = &request.data {
            self.input.blur_splitter(&mut self.dock);
            // AccessKit reports the logical share of this pair. Delta takes
            // logical points, including for a physically reversed RTL pair.
            let extent = split.before_bounds.axis_extent(split.axis)
                + split.after_bounds.axis_extent(split.axis);
            let delta = (value.clamp(range.min, range.max) - range.current) * extent;
            self.dock.adjust_splitter(
                layout.surface,
                id,
                SplitterAdjustment::Delta(delta),
                layout.bounds,
                layout.direction,
                metrics,
            )?;
        }
        // Restart with the adjusted origin so the next arrow cannot jump
        // back to the old presentation or accumulate clamped overshoot.
        let style = self.titles.metrics.style();
        let mut measurer =
            fret_dockspace::TabLabelMeasurer::new(text, &mut self.titles, style, scale);
        let updated = self.chrome.solve_panes(
            &self.dock,
            layout.surface,
            layout.bounds,
            layout.direction,
            metrics.clone(),
            &mut measurer,
        )?;
        self.input
            .focus_splitter(&mut self.dock, &updated, seat, id)
    }

    pub(in crate::session) fn update_pane_capture(
        &mut self,
        contact: DockContact,
        item: ItemId,
        local: [f32; 2],
        pressed: Option<PointerButton>,
    ) {
        let placement = || self.presented.as_ref()?.surface.placement(item);
        match self.captures.entry(contact) {
            Entry::Occupied(mut entry) => {
                let capture = entry.get_mut();
                if let Some(placement) = placement() {
                    capture.pane.placement = placement;
                }
                capture.pane.local = local;
                if let Some(button) = pressed {
                    capture.set_pressed(button, true);
                }
            }
            Entry::Vacant(entry) => {
                if let Some(button @ (PointerButton::Primary | PointerButton::Middle)) = pressed
                    && let Some(placement) = placement()
                {
                    entry.insert(DockPaneCapture::new(
                        PaneCapture { placement, local },
                        button,
                    ));
                }
            }
        }
    }

    pub(in crate::session) fn release_pane_capture(
        &mut self,
        contact: DockContact,
        button: Option<PointerButton>,
    ) -> Option<PaneCapture> {
        if let Some(button) = button {
            let capture = self.captures.get_mut(&contact)?;
            if !capture.owns(button) {
                return None;
            }
            let pane = capture.pane;
            capture.set_pressed(button, false);
            if !capture.primary && !capture.middle {
                self.captures.remove(&contact);
            }
            Some(pane)
        } else {
            self.captures.remove(&contact).map(|capture| capture.pane)
        }
    }

    pub(in crate::session) fn mouse_pane_hit(
        &self,
        point: [f32; 2],
    ) -> Option<(SurfaceId, [f32; 2])> {
        let frame = self.presented.as_ref()?;
        if !frame.mapping.contains_logical_point(point) {
            return None;
        }
        let position = LogicalPoint::new(f64::from(point[0]), f64::from(point[1])).ok()?;
        let (pane, local) = frame.surface.pane_hit(position)?;
        self.is_primary_item(pane.item)
            .then(|| (self.surface(pane.item), local))
    }
}
