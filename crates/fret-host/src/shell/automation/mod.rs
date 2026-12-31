//! Opt-in, local NDJSON automation for native host sessions.
//! Requests use a numeric id, version 1 and a snake_case command. Socket
//! requests carry the session token on every line.

mod config;
mod dispatch;
mod observe;
mod offscreen;
mod protocol;
mod recording;
mod selector;
mod transport;

pub use config::*;
pub use dispatch::ExternalDriverExecutor;
pub use protocol::*;
pub use transport::ExternalDriverRuntime;

use crate::{HostSession, HostWindowId};
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

#[derive(Debug)]
pub(super) struct DriverTime {
    now: Instant,
    released: Arc<OnceLock<Instant>>,
}

impl DriverTime {
    pub(super) fn active(&self) -> bool {
        self.released.get().is_none()
    }

    pub(super) fn sample(&self, wall: Instant) -> Instant {
        match self.released.get() {
            Some(released) => self.now + wall.saturating_duration_since(*released),
            None => self.now,
        }
    }

    pub(super) fn deadline(&self, at: Instant) -> Option<Instant> {
        self.released
            .get()
            .and_then(|released| released.checked_add(at.saturating_duration_since(self.now)))
    }
}

impl HostSession {
    pub(super) fn driver_denies_input(&self, window: HostWindowId) -> bool {
        self.driver_denied_windows
            .get(&window)
            .is_some_and(|owner| owner.strong_count() != 0)
    }

    pub(crate) fn configure_external_driver(
        &mut self,
        explicit: Option<ExternalDriverConfig>,
    ) -> Result<(), ExternalDriverError> {
        let environment = ExternalDriverConfig::from_env()?;
        self.external_driver = explicit.or(environment);
        Ok(())
    }

    /// Effective external driver configuration, if enabled.
    pub fn external_driver_config(&self) -> Option<&ExternalDriverConfig> {
        self.external_driver.as_ref()
    }
}
