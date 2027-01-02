//! Shared frame, quad and glyph shader sources.

// Keep the frame layout shared by the public ABI and the backend's private primitive shaders.
macro_rules! frame_prelude {
    ($trailing_globals:literal) => { concat!(
        r"
struct FretGlobals {
    view_proj: mat4x4<f32>,
    local_transform: mat4x4<f32>,
    viewport_size: vec2<f32>,
    attachment_size: vec2<f32>,
    scale_factor: f32,
    hdr_white_scale: f32,
    flags: u32,
",
        $trailing_globals,
        r"
}
const FRET_SOFTWARE_SRGB: u32 = 1u;
const FRET_DITHER_SDR: u32 = 32u;
const FRET_DITHER_HARDWARE_SRGB: u32 = 64u;
const FRET_ISOLATED_ATTACHMENT: u32 = 128u;
const FRET_MIN_SURFACE_W: f32 = 1e-4;
const FRET_CLIP_NONE: u32 = 0u;
const FRET_POLYGON_CLIP: u32 = 16u;
const FRET_PLANAR_CLIP: u32 = 32u;
const FRET_AFFINE_BOX_CLIP: u32 = 64u;
const FRET_BOUNDED_CLIP_AA: u32 = 128u;
const FRET_HARD_BOX_CLIP: u32 = 256u;

struct FretClip {
    rect: vec4<f32>,
    bounds: vec4<f32>,
    inverse_x: vec4<f32>,
    inverse_y: vec4<f32>,
    inverse_w: vec4<f32>,
    radii: vec4<f32>,
    refs: vec4<u32>,
}
struct FretVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) point: vec2<f32>,
    @location(1) unit: vec2<f32>,
    @location(2) surface_position: vec4<f32>,
    @location(3) @interpolate(flat) instance: u32,
}
@group(0) @binding(0) var<uniform> fret_globals: FretGlobals;
@group(0) @binding(2) var<storage, read> fret_clips: array<FretClip>;

fn fret_vertex(point: vec2<f32>, unit: vec2<f32>, instance: u32) -> FretVertex {
    let surface = fret_globals.local_transform * vec4<f32>(point, 0.0, 1.0);
    return FretVertex(fret_globals.view_proj * surface, point, unit, surface, instance);
}

fn fret_vertex_from_bounds(vertex: u32, instance: u32, bounds: vec4<f32>, pad: vec2<f32>) -> FretVertex {
    let unit = vec2<f32>(f32(vertex >> 1u), f32(vertex & 1u));
    let point = bounds.xy - pad + unit * (bounds.zw + 2.0 * pad);
    return fret_vertex(point, unit, instance);
}

fn fret_viewport_clip() -> vec4<f32> {
    return vec4<f32>(vec2<f32>(0.0), fret_globals.viewport_size / fret_globals.scale_factor);
}

fn fret_outside_clip(input: FretVertex, rect: vec4<f32>) -> bool {
    let surface = input.surface_position;
    if !(surface.w > FRET_MIN_SURFACE_W) { return true; }
    let point = surface.xy / surface.w;
    return any(point < rect.xy) || any(point >= rect.zw);
}

fn fret_clip_local(clip: FretClip, position: vec4<f32>) -> vec3<f32> {
    return vec3<f32>(dot(clip.inverse_x, position), dot(clip.inverse_y, position),
                     dot(clip.inverse_w, position));
}

struct FretRadii {
    x: vec4<f32>,
    y: vec4<f32>,
}

fn fret_corner_radius(p: vec2<f32>, radii: vec4<f32>) -> f32 {
    return select(select(radii.x, radii.y, p.x >= 0.0),
                  select(radii.w, radii.z, p.x >= 0.0), p.y >= 0.0);
}

// A corner exponent in [2, 6] occupies 24 bits relative to the bit pattern of 2.0.
// The low eight bits remain flags. Square hard clips use bit eight with no exponent.
fn fret_corner_exponent(flags: u32) -> f32 {
    return bitcast<f32>(0x40000000u + (flags >> 8u));
}

// Signed distance and outward normal. Normalize the implicit L^n radius by its
// gradient so the pixel footprint is measured in the same units at every angle.
fn fret_superellipse_edge(q: vec2<f32>, r: vec2<f32>, exponent: f32) -> vec3<f32> {
    let shortest = min(r.x, r.y);
    let weights = shortest / r;
    let scaled = q * weights;
    let span = max(scaled.x, scaled.y);
    if span <= 0.0 { return vec3<f32>(-shortest, 1.0, 0.0); }
    let unit = scaled / span;
    let power = pow(unit, vec2<f32>(exponent));
    let norm = pow(power.x + power.y, 1.0 / exponent);
    let gradient = pow(unit / norm, vec2<f32>(exponent - 1.0)) * weights;
    let magnitude = max(length(gradient), 1e-20);
    return vec3<f32>((span * norm - shortest) / magnitude, gradient / magnitude);
}

// Signed distance and the local normal's footprint in one framebuffer pixel.
fn fret_round_contour(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>,
                      exponent: f32, pixel_to_local: mat2x2<f32>) -> vec2<f32> {
    let radius = clamp(fret_corner_radius(p, radii), 0.0, min(half_size.x, half_size.y));
    let q = abs(p) - half_size + radius;
    let signs = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if exponent > 2.0 && radius > 0.0 && all(q > vec2<f32>(0.0)) {
        let edge = fret_superellipse_edge(q, vec2<f32>(radius), exponent);
        return vec2<f32>(edge.x, max(length((edge.yz * signs) * pixel_to_local), 0.00001));
    }
    let outside = max(q, vec2<f32>(0.0));
    let outer_distance = length(outside);
    let distance = outer_distance + min(max(q.x, q.y), 0.0) - radius;
    var normal = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), q.x > q.y);
    if outer_distance > 0.0 { normal = outside / outer_distance; }
    normal *= signs;
    return vec2<f32>(distance, max(length(normal * pixel_to_local), 0.00001));
}

