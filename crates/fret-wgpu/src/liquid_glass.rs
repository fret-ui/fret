//! GPU Liquid Glass custom backdrop material built on [`crate::QUAD_BACKDROP_SHADER_PRELUDE`].
//!
//! Uses Fret's group 0 (`FretGlobals`, `fret_instances`, `fret_clips`) and group 1
//! (`fret_backdrop_sharp`, `fret_backdrop_blurred`, `fret_backdrop_sampler`, `fret_backdrop`)
//! with zero extra user bind groups, and compiles through [`fret_render::custom_backdrop_material_wgsl_source`].

use crate::{BackdropSampling, MaterialDesc, PassTargetKey, WgpuUiRenderer};
use fret_render::{MaterialAdmissionPolicy, MaterialId, custom_backdrop_material_wgsl_source};

pub use fret_render::liquid_glass::{LIQUID_GLASS_MATERIAL, LiquidGlassParams};

/// WGSL shader source for Fret's physical Liquid Glass backdrop material.
///
/// Authored against [`fret_render::QUAD_BACKDROP_SHADER_PRELUDE`]. Decodes the 64-byte
/// [`LiquidGlassParams`] payload from `FretMaterialInstance.payload`, evaluates an exact
/// continuous G2 superellipse SDF and convex dome bezel height profile, applies Snell
/// refraction with 3-channel RGB chromatic dispersion (4 total backdrop texture taps),
/// linear Rec.709 vibrancy boost, adaptive glass tint, and directional Fresnel specular
/// with opposing caustic bounce and contact rim framing.
pub const LIQUID_GLASS_WGSL: &str = r"
@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> FretVertex {
    return fret_quad_vertex(vertex, instance, 0.0);
}

