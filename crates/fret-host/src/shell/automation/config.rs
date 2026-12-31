use std::{env, fmt, io, net::SocketAddr};

/// Hard limit on bytes in one driver message.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Maximum pending requests per driver.
pub const MAX_QUEUED_REQUESTS: usize = 64;
/// Maximum virtual milliseconds per advance.
pub const MAX_ADVANCE_MS: u64 = 60_000;
/// Maximum frames per settle command.
pub const MAX_SETTLE_STEPS: u32 = 256;
/// Maximum bytes retained for one frame.
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
/// Total byte limit for a recording.
pub const MAX_RECORDING_BYTES: usize = 64 * 1024 * 1024;
/// Maximum frames retained in the recording ring.
pub const MAX_RECORDING_FRAMES: usize = 64;

/// Failure to configure or run the local driver.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ExternalDriverError {
    /// The endpoint is malformed or nonlocal.
    #[error("invalid FRET_DRIVER endpoint (expected stdin or a local socket)")]
    InvalidEndpoint,
    /// The queue cannot accept a request.
    #[error("external driver requires at least one queued request")]
    InvalidLimits,
    /// The transport reported an I/O error.
    #[error("external driver I/O failed: {0}")]
    Io(#[from] io::Error),
}

/// Transport used to communicate with a local driver.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExternalDriverEndpoint {
    /// Read requests from standard input.
    Stdin,
    /// Listen on a loopback TCP address.
    Tcp(SocketAddr),
    /// Listen at a Unix domain socket path.
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

/// Per-driver resource budgets bounded by the protocol maxima.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExternalDriverLimits {
    /// Maximum message size in bytes.
    pub message_bytes: usize,
    /// Maximum requests waiting for the host.
    pub queued_requests: usize,
    /// Largest clock step in milliseconds.
    pub advance_ms: u64,
    /// Maximum settle iterations.
    pub settle_steps: u32,
    /// Byte budget for one captured frame.
    pub frame_bytes: usize,
    /// Byte budget for the whole recording.
    pub recording_bytes: usize,
    /// Recording capacity in frames.
    pub recording_frames: usize,
}

impl Default for ExternalDriverLimits {
    fn default() -> Self {
        Self {
            message_bytes: MAX_MESSAGE_BYTES,
            queued_requests: MAX_QUEUED_REQUESTS,
            advance_ms: MAX_ADVANCE_MS,
            settle_steps: MAX_SETTLE_STEPS,
            frame_bytes: MAX_FRAME_BYTES,
            recording_bytes: MAX_RECORDING_BYTES,
            recording_frames: MAX_RECORDING_FRAMES,
        }
    }
}

impl ExternalDriverLimits {
    /// Take the smaller budget for each field, capped at the hard limits.
    #[must_use]
    pub fn tighten(self, other: Self) -> Self {
        Self {
            message_bytes: self
                .message_bytes
                .min(other.message_bytes)
                .min(MAX_MESSAGE_BYTES),
            queued_requests: self
                .queued_requests
                .min(other.queued_requests)
                .min(MAX_QUEUED_REQUESTS),
            advance_ms: self.advance_ms.min(other.advance_ms).min(MAX_ADVANCE_MS),
            settle_steps: self
                .settle_steps
                .min(other.settle_steps)
                .min(MAX_SETTLE_STEPS),
            frame_bytes: self.frame_bytes.min(other.frame_bytes).min(MAX_FRAME_BYTES),
            recording_bytes: self
                .recording_bytes
                .min(other.recording_bytes)
                .min(MAX_RECORDING_BYTES),
            recording_frames: self
                .recording_frames
                .min(other.recording_frames)
                .min(MAX_RECORDING_FRAMES),
        }
    }
}

/// Transport endpoint and request budgets for an opt-in driver.
#[derive(Debug, Clone)]
pub struct ExternalDriverConfig {
    pub(super) endpoint: ExternalDriverEndpoint,
    pub(super) limits: ExternalDriverLimits,
}

