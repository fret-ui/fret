//! Offscreen GPU fixtures shared by the integration test binaries.
//!
//! Each binary shares adapter, device, and queue handles. Renderers, pass states,
//! attachments, staging rings, and readbacks belong to the individual tests.

use std::{
    io::Write,
    sync::{Mutex, OnceLock, PoisonError, mpsc},
    time::Duration,
};

use bytemuck::Pod;
use fret_wgpu::PassTargetKey;

pub type GpuContext = (wgpu::Adapter, wgpu::Device, wgpu::Queue);

static GPU: OnceLock<Result<GpuContext, wgpu::RequestAdapterError>> = OnceLock::new();
static NOOP_GPU: OnceLock<GpuContext> = OnceLock::new();
static POLL: Mutex<()> = Mutex::new(());
const GPU_TIMEOUT: Duration = Duration::from_secs(10);

fn gpu_instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env())
}

fn request_adapter(instance: &wgpu::Instance) -> Result<wgpu::Adapter, wgpu::RequestAdapterError> {
    pollster::block_on(instance.request_adapter(&Default::default()))
}

fn request_device(adapter: wgpu::Adapter, descriptor: &wgpu::DeviceDescriptor<'_>) -> GpuContext {
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(descriptor))
        .unwrap_or_else(|error| panic!("requesting a device on {info:?}: {error}"));
    (adapter, device, queue)
}

pub fn try_headless_gpu() -> Result<GpuContext, &'static wgpu::RequestAdapterError> {
    GPU.get_or_init(|| {
        let adapter = request_adapter(&gpu_instance())?;
        eprintln!("Test GPU: {:?}", adapter.get_info());
        Ok(request_device(adapter, &Default::default()))
    })
    .as_ref()
    .cloned()
}

pub fn headless_gpu() -> GpuContext {
    try_headless_gpu().expect("headless GPU adapter")
}

/// Use only for tests that can validate commands without rendering pixels.
pub fn headless_gpu_or_noop() -> GpuContext {
    try_headless_gpu().unwrap_or_else(|error| {
        eprintln!("GPU unavailable ({error}); running resource and command validation on NOOP");
        noop_gpu()
    })
}

/// Shares a validation device for tests that require the no-op backend.
pub fn noop_gpu() -> GpuContext {
    NOOP_GPU
        .get_or_init(|| request_device(noop_adapter(), &Default::default()))
        .clone()
}

fn noop_adapter() -> wgpu::Adapter {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::NOOP;
    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    request_adapter(&wgpu::Instance::new(descriptor)).expect("NOOP adapter")
}

pub fn isolated_gpu_or_noop() -> GpuContext {
    let adapter = request_adapter(&gpu_instance()).unwrap_or_else(|error| {
        eprintln!("GPU unavailable ({error}); running resource and command validation on NOOP");
        noop_adapter()
    });
    request_device(adapter, &Default::default())
}

/// Use for checked submissions, device callbacks, and tests requiring a distinct device.
/// wgpu's native registry validation can use the shared device's thread-local error scopes.
pub fn isolated_gpu() -> GpuContext {
    isolated_gpu_with_limits(wgpu::Limits::default())
}

/// Creates distinct devices in the same instance for cross-device resource validation.
pub fn isolated_gpu_pair() -> [GpuContext; 2] {
    let instance = gpu_instance();
    std::array::from_fn(|_| {
        let adapter = request_adapter(&instance).expect("isolated GPU adapter");
        request_device(adapter, &Default::default())
    })
}

pub fn isolated_gpu_with_limits(required_limits: wgpu::Limits) -> GpuContext {
    let adapter = request_adapter(&gpu_instance()).expect("isolated GPU adapter");
    request_device(
        adapter,
        &wgpu::DeviceDescriptor {
            required_limits,
            ..Default::default()
        },
    )
}

/// Returns `None` when the selected adapter lacks the requested features.
pub fn isolated_gpu_with_features(required_features: wgpu::Features) -> Option<GpuContext> {
    let adapter = request_adapter(&gpu_instance()).expect("isolated GPU adapter");
    adapter.features().contains(required_features).then(|| {
        request_device(
            adapter,
            &wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            },
        )
    })
}

pub fn wait_for_submission(device: &wgpu::Device, submission: wgpu::SubmissionIndex) {
    // Wait for this test's work and serialize blocking polls on the shared device.
    let _guard = POLL.lock().unwrap_or_else(PoisonError::into_inner);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(GPU_TIMEOUT),
        })
        .expect("complete GPU submission");
}

pub fn texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    sampled_texture(device, width, height, format, usage, 1)
}

pub fn sampled_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    sample_count: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

/// Writes a tightly packed base mip of an uncompressed 2D texture.
pub fn write_texture(queue: &wgpu::Queue, texture: &wgpu::Texture, bytes: &[u8]) {
    queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(texture.width() * texture.format().block_copy_size(None).unwrap()),
            rows_per_image: None,
        },
        texture.size(),
    );
}

#[derive(Debug)]
pub struct TextureReadback {
    buffer: wgpu::Buffer,
    row_bytes: usize,
    stride: usize,
}

pub fn copy_pixels(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::Texture,
) -> TextureReadback {
    let row_bytes = target.width() * target.format().block_copy_size(None).unwrap();
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let stride = row_bytes.div_ceil(alignment) * alignment;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test texture readback"),
        size: u64::from(target.height()) * u64::from(stride),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        target.size(),
    );
    TextureReadback {
        buffer,
        row_bytes: row_bytes as usize,
        stride: stride as usize,
    }
}

