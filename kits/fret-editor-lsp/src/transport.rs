//! Incremental JSON-RPC 2.0 and Content-Length framing without I/O.
use serde::{Deserialize, Serialize};
use std::fmt;

/// JSON-RPC identifier accepted by LSP.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRpcId {
    /// Integer request id.
    Number(i64),
    /// String request id.
    String(String),
}
impl Default for JsonRpcId {
    fn default() -> Self {
        Self::Number(0)
    }
}
/// JSON-RPC error object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct JsonRpcError {
    /// Numeric error code.
    pub code: i64,
    /// Human-readable description.
    pub message: String,
    /// Optional structured data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}
/// JSON-RPC request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct JsonRpcRequest {
    /// Protocol version marker.
    pub jsonrpc: String,
    /// Request identifier.
    pub id: JsonRpcId,
    /// Method name.
    pub method: String,
    /// Optional parameters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}
/// JSON-RPC notification.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct JsonRpcNotification {
    /// Protocol version marker.
    pub jsonrpc: String,
    /// Method name.
    pub method: String,
    /// Optional parameters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}
/// JSON-RPC response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct JsonRpcResponse {
    /// Protocol version marker.
    pub jsonrpc: String,
    /// Response identifier.
    pub id: Option<JsonRpcId>,
    /// Successful result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// Failed result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}
/// One decoded JSON-RPC message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, try_from = "serde_json::Value")]
pub enum JsonRpcMessage {
    /// A request.
    Request(JsonRpcRequest),
    /// A notification.
    Notification(JsonRpcNotification),
    /// A response.
    Response(JsonRpcResponse),
}
impl TryFrom<serde_json::Value> for JsonRpcMessage {
    type Error = serde_json::Error;
    fn try_from(mut v: serde_json::Value) -> Result<Self, Self::Error> {
        use serde_json::from_value;
        let invalid =
            || <serde_json::Error as serde::de::Error>::custom("invalid JSON-RPC 2.0 envelope");
        if v["jsonrpc"] != "2.0" {
            return Err(invalid());
        }
        let id = v.get("id").is_some();
        let success = v.get("result").is_some();
        let error = v.get("error").is_some();
        if v.get("method").is_some() && !success && !error {
            return if id {
                from_value(v).map(Self::Request)
            } else {
                from_value(v).map(Self::Notification)
            };
        }
        if !id || success == error || v.get("method").is_some() || (error && v["error"].is_null()) {
            return Err(invalid());
        }
        let result = success.then(|| v["result"].take());
        let mut response: JsonRpcResponse = from_value(v)?;
        response.result = result;
        Ok(Self::Response(response))
    }
}
/// Framing failure.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LspFramingError {
    /// Header exceeded the configured budget.
    HeaderTooLarge,
    /// Payload exceeded the configured budget.
    MessageTooLarge,
    /// Header was not valid UTF-8.
    InvalidHeader,
    /// Content-Length was missing or malformed.
    InvalidContentLength,
    /// Payload was not valid JSON-RPC.
    InvalidJson(String),
}
impl fmt::Display for LspFramingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HeaderTooLarge => f.write_str("LSP header exceeds budget"),
            Self::MessageTooLarge => f.write_str("LSP payload exceeds budget"),
            Self::InvalidHeader => f.write_str("LSP header is not UTF-8"),
            Self::InvalidContentLength => f.write_str("invalid Content-Length header"),
            Self::InvalidJson(e) => write!(f, "invalid JSON-RPC payload: {e}"),
        }
    }
}
impl std::error::Error for LspFramingError {}

