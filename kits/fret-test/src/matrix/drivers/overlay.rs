use fret_core::NodeId;

use super::activate;
use crate::matrix::{MatrixSession, StepError};

/// Opens and closes an overlay using its input endpoints.
#[derive(Clone, Copy, Debug)]
pub struct OverlayDriver<'a> {
    /// Endpoint used to present the overlay.
    pub trigger: &'a str,
    /// Endpoint identifying the floating panel.
    pub panel: &'a str,
    /// Endpoint used to dismiss the panel.
    pub close: &'a str,
}

impl OverlayDriver<'_> {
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
