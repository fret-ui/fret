use std::{env, fmt, io, net::SocketAddr};

pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
pub const MAX_QUEUED_REQUESTS: usize = 64;
pub const MAX_ADVANCE_MS: u64 = 60_000;
pub const MAX_SETTLE_STEPS: u32 = 256;
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_RECORDING_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_RECORDING_FRAMES: usize = 64;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ExternalDriverError {
    #[error("invalid FRET_DRIVER endpoint (expected stdin or a local socket)")]
    InvalidEndpoint,
    #[error("external driver requires at least one queued request")]
    InvalidLimits,
    #[error("external driver I/O failed: {0}")]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExternalDriverEndpoint {
    Stdin,
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExternalDriverLimits {
    pub message_bytes: usize,
    pub queued_requests: usize,
    pub advance_ms: u64,
    pub settle_steps: u32,
    pub frame_bytes: usize,
    pub recording_bytes: usize,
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

#[derive(Debug, Clone)]
pub struct ExternalDriverConfig {
    pub(super) endpoint: ExternalDriverEndpoint,
    pub(super) limits: ExternalDriverLimits,
}

impl ExternalDriverConfig {
    pub fn from_env() -> Result<Option<Self>, ExternalDriverError> {
        match env::var("FRET_DRIVER") {
            Ok(value) => Self::parse(Some(&value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(ExternalDriverError::InvalidEndpoint),
        }
    }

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

    pub fn endpoint(&self) -> &ExternalDriverEndpoint {
        &self.endpoint
    }

    #[must_use]
    pub fn with_limits(mut self, limits: ExternalDriverLimits) -> Self {
        self.limits = self.limits.tighten(limits);
        self
    }
}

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

    pub fn endpoint(&self) -> &ExternalDriverEndpoint {
        &self.endpoint
    }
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

#[test]
fn tightening_is_monotonic_and_capped() {
    let limits = ExternalDriverLimits::default();
    let small = ExternalDriverLimits {
        message_bytes: 250,
        queued_requests: 3,
        advance_ms: 21,
        settle_steps: 2,
        frame_bytes: 700,
        recording_bytes: 800,
        recording_frames: 3,
    };
    let large = ExternalDriverLimits {
        message_bytes: usize::MAX,
        queued_requests: usize::MAX,
        advance_ms: u64::MAX,
        settle_steps: u32::MAX,
        frame_bytes: usize::MAX,
        recording_bytes: usize::MAX,
        recording_frames: usize::MAX,
    };
    assert_eq!(large.tighten(large), limits);
    assert_eq!(limits.tighten(small).tighten(large), small);
    assert_eq!(small.tighten(limits), small);
    let zero = ExternalDriverLimits {
        queued_requests: 0,
        ..small
    };
    assert_eq!(limits.tighten(zero).tighten(large), zero);
}
