use fret_core::NodeId;

use super::activate;
use crate::matrix::{MatrixSession, StepError};

/// Opens and closes an overlay using its input endpoints.
#[derive(Clone, Copy, Debug)]
pub struct OverlayDriver<'a> {
    trigger: &'a str,
    panel: &'a str,
    close: &'a str,
}

impl<'a> OverlayDriver<'a> {
    /// Creates a driver for the specified fixture endpoints.
    pub fn new(trigger: &'a str, panel: &'a str, close: &'a str) -> Self {
        Self {
            trigger,
            panel,
            close,
        }
    }

    /// Endpoint used to present the overlay.
    pub fn trigger(&self) -> &'a str {
        self.trigger
    }

    /// Endpoint identifying the floating panel.
    pub fn panel(&self) -> &'a str {
        self.panel
    }

    /// Endpoint used to dismiss the panel.
    pub fn close(&self) -> &'a str {
        self.close
    }

    /// Activates the presentation trigger.
    pub fn open(self, session: &mut MatrixSession<'_>) -> Result<(), StepError> {
        activate(session, self.trigger)
    }

    /// Activates the overlay’s close control.
    pub fn dismiss(self, session: &mut MatrixSession<'_>) -> Result<(), StepError> {
        activate(session, self.close)
    }

    /// Resolves the panel if it is currently presented.
    pub fn presented_panel(self, session: &MatrixSession<'_>) -> Result<Option<NodeId>, StepError> {
        Ok(session
            .find(self.panel)?
            .filter(|&panel| session.tester().tree.layers().contains(panel)))
    }
}