fn fret_padding_radii(size: vec2<f32>, radii: vec4<f32>, widths: vec4<f32>) -> FretRadii {
    let x = max(radii - widths.xyyx, vec4<f32>(0.0));
    let y = max(radii - widths.zzww, vec4<f32>(0.0));
    // The same factor on both axes preserves each ellipse when adjacent corners meet.
    let span = vec2<f32>(max(x.x + x.y, x.z + x.w), max(y.x + y.w, y.y + y.z));
    let factor = min(1.0, min(size.x / max(span.x, 1e-20), size.y / max(span.y, 1e-20)));
    return FretRadii(x * factor, y * factor);
}

// Round down in the same binary16 representation used by the CPU clip ABI.
fn fret_encode_inset(width: f32) -> u32 {
    let bits = min(bitcast<u32>(width) & 0x7fffffffu, 0x477fe000u);
    let exponent = bits >> 23u;
    if exponent < 103u { return 0u; }
    if exponent < 113u {
        return ((bits & 0x7fffffu) | 0x800000u) >> (126u - exponent);
    }
    return (bits - (112u << 23u)) >> 13u;
}

fn fret_decode_inset(encoded: u32) -> f32 {
    let bits = encoded & 0xffffu;
    if bits == 0u { return 0.0; }
    if bits < 0x0400u {
        let shift = countLeadingZeros(bits) - 21u;
        return bitcast<f32>(((113u - shift) << 23u) | (((bits << shift) & 0x03ffu) << 13u));
    }
    return bitcast<f32>((bits << 13u) + (112u << 23u));
}

