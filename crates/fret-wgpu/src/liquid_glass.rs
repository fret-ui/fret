//! GPU Liquid Glass custom backdrop materials built on [`crate::QUAD_BACKDROP_SHADER_PRELUDE`].
//!
//! Includes both the single-capsule [`LIQUID_GLASS_MATERIAL`] (zero extra user bind groups)
//! and the multi-capsule smooth-minimum morphing [`LIQUID_GLASS_MORPH_MATERIAL`] (Group 2
//! uniform buffer holding up to 8 superellipse capsules). Both shaders share the same
//! physical Snell refraction, Cauchy RGB chromatic dispersion, convex squircle dome bevel,
//! colored caustic contact shadow inside the 22dp shadow apron, and accessibility flags.

use std::num::NonZeroU64;

use crate::{BackdropSampling, MaterialDesc, PassTargetKey, WgpuUiRenderer};
use fret_render::{MaterialAdmissionPolicy, MaterialId, custom_backdrop_material_wgsl_source};

pub use fret_render::liquid_glass::{
    LIQUID_GLASS_FLAG_CAUSTIC_SHADOW, LIQUID_GLASS_MATERIAL, LIQUID_GLASS_MORPH_MATERIAL,
    LIQUID_GLASS_MORPH_MAX_SHAPES, LIQUID_GLASS_SHADOW_PADDING, LiquidGlassCapsule,
    LiquidGlassMorphGroup, LiquidGlassParams,
};

const LIQUID_GLASS_MORPH_UNIFORM_BYTES: u64 = 272;

/// WGSL shader source for Fret's physical Liquid Glass backdrop material.
///
/// Authored against [`fret_render::QUAD_BACKDROP_SHADER_PRELUDE`]. Expands the draw quad by
/// [`LIQUID_GLASS_SHADOW_PADDING`] (`22.0` logical dp) for the optional colored caustic contact
/// shadow, decodes the 64-byte [`LiquidGlassParams`] payload from `FretMaterialInstance.payload`,
/// evaluates an exact continuous G2 superellipse SDF and convex dome bezel height profile, applies
/// Snell refraction with 3-channel RGB chromatic dispersion (4 total backdrop texture taps),
/// linear Rec.709 vibrancy boost, adaptive glass tint, and directional Fresnel specular with
/// opposing caustic bounce and contact rim framing.
pub const LIQUID_GLASS_WGSL: &str = r"
@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> FretVertex {
    return fret_quad_vertex(vertex, instance, 22.0);
}

const LG_FLAG_REDUCE_TRANSPARENCY: u32 = 1u;
const LG_FLAG_INCREASE_CONTRAST: u32 = 2u;
const LG_FLAG_REDUCE_MOTION: u32 = 4u;
const LG_FLAG_CAUSTIC_SHADOW: u32 = 8u;
const LG_DEFAULT_LIGHT_ANGLE: f32 = -2.3561945;

fn lg_superellipse_sdf(
    p: vec2<f32>,
    half_size: vec2<f32>,
    radius: f32,
    exponent: f32,
) -> vec3<f32> {
    let q = abs(p) - half_size + radius;
    let signs = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if exponent > 2.0 && radius > 0.0 && all(q > vec2<f32>(0.0)) {
        let edge = fret_superellipse_edge(q, vec2<f32>(radius), exponent);
        return vec3<f32>(edge.x, edge.yz * signs);
    }
    let outside = max(q, vec2<f32>(0.0));
    let outer_dist = length(outside);
    let signed_dist = outer_dist + min(max(q.x, q.y), 0.0) - radius;
    var n2 = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), q.x > q.y);
    if outer_dist > 0.0 {
        n2 = outside / outer_dist;
    }
    return vec3<f32>(signed_dist, n2 * signs);
}

