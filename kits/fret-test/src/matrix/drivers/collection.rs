use fret_a11y::accesskit::Action;
use fret_core::{KeyCode, NavDirection};

use super::{
    activate, activate_focused, choose_item, focus, key, navigate, pointer, press, release,
};
use crate::matrix::{MatrixSession, Modality, StepError};

/// Drives a select popup or an inline listbox with the same option selection operations.
#[derive(Clone, Copy, Debug)]
pub struct CollectionDriver<'a> {
    list: &'a str,
    trigger: Option<&'a str>,
}

impl<'a> CollectionDriver<'a> {
    /// Creates a driver for the specified fixture endpoints.
    pub fn new(list: &'a str, trigger: Option<&'a str>) -> Self {
        Self { list, trigger }
    }

    /// Endpoint of the selectable list.
    pub fn list(&self) -> &'a str {
        self.list
    }

    /// Popup opener, absent for an inline list.
    pub fn trigger(&self) -> Option<&'a str> {
        self.trigger
    }

    /// Opens the popup or focuses the inline collection when needed.
    pub fn enter(self, session: &mut MatrixSession<'_>) -> Result<(), StepError> {
        if let Some(trigger) = self.trigger {
            activate(session, trigger)
        } else if matches!(session.modality(), Modality::Mouse | Modality::Touch) {
            Ok(())
        } else {
            focus(session, self.list)
        }
    }

    /// Activates an option through the session’s input route.
    pub fn choose(self, session: &mut MatrixSession<'_>, option: &str) -> Result<(), StepError> {
        choose_item(session, option)
    }
}

/// Drives horizontal or vertical tab selection across pointer, keyboard, gamepad, and AccessKit.
#[derive(Clone, Copy, Debug)]
pub struct TabsDriver;

impl TabsDriver {
    /// Moves from the current tab to the target in the requested direction.
    pub fn select(
        self,
        session: &mut MatrixSession<'_>,
        current: &str,
        target: &str,
        forward: bool,
    ) -> Result<(), StepError> {
        self.select_inner(session, current, target, forward, false)
    }

    /// Interrupts the active input sequence before completing tab selection.
    pub fn select_with_interrupt(
        self,
        session: &mut MatrixSession<'_>,
        current: &str,
        target: &str,
        forward: bool,
    ) -> Result<(), StepError> {
        self.select_inner(session, current, target, forward, true)
    }

    fn select_inner(
        self,
        session: &mut MatrixSession<'_>,
        current: &str,
        target: &str,
        forward: bool,
        interrupt: bool,
    ) -> Result<(), StepError> {
        let modality = session.modality();
        if let Some(pointer) = pointer(modality) {
            let point = press(session, target, pointer)?;
            if interrupt {
                session.interrupt()?;
            }
            return release(session, target, pointer, point);
        }
        if modality == Modality::AccessKit {
            if interrupt {
                session.interrupt()?;
            }
            let node = session.node(target)?;
            return session.accesskit_action(
                &format!("activate {target}"),
                node,
                Action::Click,
                None,
            );
        }
        focus(session, current)?;
        if interrupt {
            session.interrupt()?;
            focus(session, current)?;
        }
        let rtl = session.tester().tree.root_direction().is_rtl();
        let direction = if forward ^ rtl {
            NavDirection::Right
        } else {
            NavDirection::Left
        };
        if modality == Modality::Keyboard {
            key(session, KeyCode::Arrow(direction))
        } else {
            navigate(session, modality.seat(), direction)
        }
    }
}

/// Drives carousel previous/next controls with optional mid-gesture interruption.
#[derive(Clone, Copy, Debug)]
pub struct CarouselDriver<'a> {
    previous: &'a str,
    next: &'a str,
}

impl<'a> CarouselDriver<'a> {
    /// Creates a driver for the specified fixture endpoints.
    pub fn new(previous: &'a str, next: &'a str) -> Self {
        Self { previous, next }
    }

    /// Endpoint that moves to the previous slide.
    pub fn previous(&self) -> &'a str {
        self.previous
    }

    /// Endpoint that moves to the next slide.
    pub fn next(&self) -> &'a str {
        self.next
    }

    /// Activates the requested carousel navigation endpoint.
    pub fn step(self, session: &mut MatrixSession<'_>, endpoint: &str) -> Result<(), StepError> {
        activate(session, endpoint)
    }

    /// Injects the cell’s interruption before finishing carousel activation.
    pub fn step_with_interrupt(
        self,
        session: &mut MatrixSession<'_>,
        endpoint: &str,
    ) -> Result<(), StepError> {
        if let Some(pointer) = pointer(session.modality()) {
            let point = press(session, endpoint, pointer)?;
            session.interrupt()?;
            release(session, endpoint, pointer, point)
        } else {
            focus(session, endpoint)?;
            session.interrupt()?;
            focus(session, endpoint)?;
            activate_focused(session, endpoint)
        }
    }
}
