use std::collections::HashMap;

use fret_base::PartId;
use fret_core::{
    InputDeviceId, InputEvent, InputResponse, KeyCode, NodeId, OccupantId, PointerButton,
    PointerId, SeatId, UiTree, semantics::SemanticActionRequest,
};
use fret_data::{
    DataStore,
    patch::{MountDelta, MountedBlueprint},
};
use fret_datetime::{
    CalendarKeyAction, CalendarLocaleLabels, CalendarOptions, CalendarState, CalendarView, Date,
    DateFieldState, DateFormatSpec, DatePickerState, DateTimePickerState, Time, TimePickerOptions,
    TimePickerState,
    mount::{
        DateTimeMount, publish_calendar, publish_date_field, publish_date_picker,
        publish_date_time_picker, publish_time_picker,
    },
};
use fret_host::session::HostedSurface;

use super::Result;

pub(super) struct Schedule {
    calendar: CalendarState,
    date: DatePickerState,
    field: DateFieldState,
    time: TimePickerState,
    composite: DateTimePickerState,
    labels: CalendarLocaleLabels,
}

impl Schedule {
    pub(super) fn new() -> Result<Self> {
        let day = Date::new(2026, 2, 14)?;
        let time = Time::new(9, 30, 0, 0)?;
        let times = TimePickerOptions {
            min_time: Some(Time::new(9, 0, 0, 0)?),
            max_time: Some(Time::new(17, 0, 0, 0)?),
            slot_interval_minutes: std::num::NonZeroU16::new(30),
            ..Default::default()
        };
        Ok(Self {
            calendar: CalendarState::new(day, CalendarOptions::default()),
            date: DatePickerState::new(
                CalendarState::new(day, CalendarOptions::default()),
                DateFormatSpec::ISO,
            ),
            field: DateFieldState::new(Some(day), day, Default::default())?,
            time: TimePickerState::new(time, times.clone())?,
            composite: DateTimePickerState::new(
                day.to_datetime(time),
                Default::default(),
                Default::default(),
                times,
            )?,
            labels: CalendarLocaleLabels::default(),
        })
    }

    pub(super) fn publish(&self, store: &mut DataStore) {
        let calendar = store.path("datetime.story.calendar");
        let popup = store.path("datetime.story.popup");
        let date = store.path("datetime.story.date");
        let field = store.path("datetime.story.field");
        let time = store.path("datetime.story.time");
        let composite = store.path("datetime.story.composite");
        publish_calendar(store, calendar, &self.calendar, &self.labels);
        publish_calendar(store, popup, self.date.calendar(), &self.labels);
        publish_date_picker(store, date, &self.date);
        publish_date_field(store, field, &self.field);
        publish_time_picker(store, time, &self.time);
        publish_date_time_picker(store, composite, &self.composite, &self.labels);
    }
}

pub(super) struct ScheduleMount {
    state: Schedule,
    calendar: DateTimeMount,
    popup: DateTimeMount,
    date: DateTimeMount,
    field: DateTimeMount,
    time: DateTimeMount,
    composite: DateTimeMount,
    focus: [bool; 4],
    editor_revision: Option<fret_core::text::DocRevision>,
    presses: HashMap<(InputDeviceId, PointerId), (SeatId, OccupantId)>,
}

impl ScheduleMount {
    pub(super) fn new(tree: &mut UiTree, mount: &MountedBlueprint) -> Result<Self> {
        let mut bind = |tag, standalone| {
            let node = mount
                .live_nodes()
                .find(|&node| {
                    mount.tag(node) == Some(tag)
                        && (tree.key(node) == Some("visit_calendar")) == standalone
                })
                .ok_or_else(|| format!("Schedule is missing its {tag} control"))?;
            DateTimeMount::bind(tree, mount, node)
                .ok_or_else(|| format!("Schedule could not bind {tag}"))
        };
        Ok(Self {
            state: Schedule::new()?,
            calendar: bind("calendar", true)?,
            popup: bind("calendar", false)?,
            date: bind("date_picker", false)?,
            field: bind("date_field", false)?,
            time: bind("time_picker", false)?,
            composite: bind("date_time_picker", false)?,
            focus: [false; 4],
            editor_revision: None,
            presses: HashMap::new(),
        })
    }