const LG_FLAG_REDUCE_TRANSPARENCY: u32 = 1u;
const LG_FLAG_INCREASE_CONTRAST: u32 = 2u;
const LG_FLAG_REDUCE_MOTION: u32 = 4u;
const LG_DEFAULT_LIGHT_ANGLE: f32 = -2.3561945;

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let item = fret_instances[input.instance];

    // Uniformly evaluate clip coverage and screen-space derivatives before any divergent control flow.
    let clip_cov = fret_clip_coverage(input, item.clip);
    let half_size = item.bounds.zw * 0.5;
    let center = item.bounds.xy + half_size;
    let p = input.point - center;
    let pixel_to_local = mat2x2<f32>(dpdx(p), dpdy(p));

    // Decode 64-byte LiquidGlassParams payload (fall back to defaults if short).
    var p0 = vec4<f32>(24.0, 4.5, 18.0, 10.0);
    var p1 = vec4<f32>(1.48, 1.0, 0.18, 0.32);
    var p2 = vec4<f32>(1.0, 1.0, 1.0, 42.0 / 255.0);
    var p3 = vec4<f32>(1.28, 0.85, LG_DEFAULT_LIGHT_ANGLE, 0.0);
    var flags = 0u;
    if fret_material_payload_len(item) >= 64u {
        p0 = fret_material_payload_vec4(item, 0u);
        p1 = fret_material_payload_vec4(item, 1u);
        p2 = fret_material_payload_vec4(item, 2u);
        p3 = fret_material_payload_vec4(item, 3u);
        flags = item.payload[3].w;
    }

    let min_half = max(min(half_size.x, half_size.y), 1e-4);
    let radius = clamp(p0.x, 0.0, min_half);
    let exponent = clamp(p0.y, 2.0, 6.0);
    let bezel_width = max(p0.z, 0.0);
    let bezel_height = max(p0.w, 0.0);
    let ior = clamp(p1.x, 1.0, 2.5);
    let refract_strength = clamp(p1.y, 0.0, 4.0);
    let dispersion = clamp(p1.z, 0.0, 1.0);
    let frost = clamp(p1.w, 0.0, 1.0);
    let tint_rgb = clamp(p2.rgb, vec3<f32>(0.0), vec3<f32>(4.0));
    let tint_alpha = clamp(p2.a, 0.0, 1.0);
    let vibrancy = clamp(p3.x, 0.0, 3.0);
    let specular = clamp(p3.y, 0.0, 3.0);
    let reduce_transparency = (flags & LG_FLAG_REDUCE_TRANSPARENCY) != 0u;
    let increase_contrast = (flags & LG_FLAG_INCREASE_CONTRAST) != 0u;
    let reduce_motion = (flags & LG_FLAG_REDUCE_MOTION) != 0u;
    let light_angle = select(p3.z, LG_DEFAULT_LIGHT_ANGLE, reduce_motion);

    // Exact continuous superellipse SDF + outward 2D unit normal + pixel AA width.
    let q = abs(p) - half_size + radius;
    let signs = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    var signed_dist: f32;
    var normal_2d: vec2<f32>;
    if exponent > 2.0 && radius > 0.0 && all(q > vec2<f32>(0.0)) {
        let edge = fret_superellipse_edge(q, vec2<f32>(radius), exponent);
        signed_dist = edge.x;
        normal_2d = edge.yz * signs;
    } else {
        let outside = max(q, vec2<f32>(0.0));
        let outer_dist = length(outside);
        signed_dist = outer_dist + min(max(q.x, q.y), 0.0) - radius;
        var n2 = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), q.x > q.y);
        if outer_dist > 0.0 {
            n2 = outside / outer_dist;
        }
        normal_2d = n2 * signs;
    }
    let aa_width = max(length(normal_2d * pixel_to_local), 1e-5);
    let edge_cov = clamp(0.5 - signed_dist / aa_width, 0.0, 1.0);
    let alpha = edge_cov * clip_cov * fret_material_opacity(item);
    if alpha <= 0.0 {
        discard;
    }

    let d = max(-signed_dist, 0.0);
    let light_2d = vec2<f32>(cos(light_angle), sin(light_angle));

    // Reduce Transparency: clean elevated solid squircle with subtle bevel border, zero backdrop reads.
    if reduce_transparency {
        let tint_luma = dot(tint_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let is_dark = tint_luma < 0.35;
        let base_surface = select(
            mix(vec3<f32>(0.76, 0.78, 0.82), tint_rgb, 0.45),
            mix(vec3<f32>(0.045, 0.048, 0.060), tint_rgb, 0.65),
            is_dark,
        );
        let vertical_grad = clamp(1.0 - (p.y / max(half_size.y, 1.0)) * 0.06, 0.94, 1.06);
        let border_band = 1.0 - smoothstep(0.65, 1.85, d);
        let light_align = dot(normal_2d, light_2d);
        let border_color = select(
            select(vec3<f32>(0.50, 0.52, 0.58), vec3<f32>(0.98, 0.99, 1.0), light_align > 0.0),
            select(vec3<f32>(0.16, 0.17, 0.21), vec3<f32>(0.42, 0.46, 0.54), light_align > 0.0),
            is_dark,
        );
        let border_strength = select(0.55, 0.92, increase_contrast);
        let solid_rgb = mix(base_surface * vertical_grad, border_color, border_band * border_strength);
        let out_solid = fret_dither_sdr(
            vec4<f32>(solid_rgb * alpha, alpha),
            input.position.xy + fret_globals.layer_origin_px,
        );
        return fret_target_color(out_solid);
    }

    // Convex squircle dome bezel height profile & exact analytic radial slope.
    let bw = max(min(bezel_width, min_half), 1.0);
    let t = clamp(d / bw, 0.0, 1.0);
    let one_minus_t = 1.0 - t;
    let one_minus_t2 = one_minus_t * one_minus_t;
    let one_minus_t4 = one_minus_t2 * one_minus_t2;
    let u = max(1.0 - one_minus_t4, 1e-4);
    let z = bezel_height * pow(u, 0.25);
    var dz_dd = 0.0;
    if t < 1.0 && bezel_height > 0.0 {
        let raw_slope = (bezel_height / bw) * (one_minus_t2 * one_minus_t) * pow(u, -0.75);
        dz_dd = min(raw_slope, 5.0);
    }
    let normal_3d = normalize(vec3<f32>(normal_2d * dz_dd, 1.0));

    // Physical Snell refraction + 3-channel RGB chromatic dispersion (4 total backdrop texture taps).
    let eta = 1.0 / ior;
    let view_ray = vec3<f32>(0.0, 0.0, -1.0);
    let refr = refract(view_ray, normal_3d, eta);
    let optical_thickness = z + bezel_height * 0.75;
    let delta_dp = (refr.xy / max(-refr.z, 0.25)) * optical_thickness * refract_strength;
    let raw_delta_px = delta_dp * fret_globals.scale_factor;
    let max_disp_px = max(min(bw * 1.4, 42.0) * fret_globals.scale_factor, 1.0);
    let disp_len = length(raw_delta_px);
    let delta_px = select(raw_delta_px, raw_delta_px * (max_disp_px / disp_len), disp_len > max_disp_px);

    let disp = select(dispersion, 0.0, increase_contrast);
    let frag_px = input.position.xy;

    // 3 sharp refracted taps (Cauchy dispersion: red bends less, blue bends more) + 1 pre-blurred frost tap.
    let sharp_r = fret_sample_backdrop_raw(frag_px + delta_px * (1.0 - disp)).r;
    let sharp_g = fret_sample_backdrop_raw(frag_px + delta_px).g;
    let sharp_b = fret_sample_backdrop_raw(frag_px + delta_px * (1.0 + disp)).b;
    let sharp_rgb = vec3<f32>(sharp_r, sharp_g, sharp_b);
    let blurred_rgb = fret_sample_backdrop_blurred(frag_px + delta_px * 0.45).rgb;

    // Keep the outer bevel crystal-refractive while blending to full frost across the interior.
    let local_frost = mix(frost * 0.35, frost, smoothstep(0.0, 0.65, t));
    var glass_rgb = mix(sharp_rgb, blurred_rgb, local_frost);

    // Linear Rec.709 vibrancy boost and adaptive glass tint.
    glass_rgb = fret_backdrop_vibrancy(glass_rgb, vibrancy);
    let bg_luma = dot(glass_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let effective_tint_a = select(
        tint_alpha,
        min(tint_alpha * 1.65 + 0.16, 0.86),
        increase_contrast,
    );
    glass_rgb = mix(glass_rgb, tint_rgb, effective_tint_a);

    // Crisp directional Fresnel specular + opposing bottom-right caustic bounce + jewel hairline rim.
    let outer_lip = 1.0 - smoothstep(0.0, 0.52, t);
    let hairline = exp(-d * 1.15);
    let inner_glow = exp(-d * 0.42);

    let light_dir = normalize(vec3<f32>(light_2d * 0.65, 0.76));
    let half_vec = normalize(light_dir + vec3<f32>(0.0, 0.0, 1.0));
    let ndh = max(dot(normal_3d, half_vec), 0.0);
    let spec_primary = pow(ndh, 44.0) * outer_lip * specular;
    let grazing = pow(1.0 - clamp(normal_3d.z, 0.0, 1.0), 3.4);
    let dir_top_left = max(dot(normal_2d, light_2d), 0.0);
    let dir_bot_right = max(dot(normal_2d, -light_2d), 0.0);
    let fresnel = grazing * (0.08 + 0.92 * dir_top_left) * specular;
    let top_crescent = (0.58 * pow(dir_top_left, 1.5) * hairline + 0.14 * dir_top_left * inner_glow + 0.08 * hairline) * specular;
    let caustic_bounce = 0.34 * pow(dir_bot_right, 2.2) * (0.65 * hairline + 0.35 * inner_glow) * specular;

    // Subtle dark contact edge on light backgrounds so the outer glass contour stays crisp.
    let contact_edge = (1.0 - smoothstep(0.0, 1.25, d)) * smoothstep(0.28, 0.85, bg_luma);
    glass_rgb *= 1.0 - 0.16 * contact_edge;

    // Add luminous cool-white specular energy along the curved bevel and hairline rim.
    let spec_tint = mix(vec3<f32>(1.0), vec3<f32>(0.93, 0.97, 1.0), 0.22);
    let total_spec = spec_primary * 0.46 + fresnel * 0.28 + top_crescent + caustic_bounce;
    var final_rgb = glass_rgb + spec_tint * total_spec;

    // Increase Contrast: crisp 1px outer contour stroke for unambiguous legibility.
    if increase_contrast {
        let contrast_stroke = 1.0 - smoothstep(0.75, 1.65, d);
        let stroke_color = select(vec3<f32>(0.98, 0.99, 1.0), vec3<f32>(0.08, 0.09, 0.12), bg_luma > 0.55);
        final_rgb = mix(final_rgb, stroke_color, contrast_stroke * 0.78);
    }

    let out_color = fret_dither_sdr(
        vec4<f32>(final_rgb * alpha, alpha),
        input.position.xy + fret_globals.layer_origin_px,
    );
    return fret_target_color(out_color);
}
";

/// Registers Fret's [`LIQUID_GLASS_MATERIAL`] across all pass targets needed to render
/// a frame with `target`: `target`, `target.backdrop_prefix()`, [`WgpuUiRenderer::isolated_layer_target`],
/// and `Rgba8UnormSrgb` (when supported on the device).
///
/// Compiles [`LIQUID_GLASS_WGSL`] through [`custom_backdrop_material_wgsl_source`] with
/// [`BackdropSampling::Blurred`], reuses the renderer's pipeline cache, and
/// requires zero extra user bind groups. Returns `MaterialId(0)` if `target` is unsupported.
pub fn register_liquid_glass_material_for_frame(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    target: PassTargetKey,
    blur_radius: f32,
    saturation: f32,
    padding: f32,
) -> MaterialId {
    if renderer.validate_target(target).is_err() {
        return MaterialId(0);
    }
    let backdrop = BackdropSampling::Blurred {
        radius: blur_radius,
        saturation,
        padding,
    }
    .sanitized();
    let policy = MaterialAdmissionPolicy::portable();
    let (composed_wgsl, reflection) =
        custom_backdrop_material_wgsl_source(LIQUID_GLASS_WGSL, "vs_main", "fs_main", &policy)
            .expect("built-in Liquid Glass WGSL must pass portable backdrop admission");
    debug_assert!(reflection.uses_fret_clip_coverage());

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(crate::debug_labels::SHADER_QUAD_MATERIAL),
        source: wgpu::ShaderSource::Wgsl(composed_wgsl.into()),
    });
    let material_layout = renderer.material_layout().clone();
    let backdrop_layout = renderer.backdrop_material_layout().clone();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(crate::debug_labels::PIPELINE_LAYOUT_QUAD_MATERIAL),
        bind_group_layouts: &[Some(&material_layout), Some(&backdrop_layout)],
        immediate_size: 0,
    });

    let candidates = [
        Some(target),
        Some(target.backdrop_prefix()),
        renderer.isolated_layer_target(),
        Some(PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb)),
    ];
    let mut targets = Vec::with_capacity(4);
    for candidate in candidates.into_iter().flatten() {
        if !targets.contains(&candidate) && renderer.validate_target(candidate).is_ok() {
            targets.push(candidate);
        }
    }

    let mut id = renderer.material_id(LIQUID_GLASS_MATERIAL);
    for pass_target in targets {
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(crate::debug_labels::PIPELINE_QUAD_MATERIAL),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: pass_target.cull_mode(),
                ..Default::default()
            },
            depth_stencil: pass_target.depth_stencil(),
            multisample: wgpu::MultisampleState {
                count: pass_target.sample_count(),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: pass_target.color_format(),
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: renderer.raw_pipeline_cache(),
        });
        let registered = renderer.register_material(
            LIQUID_GLASS_MATERIAL,
            MaterialDesc::new(pass_target, pipeline)
                .with_shader_clipping(true)
                .with_batching(false)
                .with_backdrop(backdrop),
        );
        if registered != MaterialId(0) {
            id = Some(registered);
        }
    }
    id.unwrap_or(MaterialId(0))
}

#[test]
fn liquid_glass_wgsl_passes_admission_and_naga_validation() {
    use wgpu::naga::{front::wgsl, valid};

    let policy = MaterialAdmissionPolicy::portable();
    let (composed, reflection) =
        custom_backdrop_material_wgsl_source(LIQUID_GLASS_WGSL, "vs_main", "fs_main", &policy)
            .expect("Liquid Glass shader must satisfy portable backdrop admission");
    assert!(reflection.uses_fret_clip_coverage());
    assert!(reflection.bindings().is_empty());

    let module = wgsl::parse_str(&composed)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&composed)));
    valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
        .validate(&module)
        .expect("Liquid Glass composed WGSL must validate cleanly in Naga");
}