fn fret_padding_contour(point: vec2<f32>, size: vec2<f32>, radii: FretRadii,
                        exponent: f32, pixel_to_local: mat2x2<f32>) -> vec2<f32> {
    let far = size - point;
    let dx = vec4<f32>(point.x, far.x, far.x, point.x);
    let dy = vec4<f32>(point.y, point.y, far.y, far.y);
    let half_size = size * 0.5;
    var contour = fret_round_contour(point - half_size, half_size, vec4<f32>(0.0), 2.0, pixel_to_local);
    let min_radius = max(1e-6 * max(size.x, size.y), 1e-18);
    for (var i = 0u; i < 4u; i += 1u) {
        let r = vec2<f32>(radii.x[i], radii.y[i]);
        let q = r - vec2<f32>(dx[i], dy[i]);
        if all(r > vec2<f32>(0.0)) && all(q > vec2<f32>(0.0)) {
            var distance: f32;
            var normal: vec2<f32>;
            let shortest = min(r.x, r.y);
            if exponent > 2.0 {
                let edge = fret_superellipse_edge(q, r, exponent);
                distance = edge.x;
                normal = edge.yz;
            } else if shortest <= min_radius {
                // Scale the normal by the short radius before normalizing it. A thin
                // ellipse can still cover several device pixels after a transform.
                let weights = shortest / r;
                let scaled = q * weights;
                let span = max(max(scaled.x, scaled.y), 1e-20);
                let direction = scaled / span;
                let len = length(direction);
                let scaled_gradient = direction * weights;
                let gradient = max(length(scaled_gradient), 1e-20);
                distance = (span * len - shortest) * (len / gradient);
                normal = scaled_gradient / gradient;
            } else {
                // The normalized ellipse gives the exact zero contour. Its normal gives
                // the same pixel coverage as the outer contour at coincident circular corners.
                let unit = q / r;
                let len = length(unit);
                let gradient = unit / r;
                let magnitude = length(gradient);
                distance = len * (len - 1.0) / magnitude;
                normal = gradient / magnitude;
            }
            if distance > contour.x {
                let sign_x = select(-1.0, 1.0, i == 1u || i == 2u);
                let sign_y = select(-1.0, 1.0, i >= 2u);
                let footprint = normal * vec2<f32>(sign_x, sign_y) * pixel_to_local;
                contour = vec2<f32>(distance, max(length(footprint), 0.00001));
            }
        }
    }
    return contour;
}

fn fret_box_clip_distance(clip: FretClip, local: vec3<f32>) -> f32 {
    // Scaling the SDF by w preserves its zero contour without dividing at the horizon.
    let w = max(local.z, 0.0);
    let size = clip.bounds.zw * w;
    let point = local.xy - clip.bounds.xy * w;
    let edge = -min(point, size - point);
    if (clip.refs.y & 2u) == 0u { return edge.y; }
    if (clip.refs.y & 4u) == 0u { return edge.x; }
    return max(edge.x, edge.y);
}

fn fret_edge_coverage(distance: f32, aa: f32) -> f32 {
    if fret_globals.crisp_edges != 0u {
        return select(0.0, 1.0, distance <= 0.0);
    }
    return clamp(0.5 - distance / aa, 0.0, 1.0);
}

fn fret_affine_box_clip_coverage(clip: FretClip, local: vec3<f32>, lx: vec3<f32>, ly: vec3<f32>) -> f32 {
    let point = local.xy / local.z;
    let dx = (lx.xy - point * lx.z) / local.z;
    let dy = (ly.xy - point * ly.z) / local.z;
    let p = point - clip.bounds.xy;
    let dist = min(p, clip.bounds.zw - p);
    var coverage: vec2<f32>;
    if fret_globals.crisp_edges != 0u {
        coverage = select(vec2<f32>(0.0), vec2<f32>(1.0), dist >= vec2<f32>(0.0));
    } else {
        // Parallel edges use the same footprint, so taking the innermost edges
        // gives exactly the minimum coverage of compatible ancestor boxes.
        let width = max(sqrt(dx * dx + dy * dy), vec2<f32>(0.00001));
        coverage = clamp(0.5 + dist / width, vec2<f32>(0.0), vec2<f32>(1.0));
    }
    if (clip.refs.y & 2u) == 0u { return coverage.y; }
    if (clip.refs.y & 4u) == 0u { return coverage.x; }
    return min(coverage.x, coverage.y);
}

fn fret_clip_aa(clip: FretClip, width: f32) -> f32 {
    if (clip.refs.y & FRET_BOUNDED_CLIP_AA) == 0u { return width; }
    // Limit the fringe to the same two nominal pixels used by the prepare-side
    // inner rectangle proof. This also holds when replaying under minification.
    let extent = max(abs(clip.inverse_x.xy), abs(clip.inverse_y.xy));
    let margin = max(max(extent.x, extent.y) / fret_globals.scale_factor, 0.000005);
    return min(width, 2.0 * margin);
}

fn fret_polygon_coefficient(words: array<vec4<f32>, 6>, offset: u32) -> f32 {
    return words[offset >> 2u][offset & 3u];
}

