use crate::SurfaceId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;

mod surface_id {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        id: &Option<SurfaceId>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        id.map(|surface| surface.0).serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<SurfaceId>, D::Error> {
        Ok(Option::<u64>::deserialize(deserializer)?.map(SurfaceId))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverRequest {
    pub version: u32,
    #[serde(default)]
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(flatten)]
    pub command: DriverCommand,
}

impl Default for DriverRequest {
    fn default() -> Self {
        Self::new(DriverCommand::Hello)
    }
}

impl DriverRequest {
    pub fn new(command: DriverCommand) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id: 0,
            token: None,
            command,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum DriverCommand {
    Hello,
    Ping,
    ListSurfaces,
    Observe {
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
    },
    Query {
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        selector: String,
    },
    DispatchInput {
        capture_id: u64,
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        input: DriverInput,
    },
    PerformAction {
        capture_id: u64,
        element_token: usize,
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        action: DriverSemanticAction,
    },
    Advance {
        ms: u64,
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
    },
    Settle {
        max_steps: Option<u32>,
        step_ms: Option<u64>,
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
    },
    SetInputDenied {
        window: u64,
        denied: bool,
    },
    CaptureFrame {
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        #[serde(default)]
        format: DriverFrameFormat,
    },
    RecordStart {
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        capacity: usize,
        #[serde(default)]
        format: DriverFrameFormat,
    },
    RecordStop,
    RecordDump,
    ReadFrame {
        frame_id: u64,
        #[serde(default)]
        offset: usize,
    },
    Shutdown,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverFrameFormat {
    #[default]
    Png,
    Rgba,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverInputBlock {
    InputDenied,
    Modal,
    FocusTrap,
    Disabled,
    Capture,
    HitNone,
    Clip,
    Overlay,
    PointerFilter,
    WindowInactive,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverRoutingReceipt {
    pub blocked_by: Option<DriverInputBlock>,
    pub moved_target: bool,
    pub clipped_target: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverWorkCounts {
    pub layout_passes: u64,
    pub text_shapes: u64,
    pub atlas_uploads: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverInput {
    PointerDown {
        point: [f32; 2],
    },
    PointerUp {
        point: [f32; 2],
    },
    PointerCancel,
    PointerMove {
        point: [f32; 2],
        #[serde(default)]
        delta: [f32; 2],
    },
    Click {
        point: [f32; 2],
    },
    KeyDown {
        key: String,
        #[serde(default)]
        repeat: bool,
    },
    KeyUp {
        key: String,
    },
    Text {
        text: String,
    },
    Scroll {
        point: [f32; 2],
        delta: [f32; 2],
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverSemanticAction {
    Invoke,
    Focus,
    SetValue(DriverValue),
    Expand,
    Select,
    ScrollIntoView,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(untagged)]
pub enum DriverValue {
    Number(f64),
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverErrorCode {
    Unauthorized,
    MalformedJson,
    UnsupportedVersion,
    MessageTooLarge,
    QueueFull,
    Closed,
    InvalidSelector,
    NoMatch,
    Ambiguous,
    StaleCapture,
    ModalBlocked,
    InputDenied,
    InvalidInput,
    MissingSurface,
    ActionRejected,
    UnsupportedCommand,
    LimitExceeded,
    Projection,
    Frame,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverResponse {
    pub version: u32,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DriverErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<DriverRoutingReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<DriverWorkCounts>,
}

impl Default for DriverResponse {
    fn default() -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id: 0,
            error: None,
            result: None,
            routing: None,
            work: None,
        }
    }
}

impl DriverResponse {
    pub(super) fn failure(id: u64, error: DriverErrorCode) -> Self {
        Self {
            id,
            error: Some(error),
            ..Self::default()
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverElement {
    pub element_token: usize,
    pub parent: Option<usize>,
    pub role: String,
    pub label: Option<String>,
    pub value: Option<String>,
    pub numeric_value: Option<f64>,
    pub state: u32,
    pub flags: u16,
    pub bounds: [f32; 4],
    pub scroll_offset: [f32; 2],
    pub active_descendant: Option<usize>,
    pub key: Option<String>,
    pub test_id: Option<String>,
    pub part: Option<(String, String)>,
}