fn lg_eval_caustic_shadow(
    signed_dist: f32,
    sd_shadow: f32,
    frag_px: vec2<f32>,
    reduce_transparency: bool,
) -> vec4<f32> {
    let apron_fade = 1.0 - smoothstep(13.0, 21.5, signed_dist);
    let ambient_spread = exp(-max(sd_shadow, 0.0) * 0.14);
    let contact_occ = exp(-max(signed_dist, 0.0) * 0.45);
    let shadow_alpha = clamp((ambient_spread * 0.30 + contact_occ * 0.18) * apron_fade, 0.0, 0.48);
    var shadow_rgb = vec3<f32>(0.01, 0.015, 0.03);
    if !reduce_transparency && shadow_alpha > 1e-4 {
        let blurred_bg = fret_sample_backdrop_blurred(frag_px).rgb;
        let vibrant_caustic = fret_backdrop_vibrancy(blurred_bg, 1.50);
        shadow_rgb = mix(vec3<f32>(0.01, 0.015, 0.03), vibrant_caustic, 0.26);
    }
    return vec4<f32>(shadow_rgb, shadow_alpha);
}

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
    let caustic_shadow = (flags & LG_FLAG_CAUSTIC_SHADOW) != 0u;
    let light_angle = select(p3.z, LG_DEFAULT_LIGHT_ANGLE, reduce_motion);

    let mask = clip_cov * fret_material_opacity(item);
    if mask <= 0.0 {
        discard;
    }

    // Exact continuous superellipse SDF + outward 2D unit normal + pixel AA width.
    let sdf = lg_superellipse_sdf(p, half_size, radius, exponent);
    let signed_dist = sdf.x;
    let normal_2d = sdf.yz;
    let aa_width = max(length(normal_2d * pixel_to_local), 1e-5);
    let edge_cov = clamp(0.5 - signed_dist / aa_width, 0.0, 1.0);
    let frag_px = input.position.xy;

    var shadow = vec4<f32>(0.0);
    if caustic_shadow && edge_cov < 1.0 {
        let sd_shadow = lg_superellipse_sdf(p - vec2<f32>(0.0, 6.0), half_size, radius, exponent).x;
        shadow = lg_eval_caustic_shadow(signed_dist, sd_shadow, frag_px, reduce_transparency);
    }

    if edge_cov <= 0.0 {
        if shadow.a <= 1e-4 {
            discard;
        }
        let s_alpha = shadow.a * mask;
        let out_shadow = fret_dither_sdr(
            vec4<f32>(shadow.rgb * s_alpha, s_alpha),
            frag_px + fret_globals.layer_origin_px,
        );
        return fret_target_color(out_shadow);
    }

    let d = max(-signed_dist, 0.0);
    let light_2d = vec2<f32>(cos(light_angle), sin(light_angle));

    var final_rgb: vec3<f32>;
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
        final_rgb = mix(base_surface * vertical_grad, border_color, border_band * border_strength);
    } else {
        // Smooth singularity-free C2 convex dome bezel + Apple dual-zone outer color wrap.
        let bw = max(min(bezel_width, min_half), 1.0);
        let t = clamp(d / bw, 0.0, 1.0);
        let one_minus_t = 1.0 - t;
        let one_minus_t2 = one_minus_t * one_minus_t;
        let one_minus_t3 = one_minus_t2 * one_minus_t;
        let h = 1.0 - one_minus_t2 * one_minus_t2;
        let dz_dd = (bezel_height / bw) * 4.2 * one_minus_t3 * smoothstep(0.0, 0.12, t);
        let normal_3d = normalize(vec3<f32>(normal_2d * dz_dd, 1.0));

        // Dual-zone Snell refraction: smooth inward lens magnification + subtle outer-lip wrap.
        let eta = 1.0 / ior;
        let view_ray = vec3<f32>(0.0, 0.0, -1.0);
        let refr = refract(view_ray, normal_3d, eta);
        let optical_thickness = bezel_height * (0.45 + 0.55 * h);
        let inner_delta_dp = (refr.xy / max(-refr.z, 0.35)) * optical_thickness * refract_strength;
        let outer_zone = (1.0 - smoothstep(0.0, 0.22, t)) * smoothstep(0.0, 0.025, t);
        let outer_wrap_dp = normal_2d * (outer_zone * bezel_height * 0.26 * refract_strength);
        let raw_delta_px = (inner_delta_dp + outer_wrap_dp) * fret_globals.scale_factor;
        let max_disp_px = max(min(bw * 1.15, 28.0) * fret_globals.scale_factor, 1.0);
        let disp_len = length(raw_delta_px);
        let delta_px = select(raw_delta_px, raw_delta_px * (max_disp_px / disp_len), disp_len > max_disp_px);

        let disp = select(dispersion, 0.0, increase_contrast);

        // Co-aligned 4-tap sampling with zero sharp/blur offset ghosting:
        // .clear uses 3 sharp Cauchy taps + 1 aligned blurred tap;
        // .regular (high frost) uses 3 blurred Cauchy taps + 1 aligned sharp tap.
        var glass_rgb: vec3<f32>;
        if frost >= 0.70 {
            let blur_r = fret_sample_backdrop_blurred(frag_px + delta_px * (1.0 - disp)).r;
            let blur_g = fret_sample_backdrop_blurred(frag_px + delta_px).g;
            let blur_b = fret_sample_backdrop_blurred(frag_px + delta_px * (1.0 + disp)).b;
            let blurred_rgb = vec3<f32>(blur_r, blur_g, blur_b);
            let sharp_rgb = fret_sample_backdrop_raw(frag_px + delta_px).rgb;
            glass_rgb = mix(sharp_rgb, blurred_rgb, frost);
        } else {
            let sharp_r = fret_sample_backdrop_raw(frag_px + delta_px * (1.0 - disp)).r;
            let sharp_g = fret_sample_backdrop_raw(frag_px + delta_px).g;
            let sharp_b = fret_sample_backdrop_raw(frag_px + delta_px * (1.0 + disp)).b;
            let sharp_rgb = vec3<f32>(sharp_r, sharp_g, sharp_b);
            let blurred_rgb = fret_sample_backdrop_blurred(frag_px + delta_px).rgb;
            glass_rgb = mix(sharp_rgb, blurred_rgb, frost);
        }

        // Apple vibrancy + blackColorLift / whiteColorLift tone adaptation + Beer-Lambert glass tint.
        glass_rgb = fret_backdrop_vibrancy(glass_rgb, vibrancy);
        let bg_luma = dot(glass_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let effective_tint_a = select(
            tint_alpha,
            min(tint_alpha * 1.65 + 0.16, 0.86),
            increase_contrast,
        );
        let tint_luma = dot(tint_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        if increase_contrast {
            glass_rgb = mix(glass_rgb, tint_rgb, effective_tint_a);
        } else if tint_luma >= 0.45 {
            // Luminous black lift keeps deep backdrops from collapsing to mud while leaving
            // un-frosted transparent test glass strictly zero-offset on pure black.
            let lift_weight = max(frost, effective_tint_a);
            let black_lift = 0.014 * lift_weight;
            glass_rgb = glass_rgb + vec3<f32>(black_lift) * (vec3<f32>(1.0) - min(glass_rgb, vec3<f32>(1.0)));
            let adaptive_sheen = effective_tint_a * mix(0.46, 0.22, smoothstep(0.15, 0.85, bg_luma));
            glass_rgb = glass_rgb + tint_rgb * adaptive_sheen * (vec3<f32>(1.0) - min(glass_rgb, vec3<f32>(1.0)) * 0.45);
        } else {
            let absorb = mix(vec3<f32>(1.0), tint_rgb * 2.0 + vec3<f32>(0.10), effective_tint_a);
            glass_rgb = glass_rgb * absorb + tint_rgb * (effective_tint_a * 0.28) + vec3<f32>(0.008 * max(frost, effective_tint_a));
        }

        // Apple CASDFGlassHighlightEffect: razor-thin 1.2dp +45/-135 dual-arc curvature 1.7,
        // tinted by the vibrant backdrop color rather than flat opaque white.
        let outer_lip = 1.0 - smoothstep(0.0, 0.42, t);
        let lip = exp(-d * 2.35);
        let arc_tl = pow(max(dot(normal_2d, light_2d), 0.0), 1.7);
        let arc_br = pow(max(dot(normal_2d, -light_2d), 0.0), 1.7);

        let meniscus_band = smoothstep(0.04, 0.22, t) * (1.0 - smoothstep(0.22, 0.58, t));
        glass_rgb *= 1.0 - 0.07 * meniscus_band * (1.0 - frost * 0.55);

        let light_dir = normalize(vec3<f32>(light_2d * 0.65, 0.76));
        let half_vec = normalize(light_dir + vec3<f32>(0.0, 0.0, 1.0));
        let ndh = max(dot(normal_3d, half_vec), 0.0);
        let spec_primary = pow(ndh, 40.0) * outer_lip * 0.20 * specular;
        let grazing = pow(1.0 - clamp(normal_3d.z, 0.0, 1.0), 3.0);
        let fresnel = grazing * (0.24 * arc_tl + 0.14 * arc_br) * specular;
        let chrome_rim = (0.52 * arc_tl + 0.34 * arc_br + 0.05) * lip * specular;

        // Delicate dark contact edge only on very bright backgrounds so clear glass stays crisply framed.
        let contact_edge = (1.0 - smoothstep(0.0, 1.15, d)) * smoothstep(0.45, 0.92, bg_luma);
        glass_rgb *= 1.0 - 0.09 * contact_edge;

        // Backdrop-tinted vibrant highlight (replaces flat chalky white outline).
        let spec_tint = mix(
            clamp(glass_rgb * 1.55 + vec3<f32>(0.32), vec3<f32>(0.32), vec3<f32>(1.15)),
            vec3<f32>(1.0),
            0.55,
        );
        let total_spec = spec_primary + fresnel + chrome_rim;
        final_rgb = glass_rgb + spec_tint * total_spec;

        // Increase Contrast: crisp 1px outer contour stroke for unambiguous legibility.
        if increase_contrast {
            let contrast_stroke = 1.0 - smoothstep(0.75, 1.65, d);
            let stroke_color = select(vec3<f32>(0.98, 0.99, 1.0), vec3<f32>(0.08, 0.09, 0.12), bg_luma > 0.55);
            final_rgb = mix(final_rgb, stroke_color, contrast_stroke * 0.78);
        }
    }

    // Premultiplied src_over composite of glass body over caustic shadow.
    let one_minus_edge = 1.0 - edge_cov;
    let out_rgb_premul = final_rgb * edge_cov + shadow.rgb * shadow.a * one_minus_edge;
    let out_alpha = edge_cov + shadow.a * one_minus_edge;
    let out_color = fret_dither_sdr(
        vec4<f32>(out_rgb_premul * mask, out_alpha * mask),
        frag_px + fret_globals.layer_origin_px,
    );
    return fret_target_color(out_color);
}
";

/// WGSL shader source for Fret's multi-capsule smooth-minimum (`smin`) Liquid Glass morph material.
///
/// Authored against [`fret_render::QUAD_BACKDROP_SHADER_PRELUDE`] plus a 272-byte Group 2 uniform
/// block (`@group(2) @binding(0) var<uniform> morph_group: LiquidGlassMorphUniform;`). Evaluates
/// exact polynomial smooth-minimum SDF and analytic blended gradients across up to 8 superellipse
/// capsules with zero `dpdx`/`dpdy` gradient artifacts, then applies the full Liquid Glass optical
/// model (convex squircle dome bevel, Snell refraction, Cauchy RGB dispersion, vibrancy, directional
/// Fresnel specular, caustic bounce, colored caustic contact shadow, and all accessibility flags).
pub const LIQUID_GLASS_MORPH_WGSL: &str = r"
struct LiquidGlassMorphCapsule {
    center_half: vec4<f32>,
    params: vec4<f32>,
}

struct LiquidGlassMorphUniform {
    header: vec4<u32>,
    shapes: array<LiquidGlassMorphCapsule, 8>,
}

@group(2) @binding(0) var<uniform> morph_group: LiquidGlassMorphUniform;

@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> FretVertex {
    return fret_quad_vertex(vertex, instance, 22.0);
}

const LG_FLAG_REDUCE_TRANSPARENCY: u32 = 1u;
const LG_FLAG_INCREASE_CONTRAST: u32 = 2u;
const LG_FLAG_REDUCE_MOTION: u32 = 4u;
const LG_FLAG_CAUSTIC_SHADOW: u32 = 8u;
const LG_DEFAULT_LIGHT_ANGLE: f32 = -2.3561945;

fn lg_capsule_sdf(point: vec2<f32>, cap: LiquidGlassMorphCapsule) -> vec3<f32> {
    let half_size = max(cap.center_half.zw, vec2<f32>(1e-4));
    let p = point - cap.center_half.xy;
    let min_half = min(half_size.x, half_size.y);
    let radius = clamp(cap.params.x, 0.0, min_half);
    let exponent = clamp(cap.params.y, 2.0, 6.0);
    let q = abs(p) - half_size + radius;
    let signs = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if exponent > 2.0 && radius > 0.0 && all(q > vec2<f32>(0.0)) {
        let edge = fret_superellipse_edge(q, vec2<f32>(radius), exponent);
        return vec3<f32>(edge.x, edge.yz * signs);
    }
    let outside = max(q, vec2<f32>(0.0));
    let outer_dist = length(outside);
    let signed_dist = outer_dist + min(max(q.x, q.y), 0.0) - radius;
    var n2 = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), q.x > q.y);
    if outer_dist > 0.0 {
        n2 = outside / outer_dist;
    }
    return vec3<f32>(signed_dist, n2 * signs);
}