    pub(super) fn sync(&mut self, tree: &mut UiTree, mount: &MountedBlueprint, delta: &MountDelta) {
        for control in [
            &mut self.calendar,
            &mut self.popup,
            &mut self.date,
            &mut self.field,
            &mut self.time,
            &mut self.composite,
        ] {
            control.sync(tree, mount, delta);
        }
    }

    pub(super) fn project(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &MountedBlueprint,
    ) {
        let state = &self.state;
        self.calendar
            .project_calendar(tree, store, mount, &state.calendar, &state.labels);
        self.popup
            .project_calendar(tree, store, mount, state.date.calendar(), &state.labels);
        // Host publication precedes on_actions. Let input() read a new editor
        // revision before projecting the previous controller draft over it.
        let editor = self.date.parts().part(PartId("input"));
        let revision = |tree: &UiTree| {
            editor
                .and_then(|node| tree.text_edit(node))
                .map(|edit| edit.doc_revision())
        };
        let pending = self.editor_revision.is_some()
            && self.editor_revision != revision(tree)
            && tree.focused_seats().any(|(_, node)| Some(node) == editor)
            && self.date.editor_text(tree) != Some(state.date.draft());
        if !pending {
            self.date.project_date_picker(tree, &state.date);
            self.editor_revision = revision(tree);
        }
        self.field.project_date_field(tree, &state.field);
        self.time.project_time_picker(tree, &state.time);
        self.composite.project_date_time_picker(
            tree,
            store,
            mount,
            &state.composite,
            &state.labels,
        );
    }

    fn activate(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        node: NodeId,
        keyboard: bool,
        seat: SeatId,
    ) -> bool {
        if let Some(target) = self
            .calendar
            .calendar_target_for_seat(&ui.tree, &ui.store, mount, node, seat)
        {
            target.activate(&mut self.state.calendar);
        } else if let Some(target) = self
            .popup
            .calendar_target_for_seat(&ui.tree, &ui.store, mount, node, seat)
        {
            target.activate_picker(&mut self.state.date);
        } else if let Some(target) = self
            .composite
            .calendar_target_for_seat(&ui.tree, &ui.store, mount, node, seat)
        {
            target.activate_date_time(&mut self.state.composite);
        } else if self
            .date
            .parts()
            .part(PartId("trigger"))
            .is_some_and(|trigger| self.date.part_for_hit(&ui.tree, node) == Some(trigger))
        {
            if self.state.date.is_open() {
                self.state.date.close_popup();
            } else {
                self.state.date.open_calendar();
            }
        } else if keyboard {
            return false;
        } else if let Some(segment) = self.field.date_segment(&ui.tree, node) {
            self.state.field.set_active_segment(segment);
        } else if let Some(segment) = self.time.time_segment(&ui.tree, node) {
            self.state.time.set_active_segment(segment);
        } else if let Some(segment) = self.composite.date_segment(&ui.tree, node) {
            self.state.composite.set_active_date_segment(segment);
        } else if let Some(segment) = self.composite.time_segment(&ui.tree, node) {
            self.state.composite.set_active_time_segment(segment);
        } else {
            return false;
        }
        true
    }

