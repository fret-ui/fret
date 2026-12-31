use crate::SurfaceId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Wire version accepted by the external driver.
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

/// One versioned request from a driver client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverRequest {
    /// Protocol version sent by the client.
    pub version: u32,
    /// Client correlation ID echoed in the response.
    #[serde(default)]
    pub id: u64,
    /// Authentication token for socket transports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Operation and its arguments.
    #[serde(flatten)]
    pub command: DriverCommand,
}

impl Default for DriverRequest {
    fn default() -> Self {
        Self::new(DriverCommand::Hello)
    }
}

impl DriverRequest {
    /// Build a request for the current protocol with ID zero and no token.
    pub fn new(command: DriverCommand) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id: 0,
            token: None,
            command,
        }
    }
}

/// Operations supported by the external driver.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum DriverCommand {
    /// Request protocol and capability information.
    Hello,
    /// Check whether the host is responsive.
    Ping,
    /// Enumerate hosted surfaces.
    ListSurfaces,
    /// Capture the current semantic projection.
    Observe {
        /// Surface to inspect, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
    },
    /// Find an element using a selector.
    Query {
        /// Surface to search, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        /// Selector identifying the requested element.
        selector: String,
    },
    /// Route input against a captured observation.
    DispatchInput {
        /// Observation used to validate the input target.
        capture_id: u64,
        /// Input surface, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        /// Input event to route.
        input: DriverInput,
    },
    /// Perform a semantic operation on a captured element.
    PerformAction {
        /// Observation that supplied the element token.
        capture_id: u64,
        /// Element identity within that observation.
        element_token: usize,
        /// Action surface, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        /// Requested accessibility operation.
        action: DriverSemanticAction,
    },
    /// Advance virtual time and process a frame.
    Advance {
        /// Virtual time step in milliseconds.
        ms: u64,
        /// Surface to advance, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
    },
    /// Process virtual frames until idle or the step limit is reached.
    Settle {
        /// Optional upper bound on iterations.
        max_steps: Option<u32>,
        /// Optional time step per frame in milliseconds.
        step_ms: Option<u64>,
        /// Surface to settle, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
    },
    /// Change the input fence for a window.
    SetInputDenied {
        /// Native window ID or 1 for a headless session.
        window: u64,
        /// Whether to block input.
        denied: bool,
    },
    /// Render a still image of a hosted surface.
    CaptureFrame {
        /// Surface to capture, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        /// Encoding for the captured bytes.
        #[serde(default)]
        format: DriverFrameFormat,
    },
    /// Begin a bounded recording of virtual frames.
    RecordStart {
        /// Surface to record, defaulting to the active surface.
        #[serde(default, with = "surface_id")]
        surface: Option<SurfaceId>,
        /// Requested ring capacity in frames.
        capacity: usize,
        /// Encoding of each recorded frame.
        #[serde(default)]
        format: DriverFrameFormat,
    },
    /// Stop appending frames while retaining the recording.
    RecordStop,
    /// List recorded frame metadata in chronological order.
    RecordDump,
    /// Read a chunk of retained frame bytes.
    ReadFrame {
        /// Identifier returned by capture or recording metadata.
        frame_id: u64,
        /// Byte offset from the beginning of the encoded frame.
        #[serde(default)]
        offset: usize,
    },
    /// Request driver shutdown.
    Shutdown,
}

/// Frame encoding used for captures and recordings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverFrameFormat {
    /// PNG image bytes.
    #[default]
    Png,
    /// Tightly packed straight-alpha sRGB pixels.
    Rgba,
}

/// Reason an input route could not reach its intended target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverInputBlock {
    /// A window input fence is active.
    InputDenied,
    /// A modal surface blocks the target.
    Modal,
    /// The target is outside the active focus scope.
    FocusTrap,
    /// The target is disabled.
    Disabled,
    /// Another target owns pointer capture.
    Capture,
    /// No target was hit.
    HitNone,
    /// An ancestor clip excludes the point.
    Clip,
    /// An overlay intercepts the route.
    Overlay,
    /// A pointer filter excludes the target.
    PointerFilter,
    /// The target window is inactive.
    WindowInactive,
}

/// Routing diagnostics returned for input and semantic actions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverRoutingReceipt {
    /// Route boundary that blocked delivery, if any.
    pub blocked_by: Option<DriverInputBlock>,
    /// Whether the target bounds changed since capture.
    pub moved_target: bool,
    /// Whether a clip excluded a point inside the target bounds.
    pub clipped_target: bool,
}