// Returns vec4(signed_dist, raw_grad.x, raw_grad.y, blended_min_half).
fn lg_morph_eval(point: vec2<f32>) -> vec4<f32> {
    let count = min(morph_group.header.x, 8u);
    if count == 0u {
        return vec4<f32>(1e9, 0.0, -1.0, 1.0);
    }
    let k = max(bitcast<f32>(morph_group.header.y), 0.0);
    let first = morph_group.shapes[0u];
    let first_sdf = lg_capsule_sdf(point, first);
    var d_acc = first_sdf.x;
    var g_acc = first_sdf.yz;
    var min_half_acc = max(min(first.center_half.z, first.center_half.w), 1e-4);

    for (var i = 1u; i < count; i = i + 1u) {
        let cap = morph_group.shapes[i];
        let sdf = lg_capsule_sdf(point, cap);
        let d2 = sdf.x;
        let g2 = sdf.yz;
        let cap_min_half = max(min(cap.center_half.z, cap.center_half.w), 1e-4);
        if k > 1e-5 {
            let h = max(k - abs(d_acc - d2), 0.0) / k;
            let w = select(0.5 * h, 1.0 - 0.5 * h, d_acc < d2);
            d_acc = min(d_acc, d2) - 0.25 * k * h * h;
            g_acc = g_acc * w + g2 * (1.0 - w);
            min_half_acc = min_half_acc * w + cap_min_half * (1.0 - w);
        } else if d2 < d_acc {
            d_acc = d2;
            g_acc = g2;
            min_half_acc = cap_min_half;
        }
    }
    return vec4<f32>(d_acc, g_acc.x, g_acc.y, min_half_acc);
}

