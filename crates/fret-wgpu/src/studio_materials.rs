//! Studio color picker materials. Supply the same device that owns the renderer.
use crate::{MaterialDesc, PassTargetKey, WgpuUiRenderer};
use fret_render::{Color, MaterialId, QUAD_SHADER_PRELUDE};

/// All picker surfaces share one batched shader. The second vector is linear RGBA.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickerUniforms {
    /// Two-dimensional plane at a fixed hue.
    Sv {
        /// Hue angle in degrees.
        hue_degrees: f32,
        /// Use OKHSL in place of HSV.
        okhsl: bool,
    },
    /// Horizontal hue ramp.
    Hue {
        /// Use OKHSL in place of HSV.
        okhsl: bool,
    },
    /// Alpha ramp over a checkerboard.
    Alpha(Color),
    /// Transparency background.
    Checkerboard {
        /// Horizontal cell count.
        columns: u16,
        /// Vertical cell count.
        rows: u16,
    },
}
impl PickerUniforms {
    /// Two aligned vec4 uniforms for the picker shader.
    pub fn payload(self) -> [[f32; 4]; 2] {
        let mut color = [0.; 4];
        let params = match self {
            Self::Sv { hue_degrees, okhsl } => [f32::from(okhsl), hue_degrees, 0., 0.],
            Self::Hue { okhsl } => [2., f32::from(okhsl), 0., 0.],
            Self::Alpha(value) => {
                color = value.to_array();
                [3., 0., 0., 0.]
            }
            Self::Checkerboard { columns, rows } => {
                [4., columns.max(1).into(), rows.max(1).into(), 0.]
            }
        };
        [params, color]
    }
}

/// Stable registry name for all picker modes.
pub const SV_MATERIAL: &str = "@fret_ui/studio/color-picker-sv";

/// Register a batched, shader-clipped `QUAD_SHADER_PRELUDE` quad material across all supported
/// SDR and HDR pass formats. Idempotent per format target; fills in any missing supported format
/// if `name` was previously registered only partially. Returns `None` if no target format is
/// supported on the device.
pub fn register_quad_material(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    name: &str,
    wgsl: &str,
) -> Option<MaterialId> {
    const FORMATS: [wgpu::TextureFormat; 6] = [
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureFormat::Rgb10a2Unorm,
    ];
    register_targets(
        device,
        renderer,
        name,
        wgsl,
        FORMATS.map(PassTargetKey::new),
    )
}

/// Register a batched, shader-clipped `QUAD_SHADER_PRELUDE` quad material across all targets
/// needed to render a frame with `target`: `target`, `target.backdrop_prefix()` (when distinct),
/// [`WgpuUiRenderer::isolated_layer_target`], and `Rgba8UnormSrgb` (for compact / SDR isolated
/// layers). Returns `None` if `target` is unsupported on the device.
pub fn register_quad_material_for_frame(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    name: &str,
    wgsl: &str,
    target: PassTargetKey,
) -> Option<MaterialId> {
    if renderer.validate_target(target).is_err() {
        return None;
    }
    let targets = [
        Some(target),
        Some(target.backdrop_prefix()),
        renderer.isolated_layer_target(),
        Some(PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb)),
    ]
    .into_iter()
    .flatten();
    register_targets(device, renderer, name, wgsl, targets)
}

fn register_targets(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    name: &str,
    wgsl: &str,
    targets: impl IntoIterator<Item = PassTargetKey>,
) -> Option<MaterialId> {
    let mut id = renderer.material_id(name);
    let studio = name == SV_MATERIAL && wgsl == COLOR_SHADER;
    let mut local = None;
    for target in targets {
        if renderer.has_material_for_target(name, target)
            || renderer.validate_target(target).is_err()
        {
            continue;
        }
        let material_layout = renderer.material_layout().clone();
        let build_resources = || {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(crate::debug_labels::SHADER_QUAD_MATERIAL),
                source: wgpu::ShaderSource::Wgsl(format!("{QUAD_SHADER_PRELUDE}\n{wgsl}").into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(crate::debug_labels::PIPELINE_LAYOUT_QUAD_MATERIAL),
                bind_group_layouts: &[Some(&material_layout)],
                immediate_size: 0,
            });
            (shader, layout)
        };
        let (shader, layout) = if studio {
            if renderer.studio_shader.is_none() {
                renderer.studio_shader = Some(build_resources());
            }
            renderer.studio_shader.as_ref().expect("studio shader")
        } else {
            local.get_or_insert_with(build_resources)
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(crate::debug_labels::PIPELINE_QUAD_MATERIAL),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: target.cull_mode(),
                ..Default::default()
            },
            depth_stencil: target.depth_stencil(),
            multisample: wgpu::MultisampleState {
                count: target.sample_count(),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target.color_format(),
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: renderer.raw_pipeline_cache(),
        });
        let registered = renderer.register_material(
            name,
            MaterialDesc::new(target, pipeline)
                .with_shader_clipping(true)
                .with_batching(true),
        );
        if registered != MaterialId(0) {
            id = Some(registered);
        }
    }
    id
}