fn with_mapped_buffer<T>(
    device: &wgpu::Device,
    submission: wgpu::SubmissionIndex,
    buffer: &wgpu::Buffer,
    read: impl FnOnce(&[u8]) -> T,
) -> T {
    let (send, receive) = mpsc::sync_channel(1);
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = send.send(result);
    });
    wait_for_submission(device, submission);
    // Another thread's queue submission can run this buffer's map callback.
    receive
        .recv_timeout(GPU_TIMEOUT)
        .expect("GPU map callback")
        .expect("map GPU readback");
    let result = read(&buffer.get_mapped_range(..).expect("read mapped GPU buffer"));
    buffer.unmap();
    result
}

pub fn read_buffer<T: Pod>(
    device: &wgpu::Device,
    submission: wgpu::SubmissionIndex,
    buffer: &wgpu::Buffer,
) -> Vec<T> {
    with_mapped_buffer(device, submission, buffer, |bytes| {
        bytemuck::cast_slice(bytes).to_vec()
    })
}

pub fn read_pixels<T: Pod>(
    device: &wgpu::Device,
    submission: wgpu::SubmissionIndex,
    readback: &TextureReadback,
) -> Vec<T> {
    if readback.row_bytes == readback.stride {
        return read_buffer(device, submission, &readback.buffer);
    }
    with_mapped_buffer(device, submission, &readback.buffer, |bytes| {
        bytes
            .chunks_exact(readback.stride)
            .flat_map(|row| bytemuck::cast_slice(&row[..readback.row_bytes]))
            .copied()
            .collect()
    })
}

#[derive(Debug)]
pub enum OffscreenColor<'a> {
    Clear(wgpu::Color),
    Scene(&'a wgpu::Texture),
}

#[derive(Debug)]
pub struct OffscreenTarget<'a> {
    pub size: [u32; 2],
    pub key: PassTargetKey,
    pub color: OffscreenColor<'a>,
    pub depth: f32,
}

impl OffscreenTarget<'_> {
    pub fn new(size: [u32; 2], key: PassTargetKey) -> Self {
        Self {
            size,
            key,
            color: OffscreenColor::Clear(wgpu::Color::TRANSPARENT),
            depth: 1.0,
        }
    }
}

/// Records a pass and copies the resolved color attachment for readback.
pub fn record_offscreen<E>(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    target: OffscreenTarget<'_>,
    record: impl FnOnce(&mut wgpu::RenderPass<'_>) -> Result<(), E>,
) -> Result<TextureReadback, E> {
    use wgpu::TextureUsages as Usage;

    let OffscreenTarget {
        size: [width, height],
        key,
        color,
        depth,
    } = target;
    let mut usage = Usage::RENDER_ATTACHMENT | Usage::COPY_SRC;
    if matches!(color, OffscreenColor::Scene(_)) {
        usage |= Usage::COPY_DST;
    }
    let target = texture(device, width, height, key.color_format(), usage);
    let load = match color {
        OffscreenColor::Clear(color) => wgpu::LoadOp::Clear(color),
        OffscreenColor::Scene(scene) => {
            assert_eq!(key.sample_count(), 1);
            encoder.copy_texture_to_texture(
                scene.as_image_copy(),
                target.as_image_copy(),
                target.size(),
            );
            wgpu::LoadOp::Load
        }
    };
    let attachment = |format| {
        sampled_texture(
            device,
            width,
            height,
            format,
            Usage::RENDER_ATTACHMENT,
            key.sample_count(),
        )
        .create_view(&Default::default())
    };
    let view = target.create_view(&Default::default());
    let msaa = (key.sample_count() > 1).then(|| attachment(key.color_format()));
    let depth_view = key.depth_format().map(attachment);
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: msaa.as_ref().unwrap_or(&view),
                depth_slice: None,
                resolve_target: msaa.as_ref().map(|_| &view),
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: depth_view.as_ref().map(|view| {
                wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(depth),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: key
                        .depth_format()
                        .filter(|format| format.has_stencil_aspect())
                        .map(|_| wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0),
                            store: wgpu::StoreOp::Discard,
                        }),
                }
            }),
            ..Default::default()
        });
        record(&mut pass)?;
    }
    Ok(copy_pixels(device, encoder, &target))
}

pub fn channel_deltas(left: [u8; 4], right: [u8; 4]) -> [u8; 4] {
    std::array::from_fn(|i| left[i].abs_diff(right[i]))
}

pub fn write_rgba_png(
    output: impl Write,
    [width, height]: [u32; 2],
    pixels: &[[u8; 4]],
    srgb: bool,
) -> Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(output, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    if srgb {
        encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
    }
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels.as_flattened())?;
    writer.finish()
}

pub fn capture_artifact(name: &str, size: [u32; 2], pixels: &[[u8; 4]]) {
    let Some(directory) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") else {
        return;
    };
    let directory = std::path::Path::new(&directory);
    std::fs::create_dir_all(directory).unwrap();
    let file = std::fs::File::create(directory.join(name)).unwrap();
    write_rgba_png(std::io::BufWriter::new(file), size, pixels, false).unwrap();
}

pub fn capture_parity_artifacts(
    size: [u32; 2],
    name: &str,
    gpu: &[[u8; 4]],
    cpu: &[[u8; 4]],
    diff: &[[u8; 4]],
) {
    for (label, pixels) in [("metal", gpu), ("cpu", cpu), ("diff", diff)] {
        capture_artifact(&format!("{name}-{label}.png"), size, pixels);
    }
}
