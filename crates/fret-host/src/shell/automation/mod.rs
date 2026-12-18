//! Opt-in, local NDJSON automation for native host sessions.
//! Requests use a numeric id, version 1 and a snake_case command. Socket
//! requests carry the session token on every line.

mod config;
mod dispatch;
mod observe;
mod protocol;
mod selector;
mod transport;

pub use config::*;
pub use dispatch::ExternalDriverExecutor;
pub use protocol::*;
pub use transport::ExternalDriverRuntime;

use crate::HostSession;

impl HostSession {
    pub(crate) fn configure_external_driver(
        &mut self,
        explicit: Option<ExternalDriverConfig>,
    ) -> Result<(), ExternalDriverError> {
        let environment = ExternalDriverConfig::from_env()?;
        self.external_driver = explicit.or(environment);
        Ok(())
    }

    pub fn external_driver_config(&self) -> Option<&ExternalDriverConfig> {
        self.external_driver.as_ref()
    }
}