fn fret_polygon_coverage(clip: FretClip, point: vec2<f32>, footprint: mat2x2<f32>) -> f32 {
    let data = fret_clips[clip.refs.z - 1u];
    let words = array<vec4<f32>, 6>(data.rect, data.bounds, data.inverse_x,
                                    data.inverse_y, data.inverse_w, data.radii);
    var coverage = 1.0;
    for (var index = 0u; index < clip.refs.w; index += 1u) {
        let first = index * 3u;
        let plane = vec3<f32>(fret_polygon_coefficient(words, first),
                              fret_polygon_coefficient(words, first + 1u),
                              fret_polygon_coefficient(words, first + 2u));
        let distance = dot(plane.xy, point) + plane.z;
        let aa = max(length(plane.xy * footprint), 0.00001);
        coverage = min(coverage, fret_edge_coverage(distance, aa));
    }
    return coverage;
}

// The clip handle is taken from the flat instance and is constant across its fragments.
@diagnostic(off, derivative_uniformity)
fn fret_clip_coverage(input: FretVertex, handle: u32) -> f32 {
    if handle == FRET_CLIP_NONE {
        // The attachment bounds already clip isolated draws. The root viewport
        // applies when their filtered result is composited back to the surface.
        if (fret_globals.flags & FRET_ISOLATED_ATTACHMENT) != 0u {
            return select(0.0, 1.0, input.surface_position.w > FRET_MIN_SURFACE_W);
        }
        return select(1.0, 0.0, fret_outside_clip(input, fret_viewport_clip()));
    }
    let position = input.surface_position;
    // Sample derivatives uniformly before traversing the storage-driven chain.
    let dx = dpdx(position);
    let dy = dpdy(position);
    if fret_outside_clip(input, fret_clips[handle - 1u].rect) { return 0.0; }
    var coverage = 1.0;
    var index = handle;
    while index != 0u {
        let clip = fret_clips[index - 1u];
        if (clip.refs.y & 1u) != 0u {
            let local = fret_clip_local(clip, position);
            if !(local.z > 0.0) ||
               ((clip.refs.y & FRET_PLANAR_CLIP) != 0u && !(position.w > FRET_MIN_SURFACE_W * local.z)) {
                return 0.0;
            }
            let lx = fret_clip_local(clip, dx);
            let ly = fret_clip_local(clip, dy);
            let polygon = (clip.refs.y & FRET_POLYGON_CLIP) != 0u;
            var shape_coverage: f32;
            if polygon || any(clip.radii > vec4<f32>(0.0)) {
                let point = local.xy / local.z;
                let footprint = mat2x2<f32>((lx.xy - point * lx.z) / local.z,
                                             (ly.xy - point * ly.z) / local.z);
                if polygon {
                    shape_coverage = fret_polygon_coverage(clip, point, footprint);
                } else if (clip.refs.y & 8u) != 0u {
                    let insets = vec4<f32>(fret_decode_inset(clip.refs.z), fret_decode_inset(clip.refs.z >> 16u),
                                           fret_decode_inset(clip.refs.w), fret_decode_inset(clip.refs.w >> 16u));
                    let radii = fret_padding_radii(clip.bounds.zw, clip.radii, insets);
                    let contour = fret_padding_contour(point - clip.bounds.xy, clip.bounds.zw, radii,
                                                       fret_corner_exponent(clip.refs.y), footprint);
                    shape_coverage = fret_edge_coverage(contour.x, fret_clip_aa(clip, contour.y));
                } else {
                    let half_size = 0.5 * clip.bounds.zw;
                    let contour = fret_round_contour(point - clip.bounds.xy - half_size, half_size, clip.radii,
                                                     fret_corner_exponent(clip.refs.y), footprint);
                    shape_coverage = fret_edge_coverage(contour.x, fret_clip_aa(clip, contour.y));
                }
            } else if (clip.refs.y & FRET_HARD_BOX_CLIP) != 0u {
                let point = local.xy / local.z - clip.bounds.xy;
                shape_coverage = select(0.0, 1.0, all(point >= vec2<f32>(0.0)) && all(point < clip.bounds.zw));
            } else if (clip.refs.y & FRET_AFFINE_BOX_CLIP) != 0u {
                shape_coverage = fret_affine_box_clip_coverage(clip, local, lx, ly);
            } else {
                let distance = fret_box_clip_distance(clip, local);
                let gradient = vec2<f32>(fret_box_clip_distance(clip, local + lx),
                                         fret_box_clip_distance(clip, local + ly)) - distance;
                shape_coverage = fret_edge_coverage(distance, max(length(gradient), 0.00001));
            }
            coverage = min(coverage, shape_coverage);
            if coverage == 0.0 { return 0.0; }
        }
        index = clip.refs.x;
    }
    return coverage;
}