/// Incremental Content-Length frame decoder.
#[derive(Debug)]
pub struct LspFramer {
    buffer: Vec<u8>,
    max_header_bytes: usize,
    max_message_bytes: usize,
    expected: Option<usize>,
    skip_body_bytes: usize,
    read_offset: usize,
    scan: usize,
    #[cfg(test)]
    copied: usize,
    ready: std::collections::VecDeque<Result<JsonRpcMessage, LspFramingError>>,
}
impl Default for LspFramer {
    fn default() -> Self {
        Self::new(16 * 1024, 16 * 1024 * 1024)
    }
}
impl LspFramer {
    /// Creates a framer with independent header and body budgets.
    #[must_use]
    pub fn new(max_header_bytes: usize, max_message_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_header_bytes,
            max_message_bytes,
            expected: None,
            skip_body_bytes: 0,
            read_offset: 0,
            scan: 0,
            #[cfg(test)]
            copied: 0,
            ready: Default::default(),
        }
    }
    /// Append up to the receive window. Drain `next_message` before feeding the remainder.
    /// Hosts reading arbitrarily large chunks can use this API to bound queued messages too.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<usize, LspFramingError> {
        let skipped = bytes.len().min(self.skip_body_bytes);
        self.skip_body_bytes -= skipped;
        let bytes = &bytes[skipped..];
        if bytes.is_empty() {
            return Ok(skipped);
        }
        let limit = self
            .max_header_bytes
            .saturating_add(self.max_message_bytes)
            .max(1);
        // Compact only after consuming at least as many bytes as we move, or
        // after filling the window with the partial tail of one frame.
        if self.read_offset > 0
            && (self.read_offset >= self.buffer.len() - self.read_offset
                || self.buffer.len() == limit)
        {
            #[cfg(test)]
            {
                self.copied += self.buffer.len() - self.read_offset;
            }
            self.buffer.drain(..self.read_offset);
            self.read_offset = 0;
        }
        let n = bytes.len().min(limit.saturating_sub(self.buffer.len()));
        self.buffer
            .try_reserve(n)
            .map_err(|_| LspFramingError::MessageTooLarge)?;
        self.buffer.extend_from_slice(&bytes[..n]);
        Ok(skipped + n)
    }
    /// Queue a transport chunk, decoding complete frames whenever the receive window fills.
    pub fn push_bytes(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match self.feed(bytes) {
                Ok(n) => bytes = &bytes[n..],
                Err(e) => {
                    self.ready.push_back(Err(e));
                    return;
                }
            }
            loop {
                match self.decode() {
                    Ok(Some(message)) => self.ready.push_back(Ok(message)),
                    Err(error) => self.ready.push_back(Err(error)),
                    Ok(None) => break,
                }
            }
        }
    }
    /// Decode a frame. Malformed headers consume only their delimited header
    /// or the exact header budget, independent of the transport chunk size.
    pub fn next_message(&mut self) -> Result<Option<JsonRpcMessage>, LspFramingError> {
        if let Some(m) = self.ready.pop_front() {
            return m.map(Some);
        }
        self.decode()
    }
    fn decode(&mut self) -> Result<Option<JsonRpcMessage>, LspFramingError> {
        use LspFramingError::*;
        if self.expected.is_none() {
            let buf = &self.buffer[self.read_offset..];
            if buf.is_empty() {
                return Ok(None);
            }
            let header = &buf[..buf.len().min(self.max_header_bytes)];
            let Some(end) = header[self.scan..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|i| i + self.scan)
            else {
                if buf.len() >= self.max_header_bytes {
                    self.read_offset += self.max_header_bytes.max(1);
                    self.scan = 0;
                    return Err(HeaderTooLarge);
                }
                self.scan = buf.len().saturating_sub(3);
                return Ok(None);
            };
            self.read_offset += end + 4;
            self.scan = 0;
            let text = std::str::from_utf8(&header[..end]).map_err(|_| InvalidHeader)?;
            let mut length = None;
            for line in text.split("\r\n") {
                let (name, value) = line.split_once(':').ok_or(InvalidHeader)?;
                if name.is_empty()
                    || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    || !value.bytes().all(|c| c == 9 || (32..127).contains(&c))
                {
                    return Err(InvalidHeader);
                }
                if name.eq_ignore_ascii_case("Content-Length") {
                    let value = value.trim();
                    if length.is_some() || !value.bytes().all(|c| c.is_ascii_digit()) {
                        return Err(InvalidContentLength);
                    }
                    length = Some(value.parse::<usize>().map_err(|_| InvalidContentLength)?);
                }
            }
            let len = length.ok_or(InvalidContentLength)?;
            if len > self.max_message_bytes {
                // A delimited oversized frame still owns its entire body, including
                // any bytes that happen to look like another frame header.
                let buffered = len.min(self.buffer.len() - self.read_offset);
                self.read_offset += buffered;
                self.skip_body_bytes = len - buffered;
                return Err(MessageTooLarge);
            }
            self.expected = Some(len);
        }
        let len = self.expected.ok_or(InvalidContentLength)?;
        if self.buffer.len() - self.read_offset < len {
            return Ok(None);
        }
        self.expected = None;
        let start = self.read_offset;
        self.read_offset += len;
        serde_json::from_slice(&self.buffer[start..self.read_offset])
            .map(Some)
            .map_err(|e| InvalidJson(e.to_string()))
    }
}
/// Encodes a JSON-RPC message into a Content-Length frame.
pub fn encode_frame(message: &JsonRpcMessage, out: &mut Vec<u8>) -> Result<(), serde_json::Error> {
    let payload = serde_json::to_vec(message)?;
    out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", payload.len()).as_bytes());
    out.extend_from_slice(&payload);
    Ok(())
}

#[test]
fn compaction_moves_at_most_one_partial_tail_per_window() {
    let message: JsonRpcMessage =
        serde_json::from_str(r#"{"jsonrpc":"2.0","method":"notify"}"#).unwrap();
    let mut frame = Vec::new();
    encode_frame(&message, &mut frame).unwrap();
    let wire = frame.repeat(16384);
    for step in [1, 31, 4096, wire.len()] {
        let mut framer = LspFramer::new(128, 8192);
        for chunk in wire.chunks(step) {
            framer.push_bytes(chunk);
        }
        assert!(framer.copied <= wire.len());
        assert_eq!(framer.ready.len(), 16384);
    }
}