/// Work measured during the reported frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverWorkCounts {
    /// Root layout solves.
    pub layout_passes: u64,
    /// Text shaping passes.
    pub text_shapes: u64,
    /// Atlas texture uploads.
    pub atlas_uploads: u64,
}

/// Input event expressed in surface coordinates.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverInput {
    /// Press the primary pointer button.
    PointerDown {
        /// Logical press position.
        point: [f32; 2],
    },
    /// Release the primary pointer button.
    PointerUp {
        /// Logical release position.
        point: [f32; 2],
    },
    /// Cancel an active pointer gesture.
    PointerCancel,
    /// Update the pointer position.
    PointerMove {
        /// New logical position.
        point: [f32; 2],
        /// Relative pointer movement.
        #[serde(default)]
        delta: [f32; 2],
    },
    /// Click at a logical position.
    Click {
        /// Logical click position.
        point: [f32; 2],
    },
    /// Press a named key.
    KeyDown {
        /// Key name recognized by the driver.
        key: String,
        /// Whether this is an auto-repeat event.
        #[serde(default)]
        repeat: bool,
    },
    /// Release a named key.
    KeyUp {
        /// Key name to release.
        key: String,
    },
    /// Deliver committed text.
    Text {
        /// String to insert.
        text: String,
    },
    /// Scroll at a logical position.
    Scroll {
        /// Position used for scroll hit testing.
        point: [f32; 2],
        /// Scroll displacement on each axis.
        delta: [f32; 2],
    },
}

/// Action performed through the captured semantic projection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverSemanticAction {
    /// Activate the element.
    Invoke,
    /// Request keyboard focus.
    Focus,
    /// Replace the element's value.
    SetValue(DriverValue),
    /// Expand the element.
    Expand,
    /// Select the element.
    Select,
    /// Reveal the element in its scroll container.
    ScrollIntoView,
}

/// Value accepted by a semantic setter.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(untagged)]
pub enum DriverValue {
    /// Numeric control value.
    Number(f64),
    /// Textual control value.
    Text(String),
}

/// Machine-readable cause of a rejected request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum DriverErrorCode {
    /// Authentication failed.
    Unauthorized,
    /// Request JSON could not be decoded.
    MalformedJson,
    /// Client and host protocol versions differ.
    UnsupportedVersion,
    /// The message exceeded its byte budget.
    MessageTooLarge,
    /// No request queue slot is available.
    QueueFull,
    /// The driver connection has closed.
    Closed,
    /// The selector is invalid.
    InvalidSelector,
    /// The requested element or frame was not found.
    NoMatch,
    /// The selector matched multiple elements.
    Ambiguous,
    /// The observation no longer describes the live target.
    StaleCapture,
    /// A modal scope prevents this action.
    ModalBlocked,
    /// Window input is fenced.
    InputDenied,
    /// The supplied input cannot be translated.
    InvalidInput,
    /// The requested surface is unavailable.
    MissingSurface,
    /// The semantic target rejected the action.
    ActionRejected,
    /// The current host cannot execute this command.
    UnsupportedCommand,
    /// A configured resource limit was exceeded.
    LimitExceeded,
    /// The semantic projection could not be produced.
    Projection,
    /// Frame processing or capture failed.
    Frame,
}

/// Versioned reply correlated with a driver request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverResponse {
    /// Protocol version used for this reply.
    pub version: u32,
    /// Request ID supplied by the client.
    pub id: u64,
    /// Failure code for a rejected request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DriverErrorCode>,
    /// Command-specific response data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Input routing details when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<DriverRoutingReceipt>,
    /// Frame work counters when available.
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

/// One element in an observed semantic tree.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DriverElement {
    /// Token scoped to this capture.
    pub element_token: usize,
    /// Parent token, absent at the root.
    pub parent: Option<usize>,
    /// Semantic role name.
    pub role: String,
    /// Accessible name when exposed.
    pub label: Option<String>,
    /// Textual value when exposed.
    pub value: Option<String>,
    /// Numeric value when exposed.
    pub numeric_value: Option<f64>,
    /// Semantic state bits.
    pub state: u32,
    /// Element flags from the projection.
    pub flags: u16,
    /// Logical visual bounds.
    pub bounds: [f32; 4],
    /// Scroll displacement along both axes.
    pub scroll_offset: [f32; 2],
    /// Token of the active descendant.
    pub active_descendant: Option<usize>,
    /// Stable authoring key, when supplied.
    pub key: Option<String>,
    /// Explicit test identifier.
    pub test_id: Option<String>,
    /// Component and exported part names.
    pub part: Option<(String, String)>,
}
