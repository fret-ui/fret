use fret_a11y::accesskit::Action;
use fret_core::{KeyCode, NavDirection};

use super::{
    activate, activate_focused, choose_item, focus, key, navigate, pointer, press, release,
};
use crate::matrix::{MatrixSession, Modality, StepError};

/// Drives a select popup or an inline listbox with the same option selection operations.
#[derive(Clone, Copy, Debug)]
pub struct CollectionDriver<'a> {
    /// Endpoint of the selectable list.
    pub list: &'a str,
    /// Popup opener, absent for an inline list.
    pub trigger: Option<&'a str>,
}

impl CollectionDriver<'_> {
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
    /// Endpoint that moves to the previous slide.
    pub previous: &'a str,
    /// Endpoint that moves to the next slide.
    pub next: &'a str,
}

impl CarouselDriver<'_> {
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