fn fret_premultiply(color: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(color.rgb * color.a, color.a);
}

fn fret_linear_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    let linear = saturate(rgb);
    let cutoff = vec3<f32>(0.0031308);
    return select(1.055 * pow(max(linear, cutoff), vec3<f32>(1.0 / 2.4)) - 0.055,
                  12.92 * linear, linear <= cutoff);
}

fn fret_target_color(color: vec4<f32>) -> vec4<f32> {
    let rgb = color.rgb * fret_globals.hdr_white_scale;
    if (fret_globals.flags & FRET_SOFTWARE_SRGB) != 0u {
        if color.a <= 0.0 { return vec4<f32>(0.0); }
        return vec4<f32>(fret_linear_to_srgb(rgb / color.a) * color.a, color.a);
    }
    return vec4<f32>(rgb, color.a);
}

fn fret_srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    let base = max((rgb + 0.055) / 1.055, vec3<f32>(0.04045 / 12.92));
    return select(pow(base, vec3<f32>(2.4)), rgb / 12.92, rgb <= vec3<f32>(0.04045));
}

fn fret_hdr_headroom() -> f32 {
    let bits = fret_globals.flags & 0xffffff00u;
    if bits == 0u { return 1.0; }
    return bitcast<f32>(bits);
}

fn fret_dither_sdr(color: vec4<f32>, position: vec2<f32>) -> vec4<f32> {
    if color.a <= 0.0 || (fret_globals.flags & FRET_DITHER_SDR) == 0u { return color; }
    let pixel = floor(position);
    let noise = fract(52.9829189 * fract(fma(pixel.x, 0.06711056, pixel.y * 0.00583715)));
    var step = vec3<f32>(1.0);
    if (fret_globals.flags & FRET_DITHER_HARDWARE_SRGB) != 0u {
        // Approximate the inverse sRGB slope from below so dark colors stay
        // within half an encoded step. The attachment still encodes the result.
        step = max(vec3<f32>(1.0 / 12.92), 1.4 * sqrt(clamp(color.rgb / color.a, vec3<f32>(0.0), vec3<f32>(1.0))));
    }
    // Work in premultiplied units and keep black and saturated channels exact.
    let room = max(vec3<f32>(0.0), min(color.rgb, color.a - color.rgb));
    let amplitude = min(room, step * (color.a * (0.5 / 255.0)));
    return vec4<f32>(color.rgb + (2.0 * noise - 1.0) * amplitude, color.a);
}

"
    )
    };
}

/// Shared frame layout used to compile Fret's private primitive shaders.
#[doc(hidden)]
pub const FRAME_SHADER_PRELUDE: &str = concat!(
    frame_prelude!(
        r"
    primitive_aux_start: u32,
    gamma_ratios: vec4<f32>,
    glyph_contrast: f32,
    time_seconds: f32,
    layer_origin_px: vec2<f32>,
    crisp_edges: u32,
    reserved_tail0: u32,
    reserved_tail1: u32,
    reserved_tail2: u32,
"
    ),
    r"
fn fret_rect_clip_coverage(input: FretVertex, handle: u32) -> f32 {
    if handle == FRET_CLIP_NONE {
        if (fret_globals.flags & FRET_ISOLATED_ATTACHMENT) != 0u {
            return select(0.0, 1.0, input.surface_position.w > FRET_MIN_SURFACE_W);
        }
        return select(1.0, 0.0, fret_outside_clip(input, fret_viewport_clip()));
    }
    return select(1.0, 0.0, fret_outside_clip(input, fret_clips[handle - 1u].rect));
}

// The clip handle is taken from the flat instance and is constant across its fragments.
@diagnostic(off, derivative_uniformity)
fn fret_simple_clip_coverage(input: FretVertex, handle: u32) -> f32 {
    if handle == FRET_CLIP_NONE {
        if (fret_globals.flags & FRET_ISOLATED_ATTACHMENT) != 0u {
            return select(0.0, 1.0, input.surface_position.w > FRET_MIN_SURFACE_W);
        }
        return select(1.0, 0.0, fret_outside_clip(input, fret_viewport_clip()));
    }
    let position = input.surface_position;
    // Sample derivatives uniformly before traversing the storage-driven chain.
    let dx = dpdx(position);
    let dy = dpdy(position);
    if fret_outside_clip(input, fret_clips[handle - 1u].rect) { return 0.0; }
    var coverage = 1.0;
    var index = handle;
    while index != 0u {
        let clip = fret_clips[index - 1u];
        if (clip.refs.y & 1u) != 0u {
            let local = fret_clip_local(clip, position);
            if !(local.z > 0.0) ||
               ((clip.refs.y & FRET_PLANAR_CLIP) != 0u && !(position.w > FRET_MIN_SURFACE_W * local.z)) {
                return 0.0;
            }
            let lx = fret_clip_local(clip, dx);
            let ly = fret_clip_local(clip, dy);
            let point = local.xy / local.z;
            let footprint = mat2x2<f32>((lx.xy - point * lx.z) / local.z,
                                         (ly.xy - point * ly.z) / local.z);
            let half_size = 0.5 * clip.bounds.zw;
            let contour = fret_round_contour(point - clip.bounds.xy - half_size, half_size, clip.radii,
                                             fret_corner_exponent(clip.refs.y), footprint);
            coverage = min(coverage, fret_edge_coverage(contour.x, fret_clip_aa(clip, contour.y)));
            if coverage == 0.0 { return 0.0; }
        }
        index = clip.refs.x;
    }
    return coverage;
}
"
);