fn lg_morph_caustic_shadow(
    signed_dist: f32,
    sd_shadow: f32,
    frag_px: vec2<f32>,
    reduce_transparency: bool,
) -> vec4<f32> {
    let apron_fade = 1.0 - smoothstep(13.0, 21.5, signed_dist);
    let ambient_spread = exp(-max(sd_shadow, 0.0) * 0.14);
    let contact_occ = exp(-max(signed_dist, 0.0) * 0.45);
    let shadow_alpha = clamp((ambient_spread * 0.30 + contact_occ * 0.18) * apron_fade, 0.0, 0.48);
    var shadow_rgb = vec3<f32>(0.01, 0.015, 0.03);
    if !reduce_transparency && shadow_alpha > 1e-4 {
        let blurred_bg = fret_sample_backdrop_blurred(frag_px).rgb;
        let vibrant_caustic = fret_backdrop_vibrancy(blurred_bg, 1.50);
        shadow_rgb = mix(vec3<f32>(0.01, 0.015, 0.03), vibrant_caustic, 0.26);
    }
    return vec4<f32>(shadow_rgb, shadow_alpha);
}

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let item = fret_instances[input.instance];

    // Uniformly evaluate clip coverage and affine screen-to-local Jacobian before divergent flow.
    let clip_cov = fret_clip_coverage(input, item.clip);
    let pixel_to_local = mat2x2<f32>(dpdx(input.point), dpdy(input.point));
    let half_size = item.bounds.zw * 0.5;
    let center = item.bounds.xy + half_size;
    let p_bounds = input.point - center;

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
    let caustic_shadow = (flags & LG_FLAG_CAUSTIC_SHADOW) != 0u;
    let light_angle = select(p3.z, LG_DEFAULT_LIGHT_ANGLE, reduce_motion);

    let mask = clip_cov * fret_material_opacity(item);
    if mask <= 0.0 || morph_group.header.x == 0u {
        discard;
    }

    let eval = lg_morph_eval(input.point);
    let signed_dist = eval.x;
    let raw_grad = eval.yz;
    let min_half = eval.w;
    let grad_len = length(raw_grad);
    let normal_2d = select(vec2<f32>(0.0, -1.0), raw_grad / grad_len, grad_len > 1e-5);

    // Analytic implicit-surface AA width (exact 1px footprint even along pinched molten necks).
    let aa_grad = select(normal_2d, raw_grad, grad_len > 1e-3);
    let aa_width = max(length(aa_grad * pixel_to_local), 1e-5);
    let edge_cov = clamp(0.5 - signed_dist / aa_width, 0.0, 1.0);
    let frag_px = input.position.xy;

    var shadow = vec4<f32>(0.0);
    if caustic_shadow && edge_cov < 1.0 {
        let sd_shadow = lg_morph_eval(input.point - vec2<f32>(0.0, 6.0)).x;
        shadow = lg_morph_caustic_shadow(signed_dist, sd_shadow, frag_px, reduce_transparency);
    }

    if edge_cov <= 0.0 {
        if shadow.a <= 1e-4 {
            discard;
        }
        let s_alpha = shadow.a * mask;
        let out_shadow = fret_dither_sdr(
            vec4<f32>(shadow.rgb * s_alpha, s_alpha),
            frag_px + fret_globals.layer_origin_px,
        );
        return fret_target_color(out_shadow);
    }

    let d = max(-signed_dist, 0.0);
    let light_2d = vec2<f32>(cos(light_angle), sin(light_angle));
    let rim_dir_weight = smoothstep(0.0, 0.25, grad_len);

    var final_rgb: vec3<f32>;
    if reduce_transparency {
        let tint_luma = dot(tint_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let is_dark = tint_luma < 0.35;
        let base_surface = select(
            mix(vec3<f32>(0.76, 0.78, 0.82), tint_rgb, 0.45),
            mix(vec3<f32>(0.045, 0.048, 0.060), tint_rgb, 0.65),
            is_dark,
        );
        let vertical_grad = clamp(1.0 - (p_bounds.y / max(half_size.y, 1.0)) * 0.06, 0.94, 1.06);
        let border_band = 1.0 - smoothstep(0.65, 1.85, d);
        let light_align = dot(normal_2d, light_2d) * rim_dir_weight;
        let border_color = select(
            select(vec3<f32>(0.50, 0.52, 0.58), vec3<f32>(0.98, 0.99, 1.0), light_align > 0.0),
            select(vec3<f32>(0.16, 0.17, 0.21), vec3<f32>(0.42, 0.46, 0.54), light_align > 0.0),
            is_dark,
        );
        let border_strength = select(0.55, 0.92, increase_contrast);
        final_rgb = mix(base_surface * vertical_grad, border_color, border_band * border_strength);
    } else {
        // Smooth singularity-free C2 convex dome bezel + saddle-safe Apple dual-zone outer wrap.
        let bw = max(min(bezel_width, min_half), 1.0);
        let t = clamp(d / bw, 0.0, 1.0);
        let one_minus_t = 1.0 - t;
        let one_minus_t2 = one_minus_t * one_minus_t;
        let one_minus_t3 = one_minus_t2 * one_minus_t;
        let h = 1.0 - one_minus_t2 * one_minus_t2;
        let dz_dd = (bezel_height / bw) * 4.2 * one_minus_t3 * smoothstep(0.0, 0.12, t);
        // Scale slope by clamped true gradient magnitude so interior liquid saddles stay G1-smooth.
        let slope_scale = min(grad_len, 1.0);
        let normal_3d = normalize(vec3<f32>(normal_2d * (dz_dd * slope_scale), 1.0));

        // Dual-zone Snell refraction + 3-channel RGB Cauchy dispersion (4 total backdrop taps).
        let eta = 1.0 / ior;
        let view_ray = vec3<f32>(0.0, 0.0, -1.0);
        let refr = refract(view_ray, normal_3d, eta);
        let optical_thickness = bezel_height * (0.45 + 0.55 * h);
        let inner_delta_dp = (refr.xy / max(-refr.z, 0.35)) * optical_thickness * refract_strength;
        let outer_zone = (1.0 - smoothstep(0.0, 0.22, t)) * smoothstep(0.0, 0.025, t);
        let outer_wrap_dp = normal_2d * (outer_zone * bezel_height * 0.26 * refract_strength * slope_scale);
        let raw_delta_px = (inner_delta_dp + outer_wrap_dp) * fret_globals.scale_factor;
        let max_disp_px = max(min(bw * 1.15, 28.0) * fret_globals.scale_factor, 1.0);
        let disp_len = length(raw_delta_px);
        let delta_px = select(raw_delta_px, raw_delta_px * (max_disp_px / disp_len), disp_len > max_disp_px);

        let disp = select(dispersion, 0.0, increase_contrast);

        var glass_rgb: vec3<f32>;
        if frost >= 0.70 {
            let blur_r = fret_sample_backdrop_blurred(frag_px + delta_px * (1.0 - disp)).r;
            let blur_g = fret_sample_backdrop_blurred(frag_px + delta_px).g;
            let blur_b = fret_sample_backdrop_blurred(frag_px + delta_px * (1.0 + disp)).b;
            let blurred_rgb = vec3<f32>(blur_r, blur_g, blur_b);
            let sharp_rgb = fret_sample_backdrop_raw(frag_px + delta_px).rgb;
            glass_rgb = mix(sharp_rgb, blurred_rgb, frost);
        } else {
            let sharp_r = fret_sample_backdrop_raw(frag_px + delta_px * (1.0 - disp)).r;
            let sharp_g = fret_sample_backdrop_raw(frag_px + delta_px).g;
            let sharp_b = fret_sample_backdrop_raw(frag_px + delta_px * (1.0 + disp)).b;
            let sharp_rgb = vec3<f32>(sharp_r, sharp_g, sharp_b);
            let blurred_rgb = fret_sample_backdrop_blurred(frag_px + delta_px).rgb;
            glass_rgb = mix(sharp_rgb, blurred_rgb, frost);
        }

        glass_rgb = fret_backdrop_vibrancy(glass_rgb, vibrancy);
        let bg_luma = dot(glass_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let effective_tint_a = select(
            tint_alpha,
            min(tint_alpha * 1.65 + 0.16, 0.86),
            increase_contrast,
        );
        let tint_luma = dot(tint_rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        if increase_contrast {
            glass_rgb = mix(glass_rgb, tint_rgb, effective_tint_a);
        } else if tint_luma >= 0.45 {
            let lift_weight = max(frost, effective_tint_a);
            let black_lift = 0.014 * lift_weight;
            glass_rgb = glass_rgb + vec3<f32>(black_lift) * (vec3<f32>(1.0) - min(glass_rgb, vec3<f32>(1.0)));
            let adaptive_sheen = effective_tint_a * mix(0.46, 0.22, smoothstep(0.15, 0.85, bg_luma));
            glass_rgb = glass_rgb + tint_rgb * adaptive_sheen * (vec3<f32>(1.0) - min(glass_rgb, vec3<f32>(1.0)) * 0.45);
        } else {
            let absorb = mix(vec3<f32>(1.0), tint_rgb * 2.0 + vec3<f32>(0.10), effective_tint_a);
            glass_rgb = glass_rgb * absorb + tint_rgb * (effective_tint_a * 0.28) + vec3<f32>(0.008 * max(frost, effective_tint_a));
        }

        // Apple CASDFGlassHighlightEffect: razor-thin 1.2dp +45/-135 dual-arc curvature 1.7.
        let outer_lip = 1.0 - smoothstep(0.0, 0.42, t);
        let lip = exp(-d * 2.35);
        let arc_tl = pow(max(dot(normal_2d, light_2d), 0.0) * rim_dir_weight, 1.7);
        let arc_br = pow(max(dot(normal_2d, -light_2d), 0.0) * rim_dir_weight, 1.7);

        let meniscus_band = smoothstep(0.04, 0.22, t) * (1.0 - smoothstep(0.22, 0.58, t));
        glass_rgb *= 1.0 - 0.07 * meniscus_band * (1.0 - frost * 0.55);

        let light_dir = normalize(vec3<f32>(light_2d * 0.65, 0.76));
        let half_vec = normalize(light_dir + vec3<f32>(0.0, 0.0, 1.0));
        let ndh = max(dot(normal_3d, half_vec), 0.0);
        let spec_primary = pow(ndh, 40.0) * outer_lip * 0.20 * specular;
        let grazing = pow(1.0 - clamp(normal_3d.z, 0.0, 1.0), 3.0);
        let fresnel = grazing * (0.24 * arc_tl + 0.14 * arc_br) * specular;
        let chrome_rim = (0.52 * arc_tl + 0.34 * arc_br + 0.05) * lip * specular;

        let contact_edge = (1.0 - smoothstep(0.0, 1.15, d)) * smoothstep(0.45, 0.92, bg_luma);
        glass_rgb *= 1.0 - 0.09 * contact_edge;

        let spec_tint = mix(
            clamp(glass_rgb * 1.55 + vec3<f32>(0.32), vec3<f32>(0.32), vec3<f32>(1.15)),
            vec3<f32>(1.0),
            0.55,
        );
        let total_spec = spec_primary + fresnel + chrome_rim;
        final_rgb = glass_rgb + spec_tint * total_spec;

        if increase_contrast {
            let contrast_stroke = 1.0 - smoothstep(0.75, 1.65, d);
            let stroke_color = select(vec3<f32>(0.98, 0.99, 1.0), vec3<f32>(0.08, 0.09, 0.12), bg_luma > 0.55);
            final_rgb = mix(final_rgb, stroke_color, contrast_stroke * 0.78);
        }
    }

    let one_minus_edge = 1.0 - edge_cov;
    let out_rgb_premul = final_rgb * edge_cov + shadow.rgb * shadow.a * one_minus_edge;
    let out_alpha = edge_cov + shadow.a * one_minus_edge;
    let out_color = fret_dither_sdr(
        vec4<f32>(out_rgb_premul * mask, out_alpha * mask),
        frag_px + fret_globals.layer_origin_px,
    );
    return fret_target_color(out_color);
}
";

/// GPU uniform buffer and Group 2 bind group backing [`LIQUID_GLASS_MORPH_MATERIAL`].
///
/// Created by [`register_liquid_glass_morph_material_for_frame`]. Call [`Self::update`] each
/// frame to upload updated capsule positions and `smooth_k` with zero heap or GPU allocations.
#[derive(Debug)]
pub struct LiquidGlassMorphBinding {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl LiquidGlassMorphBinding {
    /// Uploads `group`'s 272-byte uniform payload into the GPU buffer without allocating.
    pub fn update(&self, queue: &wgpu::Queue, group: &LiquidGlassMorphGroup) {
        let bytes = group.to_uniform_bytes();
        queue.write_buffer(&self.buffer, 0, &bytes);
    }

    /// Returns the underlying Group 2 bind group.
    #[must_use]
    pub const fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// Returns the underlying 272-byte GPU uniform buffer.
    #[must_use]
    pub const fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }
}

/// Registers Fret's [`LIQUID_GLASS_MATERIAL`] across all pass targets needed to render
/// a frame with `target`: `target`, `target.backdrop_prefix()`, [`WgpuUiRenderer::isolated_layer_target`],
/// and `Rgba8UnormSrgb` (when supported on the device).
///
/// Compiles [`LIQUID_GLASS_WGSL`] through [`custom_backdrop_material_wgsl_source`] with
/// [`BackdropSampling::Blurred`] and [`LIQUID_GLASS_SHADOW_PADDING`], reuses the renderer's
/// pipeline cache, and requires zero extra user bind groups. Returns `MaterialId(0)` if
/// `target` is unsupported.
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
    let capture_padding = if padding.is_finite() {
        padding.max(48.0)
    } else {
        48.0
    };
    let backdrop = BackdropSampling::Blurred {
        radius: blur_radius,
        saturation,
        padding: capture_padding,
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
                .with_padding(LIQUID_GLASS_SHADOW_PADDING)
                .with_backdrop(backdrop),
        );
        if registered != MaterialId(0) {
            id = Some(registered);
        }
    }
    id.unwrap_or(MaterialId(0))
}

