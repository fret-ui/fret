use std::collections::VecDeque;

use serde::Serialize;
use serde_json::{Value, json};

use super::{DriverErrorCode as Error, DriverFrameFormat, DriverWorkCounts, ExternalDriverLimits};
use crate::SurfaceId;

const MAX_FRAME_EDGE: u32 = 8192;
const MAX_CHUNK_BYTES: usize = 16 * 1024;

pub(super) struct FrameSample {
    pub surface: SurfaceId,
    pub size: [u32; 2],
    pub scale: f32,
    pub clock_ns: u64,
    pub work: DriverWorkCounts,
}

impl FrameSample {
    pub fn validate(&self, limits: ExternalDriverLimits) -> Result<(), Error> {
        let [width, height] = self.size;
        if !(1..=MAX_FRAME_EDGE).contains(&width)
            || !(1..=MAX_FRAME_EDGE).contains(&height)
            || u64::from(width) * u64::from(height) * 4 > limits.frame_bytes as u64
        {
            return Err(Error::LimitExceeded);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
struct FrameInfo {
    frame_id: u64,
    surface: u64,
    width: u32,
    height: u32,
    clock_ns: u64,
    format: DriverFrameFormat,
    bytes: usize,
    work: DriverWorkCounts,
}

struct Frame {
    info: FrameInfo,
    data: Box<[u8]>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Recording {
    surface: SurfaceId,
    format: DriverFrameFormat,
    capacity: usize,
    active: bool,
    bytes: usize,
    frames: VecDeque<Frame>,
}

#[derive(Debug, Default)]
pub(super) struct Frames {
    last_id: u64,
    latest: Option<Frame>,
    recording: Option<Recording>,
}

impl Frames {
    pub fn start(
        &mut self,
        surface: SurfaceId,
        format: DriverFrameFormat,
        capacity: usize,
        limits: ExternalDriverLimits,
    ) -> Result<Value, Error> {
        if !(1..=limits.recording_frames).contains(&capacity) || limits.recording_bytes == 0 {
            return Err(Error::LimitExceeded);
        }
        self.recording = Some(Recording {
            surface,
            format,
            capacity,
            active: true,
            bytes: 0,
            frames: VecDeque::new(),
        });
        Ok(json!({"recording":true,"surface":surface.0,"capacity":capacity,"format":format}))
    }

    pub fn stop(&mut self) -> Value {
        if let Some(recording) = &mut self.recording {
            recording.active = false;
        }
        json!({"recording":false})
    }

    pub fn format_for(&self, surface: SurfaceId) -> Option<DriverFrameFormat> {
        self.recording
            .as_ref()
            .filter(|recording| recording.active && recording.surface == surface)
            .map(|recording| recording.format)
    }

    pub fn dump(&self) -> Value {
        let frames: Vec<_> = self
            .recording
            .iter()
            .flat_map(|recording| &recording.frames)
            .map(|frame| &frame.info)
            .collect();
        json!({"recording":self.recording.as_ref().is_some_and(|recording| recording.active),"frames":frames})
    }

    pub fn capture(
        &mut self,
        sample: FrameSample,
        format: DriverFrameFormat,
        rgba: Vec<u8>,
        limits: ExternalDriverLimits,
    ) -> Result<Value, Error> {
        let frame = self.encode(sample, format, rgba, limits.frame_bytes)?;
        let result = json!(frame.info);
        self.latest = Some(frame);
        Ok(result)
    }

    pub fn record(
        &mut self,
        sample: FrameSample,
        format: DriverFrameFormat,
        rgba: Vec<u8>,
        limits: ExternalDriverLimits,
    ) -> Result<(), Error> {
        let frame = self.encode(
            sample,
            format,
            rgba,
            limits.frame_bytes.min(limits.recording_bytes),
        )?;
        let recording = self.recording.as_mut().ok_or(Error::Frame)?;
        while recording.frames.len() >= recording.capacity
            || recording.bytes + frame.data.len() > limits.recording_bytes
        {
            let evicted = recording.frames.pop_front().ok_or(Error::LimitExceeded)?;
            recording.bytes -= evicted.data.len();
        }
        recording.bytes += frame.data.len();
        recording.frames.push_back(frame);
        Ok(())
    }

    fn encode(
        &mut self,
        sample: FrameSample,
        format: DriverFrameFormat,
        rgba: Vec<u8>,
        limit: usize,
    ) -> Result<Frame, Error> {
        let [width, height] = sample.size;
        let data = match format {
            DriverFrameFormat::Rgba => rgba,
            DriverFrameFormat::Png => {
                let mut bytes = Vec::new();
                let mut encoder = png::Encoder::new(&mut bytes, width, height);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
                let mut writer = encoder.write_header().map_err(|_| Error::Frame)?;
                writer.write_image_data(&rgba).map_err(|_| Error::Frame)?;
                writer.finish().map_err(|_| Error::Frame)?;
                bytes
            }
        };
        if data.len() > limit {
            return Err(Error::LimitExceeded);
        }
        self.last_id = self.last_id.checked_add(1).ok_or(Error::LimitExceeded)?;
        let info = FrameInfo {
            frame_id: self.last_id,
            surface: sample.surface.0,
            width,
            height,
            clock_ns: sample.clock_ns,
            format,
            bytes: data.len(),
            work: sample.work,
        };
        Ok(Frame {
            info,
            data: data.into_boxed_slice(),
        })
    }

    pub fn read(&self, frame_id: u64, offset: usize, message_bytes: usize) -> Result<Value, Error> {
        let frame = self
            .latest
            .iter()
            .chain(
                self.recording
                    .iter()
                    .flat_map(|recording| &recording.frames),
            )
            .find(|frame| frame.info.frame_id == frame_id)
            .ok_or(Error::NoMatch)?;
        let tail = frame.data.get(offset..).ok_or(Error::InvalidInput)?;
        // Reserve room for the NDJSON envelope, including maximum-width numeric fields.
        let chunk_size = (message_bytes.saturating_sub(256) / 2).min(MAX_CHUNK_BYTES);
        if chunk_size == 0 && !tail.is_empty() {
            return Err(Error::LimitExceeded);
        }
        let count = tail.len().min(chunk_size);
        let mut data = String::with_capacity(count * 2);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for &byte in &tail[..count] {
            data.push(char::from(HEX[usize::from(byte >> 4)]));
            data.push(char::from(HEX[usize::from(byte & 15)]));
        }
        let next = (count < tail.len()).then_some(offset + count);
        Ok(json!({"frame_id":frame_id,"offset":offset,"next_offset":next,"data":data}))
    }
}