macro_rules! quad_prelude {
    () => {
        concat!(
            frame_prelude!(
                r"
    reserved0: u32,
    reserved1: vec4<u32>,
    reserved2: u32,
    time_seconds: f32,
    layer_origin_px: vec2<f32>,
    crisp_edges: u32,
    reserved_tail0: u32,
    reserved_tail1: u32,
    reserved_tail2: u32,
"
            ),
            r"
struct FretMaterialInstance {
    bounds: vec4<f32>,
    payload: array<vec4<u32>, 4>,
    clip: u32,
    payload_len: u32,
    opacity: f32,
    reserved: u32,
}
@group(0) @binding(1) var<storage, read> fret_instances: array<FretMaterialInstance>;

fn fret_quad_vertex(vertex: u32, instance: u32, padding: f32) -> FretVertex {
    return fret_vertex_from_bounds(vertex, instance, fret_instances[instance].bounds, vec2<f32>(padding));
}

fn fret_material_opacity(item: FretMaterialInstance) -> f32 { return item.opacity; }
fn fret_material_payload_len(item: FretMaterialInstance) -> u32 { return item.payload_len; }
fn fret_material_payload_vec4(item: FretMaterialInstance, i: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(item.payload[min(i, 3u)]);
}
"
        )
    };
}

/// WGSL ABI for custom materials. Prefix this to the shader or import its definitions with WESL.
/// Fret owns group 0. The material may use groups 1 through 3 on the portable tier or
/// 1 through 7 on the native tier, subject to host limits. The `reserved*` members of
/// `FretGlobals` are reserved. `fret_quad_vertex` emits a counterclockwise triangle strip
/// for screen overlays and for world-space panels viewed from their local positive Z side.
/// Call `fret_clip_coverage(input, item.clip)` with the instance's clip handle before divergent
/// fragment control flow and multiply
/// the premultiplied output by the coverage. `fret_target_color` applies HDR white and transfer.
pub const QUAD_SHADER_PRELUDE: &str = quad_prelude!();