/// Register all four modes once per renderer and return their common material ID.
pub fn register_studio_materials(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
) -> MaterialId {
    register_quad_material(device, renderer, SV_MATERIAL, COLOR_SHADER).unwrap_or(MaterialId(0))
}

/// Registers the picker only for this composition target, reusing the shared material ID.
/// Returns the null ID when the target is unsupported.
pub fn register_studio_materials_for_target(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    target: PassTargetKey,
) -> MaterialId {
    if renderer.validate_target(target).is_err() {
        return MaterialId(0);
    }
    register_targets(device, renderer, SV_MATERIAL, COLOR_SHADER, [target]).unwrap_or(MaterialId(0))
}

/// Registers the picker for the main pass, backdrop prefix replay, isolated opacity layers,
/// and compact SDR isolated layers.
pub fn register_studio_materials_for_frame(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    target: PassTargetKey,
) -> MaterialId {
    register_quad_material_for_frame(device, renderer, SV_MATERIAL, COLOR_SHADER, target)
        .unwrap_or(MaterialId(0))
}

const COLOR_SHADER: &str = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}

fn hue_srgb(hue: f32) -> vec3f {
    let sector = fract(hue + vec3f(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0;
    return clamp(abs(sector - 3.0) - 1.0, vec3f(0.0), vec3f(1.0));
}

const LMS_TO_RGB = array<vec3f, 3>(
    vec3f(4.0767416621, -3.3077115913, 0.2309699292),
    vec3f(-1.2684380046, 2.6097574011, -0.3413193965),
    vec3f(-0.0041960863, -0.7034186147, 1.7076147010),
);

fn linear_rgb(lightness: f32, chroma: f32, direction: vec3f) -> vec3f {
    let lms = lightness + chroma * direction;
    let cube = lms * lms * lms;
    return vec3f(dot(LMS_TO_RGB[0], cube), dot(LMS_TO_RGB[1], cube), dot(LMS_TO_RGB[2], cube));
}

fn gamut_step(lightness: f32, chroma: f32, direction: vec3f, weights: vec3f, boundary: f32) -> vec2f {
    let lms = lightness + chroma * direction;
    let squared = lms * lms;
    let value = dot(weights, squared * lms) - boundary;
    let slope = dot(weights, 3.0 * direction * squared);
    let curvature = dot(weights, 6.0 * direction * direction * lms);
    let factor = slope / (slope * slope - 0.5 * value * curvature);
    return vec2f(-value * factor, factor);
}

fn soft_min(a: f32, b: f32, power: f32) -> f32 {
    let low = min(a, b);
    return low / pow(1.0 + pow(low / max(a, b), power), 1.0 / power);
}

// Ottosson's OKHSL mapping, using the same chroma fits and toe as fret-inspector.
fn okhsl_rgb(hue: f32, saturation: f32, tone: f32) -> vec3f {
    if tone <= 0.0 || tone >= 1.0 {
        return vec3f(tone);
    }
    let lightness = (tone * (tone + 0.206)) / ((1.206 / 1.03) * (tone + 0.03));
    if saturation <= 0.0 {
        return vec3f(lightness * lightness * lightness);
    }
    let angle = hue * 6.283185307;
    let a = cos(angle);
    let b = sin(angle);
    let direction = vec3f(
        0.3963377774 * a + 0.2158037573 * b,
        -0.1055613458 * a - 0.0638541728 * b,
        -0.0894841775 * a - 1.2914855480 * b,
    );
    var channel = 2u;
    var cusp_s = 1.35733652 + a * (-0.00915799 - 0.50559606 * a + 0.00692167 * b) - 1.15130210 * b;
    if -1.88170328 * a - 0.80936493 * b > 1.0 {
        channel = 0u;
        cusp_s = 1.19086277 + a * (1.76576728 + 0.75515197 * a + 0.56771245 * b) + 0.59662641 * b;
    } else if 1.81444104 * a - 1.19445276 * b > 1.0 {
        channel = 1u;
        cusp_s = 0.73956515 + a * (-0.45954404 + 0.12541070 * a + 0.14503204 * b) + 0.08285427 * b;
    }
    for (var i = 0u; i < 3u; i++) {
        cusp_s += gamut_step(1.0, cusp_s, direction, LMS_TO_RGB[channel], 0.0).x;
    }
    let cusp = linear_rgb(1.0, cusp_s, direction);
    let cusp_l = pow(1.0 / max(max(cusp.r, cusp.g), cusp.b), 1.0 / 3.0);
    let triangle = min(lightness * cusp_s, (1.0 - lightness) * cusp_l * cusp_s / (1.0 - cusp_l));
    var limit = triangle;
    if lightness > cusp_l {
        for (var i = 0u; i < 3u; i++) {
            var correction = 1e10;
            for (var component = 0u; component < 3u; component++) {
                let step = gamut_step(lightness, limit, direction, LMS_TO_RGB[component], 1.0);
                if step.y > 0.0 {
                    correction = min(correction, step.x);
                }
            }
            if correction < 1e10 {
                limit += correction;
            }
        }
    }
    let mid_s = 0.11516993 + 1.0 / (7.44778970 + 4.15901240 * b
        + a * (-2.19557347 + 1.75198401 * b
        + a * (-2.13704948 - 10.02301043 * b
        + a * (-4.24894561 + 5.38770819 * b + 4.69891013 * a))));
    let mid_t = 0.11239642 + 1.0 / (1.61320320 - 0.68124379 * b
        + a * (0.40370612 + 0.90148123 * b
        + a * (-0.27087943 + 0.61223990 * b
        + a * (0.00299215 - 0.45399568 * b - 0.14661872 * a))));
    let soft = soft_min(lightness * 0.4, (1.0 - lightness) * 0.8, 2.0);
    let mid = 0.9 * (limit / triangle) * soft_min(lightness * mid_s, (1.0 - lightness) * mid_t, 4.0);
    var t = saturation / 0.8;
    var k = 0.8 * soft;
    var chroma = t * k / (1.0 - (1.0 - k / mid) * t);
    if saturation >= 0.8 {
        t = (saturation - 0.8) / 0.2;
        k = 0.3125 * mid * mid / soft;
        chroma = mid + t * k / (1.0 - (1.0 - k / (limit - mid)) * t);
    }
    return clamp(linear_rgb(lightness, chroma, direction), vec3f(0.0), vec3f(1.0));
}

fn checkerboard(uv: vec2f, cells: vec2f) -> vec3f {
    let cell = vec2u(clamp(floor(uv * cells), vec2f(0.0), cells - 1.0));
    return vec3f(select(0.32, 0.60, (cell.x + cell.y) % 2u == 0u));
}

fn workbench_color(item: FretMaterialInstance, params: vec4f, uv: vec2f) -> vec3f {
    if params.x == 1.0 {
        return okhsl_rgb(params.y / 360.0, uv.x, 1.0 - uv.y);
    }
    if params.x == 2.0 {
        if params.y == 1.0 {
            return okhsl_rgb(uv.x, 0.95, 0.66);
        }
        return fret_srgb_to_linear(hue_srgb(uv.x));
    }
    if params.x == 4.0 {
        return checkerboard(uv, params.yz);
    }
    if params.x == 3.0 {
        let base = fret_material_payload_vec4(item, 1u).rgb;
        return mix(checkerboard(uv, vec2f(24.0, 2.0)), base, uv.x);
    }
    return fret_srgb_to_linear((1.0 - uv.y) * mix(vec3f(1.0), hue_srgb(params.y / 360.0), uv.x));
}

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let coverage = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    if coverage <= 0.0 { discard; }
    let params = fret_material_payload_vec4(item, 0u);
    let uv = clamp(input.unit, vec2f(0.0), vec2f(1.0));
    let linear = workbench_color(item, params, uv);
    return fret_target_color(vec4f(linear * coverage, coverage));
}
";

#[test]
fn studio_material_wgsl_validates_without_a_gpu() {
    use wgpu::naga::{front::wgsl, valid};

    let source = format!("{QUAD_SHADER_PRELUDE}\n{COLOR_SHADER}");
    let module = wgsl::parse_str(&source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
        .validate(&module)
        .expect("Studio color plane shader");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn studio_materials_prepare_hdr_draws_and_preserve_checkerboard_edge_parity() {
    use fret_render::{DrawList, Rect, UiSurface};

    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends =
        (wgpu::Instance::enabled_backend_features() - wgpu::Backends::NOOP).with_env();
    let instance = wgpu::Instance::new(descriptor);
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("Studio HDR and shader parity checks require a GPU adapter");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
    let material = register_studio_materials_for_target(&device, &mut renderer, target);
    assert_ne!(material, MaterialId(0));
    assert_eq!(
        register_studio_materials_for_target(&device, &mut renderer, target),
        material
    );
    assert!(renderer.has_material_for_target(SV_MATERIAL, target));
    assert!(!renderer.has_material_for_target(
        SV_MATERIAL,
        PassTargetKey::new(wgpu::TextureFormat::Rgba16Float)
    ));
    let resources = renderer.studio_shader.clone().unwrap();
    assert_eq!(
        register_studio_materials_for_frame(&device, &mut renderer, target),
        material
    );
    assert_eq!(register_studio_materials(&device, &mut renderer), material);
    assert_eq!(renderer.studio_shader.as_ref(), Some(&resources));
    assert_eq!(register_studio_materials(&device, &mut renderer), material);
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    list.push_material(
        Rect::new(0., 0., 32., 16.),
        material,
        bytemuck::bytes_of(
            &PickerUniforms::Alpha(Color::from_linear(2., 0.25, 0.1, 0.5)).payload(),
        ),
        1.,
        4,
    );
    for format in [
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureFormat::Rgb10a2Unorm,
    ] {
        renderer
            .prepare(
                &mut state,
                &queue,
                &list,
                PassTargetKey::new(format),
                UiSurface::Offscreen {
                    width: 32.,
                    height: 16.,
                    scale_factor: 1.,
                },
            )
            .unwrap();
    }

    // Evaluate the exact UV boundaries, which regular half-pixel fragment centers can miss.
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Studio checkerboard edge test"),
        source: wgpu::ShaderSource::Wgsl(
            format!(
                r#"
{QUAD_SHADER_PRELUDE}
{COLOR_SHADER}
@group(0) @binding(3) var<storage, read_write> values: array<f32, 6>;
@compute @workgroup_size(1) fn test_edges() {{
    let uv = array(vec2f(0.99, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 0.99),
                   vec2f(0.0, 1.0), vec2f(0.99, 0.99), vec2f(1.0, 1.0));
    for (var i = 0u; i < 6u; i++) {{
        values[i] = checkerboard(uv[i], vec2f(4.0, 2.0)).r;
    }}
}}
"#
            )
            .into(),
        ),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("test_edges"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = std::mem::size_of::<[f32; 6]>() as u64;
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let values = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let readback = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 3,
            resource: values.as_entire_binding(),
        }],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&values, 0, &readback, 0, size);
    let submission = queue.submit([encoder.finish()]);
    let (send, receive) = std::sync::mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |result| {
        send.send(result).unwrap()
    });
    let timeout = std::time::Duration::from_secs(10);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(timeout),
        })
        .unwrap();
    receive.recv_timeout(timeout).unwrap().unwrap();
    let mapped = readback.get_mapped_range(..).unwrap();
    assert_eq!(
        bytemuck::cast_slice::<u8, f32>(&mapped),
        &[0.32, 0.32, 0.32, 0.32, 0.60, 0.60]
    );
}