    pub(super) fn input(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        event: &InputEvent,
        response: &mut InputResponse,
    ) {
        if response.suppressed {
            return;
        }
        let seat = response.seat;
        let pointer = |id| (response.pointer_device, id);
        let focused = ui.tree.focused_for_seat(seat);
        let editor = self.date.parts().part(PartId("input"));
        let editor_focused = focused.is_some() && focused == editor;
        let picker_focused = |node| {
            self.date.parts().owns(&ui.tree, node) || self.popup.parts().owns(&ui.tree, node)
        };
        let mut changed = false;
        if editor_focused && !self.focus[0] {
            self.state.date.focus();
            changed = true;
        }
        if editor_focused
            && !response.ime_owned
            && let Some(text) = self.date.editor_text(&ui.tree)
            && text != self.state.date.draft()
        {
            changed |= self.state.date.input(text).handled;
        }
        let next = if matches!(event, InputEvent::WindowFocus(false)) {
            [false; 4]
        } else {
            [
                focused.is_some_and(picker_focused),
                focused.is_some_and(|node| self.field.parts().owns(&ui.tree, node)),
                focused.is_some_and(|node| self.time.parts().owns(&ui.tree, node)),
                focused.is_some_and(|node| self.composite.parts().owns(&ui.tree, node)),
            ]
        };
        for (control, (was, is)) in self.focus.into_iter().zip(next).enumerate() {
            if was && !is {
                changed |= match control {
                    0 => self.state.date.blur().handled,
                    1 => self.state.field.blur().handled,
                    2 => self.state.time.blur().handled,
                    _ => self.state.composite.blur().handled,
                };
            }
        }
        self.focus = next;

        let handled = match event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } => {
                self.presses.remove(&pointer(*id));
                if let Some(node) = response
                    .target
                    .filter(|&node| ui.tree.hit_test(ui.root, *point) == Some(node))
                    && let Some(occupant) = ui.tree.occupant_id(node)
                {
                    self.presses.insert(pointer(*id), (seat, occupant));
                }
                false
            }
            InputEvent::PointerMove { id, point, .. } => {
                let hit = ui
                    .tree
                    .hit_test(ui.root, *point)
                    .and_then(|node| ui.tree.occupant_id(node));
                if self
                    .presses
                    .get(&pointer(*id))
                    .is_some_and(|&(_, owner)| Some(owner) != hit)
                {
                    self.presses.remove(&pointer(*id));
                }
                false
            }
            InputEvent::PointerCancel { id } | InputEvent::PointerLeave { id } => {
                self.presses.remove(&pointer(*id));
                false
            }
            InputEvent::WindowFocus(false) => {
                self.presses.clear();
                false
            }
            InputEvent::PointerUp {
                id,
                point,
                button: PointerButton::Primary,
            } => {
                let owner = self.presses.remove(&pointer(*id));
                ui.tree.hit_test(ui.root, *point).is_some_and(|node| {
                    ui.tree
                        .occupant_id(node)
                        .is_some_and(|hit| owner == Some((seat, hit)))
                        && self.activate(ui, mount, node, false, seat)
                })
            }
            InputEvent::KeyDown { stroke, repeat } if !response.ime_owned => {
                focused.is_some_and(|node| {
                    let rtl = ui.tree.resolved_layout_direction(node).is_rtl();
                    if let Some(handled) = self.calendar_key(ui, mount, node, stroke, rtl, seat) {
                        handled
                    } else if editor_focused {
                        self.state
                            .date
                            .handle_key(&stroke.key, stroke.modifiers)
                            .handled
                    } else if !repeat
                        && !stroke.modifiers.shortcut()
                        && matches!(stroke.key, KeyCode::Enter | KeyCode::Space)
                        && self.activate(ui, mount, node, true, seat)
                    {
                        true
                    } else {
                        self.segment_key(ui, node, stroke, rtl, seat)
                    }
                })
            }
            _ => false,
        };
        response.consumed |= handled;
        if handled || changed {
            self.state.publish(&mut ui.store);
            ui.tree.request_anim_frame(ui.root);
        }
    }

    fn calendar_key(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        node: NodeId,
        stroke: &fret_core::KeyStroke,
        rtl: bool,
        seat: SeatId,
    ) -> Option<bool> {
        let target_grid = |control: &DateTimeMount, view: CalendarView| {
            let grid = control.parts().part(PartId("grid"))?;
            if grid == node {
                return control
                    .calendar_key_allowed_for_seat(&ui.tree, seat, view, &stroke.key)
                    .then_some(grid);
            }
            if stroke.key != KeyCode::Escape || view == CalendarView::Day {
                return None;
            }
            let root = control.parts().root();
            let standalone = mount.tag(root) == Some("calendar");
            // The composite also owns editable segments outside its calendar.
            std::iter::successors(Some(node), |&child| ui.tree.parent(child))
                .any(|part| {
                    if standalone {
                        part == root
                    } else {
                        part == grid
                            || control
                                .calendar_target_for_seat(&ui.tree, &ui.store, mount, part, seat)
                                .is_some()
                    }
                })
                .then_some(grid)
        };
        let calendar = if let Some(grid) = target_grid(&self.calendar, self.state.calendar.view()) {
            let action = self
                .state
                .calendar
                .handle_key(&stroke.key, stroke.modifiers, rtl);
            Some((
                grid,
                !matches!(
                    action,
                    CalendarKeyAction::Ignored | CalendarKeyAction::Unchanged
                ),
            ))
        } else if let Some(grid) = target_grid(&self.popup, self.state.date.calendar().view()) {
            Some((
                grid,
                self.state
                    .date
                    .handle_calendar_key(&stroke.key, stroke.modifiers, rtl)
                    .handled,
            ))
        } else {
            target_grid(&self.composite, self.state.composite.calendar().view()).map(|grid| {
                (
                    grid,
                    self.state
                        .composite
                        .handle_calendar_key(&stroke.key, stroke.modifiers, rtl)
                        .handled,
                )
            })
        };
        let (grid, handled) = calendar?;
        if handled && node != grid {
            let _ = ui.tree.navigate_focus_for_seat(ui.root, seat, grid);
        }
        Some(handled)
    }

    fn segment_key(
        &mut self,
        ui: &mut HostedSurface,
        node: NodeId,
        stroke: &fret_core::KeyStroke,
        rtl: bool,
        seat: SeatId,
    ) -> bool {
        let next = if self
            .field
            .date_field_key_for_seat(&mut ui.tree, &mut self.state.field, node, stroke, rtl, seat)
            .handled
        {
            self.field
                .date_segment_node(self.state.field.active_segment())
        } else if self
            .time
            .time_picker_key_for_seat(&mut ui.tree, &mut self.state.time, node, stroke, rtl, seat)
            .handled
        {
            self.time
                .time_segment_node(self.state.time.active_segment())
        } else if self
            .composite
            .date_time_picker_key_for_seat(
                &mut ui.tree,
                &mut self.state.composite,
                node,
                stroke,
                rtl,
                seat,
            )
            .handled
        {
            if self.composite.date_segment(&ui.tree, node).is_some() {
                self.composite
                    .date_segment_node(self.state.composite.date_field().active_segment())
            } else {
                self.composite
                    .time_segment_node(self.state.composite.time_picker().active_segment())
            }
        } else {
            return false;
        };
        if let Some(next) = next.filter(|&next| next != node) {
            let _ = ui.tree.navigate_focus_for_seat(ui.root, seat, next);
        }
        true
    }

    pub(super) fn semantic(
        &mut self,
        ui: &mut HostedSurface,
        mount: &MountedBlueprint,
        request: SemanticActionRequest,
    ) -> bool {
        let handled = if let Some(target) = self
            .calendar
            .calendar_action(&ui.tree, &ui.store, mount, request)
        {
            target.activate(&mut self.state.calendar);
            true
        } else if let Some(target) = self
            .popup
            .calendar_action(&ui.tree, &ui.store, mount, request)
        {
            target.activate_picker(&mut self.state.date).handled
        } else {
            self.date
                .date_picker_action(&ui.tree, &mut self.state.date, request)
                .handled
                || self
                    .field
                    .date_field_action(&ui.tree, &mut self.state.field, request)
                    .handled
                || self
                    .time
                    .time_picker_action(&ui.tree, &mut self.state.time, request)
                    .handled
                || self
                    .composite
                    .date_time_picker_action(
                        &ui.tree,
                        &ui.store,
                        mount,
                        &mut self.state.composite,
                        request,
                    )
                    .handled
        };
        if handled {
            self.state.publish(&mut ui.store);
            ui.tree.request_anim_frame(ui.root);
        }
        handled
    }

    pub(super) fn action(&mut self, store: &mut DataStore, name: &str, value: &str) -> bool {
        match name {
            "datetime.story.dismiss_date" => {
                self.state.date.revert();
            }
            "datetime.story.choose_time" => {
                if let Ok(time) = value.parse() {
                    self.state.time.select_slot(time);
                }
            }
            _ => return false,
        }
        self.state.publish(store);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        HeadlessGallery, StoryCatalog, SurfaceId, UiSurface, click_node, dispatch_gallery_event,
        gallery_key, mount_stories, mount_story, step_headless,
    };
    use super::*;

    const SCREEN: UiSurface = UiSurface::Offscreen {
        width: 768.0,
        height: 320.0,
        scale_factor: 1.0,
    };

    fn schedule() -> Result<(HeadlessGallery, SurfaceId, Box<HostedSurface>)> {
        let (mut gallery, mut showcases) = HeadlessGallery::new()?;
        let catalog = StoryCatalog::discover()?;
        let stories = catalog
            .iter()
            .enumerate()
            .filter(|(_, story)| story.header.id == "app.datetime");
        let (id, mut ui) = mount_stories(
            &mut gallery.app,
            &mut showcases,
            &catalog,
            stories,
            mount_story,
        )?
        .pop()
        .ok_or("missing datetime story")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        Ok((gallery, id, ui))
    }

    #[test]
    fn trigger_toggle_preserves_the_editor_transaction_and_fits_a_short_viewport() -> Result<()> {
        let (mut gallery, id, mut ui) = schedule()?;
        let picker = &gallery.app.date_times[&id].date;
        let [input, trigger, dialog] =
            ["input", "trigger", "dialog"].map(|key| picker.parts().part(PartId(key)).unwrap());
        assert!(ui.tree.set_focus_in(ui.root, input));
        let draft = "2026-03-";
        let event = InputEvent::TextCommit(draft.into());
        assert!(
            dispatch_gallery_event(&mut gallery, id, &mut ui, event)
                .0
                .consumed
        );
        let tx = gallery.app.date_times[&id]
            .state
            .date
            .edit_session()
            .active_tx()
            .unwrap();
        for keyboard in [true, false] {
            click_node(&mut gallery, id, &mut ui, trigger, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert!(gallery.app.date_times[&id].state.date.is_open());
            let anchor = ui.tree.visual_bounds(trigger).unwrap();
            let popup = ui.tree.visual_bounds(dialog).unwrap();
            assert!(
                popup.y >= 0.0 && popup.y + popup.height <= 320.0,
                "{anchor:?} {popup:?}"
            );
            assert!(
                popup.y >= anchor.y + anchor.height + 3.0
                    || popup.y + popup.height <= anchor.y - 3.0
            );
            let scroll = ui.tree.children(dialog)[0];
            let viewport = ui.tree.visual_bounds(scroll).unwrap();
            assert!(viewport.height > 0.0 && viewport.y > popup.y);
            assert!(
                viewport.y + viewport.height < popup.y + popup.height,
                "{viewport:?} {popup:?}"
            );
            let bottom = ui.tree.scroll_limit(scroll);
            assert!(bottom[1] > 0.0);
            if keyboard {
                assert!(ui.tree.set_scroll_offset(scroll, bottom));
                step_headless(&mut gallery, id, &mut ui, SCREEN)?;
                let grid = gallery.app.date_times[&id]
                    .popup
                    .parts()
                    .part(PartId("grid"))
                    .unwrap();
                let dates = ui.tree.visual_bounds(grid).unwrap();
                let bottom_inset = viewport.y + viewport.height - (dates.y + dates.height);
                assert!(
                    (-1.0..=3.0).contains(&bottom_inset),
                    "bottom inset {bottom_inset}: {dates:?} {viewport:?}"
                );
                assert!(ui.tree.set_focus_in(ui.root, trigger));
                assert!(
                    dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(KeyCode::Enter))
                        .0
                        .consumed
                );
            } else {
                click_node(&mut gallery, id, &mut ui, trigger, SCREEN)?;
            }
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let date = &gallery.app.date_times[&id].state.date;
            assert!(!date.is_open());
            assert_eq!(date.draft(), draft);
            assert_eq!(date.edit_session().active_tx(), Some(tx));
            assert_eq!(ui.tree.text_edit(input).unwrap().draft(), draft);
        }
        Ok(())
    }

    #[test]
    fn calendar_grid_browses_but_cannot_select_a_day_while_read_only() -> Result<()> {
        let (mut gallery, id, mut ui) = schedule()?;
        let schedule = &gallery.app.date_times[&id];
        let root = schedule.calendar.parts().root();
        let grid = schedule.calendar.parts().part(PartId("grid")).unwrap();
        let baseline = schedule.state.calendar.selection();
        ui.tree
            .set_pseudo_state(root, fret_core::PseudoState::READ_ONLY, true);
        assert!(ui.tree.set_focus_in(ui.root, grid));
        for key in [
            KeyCode::Arrow(fret_core::NavDirection::Right),
            KeyCode::Enter,
            KeyCode::Space,
            KeyCode::NumpadEnter,
        ] {
            dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(key));
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert_eq!(
                gallery.app.date_times[&id].state.calendar.selection(),
                baseline
            );
        }
        let focused = gallery.app.date_times[&id].state.calendar.focused_date();
        assert_eq!(focused, Date::new(2026, 2, 15)?);
        ui.tree
            .set_pseudo_state(root, fret_core::PseudoState::READ_ONLY, false);
        dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(KeyCode::Enter));
        assert_eq!(
            gallery.app.date_times[&id].state.calendar.selection(),
            fret_datetime::CalendarSelection::Single(focused)
        );
        Ok(())
    }

    #[test]
    fn escape_drills_down_from_calendar_navigation_and_keeps_live_focus() -> Result<()> {
        let (mut gallery, id, mut ui) = schedule()?;
        for (view, key, expected) in [
            (CalendarView::Month, "drill_up", CalendarView::Day),
            (CalendarView::Year, "previous_month", CalendarView::Month),
            (CalendarView::Month, "next_month", CalendarView::Day),
        ] {
            let schedule = gallery.app.date_times.get_mut(&id).unwrap();
            schedule.state.calendar.set_view(view);
            schedule.state.publish(&mut ui.store);
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let nav = gallery.app.date_times[&id]
                .calendar
                .parts()
                .part(PartId(key))
                .unwrap();
            assert!(ui.tree.set_focus_in(ui.root, nav));
            assert!(
                dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(KeyCode::Escape))
                    .0
                    .consumed
            );
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let schedule = &gallery.app.date_times[&id];
            assert_eq!(schedule.state.calendar.view(), expected);
            let grid = schedule.calendar.parts().part(PartId("grid")).unwrap();
            assert_eq!(ui.tree.focused(), Some(grid));
            assert!(schedule.calendar.parts().owns(&ui.tree, grid));
            let semantics = ui.tree.semantic_node(grid).unwrap();
            assert!(semantics.active_descendant.is_some());
            if expected == CalendarView::Day {
                let headers: Vec<_> = schedule
                    .calendar
                    .parts()
                    .nodes(PartId("weekday_header"))
                    .collect();
                assert_eq!(headers.len(), 1);
                let header = headers[0];
                assert!(schedule.calendar.parts().owns(&ui.tree, header));
                assert_eq!(
                    ui.tree.semantic_node(header).unwrap().role,
                    fret_core::semantics::SemanticsRole::Row
                );
                assert_eq!(semantics.size_of_set, Some(7));
            } else {
                assert_eq!(semantics.size_of_set, Some(3));
            }
        }
        Ok(())
    }
}