/// WGSL ABI for custom backdrop-sampling materials. Extends [`QUAD_SHADER_PRELUDE`] with
/// Fret-owned group 1 bindings for the captured sharp and blurred backdrop textures, sampler,
/// and [`FretBackdropParams`](QUAD_BACKDROP_SHADER_PRELUDE) uniform, plus sampling and vibrancy
/// helpers. Fret owns groups 0 and 1; the material may use groups 2 through 3 on the portable
/// tier or 2 through 7 on the native tier, subject to host limits.
///
/// `frag_pos_px` passed to `fret_sample_backdrop_raw` and `fret_sample_backdrop_blurred` is in
/// **current attachment pixel coordinates** (`input.position.xy`, matching
/// `fret_backdrop.origin_px` on both root passes and cropped isolated layers). Add
/// `fret_globals.layer_origin_px` only when converting `input.position.xy` to surface-space
/// pixel coordinates for surface-anchored effects such as `fret_dither_sdr`.
pub const QUAD_BACKDROP_SHADER_PRELUDE: &str = concat!(
    quad_prelude!(),
    r"
struct FretBackdropParams {
    origin_px: vec2<f32>,
    extent_px: vec2<f32>,
    blurred_scale: vec2<f32>,
    blurred_extent_px: vec2<f32>,
    flags: u32,
    white_scale: f32,
    saturation: f32,
    reserved: u32,
}
const FRET_BACKDROP_DECODE_SRGB: u32 = 1u;
const FRET_BACKDROP_HAS_BLURRED: u32 = 2u;
@group(1) @binding(0) var fret_backdrop_sharp: texture_2d<f32>;
@group(1) @binding(1) var fret_backdrop_blurred: texture_2d<f32>;
@group(1) @binding(2) var fret_backdrop_sampler: sampler;
@group(1) @binding(3) var<uniform> fret_backdrop: FretBackdropParams;

fn fret_backdrop_decode_sharp(texel: vec4<f32>) -> vec4<f32> {
    var rgb = texel.rgb;
    if (fret_backdrop.flags & FRET_BACKDROP_DECODE_SRGB) != 0u && texel.a > 0.0 {
        rgb = fret_srgb_to_linear(rgb / texel.a) * texel.a;
    }
    return vec4<f32>(rgb / max(fret_backdrop.white_scale, 1e-6), texel.a);
}

fn fret_sample_backdrop_raw(frag_pos_px: vec2<f32>) -> vec4<f32> {
    let p = clamp(
        frag_pos_px - fret_backdrop.origin_px,
        vec2<f32>(0.5),
        max(fret_backdrop.extent_px - 0.5, vec2<f32>(0.5)),
    );
    let uv = p / vec2<f32>(textureDimensions(fret_backdrop_sharp));
    let texel = textureSampleLevel(fret_backdrop_sharp, fret_backdrop_sampler, uv, 0.0);
    return fret_backdrop_decode_sharp(texel);
}

fn fret_sample_backdrop_blurred(frag_pos_px: vec2<f32>) -> vec4<f32> {
    if (fret_backdrop.flags & FRET_BACKDROP_HAS_BLURRED) == 0u {
        return fret_sample_backdrop_raw(frag_pos_px);
    }
    let p = clamp(
        (frag_pos_px - fret_backdrop.origin_px) * fret_backdrop.blurred_scale,
        vec2<f32>(0.5),
        max(fret_backdrop.blurred_extent_px - 0.5, vec2<f32>(0.5)),
    );
    let uv = p / vec2<f32>(textureDimensions(fret_backdrop_blurred));
    let texel = textureSampleLevel(fret_backdrop_blurred, fret_backdrop_sampler, uv, 0.0);
    return vec4<f32>(texel.rgb / max(fret_backdrop.white_scale, 1e-6), texel.a);
}

fn fret_backdrop_vibrancy(rgb: vec3<f32>, saturation: f32) -> vec3<f32> {
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return max(mix(vec3<f32>(luma), rgb, saturation), vec3<f32>(0.0));
}
"
);

/// The host calls `fret_apply_glyph_material` with sampled input and four
/// zero-padded slots from the run's material payload. The wrapper initializes `fret_glyph_payload` before calling
/// the authored WGSL function `fn fret_glyph_material(input: GlyphMaterialInput) -> vec4<f32>`.
pub const GLYPH_SHADER_PRELUDE: &str = r"
struct GlyphMaterialInput {
    glyph_uv: vec2<f32>,
    run_uv: vec2<f32>,
    screen_position: vec2<f32>,
    color: vec4<f32>,
    coverage: f32,
    signed_distance: f32,
    glyph_index: u32,
    cluster_index: u32,
    glyph_count: u32,
    cluster_count: u32,
    time: f32,
    flags: u32,
}

// Private to this invocation. The renderer passes four zero-padded payload slots.
var<private> fret_glyph_payload: array<vec4<u32>, 4>;
fn fret_glyph_payload_vec4(index: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(fret_glyph_payload[min(index, 3u)]);
}
fn fret_apply_glyph_material(input: GlyphMaterialInput, payload: array<vec4<u32>, 4>) -> vec4<f32> {
    fret_glyph_payload = payload;
    return fret_glyph_material(input);
}
";