/// Registers Fret's multi-capsule morphing [`LIQUID_GLASS_MORPH_MATERIAL`] across all pass
/// targets needed to render a frame with `target`: `target`, `target.backdrop_prefix()`,
/// [`WgpuUiRenderer::isolated_layer_target`], and `Rgba8UnormSrgb` (when supported).
///
/// Creates the 272-byte Group 2 uniform buffer and bind group wrapped in
/// [`LiquidGlassMorphBinding`], registers [`LIQUID_GLASS_MORPH_WGSL`] with
/// [`BackdropSampling::Blurred`] and [`LIQUID_GLASS_SHADOW_PADDING`], and binds Group 2 across
/// all registered targets via [`WgpuUiRenderer::set_material_bind_group_all_targets`].
/// Returns `None` if `target` is unsupported.
pub fn register_liquid_glass_morph_material_for_frame(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    target: PassTargetKey,
    blur_radius: f32,
    saturation: f32,
    padding: f32,
) -> Option<(MaterialId, LiquidGlassMorphBinding)> {
    if renderer.validate_target(target).is_err() {
        return None;
    }
    let capture_padding = if padding.is_finite() {
        padding.max(48.0)
    } else {
        48.0
    };
    let backdrop = BackdropSampling::Blurred {
        radius: blur_radius,
        saturation,
        padding: capture_padding,
    }
    .sanitized();
    let policy = MaterialAdmissionPolicy::portable();
    let (composed_wgsl, reflection) = custom_backdrop_material_wgsl_source(
        LIQUID_GLASS_MORPH_WGSL,
        "vs_main",
        "fs_main",
        &policy,
    )
    .expect("built-in Liquid Glass Morph WGSL must pass portable backdrop admission");
    debug_assert!(reflection.uses_fret_clip_coverage());

    let morph_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fret.wgpu.liquid_glass_morph.bind_group_layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(LIQUID_GLASS_MORPH_UNIFORM_BYTES),
            },
            count: None,
        }],
    });
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("fret.wgpu.liquid_glass_morph.uniform"),
        size: LIQUID_GLASS_MORPH_UNIFORM_BYTES,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("fret.wgpu.liquid_glass_morph.bind_group"),
        layout: &morph_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(crate::debug_labels::SHADER_QUAD_MATERIAL),
        source: wgpu::ShaderSource::Wgsl(composed_wgsl.into()),
    });
    let material_layout = renderer.material_layout().clone();
    let backdrop_layout = renderer.backdrop_material_layout().clone();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(crate::debug_labels::PIPELINE_LAYOUT_QUAD_MATERIAL),
        bind_group_layouts: &[
            Some(&material_layout),
            Some(&backdrop_layout),
            Some(&morph_layout),
        ],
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

    let mut id = renderer.material_id(LIQUID_GLASS_MORPH_MATERIAL);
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
            LIQUID_GLASS_MORPH_MATERIAL,
            MaterialDesc::new(pass_target, pipeline)
                .with_shader_clipping(true)
                .with_batching(false)
                .with_padding(LIQUID_GLASS_SHADOW_PADDING)
                .with_backdrop(backdrop)
                .with_bind_group_layouts(&[&morph_layout]),
        );
        if registered != MaterialId(0) {
            id = Some(registered);
        }
    }

    let id = id.filter(|&registered| registered != MaterialId(0))?;
    let updated = renderer.set_material_bind_group_all_targets(id, 2, bind_group.clone());
    debug_assert!(updated > 0);
    Some((id, LiquidGlassMorphBinding { buffer, bind_group }))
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

#[test]
fn liquid_glass_morph_wgsl_passes_admission_and_naga_validation() {
    use wgpu::naga::{front::wgsl, valid};

    let policy = MaterialAdmissionPolicy::portable();
    let (composed, reflection) = custom_backdrop_material_wgsl_source(
        LIQUID_GLASS_MORPH_WGSL,
        "vs_main",
        "fs_main",
        &policy,
    )
    .expect("Liquid Glass Morph shader must satisfy portable backdrop admission");
    assert!(reflection.uses_fret_clip_coverage());
    assert_eq!(reflection.bindings().len(), 1);
    assert_eq!(reflection.bindings()[0].group(), 2);
    assert_eq!(reflection.bindings()[0].binding(), 0);

    let module = wgsl::parse_str(&composed)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&composed)));
    valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
        .validate(&module)
        .expect("Liquid Glass Morph composed WGSL must validate cleanly in Naga");
}
