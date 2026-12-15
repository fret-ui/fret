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
    CalendarKeyAction, CalendarLocaleLabels, CalendarOptions, CalendarState, Date, DateFieldState,
    DateFormatSpec, DatePickerState, DateTimePickerState, Time, TimePickerOptions, TimePickerState,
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

    pub(super) fn project(&self, tree: &mut UiTree, store: &DataStore, mount: &MountedBlueprint) {
        let state = &self.state;
        self.calendar
            .project_calendar(tree, store, mount, &state.calendar, &state.labels);
        self.popup
            .project_calendar(tree, store, mount, state.date.calendar(), &state.labels);
        self.date.project_date_picker(tree, &state.date);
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
    ) -> bool {
        if let Some(target) = self
            .calendar
            .calendar_target(&ui.tree, &ui.store, mount, node)
        {
            target.activate(&mut self.state.calendar);
        } else if let Some(target) = self.popup.calendar_target(&ui.tree, &ui.store, mount, node) {
            target.activate_picker(&mut self.state.date);
        } else if let Some(target) = self
            .composite
            .calendar_target(&ui.tree, &ui.store, mount, node)
        {
            target.activate_date_time(&mut self.state.composite);
        } else if self
            .date
            .parts()
            .part(PartId("trigger"))
            .is_some_and(|trigger| self.date.part_for_hit(&ui.tree, node) == Some(trigger))
        {
            if self.state.date.is_open() {
                self.state.date.revert();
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
                        && self.activate(ui, mount, node, false)
                })
            }
            InputEvent::KeyDown { stroke, repeat } if !response.ime_owned => {
                focused.is_some_and(|node| {
                    let rtl = ui.tree.resolved_layout_direction(node).is_rtl();
                    if self.calendar.parts().part(PartId("grid")) == Some(node) {
                        self.state
                            .calendar
                            .handle_key(&stroke.key, stroke.modifiers, rtl)
                            != CalendarKeyAction::Unchanged
                    } else if self.popup.parts().part(PartId("grid")) == Some(node) {
                        self.state
                            .date
                            .handle_calendar_key(&stroke.key, stroke.modifiers, rtl)
                            .handled
                    } else if self.composite.parts().part(PartId("grid")) == Some(node) {
                        self.state
                            .composite
                            .handle_calendar_key(&stroke.key, stroke.modifiers, rtl)
                            .handled
                    } else if editor_focused {
                        self.state
                            .date
                            .handle_key(&stroke.key, stroke.modifiers)
                            .handled
                    } else if !repeat
                        && !stroke.modifiers.shortcut()
                        && matches!(stroke.key, KeyCode::Enter | KeyCode::Space)
                        && self.activate(ui, mount, node, true)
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