impl ExternalDriverConfig {
    /// Read `FRET_DRIVER`, returning `None` when disabled.
    pub fn from_env() -> Result<Option<Self>, ExternalDriverError> {
        match env::var("FRET_DRIVER") {
            Ok(value) => Self::parse(Some(&value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(ExternalDriverError::InvalidEndpoint),
        }
    }

    /// Parse a local endpoint or disable the driver for absent or empty input.
    pub fn parse(value: Option<&str>) -> Result<Option<Self>, ExternalDriverError> {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        let endpoint = if value == "stdin" {
            ExternalDriverEndpoint::Stdin
        } else if let Some(addr) = value.strip_prefix("socket:tcp://") {
            if !addr.starts_with("127.0.0.1:") && !addr.starts_with("[::1]:") {
                return Err(ExternalDriverError::InvalidEndpoint);
            }
            ExternalDriverEndpoint::Tcp(
                addr.parse()
                    .map_err(|_| ExternalDriverError::InvalidEndpoint)?,
            )
        } else {
            #[cfg(unix)]
            {
                let path = value
                    .strip_prefix("socket:unix:")
                    .filter(|path| !path.is_empty() && !path.contains('\0'))
                    .ok_or(ExternalDriverError::InvalidEndpoint)?;
                ExternalDriverEndpoint::Unix(path.into())
            }
            #[cfg(not(unix))]
            {
                return Err(ExternalDriverError::InvalidEndpoint);
            }
        };
        Ok(Some(Self {
            endpoint,
            limits: ExternalDriverLimits::default(),
        }))
    }

    /// Configured transport endpoint.
    pub fn endpoint(&self) -> &ExternalDriverEndpoint {
        &self.endpoint
    }

    /// Apply tighter per-driver budgets.
    #[must_use]
    pub fn with_limits(mut self, limits: ExternalDriverLimits) -> Self {
        self.limits = self.limits.tighten(limits);
        self
    }
}

/// Bound endpoint and connection details supplied at startup.
#[derive(Clone)]
pub struct ExternalDriverReport {
    endpoint: ExternalDriverEndpoint,
    token: Option<String>,
}

impl fmt::Debug for ExternalDriverReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExternalDriverReport")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl ExternalDriverReport {
    pub(in crate::session) fn announce_socket(&self) -> Result<(), ExternalDriverError> {
        use std::io::Write;
        let endpoint = match &self.endpoint {
            ExternalDriverEndpoint::Stdin => return Ok(()),
            ExternalDriverEndpoint::Tcp(address) => format!("socket:tcp://{address}"),
            #[cfg(unix)]
            ExternalDriverEndpoint::Unix(path) => format!("socket:unix:{}", path.display()),
        };
        let message = serde_json::json!({"version":super::PROTOCOL_VERSION,"endpoint":endpoint,"token":self.token()});
        let mut output = io::stdout().lock();
        writeln!(output, "{message}")?;
        output.flush()?;
        Ok(())
    }

    pub(super) fn new(endpoint: ExternalDriverEndpoint) -> Self {
        let token = (endpoint != ExternalDriverEndpoint::Stdin)
            .then(|| uuid::Uuid::new_v4().simple().to_string());
        Self { endpoint, token }
    }

    /// Actual listening endpoint after binding.
    pub fn endpoint(&self) -> &ExternalDriverEndpoint {
        &self.endpoint
    }
    /// Connection token for authenticating socket requests, when required.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub(super) fn authenticates(&self, supplied: Option<&str>) -> bool {
        let Some(expected) = self.token() else {
            return true;
        };
        let bytes = supplied.unwrap_or_default().as_bytes();
        let mut difference = bytes.len() ^ expected.len();
        for (index, byte) in expected.bytes().enumerate() {
            let actual = bytes.get(index).copied().unwrap_or_default();
            difference |= usize::from(std::hint::black_box(actual ^ byte));
        }
        difference == 0
    }
}
