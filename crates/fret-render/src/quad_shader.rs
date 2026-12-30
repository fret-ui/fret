#![forbid(unsafe_code)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    ops::Range,
};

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

fn fret_affine_box_clip_coverage(clip: FretClip, local: vec3<f32>, lx: vec3<f32>, ly: vec3<f32>) -> f32 {
    let point = local.xy / local.z;
    let dx = (lx.xy - point * lx.z) / local.z;
    let dy = (ly.xy - point * ly.z) / local.z;
    let p = point - clip.bounds.xy;
    // Parallel edges use the same footprint, so taking the innermost edges
    // gives exactly the minimum coverage of compatible ancestor boxes.
    let width = max(sqrt(dx * dx + dy * dy), vec2<f32>(0.00001));
    let coverage = clamp(0.5 + min(p, clip.bounds.zw - p) / width, vec2<f32>(0.0), vec2<f32>(1.0));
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
        coverage = min(coverage, clamp(0.5 - distance / aa, 0.0, 1.0));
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
                    shape_coverage = clamp(0.5 - contour.x / fret_clip_aa(clip, contour.y), 0.0, 1.0);
                } else {
                    let half_size = 0.5 * clip.bounds.zw;
                    let contour = fret_round_contour(point - clip.bounds.xy - half_size, half_size, clip.radii,
                                                     fret_corner_exponent(clip.refs.y), footprint);
                    shape_coverage = clamp(0.5 - contour.x / fret_clip_aa(clip, contour.y), 0.0, 1.0);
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
                shape_coverage = clamp(0.5 - distance / max(length(gradient), 0.00001), 0.0, 1.0);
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
"
    ),
    r"
const FRET_DITHER_SDR: u32 = 32u;
const FRET_DITHER_HARDWARE_SRGB: u32 = 64u;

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
);

/// WGSL ABI for custom materials. Prefix this to the shader or import its definitions with WESL.
/// Fret owns group 0. The material may use groups 1 through 3 on the portable tier or
/// 1 through 7 on the native tier, subject to host limits. The trailing members of
/// `FretGlobals` are reserved. `fret_quad_vertex` emits a counterclockwise triangle strip
/// for screen overlays and for world-space panels viewed from their local positive Z side.
/// Call `fret_clip_coverage(input, item.clip)` with the instance's clip handle before divergent
/// fragment control flow and multiply
/// the premultiplied output by the coverage. `fret_target_color` applies HDR white and transfer.
pub const QUAD_SHADER_PRELUDE: &str = concat!(
    frame_prelude!(
        r"
    reserved0: u32,
    reserved1: vec4<u32>,
    reserved2: u32,
    time_seconds: f32,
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

const PRELUDE_MODULE: &str = "fret::prelude";
const FRAME_MODULE: &str = "fret::frame";

fn is_prelude(path: &str) -> bool {
    matches!(path, PRELUDE_MODULE | FRAME_MODULE)
}

/// An injected shader module. Paths use `package::module` notation.
#[derive(Debug, Clone, Copy)]
pub struct ShaderModuleSource<'a> {
    /// Qualified module name used by imports.
    pub path: &'a str,
    /// Shader source with optional imports and feature guards.
    pub source: &'a str,
}

impl<'a> ShaderModuleSource<'a> {
    /// Associates source text with its qualified module name.
    pub const fn new(path: &'a str, source: &'a str) -> Self {
        Self { path, source }
    }
}

/// Enabled compile-time features. Any unlisted feature evaluates to false.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShaderFeatureFlags<'a> {
    enabled: &'a [&'a str],
}

impl<'a> ShaderFeatureFlags<'a> {
    /// Enables the given feature names when evaluating guards.
    pub const fn new(enabled: &'a [&'a str]) -> Self {
        Self { enabled }
    }
}

/// Failures while resolving shader imports or parsing composition directives.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShaderComposeError {
    /// A requested module was not supplied to the composer.
    MissingModule {
        /// Qualified path of the missing module.
        module: String,
    },
    /// Multiple sources declared the same module path.
    DuplicateModule {
        /// Qualified path declared more than once.
        module: String,
    },
    /// An import led back to a module already being resolved.
    ImportCycle {
        /// Module paths in import order, ending with the repeated path.
        chain: Vec<String>,
    },
    /// An imported symbol does not exist in the named module.
    MissingSymbol {
        /// Qualified path of the module that was expected to declare the symbol.
        module: String,
        /// Name of the requested declaration.
        symbol: String,
    },
    /// Two emitted declarations would occupy the same WGSL name.
    DuplicateSymbol {
        /// Name shared by the declarations.
        symbol: String,
        /// Module path of the first declaration.
        first: String,
        /// Module path of the conflicting declaration.
        second: String,
    },
    /// A module contained unexpected syntax during composition.
    Syntax {
        /// Qualified path of the module with the error.
        module: String,
        /// Byte offset into the module source.
        offset: usize,
        /// Description of the syntax expected there.
        expected: &'static str,
    },
}

impl fmt::Display for ShaderComposeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingModule { module } => write!(formatter, "missing shader module {module}"),
            Self::DuplicateModule { module } => {
                write!(formatter, "duplicate shader module {module}")
            }
            Self::ImportCycle { chain } => {
                write!(formatter, "shader import cycle: {}", chain.join(" -> "))
            }
            Self::MissingSymbol { module, symbol } => write!(
                formatter,
                "shader module {module} does not declare {symbol}"
            ),
            Self::DuplicateSymbol {
                symbol,
                first,
                second,
            } => write!(
                formatter,
                "shader symbol {symbol} is declared in {first} and {second}"
            ),
            Self::Syntax {
                module,
                offset,
                expected,
            } => write!(
                formatter,
                "shader module {module} at byte {offset}: expected {expected}"
            ),
        }
    }
}

impl std::error::Error for ShaderComposeError {}

/// Links selected declarations into a single WGSL global namespace at build or registration time.
/// Supports named imports, the `fret::prelude` material ABI, the `fret::frame` built-in ABI,
/// and module-scope `@if` guards on items and blocks.
/// A downstream WGSL implementation validates types, bindings, and entry points.
#[derive(Debug, Clone, Copy)]
pub struct ShaderComposer<'a> {
    modules: &'a [ShaderModuleSource<'a>],
}

impl<'a> ShaderComposer<'a> {
    /// Creates a composer over the caller's module sources.
    pub const fn new(modules: &'a [ShaderModuleSource<'a>]) -> Self {
        Self { modules }
    }

    /// Resolves imports and feature guards for `entry` and returns the resulting WGSL.
    pub fn compose(
        &self,
        entry: &str,
        features: ShaderFeatureFlags<'_>,
    ) -> Result<String, ShaderComposeError> {
        self.compose_source(entry, features, true, QUAD_SHADER_PRELUDE)
    }

    fn compose_source(
        &self,
        entry: &str,
        features: ShaderFeatureFlags<'_>,
        emit_preludes: bool,
        prelude: &'static str,
    ) -> Result<String, ShaderComposeError> {
        let mut sources = BTreeMap::from([
            (PRELUDE_MODULE, prelude),
            (FRAME_MODULE, FRAME_SHADER_PRELUDE),
        ]);
        for module in self.modules {
            if sources.insert(module.path, module.source).is_some() {
                return Err(ShaderComposeError::DuplicateModule {
                    module: module.path.into(),
                });
            }
        }
        let mut linker = ShaderLinker {
            sources,
            features,
            ..ShaderLinker::default()
        };
        let entry = linker.load(entry)?;
        if !emit_preludes && linker.modules.contains_key(FRAME_MODULE) {
            return Err(ShaderComposeError::Syntax {
                module: FRAME_MODULE.into(),
                offset: 0,
                expected: "fret::prelude for custom materials",
            });
        }
        linker.emit(entry, emit_preludes)
    }
}

#[derive(Debug, Default)]
struct ShaderLinker<'a, 'features> {
    sources: BTreeMap<&'a str, &'a str>,
    features: ShaderFeatureFlags<'features>,
    visiting: Vec<&'a str>,
    order: Vec<&'a str>,
    modules: BTreeMap<&'a str, ParsedShader<'a>>,
    requested: BTreeMap<&'a str, BTreeSet<usize>>,
}

impl<'a> ShaderLinker<'a, '_> {
    fn load(&mut self, path: &str) -> Result<&'a str, ShaderComposeError> {
        let Some((&path, &source)) = self.sources.get_key_value(path) else {
            return Err(ShaderComposeError::MissingModule {
                module: path.into(),
            });
        };
        if self.modules.contains_key(path) {
            return Ok(path);
        }
        if let Some(start) = self.visiting.iter().position(|&active| active == path) {
            return Err(ShaderComposeError::ImportCycle {
                chain: self.visiting[start..]
                    .iter()
                    .copied()
                    .chain([path])
                    .map(str::to_owned)
                    .collect(),
            });
        }
        self.visiting.push(path);
        let module = ShaderParser::new(path, source)?.parse(self.features)?;
        for import in &module.imports {
            let dependency = self.load(&import.path)?;
            let requested = self.requested.entry(dependency).or_default();
            for &symbol in &import.symbols {
                let Some(&index) = self.modules[dependency].symbols.get(symbol) else {
                    return Err(ShaderComposeError::MissingSymbol {
                        module: dependency.into(),
                        symbol: symbol.into(),
                    });
                };
                requested.insert(index);
            }
        }
        self.visiting.pop();
        self.order.push(path);
        self.modules.insert(path, module);
        Ok(path)
    }

    fn emit(mut self, entry: &str, emit_preludes: bool) -> Result<String, ShaderComposeError> {
        let mut output = String::new();
        let mut body = String::new();
        let mut seen_directives = BTreeSet::new();
        let mut seen_symbols = BTreeMap::new();
        for path in self.order {
            let module = &self.modules[path];
            let selected = if path == entry || is_prelude(path) {
                (0..module.items.len()).collect()
            } else {
                module.dependencies(self.requested.remove(path).unwrap_or_default())
            };
            for index in selected {
                let item = &module.items[index];
                if let Some(symbol) = item.symbol
                    && let Some(first) = seen_symbols.insert(symbol, path)
                {
                    return Err(ShaderComposeError::DuplicateSymbol {
                        symbol: symbol.into(),
                        first: first.into(),
                        second: path.into(),
                    });
                }
                if !emit_preludes && is_prelude(path) {
                    continue;
                }
                let tokens = &module.tokens[item.tokens.clone()];
                let source =
                    &module.source[tokens[0].offset..tokens.last().expect("nonempty item").end()];
                if item.directive {
                    if seen_directives
                        .insert(tokens.iter().map(|token| token.text).collect::<Vec<_>>())
                    {
                        output.push_str(source);
                        output.push('\n');
                    }
                } else {
                    body.push_str(source);
                    body.push('\n');
                }
            }
        }
        output.push_str(&body);
        Ok(output)
    }
}

#[derive(Debug)]
struct ShaderImport<'a> {
    path: String,
    symbols: Vec<&'a str>,
}

#[derive(Debug)]
struct ShaderItem<'a> {
    symbol: Option<&'a str>,
    directive: bool,
    tokens: Range<usize>,
}

#[derive(Debug)]
struct ParsedShader<'a> {
    source: &'a str,
    tokens: Vec<ShaderToken<'a>>,
    imports: Vec<ShaderImport<'a>>,
    items: Vec<ShaderItem<'a>>,
    symbols: BTreeMap<&'a str, usize>,
}

impl ParsedShader<'_> {
    fn dependencies(&self, mut selected: BTreeSet<usize>) -> BTreeSet<usize> {
        selected.extend(
            self.items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| item.symbol.is_none().then_some(index)),
        );
        let mut pending: Vec<_> = selected.iter().copied().collect();
        while let Some(index) = pending.pop() {
            for token in &self.tokens[self.items[index].tokens.clone()] {
                if let Some(&referenced) = self.symbols.get(token.text)
                    && selected.insert(referenced)
                {
                    pending.push(referenced);
                }
            }
        }
        selected
    }
}

#[derive(Debug, Clone, Copy)]
struct ShaderToken<'a> {
    text: &'a str,
    offset: usize,
}

impl ShaderToken<'_> {
    fn end(self) -> usize {
        self.offset + self.text.len()
    }
}

struct ShaderParser<'a> {
    path: &'a str,
    source: &'a str,
    tokens: Vec<ShaderToken<'a>>,
    cursor: usize,
}

impl<'a> ShaderParser<'a> {
    fn new(path: &'a str, source: &'a str) -> Result<Self, ShaderComposeError> {
        let mut tokens = Vec::new();
        let mut rest = source;
        while !rest.is_empty() {
            rest = rest.trim_start_matches(shader_whitespace);
            let offset = source.len() - rest.len();
            let Some(first) = rest.chars().next() else {
                break;
            };
            if rest.starts_with("//") {
                rest = rest.find(shader_line_break).map_or("", |end| &rest[end..]);
                continue;
            }
            if let Some(tail) = rest.strip_prefix("/*") {
                let mut depth = 1_usize;
                rest = tail;
                while depth > 0 {
                    let Some(index) = rest.find(['/', '*']) else {
                        return Err(ShaderComposeError::Syntax {
                            module: path.into(),
                            offset,
                            expected: "closing block comment",
                        });
                    };
                    rest = &rest[index..];
                    if let Some(tail) = rest.strip_prefix("/*") {
                        depth += 1;
                        rest = tail;
                    } else if let Some(tail) = rest.strip_prefix("*/") {
                        depth -= 1;
                        rest = tail;
                    } else {
                        rest = &rest[1..];
                    }
                }
                continue;
            }
            let len = if matches!(first, '"' | '\'') {
                let mut escaped = false;
                rest.char_indices()
                    .skip(1)
                    .find_map(|(index, ch)| {
                        let closes = ch == first && !escaped;
                        escaped = ch == '\\' && !escaped;
                        closes.then_some(index + ch.len_utf8())
                    })
                    .ok_or_else(|| ShaderComposeError::Syntax {
                        module: path.into(),
                        offset,
                        expected: "closing quote",
                    })?
            } else if rest.starts_with("::") {
                2
            } else if shader_identifier_start(first) || first.is_ascii_digit() {
                rest.find(|ch: char| !shader_identifier_start(ch) && !ch.is_ascii_digit())
                    .unwrap_or(rest.len())
            } else {
                first.len_utf8()
            };
            let (text, tail) = rest.split_at(len);
            tokens.push(ShaderToken { text, offset });
            rest = tail;
        }
        Ok(Self {
            path,
            source,
            tokens,
            cursor: 0,
        })
    }

    fn parse(
        mut self,
        features: ShaderFeatureFlags<'_>,
    ) -> Result<ParsedShader<'a>, ShaderComposeError> {
        let mut imports = Vec::new();
        let mut items = Vec::new();
        let mut symbols = BTreeMap::new();
        let mut scopes = Vec::new();
        let mut enabled = true;
        while self.peek().is_some() {
            if self.take("}") {
                enabled = scopes
                    .pop()
                    .ok_or_else(|| self.error("module declaration"))?;
                continue;
            }
            let mut include = enabled;
            let mut guarded = false;
            while self.peek() == Some("@")
                && self
                    .tokens
                    .get(self.cursor + 1)
                    .is_some_and(|token| token.text == "if")
            {
                self.cursor += 2;
                self.expect("(")?;
                let negate = self.take("!");
                let feature = self.identifier()?;
                self.expect(")")?;
                include &= features.enabled.contains(&feature) != negate;
                guarded = true;
            }
            if guarded && self.take("{") {
                scopes.push(enabled);
                enabled = include;
                continue;
            }
            if self.take("import") {
                let import = self.import()?;
                if include {
                    imports.push(import);
                }
            } else if !self.take(";") {
                let item = self.item()?;
                if include {
                    if let Some(symbol) = item.symbol
                        && symbols.insert(symbol, items.len()).is_some()
                    {
                        return Err(ShaderComposeError::DuplicateSymbol {
                            symbol: symbol.into(),
                            first: self.path.into(),
                            second: self.path.into(),
                        });
                    }
                    items.push(item);
                }
            }
        }
        if !scopes.is_empty() {
            return Err(self.error("}"));
        }
        Ok(ParsedShader {
            source: self.source,
            tokens: self.tokens,
            imports,
            items,
            symbols,
        })
    }

    fn import(&mut self) -> Result<ShaderImport<'a>, ShaderComposeError> {
        let mut path = self.identifier()?.to_owned();
        let mut symbols = Vec::new();
        while self.take("::") {
            if self.take("{") {
                loop {
                    symbols.push(self.identifier()?);
                    if self.take("}") {
                        break;
                    }
                    self.expect(",")?;
                    if self.take("}") {
                        break;
                    }
                }
                break;
            }
            path.push_str("::");
            path.push_str(self.identifier()?);
        }
        if symbols.is_empty() && !is_prelude(&path) {
            return Err(self.error("::{symbol, ...}"));
        }
        self.expect(";")?;
        Ok(ShaderImport { path, symbols })
    }

    fn item(&mut self) -> Result<ShaderItem<'a>, ShaderComposeError> {
        let start = self.cursor;
        while self.take("@") {
            self.attribute()?;
        }
        self.declaration(start)
    }

    fn attribute(&mut self) -> Result<(&'a str, Range<usize>), ShaderComposeError> {
        let name = self.identifier()?;
        let args = if self.take("(") {
            let start = self.cursor;
            self.close_group("(", ")")?;
            start..self.cursor - 1
        } else {
            self.cursor..self.cursor
        };
        Ok((name, args))
    }

    fn declaration(&mut self, start: usize) -> Result<ShaderItem<'a>, ShaderComposeError> {
        let kind = self.identifier()?;
        let directive = matches!(kind, "enable" | "requires" | "diagnostic");
        let symbol = match kind {
            "var" => {
                if self.take("<") {
                    self.close_group("<", ">")?;
                }
                Some(self.identifier()?)
            }
            "fn" | "struct" | "const" | "override" | "alias" => Some(self.identifier()?),
            "const_assert" | "enable" | "requires" | "diagnostic" => None,
            _ => return Err(self.error("WGSL module declaration")),
        };
        if matches!(kind, "fn" | "struct") {
            self.until("{")?;
            self.close_group("{", "}")?;
        } else {
            self.until(";")?;
        }
        Ok(ShaderItem {
            symbol,
            directive,
            tokens: start..self.cursor,
        })
    }

    fn close_group(&mut self, open: &str, close: &'static str) -> Result<(), ShaderComposeError> {
        let mut depth = 1_usize;
        while depth > 0 {
            match self.peek() {
                Some(token) if token == open => depth += 1,
                Some(token) if token == close => depth -= 1,
                Some(_) => {}
                None => return Err(self.error(close)),
            }
            self.cursor += 1;
        }
        Ok(())
    }

    fn until(&mut self, end: &'static str) -> Result<(), ShaderComposeError> {
        while !self.take(end) {
            if matches!(self.peek(), None | Some("}")) {
                return Err(self.error(end));
            }
            self.cursor += 1;
        }
        Ok(())
    }

    fn identifier(&mut self) -> Result<&'a str, ShaderComposeError> {
        let name = self
            .peek()
            .filter(|token| token.starts_with(shader_identifier_start))
            .ok_or_else(|| self.error("identifier"))?;
        self.cursor += 1;
        Ok(name)
    }

    fn expect(&mut self, text: &'static str) -> Result<(), ShaderComposeError> {
        self.take(text)
            .then_some(())
            .ok_or_else(|| self.error(text))
    }

    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.cursor).map(|token| token.text)
    }

    fn take(&mut self, text: &str) -> bool {
        if self.peek() == Some(text) {
            self.cursor += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, expected: &'static str) -> ShaderComposeError {
        ShaderComposeError::Syntax {
            module: self.path.into(),
            offset: self
                .tokens
                .get(self.cursor)
                .map_or(self.source.len(), |token| token.offset),
            expected,
        }
    }
}

fn shader_identifier_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic() || !ch.is_ascii() && !shader_whitespace(ch)
}

fn shader_line_break(ch: char) -> bool {
    matches!(ch, '\n'..='\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

fn shader_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\u{200e}' | '\u{200f}') || shader_line_break(ch)
}

const MAX_PORTABLE_MATERIAL_GROUP: u32 = 3;
const MAX_NATIVE_MATERIAL_GROUP: u32 = 7;
const PAYLOAD_WORD_BYTES: usize = 4;
const PAYLOAD_SLOT_BYTES: usize = 4 * PAYLOAD_WORD_BYTES;
const MAX_PAYLOAD_BYTES: usize = 4 * PAYLOAD_SLOT_BYTES;

/// SHA-256 fingerprint of authored WGSL, the selected entry points, and its layout span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaterialShaderDigest([u8; 32]);

impl MaterialShaderDigest {
    /// Returns the 32 digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Returns the digest as lowercase hexadecimal.
    pub fn to_hex(&self) -> String {
        self.to_string()
    }

    fn from_source(source: &str, vertex: &str, fragment: &str, extra_groups: u32) -> Self {
        let mut bytes = b"fret.material.shader.v1\0".to_vec();
        bytes.extend_from_slice(&extra_groups.to_be_bytes());
        let source = source.replace("\r\n", "\n");
        for field in [vertex, fragment, &source] {
            bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
            bytes.extend_from_slice(field.as_bytes());
        }
        Self(sha256(&bytes))
    }
}

impl fmt::Display for MaterialShaderDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Limits for admitting authored material source before backend compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialAdmissionPolicy {
    max_group: u32,
    allow_binding_arrays: bool,
    allow_f16: bool,
    allow_subgroups: bool,
    max_source_bytes: usize,
    max_module_count: usize,
    max_extra_bind_groups: u32,
    max_bindings_per_group: u32,
    max_texture_bindings: u32,
    max_sampler_bindings: u32,
    max_storage_buffer_bindings: u32,
    max_uniform_buffer_bindings: u32,
    max_payload_bytes: usize,
    max_statement_complexity: usize,
    allow_storage_textures: bool,
    allow_read_write_storage: bool,
    allow_atomics: bool,
}

impl Default for MaterialAdmissionPolicy {
    fn default() -> Self {
        Self::portable()
    }
}

impl MaterialAdmissionPolicy {
    /// WebGPU baseline with four total groups and no optional shader features.
    pub const fn portable() -> Self {
        Self::with_resource_permissions(false, false, false)
    }

    /// Opt-in upper bounds for native hosts with up to eight total groups.
    /// Hosts must intersect these permissions with enabled device capabilities.
    pub const fn native() -> Self {
        Self::native_with_resource_permissions(false, false, false)
    }

    /// Native budgets with explicit resource permissions. As for the portable
    /// constructor, tightening a policy can only remove permissions.
    pub const fn native_with_resource_permissions(
        allow_storage_textures: bool,
        allow_read_write_storage: bool,
        allow_atomics: bool,
    ) -> Self {
        Self {
            max_group: MAX_NATIVE_MATERIAL_GROUP,
            max_extra_bind_groups: MAX_NATIVE_MATERIAL_GROUP,
            max_bindings_per_group: 16,
            max_texture_bindings: 16,
            max_sampler_bindings: 16,
            max_storage_buffer_bindings: 8,
            max_uniform_buffer_bindings: 12,
            allow_binding_arrays: true,
            allow_f16: true,
            allow_subgroups: true,
            ..Self::with_resource_permissions(
                allow_storage_textures,
                allow_read_write_storage,
                allow_atomics,
            )
        }
    }

    /// Creates a host policy with default budgets and explicit permissions for storage
    /// textures, writable storage buffers, and atomics, in that order.
    pub const fn with_resource_permissions(
        allow_storage_textures: bool,
        allow_read_write_storage: bool,
        allow_atomics: bool,
    ) -> Self {
        Self {
            max_source_bytes: 65_536,
            max_module_count: 16,
            max_group: MAX_PORTABLE_MATERIAL_GROUP,
            max_extra_bind_groups: MAX_PORTABLE_MATERIAL_GROUP,
            allow_binding_arrays: false,
            allow_f16: false,
            allow_subgroups: false,
            max_bindings_per_group: 8,
            max_texture_bindings: 4,
            max_sampler_bindings: 4,
            max_storage_buffer_bindings: 2,
            max_uniform_buffer_bindings: 4,
            max_payload_bytes: MAX_PAYLOAD_BYTES,
            max_statement_complexity: 2_048,
            allow_storage_textures,
            allow_read_write_storage,
            allow_atomics,
        }
    }

    /// Intersects both policies, keeping the smaller limits and shared permissions.
    #[must_use]
    pub fn tighten(self, other: Self) -> Self {
        let mut policy = self
            .with_max_source_bytes(other.max_source_bytes)
            .with_max_module_count(other.max_module_count)
            .with_max_extra_bind_groups(other.max_extra_bind_groups)
            .with_max_bindings_per_group(other.max_bindings_per_group)
            .with_max_texture_bindings(other.max_texture_bindings)
            .with_max_sampler_bindings(other.max_sampler_bindings)
            .with_max_storage_buffer_bindings(other.max_storage_buffer_bindings)
            .with_max_uniform_buffer_bindings(other.max_uniform_buffer_bindings)
            .with_max_payload_bytes(other.max_payload_bytes)
            .with_max_statement_complexity(other.max_statement_complexity);
        policy.max_group = policy.max_group.min(other.max_group);
        policy.allow_binding_arrays &= other.allow_binding_arrays;
        policy.allow_f16 &= other.allow_f16;
        policy.allow_subgroups &= other.allow_subgroups;
        policy.allow_storage_textures &= other.allow_storage_textures;
        policy.allow_read_write_storage &= other.allow_read_write_storage;
        policy.allow_atomics &= other.allow_atomics;
        policy
    }

    /// Returns the byte budget for all submitted sources.
    pub const fn max_source_bytes(&self) -> usize {
        self.max_source_bytes
    }

    /// Reduces the source byte budget to at most the given limit.
    #[must_use]
    pub fn with_max_source_bytes(mut self, limit: usize) -> Self {
        self.max_source_bytes = self.max_source_bytes.min(limit);
        self
    }

    /// Returns the budget for submitted modules, including the entry module.
    pub const fn max_module_count(&self) -> usize {
        self.max_module_count
    }

    /// Reduces the module count budget to at most the given limit.
    #[must_use]
    pub fn with_max_module_count(mut self, limit: usize) -> Self {
        self.max_module_count = self.max_module_count.min(limit);
        self
    }

    /// Maximum extra layouts after accounting for the renderer-owned prefix.
    pub const fn extra_groups_after(&self, reserved: u32) -> u32 {
        let available = (self.max_group + 1).saturating_sub(reserved);
        if available < self.max_extra_bind_groups {
            available
        } else {
            self.max_extra_bind_groups
        }
    }

    /// Returns the layout budget after reserved groups, further limited by the ABI.
    pub const fn max_extra_bind_groups(&self) -> u32 {
        self.max_extra_bind_groups
    }

    /// Reduces the number of available material groups within this tier.
    #[must_use]
    pub fn with_max_extra_bind_groups(mut self, limit: u32) -> Self {
        self.max_extra_bind_groups = self.max_extra_bind_groups.min(limit);
        self
    }

    /// Returns the binding count budget per material-owned bind group.
    pub const fn max_bindings_per_group(&self) -> u32 {
        self.max_bindings_per_group
    }

    /// Reduces the per-group binding count budget to at most the given limit.
    #[must_use]
    pub fn with_max_bindings_per_group(mut self, limit: u32) -> Self {
        self.max_bindings_per_group = self.max_bindings_per_group.min(limit);
        self
    }

    /// Returns the total sampled and storage texture binding budget.
    pub const fn max_texture_bindings(&self) -> u32 {
        self.max_texture_bindings
    }

    /// Reduces the total texture binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_texture_bindings(mut self, limit: u32) -> Self {
        self.max_texture_bindings = self.max_texture_bindings.min(limit);
        self
    }

    /// Returns the total sampler binding budget.
    pub const fn max_sampler_bindings(&self) -> u32 {
        self.max_sampler_bindings
    }

    /// Reduces the total sampler binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_sampler_bindings(mut self, limit: u32) -> Self {
        self.max_sampler_bindings = self.max_sampler_bindings.min(limit);
        self
    }

    /// Returns the total read-only and writable storage buffer binding budget.
    pub const fn max_storage_buffer_bindings(&self) -> u32 {
        self.max_storage_buffer_bindings
    }

    /// Reduces the total storage buffer binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_storage_buffer_bindings(mut self, limit: u32) -> Self {
        self.max_storage_buffer_bindings = self.max_storage_buffer_bindings.min(limit);
        self
    }

    /// Returns the total uniform buffer binding budget.
    pub const fn max_uniform_buffer_bindings(&self) -> u32 {
        self.max_uniform_buffer_bindings
    }

    /// Reduces the total uniform buffer binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_uniform_buffer_bindings(mut self, limit: u32) -> Self {
        self.max_uniform_buffer_bindings = self.max_uniform_buffer_bindings.min(limit);
        self
    }

    /// Returns the byte limit within the 64-byte instance payload.
    pub const fn max_payload_bytes(&self) -> usize {
        self.max_payload_bytes
    }

    /// Reduces the payload budget within the 64-byte ABI ceiling.
    #[must_use]
    pub fn with_max_payload_bytes(mut self, limit: usize) -> Self {
        self.max_payload_bytes = self.max_payload_bytes.min(limit);
        self
    }

    /// Returns the budget for the authored shader's static statement and expression complexity score.
    pub const fn max_statement_complexity(&self) -> usize {
        self.max_statement_complexity
    }

    /// Reduces the static statement and expression complexity budget to at most the given limit.
    #[must_use]
    pub fn with_max_statement_complexity(mut self, limit: usize) -> Self {
        self.max_statement_complexity = self.max_statement_complexity.min(limit);
        self
    }

    /// Returns whether the host permits resource binding arrays.
    pub const fn allow_binding_arrays(&self) -> bool {
        self.allow_binding_arrays
    }

    /// Disables resource binding arrays when false. A previous restriction cannot be lifted.
    #[must_use]
    pub const fn with_allow_binding_arrays(mut self, allowed: bool) -> Self {
        self.allow_binding_arrays &= allowed;
        self
    }

    /// Returns whether the host permits the f16 extension.
    pub const fn allow_f16(&self) -> bool {
        self.allow_f16
    }

    /// Disables the f16 extension when false. A previous restriction cannot be lifted.
    #[must_use]
    pub const fn with_allow_f16(mut self, allowed: bool) -> Self {
        self.allow_f16 &= allowed;
        self
    }

    /// Returns whether the host permits the subgroups extension.
    pub const fn allow_subgroups(&self) -> bool {
        self.allow_subgroups
    }

    /// Disables the subgroups extension when false. A previous restriction cannot be lifted.
    #[must_use]
    pub const fn with_allow_subgroups(mut self, allowed: bool) -> Self {
        self.allow_subgroups &= allowed;
        self
    }

    /// Returns whether the host permits storage textures.
    pub const fn allow_storage_textures(&self) -> bool {
        self.allow_storage_textures
    }

    /// Returns whether the host permits writable storage buffers.
    pub const fn allow_read_write_storage(&self) -> bool {
        self.allow_read_write_storage
    }

    /// Returns whether the host permits atomic types and operations.
    pub const fn allow_atomics(&self) -> bool {
        self.allow_atomics
    }
}

/// Resource kind for a material-owned binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialBindingKind {
    /// A buffer declared in the uniform address space.
    UniformBuffer,
    /// A storage buffer with read-only access.
    StorageBufferReadOnly,
    /// A storage buffer with write access.
    StorageBufferReadWrite,
    /// A sampled, depth, multisampled, or external texture.
    Texture,
    /// A storage texture.
    StorageTexture,
    /// A regular or comparison sampler.
    Sampler,
    /// A fixed-size array of sampled texture bindings.
    TextureBindingArray,
    /// A fixed-size array of storage texture bindings.
    StorageTextureBindingArray,
    /// A fixed-size array of regular or comparison sampler bindings.
    SamplerBindingArray,
}

/// Reflected resource type and array cardinality of one binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialBindingSummary {
    kind: MaterialBindingKind,
    array_len: Option<u32>,
}

impl MaterialBindingSummary {
    /// Resource type including binding arrays.
    pub const fn kind(self) -> MaterialBindingKind {
        self.kind
    }
    /// Fixed element count for an array or None for an individual binding.
    pub const fn array_len(self) -> Option<u32> {
        self.array_len
    }
}

/// One binding declared by an authored shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialBindingReflection {
    group: u32,
    binding: u32,
    summary: MaterialBindingSummary,
    name: String,
}

impl MaterialBindingReflection {
    /// Returns the material-owned bind group index.
    pub const fn group(&self) -> u32 {
        self.group
    }

    /// Returns the binding index within the group.
    pub const fn binding(&self) -> u32 {
        self.binding
    }

    /// Returns the resource kind of the binding.
    pub const fn kind(&self) -> MaterialBindingKind {
        self.summary.kind
    }

    /// Returns the binding type and its reflected array length.
    pub const fn summary(&self) -> MaterialBindingSummary {
        self.summary
    }

    /// Returns the WGSL variable name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// One named payload field from a material's @payload annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialPayloadFieldReflection {
    name: String,
    offset_bytes: u32,
    size_bytes: u32,
}

impl MaterialPayloadFieldReflection {
    /// Returns the name in the payload annotation.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the index of the first 16-byte slot containing the field.
    pub const fn slot_index(&self) -> u32 {
        self.offset_bytes / PAYLOAD_SLOT_BYTES as u32
    }

    /// Returns the starting byte offset in the instance payload.
    pub const fn offset_bytes(&self) -> u32 {
        self.offset_bytes
    }

    /// Returns the size of the annotated field in bytes.
    pub const fn size_bytes(&self) -> u32 {
        self.size_bytes
    }
}

/// Static metadata for the authored portion of a material shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialShaderReflection {
    digest: MaterialShaderDigest,
    vertex_entry: String,
    fragment_entry: String,
    bindings: Vec<MaterialBindingReflection>,
    payload_fields: Vec<MaterialPayloadFieldReflection>,
    extra_bind_group_count: u32,
    texture_binding_count: u32,
    sampler_binding_count: u32,
    statement_complexity: usize,
    source_bytes: usize,
    uses_fret_clip_coverage: bool,
    payload_words_referenced: u16,
}

impl MaterialShaderReflection {
    /// Returns the canonical digest for the admitted source and entry points.
    pub const fn digest(&self) -> MaterialShaderDigest {
        self.digest
    }

    /// Returns the selected vertex entry name, empty for managed glyph materials.
    pub fn vertex_entry(&self) -> &str {
        &self.vertex_entry
    }

    /// Returns the selected fragment entry name or managed glyph function.
    pub fn fragment_entry(&self) -> &str {
        &self.fragment_entry
    }

    /// Returns material-owned bindings sorted by group and binding index.
    pub fn bindings(&self) -> &[MaterialBindingReflection] {
        &self.bindings
    }

    /// Returns the named payload fields in annotation order.
    pub fn payload_fields(&self) -> &[MaterialPayloadFieldReflection] {
        &self.payload_fields
    }

    /// Returns the number of layout positions needed after the reserved groups.
    pub const fn extra_bind_group_count(&self) -> u32 {
        self.extra_bind_group_count
    }

    /// Returns the number of texture resources, counting individual array elements.
    pub const fn texture_binding_count(&self) -> u32 {
        self.texture_binding_count
    }

    /// Returns the number of regular and comparison sampler bindings.
    pub const fn sampler_binding_count(&self) -> u32 {
        self.sampler_binding_count
    }

    /// Returns the static complexity score for statements, expressions, calls, branches, and loops.
    /// Statement terminators, calls, and expression operators inside function bodies cost one point
    /// each; conditional and switch clauses cost four; `for` and `while` loops cost 32; bounded
    /// `loop` blocks cost 64.
    pub const fn statement_complexity(&self) -> usize {
        self.statement_complexity
    }

    /// Returns the total authored input bytes before normalization or linking.
    pub const fn source_bytes(&self) -> usize {
        self.source_bytes
    }

    /// Returns whether the fragment entry point calls or reaches Fret's clip coverage helper.
    pub const fn uses_fret_clip_coverage(&self) -> bool {
        self.uses_fret_clip_coverage
    }

    /// Returns a bit per four-byte word referenced by the shader or its annotations.
    /// Bit zero covers bytes zero through three. Dynamic accesses are conservative.
    pub const fn payload_words_referenced(&self) -> u16 {
        self.payload_words_referenced
    }
}

/// Failure to admit an authored shader or publish its compiled pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MaterialAdmissionError {
    /// Authored inputs exceed the byte budget.
    SourceTooLarge {
        /// Total input bytes.
        bytes: usize,
        /// Allowed input bytes.
        limit: usize,
    },
    /// The submitted source set exceeds the module budget.
    TooManyModules {
        /// Number of input modules.
        count: usize,
        /// Allowed module count.
        limit: usize,
    },
    /// Composition or static source parsing failed.
    ComposeFailed(ShaderComposeError),
    /// The shader lacks the selected entry point with the correct stage annotation.
    MissingEntryPoint {
        /// Required pipeline stage.
        stage: &'static str,
        /// Required entry point name.
        expected: String,
    },
    /// Authored source declares a binding in Fret's reserved group zero.
    ForbiddenGroupZeroDeclaration {
        /// Binding index declared in group zero.
        binding: u32,
    },
    /// The glyph atlas is owned exclusively by the renderer.
    ForbiddenGlyphAtlasDeclaration {
        /// Authored binding index in group one.
        binding: u32,
    },
    /// The shader or its supplied layouts exceed the highest permitted bind group.
    BindGroupOutOfRange {
        /// Material bind group index outside the supported range.
        group: u32,
        /// Highest allowed material bind group index.
        max_group: u32,
    },
    /// A material-owned group exceeds its binding budget.
    TooManyBindingsInGroup {
        /// Group that exceeded the budget.
        group: u32,
        /// Observed binding count in the group.
        count: u32,
        /// Allowed bindings per group.
        limit: u32,
    },
    /// Multiple authored declarations use the same binding location.
    DuplicateBinding {
        /// Group that contains the duplicate binding.
        group: u32,
        /// Repeated binding index.
        binding: u32,
    },
    /// The shader exceeds the total budget for a resource kind.
    ResourceBudgetExceeded {
        /// Kind of resource that exceeded the budget.
        resource: &'static str,
        /// Observed number of bindings for this kind.
        count: u32,
        /// Allowed number of bindings for this kind.
        limit: u32,
    },
    /// A resource array is not permitted by the host.
    BindingArraysDisallowed,
    /// A shader extension is unknown or disabled by the host.
    ExtensionDisallowed(String),
    /// A managed glyph shader refers to an identifier reserved by the renderer.
    ReservedGlyphIdentifier(String),
    /// The shader declares a storage texture without host permission.
    StorageTexturesDisallowed,
    /// The shader declares a writable storage buffer without host permission.
    ReadWriteStorageDisallowed,
    /// The shader uses an atomic type or operation without host permission.
    AtomicsDisallowed,
    /// The shader exceeds the static statement and expression complexity budget.
    ComplexityBudgetExceeded {
        /// Observed complexity score.
        score: usize,
        /// Maximum allowed score.
        limit: usize,
    },
    /// The shader contains a `loop` block without an exiting `break`, `return`, or `discard`.
    UnboundedLoop,
    /// An access or annotation lies outside the permitted instance payload.
    PayloadOutOfRange {
        /// Exclusive byte end of the access, saturated when unrepresentable.
        accessed_bytes: usize,
        /// Maximum permitted payload byte extent.
        limit: usize,
    },
    /// The supplied pipeline or host uniform layout does not match the reflected shader layout.
    LayoutMismatch {
        /// Digest of the shader whose reflected layout must be satisfied.
        expected_digest: [u8; 32],
        /// Description of the incompatible layout.
        detail: String,
    },
    /// The backend rejected the candidate shader or pipeline.
    CompilationFailed(String),
}

impl fmt::Display for MaterialAdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceTooLarge { bytes, limit } => {
                write!(
                    formatter,
                    "material source has {bytes} bytes, limit is {limit}"
                )
            }
            Self::TooManyModules { count, limit } => {
                write!(
                    formatter,
                    "material has {count} source modules, limit is {limit}"
                )
            }
            Self::ComposeFailed(error) => fmt::Display::fmt(error, formatter),
            Self::MissingEntryPoint { stage, expected } => {
                write!(formatter, "missing material {stage} entry point {expected}")
            }
            Self::ForbiddenGroupZeroDeclaration { binding } => {
                write!(
                    formatter,
                    "material binding {binding} uses reserved group 0"
                )
            }
            Self::ForbiddenGlyphAtlasDeclaration { binding } => write!(
                formatter,
                "material binding {binding} uses reserved glyph atlas group 1"
            ),
            Self::BindGroupOutOfRange { group, max_group } => {
                write!(formatter, "material bind group {group} exceeds {max_group}")
            }
            Self::TooManyBindingsInGroup {
                group,
                count,
                limit,
            } => write!(
                formatter,
                "material group {group} has {count} bindings, limit is {limit}"
            ),
            Self::DuplicateBinding { group, binding } => {
                write!(
                    formatter,
                    "duplicate material group {group} binding {binding}"
                )
            }
            Self::ResourceBudgetExceeded {
                resource,
                count,
                limit,
            } => write!(
                formatter,
                "material has {count} {resource} bindings, limit is {limit}"
            ),
            Self::BindingArraysDisallowed => {
                formatter.write_str("material binding arrays are disabled")
            }
            Self::ExtensionDisallowed(name) => {
                write!(formatter, "material extension {name} is not allowed")
            }
            Self::ReservedGlyphIdentifier(name) => write!(
                formatter,
                "glyph identifier {name} is reserved by the renderer"
            ),
            Self::StorageTexturesDisallowed => {
                formatter.write_str("material storage textures are disabled")
            }
            Self::ReadWriteStorageDisallowed => {
                formatter.write_str("writable material storage buffers are disabled")
            }
            Self::AtomicsDisallowed => formatter.write_str("material atomics are disabled"),
            Self::ComplexityBudgetExceeded { score, limit } => {
                write!(
                    formatter,
                    "material complexity is {score}, limit is {limit}"
                )
            }
            Self::UnboundedLoop => {
                formatter.write_str("material contains an unbounded loop without break or return")
            }
            Self::PayloadOutOfRange {
                accessed_bytes,
                limit,
            } => write!(
                formatter,
                "material references {accessed_bytes} payload bytes, limit is {limit}"
            ),
            Self::LayoutMismatch {
                expected_digest,
                detail,
            } => write!(
                formatter,
                "material shader {} has an incompatible layout: {detail}",
                MaterialShaderDigest(*expected_digest)
            ),
            Self::CompilationFailed(detail) => {
                write!(formatter, "material compilation failed: {detail}")
            }
        }
    }
}

impl std::error::Error for MaterialAdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ComposeFailed(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ShaderComposeError> for MaterialAdmissionError {
    fn from(error: ShaderComposeError) -> Self {
        Self::ComposeFailed(error)
    }
}

/// Reports the outcome of a material update and the live generation for its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialAdmissionReceipt {
    material_name: String,
    digest: MaterialShaderDigest,
    generation: u64,
    extra_bind_group_count: u32,
    statement_complexity: usize,
    error: Option<Box<MaterialAdmissionError>>,
}

impl MaterialAdmissionReceipt {
    /// Records the publication of a compiled and validated shader.
    pub fn accepted(name: &str, generation: u64, reflection: &MaterialShaderReflection) -> Self {
        Self::new(name, generation, Some(reflection), None)
    }

    /// Records a rejected update and the target generation still available for drawing.
    pub fn rejected(
        name: &str,
        retained_generation: Option<u64>,
        reflection: Option<&MaterialShaderReflection>,
        error: MaterialAdmissionError,
    ) -> Self {
        Self::new(
            name,
            retained_generation.unwrap_or(0),
            reflection,
            Some(error),
        )
    }

    fn new(
        name: &str,
        generation: u64,
        reflection: Option<&MaterialShaderReflection>,
        error: Option<MaterialAdmissionError>,
    ) -> Self {
        Self {
            material_name: name.into(),
            digest: reflection.map_or(
                MaterialShaderDigest([0; 32]),
                MaterialShaderReflection::digest,
            ),
            generation,
            extra_bind_group_count: reflection
                .map_or(0, MaterialShaderReflection::extra_bind_group_count),
            statement_complexity: reflection
                .map_or(0, MaterialShaderReflection::statement_complexity),
            error: error.map(Box::new),
        }
    }

    /// Returns the requested material name.
    pub fn material_name(&self) -> &str {
        &self.material_name
    }

    /// Returns the candidate's digest, or all zeros when no reflection is available.
    pub const fn digest(&self) -> MaterialShaderDigest {
        self.digest
    }

    /// Returns the published or retained target generation, or zero when absent.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns whether the candidate was installed.
    pub const fn admitted(&self) -> bool {
        self.error.is_none()
    }

    /// Returns the target generation preserved by a rejected update, if any.
    pub fn retained_previous_generation(&self) -> Option<u64> {
        (!self.admitted() && self.generation != 0).then_some(self.generation)
    }

    /// Returns the candidate's required layout span, or zero before successful reflection.
    pub const fn extra_bind_group_count(&self) -> u32 {
        self.extra_bind_group_count
    }

    /// Returns the candidate's static score, or zero before successful reflection.
    pub const fn statement_complexity(&self) -> usize {
        self.statement_complexity
    }

    /// Returns the cause of a rejected update.
    pub fn error(&self) -> Option<&MaterialAdmissionError> {
        self.error.as_deref()
    }
}

#[derive(Clone, Copy)]
struct MaterialAbi<'a> {
    vertex_entry: &'a str,
    fragment_entry: &'a str,
    reserved_groups: u32,
    prelude: &'static str,
}

impl<'a> MaterialAbi<'a> {
    const GLYPH: Self = Self {
        vertex_entry: "",
        fragment_entry: "fret_glyph_material",
        reserved_groups: 2,
        prelude: GLYPH_SHADER_PRELUDE,
    };

    fn quad(vertex_entry: &'a str, fragment_entry: &'a str) -> Self {
        Self {
            vertex_entry,
            fragment_entry,
            reserved_groups: 1,
            prelude: QUAD_SHADER_PRELUDE,
        }
    }
}

/// Reflects a managed glyph function. Authors can use groups 2 through 3
/// on the portable tier and 2 through 7 on the native tier, subject to policy.
pub fn admit_glyph_material_wgsl(
    source: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    Ok(reflect_wgsl(source, MaterialAbi::GLYPH, policy)?.reflection)
}

/// Admits WGSL and inserts the glyph input declaration after leading directives.
pub fn custom_glyph_material_wgsl_source(
    source: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    Ok(reflect_wgsl(source, MaterialAbi::GLYPH, policy)?.assemble(source))
}

/// Links and admits a managed glyph material. The fret::prelude module exposes
/// the glyph input declaration without any atlas bindings.
pub fn admit_glyph_material_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    reflect_wesl(modules, entry_module, features, MaterialAbi::GLYPH, policy)
}

fn reflect_wgsl(
    source: &str,
    abi: MaterialAbi<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<ReflectedMaterialSource, MaterialAdmissionError> {
    check_material_module_count(1, policy)?;
    check_material_source_bytes(source.len(), policy)?;
    reflect_material_source(source, abi, source.len(), policy)
}

/// Reflects an authored WGSL material against the policy before backend compilation.
/// Binding coordinates must be nonnegative integer literals. When the policy permits
/// texture or sampler binding arrays, each element counts toward the resource budget.
/// An optional @payload(name, offset_bytes, size_bytes) attribute on a module
/// declaration reflects a named range of four-byte-aligned instance payload words.
pub fn admit_material_wgsl(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    Ok(reflect_wgsl(
        source,
        MaterialAbi::quad(vertex_entry, fragment_entry),
        policy,
    )?
    .reflection)
}

/// Admits authored WGSL and assembles the module for backend compilation.
/// Leading WGSL directives precede the material ABI. Payload annotations are consumed
/// by reflection and omitted from the compiled module.
pub fn custom_material_wgsl_source(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    Ok(reflect_wgsl(
        source,
        MaterialAbi::quad(vertex_entry, fragment_entry),
        policy,
    )?
    .assemble(source))
}

/// Links WESL modules, reflects the selected authored declarations, and returns WGSL
/// ready for backend compilation with Fret's material ABI. All submitted modules and
/// their input bytes count toward the policy before composition.
pub fn admit_material_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    reflect_wesl(
        modules,
        entry_module,
        features,
        MaterialAbi::quad(vertex_entry, fragment_entry),
        policy,
    )
}

fn reflect_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    abi: MaterialAbi<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    check_material_module_count(modules.len(), policy)?;
    let source_bytes = modules.iter().fold(0_usize, |bytes, module| {
        bytes.saturating_add(module.source.len())
    });
    check_material_source_bytes(source_bytes, policy)?;
    let authored =
        ShaderComposer::new(modules).compose_source(entry_module, features, false, abi.prelude)?;
    let material = reflect_material_source(&authored, abi, source_bytes, policy)?;
    Ok(material.assemble(&authored))
}

fn check_material_module_count(
    count: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<(), MaterialAdmissionError> {
    if count > policy.max_module_count {
        return Err(MaterialAdmissionError::TooManyModules {
            count,
            limit: policy.max_module_count,
        });
    }
    Ok(())
}

fn check_material_source_bytes(
    bytes: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<(), MaterialAdmissionError> {
    if bytes > policy.max_source_bytes {
        return Err(MaterialAdmissionError::SourceTooLarge {
            bytes,
            limit: policy.max_source_bytes,
        });
    }
    Ok(())
}

const MATERIAL_SOURCE: &str = "<material>";

fn material_syntax(token: ShaderToken<'_>, expected: &'static str) -> MaterialAdmissionError {
    ShaderComposeError::Syntax {
        module: MATERIAL_SOURCE.into(),
        offset: token.offset,
        expected,
    }
    .into()
}

struct ReflectedMaterialSource {
    prelude: &'static str,
    reflection: MaterialShaderReflection,
    directive_end: usize,
    payload_attributes: Vec<Range<usize>>,
}

impl ReflectedMaterialSource {
    fn assemble(self, source: &str) -> (String, MaterialShaderReflection) {
        let mut shader = String::with_capacity(source.len() + self.prelude.len());
        let mut prelude_at = self.directive_end;
        let mut cursor = 0;
        for attribute in self.payload_attributes {
            shader.push_str(&source[cursor..attribute.start]);
            shader.push(' ');
            if attribute.end <= self.directive_end {
                prelude_at -= attribute.len() - 1;
            }
            cursor = attribute.end;
        }
        shader.push_str(&source[cursor..]);
        shader.insert_str(prelude_at, self.prelude);
        (shader, self.reflection)
    }
}

#[derive(Default)]
struct MaterialDeclarationAttributes {
    group: Option<u32>,
    binding: Option<u32>,
    vertex: bool,
    fragment: bool,
}

struct ParsedMaterialItem<'a> {
    tokens: Range<usize>,
    symbol: Option<&'a str>,
    is_fragment_entry: bool,
}

fn glyph_signature(tokens: &[ShaderToken<'_>]) -> bool {
    let mut signature = tokens
        .iter()
        .take_while(|token| token.text != "{")
        .map(|token| token.text)
        .skip(3)
        .peekable();
    if !signature
        .next()
        .and_then(|name| name.chars().next())
        .is_some_and(shader_identifier_start)
        || signature.next() != Some(":")
        || signature.next() != Some("GlyphMaterialInput")
    {
        return false;
    }
    signature.next_if_eq(&",");
    if signature.next() != Some(")")
        || signature.next() != Some("-")
        || signature.next() != Some(">")
    {
        return false;
    }
    signature.clone().eq(["vec4", "<", "f32", ">"]) || signature.eq(["vec4f"])
}

fn reflect_material_source(
    source: &str,
    abi: MaterialAbi<'_>,
    source_bytes: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<ReflectedMaterialSource, MaterialAdmissionError> {
    let MaterialAbi {
        vertex_entry,
        fragment_entry,
        reserved_groups,
        prelude,
    } = abi;
    let glyph = reserved_groups == MaterialAbi::GLYPH.reserved_groups;
    let max_group = policy.max_group.min(
        reserved_groups
            .saturating_sub(1)
            .saturating_add(policy.max_extra_bind_groups),
    );
    let mut parser = ShaderParser::new(MATERIAL_SOURCE, source)?;
    for token in &parser.tokens {
        let name = token.text;
        if glyph
            && (matches!(
                name,
                "atlas"
                    | "distance_atlas"
                    | "atlas_sampler"
                    | "vs_main"
                    | "fs_main"
                    | "fs_distance"
            ) || name.starts_with("Fret")
                || name.starts_with("fret_")
                    && !matches!(name, "fret_glyph_material" | "fret_glyph_payload_vec4"))
        {
            return Err(MaterialAdmissionError::ReservedGlyphIdentifier(name.into()));
        }
        if name == "binding_array" && !policy.allow_binding_arrays() {
            return Err(MaterialAdmissionError::BindingArraysDisallowed);
        }
    }
    let mut pending_bindings = BTreeMap::new();
    let mut parsed_items = Vec::new();
    let mut group_counts = [0; MAX_NATIVE_MATERIAL_GROUP as usize];
    let mut payload_fields = Vec::new();
    let mut payload_attributes = Vec::new();
    let mut usage = MaterialShaderUsage::default();
    let mut leading_directives = true;
    let mut directive_end = 0;
    let mut found_vertex = glyph;
    let mut found_fragment = false;

    while parser.peek().is_some() {
        if parser.take(";") {
            leading_directives = false;
            continue;
        }
        let mut attrs = MaterialDeclarationAttributes::default();
        while parser.take("@") {
            let start = parser.cursor - 1;
            let (name, args) = parser.attribute()?;
            let token = parser.tokens[start + 1];
            let args = &parser.tokens[args];
            match name {
                "vertex" | "fragment" | "compute" if glyph => {
                    return Err(material_syntax(
                        token,
                        "a managed glyph function without a shader stage",
                    ));
                }
                "vertex" => attrs.vertex = parser.cursor == start + 2,
                "fragment" => attrs.fragment = parser.cursor == start + 2,
                "group" | "binding" => {
                    let pair = if name == "group" {
                        &mut attrs.group
                    } else {
                        &mut attrs.binding
                    };
                    let value = match trim_token_comma(args) {
                        [value] => shader_u32(value.text),
                        _ => None,
                    }
                    .ok_or_else(|| {
                        material_syntax(token, "a nonnegative integer binding coordinate")
                    })?;
                    if pair.replace(value).is_some() {
                        return Err(material_syntax(
                            token,
                            "one attribute per binding coordinate",
                        ));
                    }
                }
                "payload" => {
                    let field = reflect_payload_field(args, token, policy)?;
                    let first_word = field.offset_bytes as usize / PAYLOAD_WORD_BYTES;
                    let word_count = field.size_bytes as usize / PAYLOAD_WORD_BYTES;
                    usage.payload_words |= (((1_u32 << word_count) - 1) << first_word) as u16;
                    payload_fields.push(field);
                    payload_attributes
                        .push(parser.tokens[start].offset..parser.tokens[parser.cursor - 1].end());
                }
                _ => {}
            }
        }
        let item = parser.declaration(parser.cursor)?;
        let tokens = &parser.tokens[item.tokens.clone()];
        let kind = tokens[0];
        if kind.text == "enable" {
            let args = trim_token_comma(&tokens[1..tokens.len() - 1]);
            if args.len().is_multiple_of(2) {
                return Err(material_syntax(
                    kind,
                    "a comma-separated list of shader extensions",
                ));
            }
            for (i, &arg) in args.iter().enumerate() {
                if i % 2 == 1 {
                    if arg.text != "," {
                        return Err(material_syntax(arg, "a comma between shader extensions"));
                    }
                    continue;
                }
                match arg.text {
                    "f16" if policy.allow_f16() => {}
                    "subgroups" if policy.allow_subgroups() => {}
                    extension => {
                        return Err(MaterialAdmissionError::ExtensionDisallowed(
                            extension.into(),
                        ));
                    }
                }
            }
        }
        leading_directives &= item.directive;
        if leading_directives {
            directive_end = tokens.last().map_or(directive_end, |token| token.end());
        }
        let mut is_fragment_entry = false;
        if let Some(name) = item.symbol {
            if glyph && matches!(name, "GlyphMaterialInput" | "fret_glyph_payload_vec4") {
                return Err(material_syntax(
                    kind,
                    "a name outside the managed glyph prelude",
                ));
            }
            if glyph && name == fragment_entry {
                if found_fragment
                    || kind.text != "fn"
                    || tokens.get(2).is_none_or(|t| t.text != "(")
                    || !glyph_signature(tokens)
                {
                    return Err(material_syntax(
                        kind,
                        "one fn fret_glyph_material(input: GlyphMaterialInput) -> vec4<f32>",
                    ));
                }
                found_fragment = true;
                is_fragment_entry = true;
            } else if kind.text == "fn" && tokens.get(2).is_some_and(|token| token.text == "(") {
                found_vertex |= attrs.vertex && name == vertex_entry;
                if attrs.fragment && name == fragment_entry {
                    found_fragment = true;
                    is_fragment_entry = true;
                }
            }
        }
        if attrs.group.is_some() || attrs.binding.is_some() {
            let (Some(group), Some(binding), Some(name), "var") =
                (attrs.group, attrs.binding, item.symbol, kind.text)
            else {
                return Err(material_syntax(
                    kind,
                    "both group and binding attributes on a module variable",
                ));
            };
            if group == 0 {
                return Err(MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding });
            }
            if group < reserved_groups {
                return Err(MaterialAdmissionError::ForbiddenGlyphAtlasDeclaration { binding });
            }
            if group > max_group {
                return Err(MaterialAdmissionError::BindGroupOutOfRange { group, max_group });
            }
            if pending_bindings
                .insert((group, binding), (name, item.tokens.clone()))
                .is_some()
            {
                return Err(MaterialAdmissionError::DuplicateBinding { group, binding });
            }
            let count = &mut group_counts[(group - reserved_groups) as usize];
            *count += 1;
            if *count > policy.max_bindings_per_group {
                return Err(MaterialAdmissionError::TooManyBindingsInGroup {
                    group,
                    count: *count,
                    limit: policy.max_bindings_per_group,
                });
            }
        }
        parsed_items.push(ParsedMaterialItem {
            tokens: item.tokens,
            symbol: item.symbol,
            is_fragment_entry,
        });
    }

    let mut aliases = BTreeMap::new();
    for item in &parsed_items {
        let tokens = &parser.tokens[item.tokens.clone()];
        if tokens[0].text == "alias" {
            let [kind, name, equals, ty @ .., _] = tokens else {
                return Err(material_syntax(tokens[0], "an alias type"));
            };
            if equals.text != "=" || ty.is_empty() || aliases.insert(name.text, ty).is_some() {
                return Err(material_syntax(*kind, "one explicit type per alias"));
            }
        }
    }
    let type_env = MaterialTypeEnv::collect(&parser.tokens, &parsed_items, &aliases);
    let mut fn_callees: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut fragment_callees: BTreeSet<&str> = BTreeSet::new();
    for item in &parsed_items {
        let tokens = &parser.tokens[item.tokens.clone()];
        usage.scan(tokens, &type_env, policy, glyph)?;
        if tokens.first().is_some_and(|token| token.text == "fn")
            && tokens.get(2).is_some_and(|token| token.text == "(")
            && let Some(body_start) = tokens.iter().position(|token| token.text == "{")
        {
            let callees = collect_function_callees(&tokens[body_start + 1..]);
            if item.is_fragment_entry {
                fragment_callees.extend(callees);
            } else if let Some(name) = item.symbol {
                fn_callees.entry(name).or_default().extend(callees);
            }
        }
    }

    for (found, stage, expected) in [
        (found_vertex, "vertex", vertex_entry),
        (
            found_fragment,
            if glyph { "glyph" } else { "fragment" },
            fragment_entry,
        ),
    ] {
        if !found {
            return Err(MaterialAdmissionError::MissingEntryPoint {
                stage,
                expected: expected.into(),
            });
        }
    }
    let uses_fret_clip_coverage = reaches_clip_coverage(&fragment_callees, &fn_callees);
    let extra_bind_group_count = pending_bindings
        .last_key_value()
        .map_or(0, |(&(group, _), _)| {
            group.saturating_add(1).saturating_sub(reserved_groups)
        });
    let mut counts = MaterialResourceCounts::default();
    let mut bindings = Vec::with_capacity(pending_bindings.len());
    for ((group, binding), (name, tokens)) in pending_bindings {
        let summary = material_binding_summary(&parser.tokens[tokens], &aliases, policy)?;
        counts.add(summary, policy)?;
        bindings.push(MaterialBindingReflection {
            group,
            binding,
            summary,
            name: name.into(),
        });
    }
    Ok(ReflectedMaterialSource {
        prelude,
        directive_end,
        payload_attributes,
        reflection: MaterialShaderReflection {
            digest: MaterialShaderDigest::from_source(
                source,
                vertex_entry,
                fragment_entry,
                extra_bind_group_count,
            ),
            vertex_entry: vertex_entry.into(),
            fragment_entry: fragment_entry.into(),
            bindings,
            payload_fields,
            extra_bind_group_count,
            texture_binding_count: counts.textures,
            sampler_binding_count: counts.samplers,
            statement_complexity: usage.complexity,
            source_bytes,
            uses_fret_clip_coverage,
            payload_words_referenced: usage.payload_words,
        },
    })
}

fn trim_token_comma<'a, 'source>(tokens: &'a [ShaderToken<'source>]) -> &'a [ShaderToken<'source>] {
    match tokens.split_last() {
        Some((last, rest)) if last.text == "," => rest,
        _ => tokens,
    }
}

fn shader_u32(text: &str) -> Option<u32> {
    let text = text.strip_suffix(['u', 'i']).unwrap_or(text);
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

// Keep the entire right-hand side, including the element type and cardinality
// of an aliased binding array. All slices borrow the existing parser tokens.
type MaterialAliases<'a, 'b> = BTreeMap<&'a str, &'b [ShaderToken<'a>]>;

fn binding_type<'a, 'b>(
    mut tokens: &'b [ShaderToken<'a>],
    aliases: &MaterialAliases<'a, 'b>,
) -> Result<&'b [ShaderToken<'a>], MaterialAdmissionError> {
    for _ in 0..=aliases.len() {
        let Some(&next) = aliases.get(tokens[0].text) else {
            return Ok(tokens);
        };
        if tokens.len() != 1 {
            return Err(material_syntax(tokens[0], "an unparameterized type alias"));
        }
        tokens = next;
    }
    Err(material_syntax(
        tokens[0],
        "a binding type without an alias cycle",
    ))
}

fn material_binding_summary<'a>(
    tokens: &[ShaderToken<'a>],
    aliases: &MaterialAliases<'a, '_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialBindingSummary, MaterialAdmissionError> {
    let (address, declaration) = if tokens.get(1).is_some_and(|token| token.text == "<") {
        let close = tokens
            .iter()
            .position(|token| token.text == ">")
            .ok_or_else(|| material_syntax(tokens[0], "a binding address space"))?;
        (&tokens[2..close], &tokens[close + 1..])
    } else {
        (&[][..], &tokens[1..])
    };
    let [_, colon, ty @ .., _] = declaration else {
        return Err(material_syntax(tokens[0], "an explicit binding type"));
    };
    if colon.text != ":" || ty.is_empty() {
        return Err(material_syntax(*colon, "an explicit binding type"));
    }
    let ty = binding_type(ty, aliases)?;
    let (element, array_len) = if ty[0].text == "binding_array" {
        let invalid = || {
            material_syntax(
                ty[0],
                "binding_array<T, N> with a texture or sampler and a positive literal count",
            )
        };
        if !address.is_empty()
            || ty.get(1).is_none_or(|t| t.text != "<")
            || find_matching_delimiter(ty, 1, "<", ">") != Some(ty.len() - 1)
        {
            return Err(invalid());
        }
        let args = trim_token_comma(&ty[2..ty.len() - 1]);
        let [inner @ .., comma, len] = args else {
            return Err(invalid());
        };
        if comma.text != "," || inner.is_empty() || find_type_end(inner, 0) != inner.len() {
            return Err(invalid());
        }
        let len = shader_u32(len.text)
            .filter(|&n| n > 0)
            .ok_or_else(invalid)?;
        (binding_type(inner, aliases)?, Some(len))
    } else {
        (ty, None)
    };
    use MaterialBindingKind as Kind;
    let head = element[0];
    let kind = match address.first().map(|token| token.text) {
        Some("uniform") => Kind::UniformBuffer,
        Some("storage") if address.get(2).is_none_or(|token| token.text == "read") => {
            Kind::StorageBufferReadOnly
        }
        Some("storage") => Kind::StorageBufferReadWrite,
        None if matches!(head.text, "sampler" | "sampler_comparison") && element.len() == 1 => {
            if array_len.is_some() {
                Kind::SamplerBindingArray
            } else {
                Kind::Sampler
            }
        }
        None if head.text.starts_with("texture_") => {
            let storage = head.text.starts_with("texture_storage_");
            if storage && !policy.allow_storage_textures() {
                return Err(MaterialAdmissionError::StorageTexturesDisallowed);
            }
            if array_len.is_some() {
                if !valid_array_texture(element, aliases) {
                    return Err(material_syntax(head, "a texture binding array element"));
                }
                if storage {
                    Kind::StorageTextureBindingArray
                } else {
                    Kind::TextureBindingArray
                }
            } else if storage {
                Kind::StorageTexture
            } else {
                Kind::Texture
            }
        }
        _ => {
            return Err(material_syntax(
                head,
                "a uniform buffer, storage buffer, texture, or sampler",
            ));
        }
    };
    Ok(MaterialBindingSummary { kind, array_len })
}

fn valid_array_texture<'a>(tokens: &[ShaderToken<'a>], aliases: &MaterialAliases<'a, '_>) -> bool {
    match tokens[0].text {
        "texture_depth_2d"
        | "texture_depth_2d_array"
        | "texture_depth_cube"
        | "texture_depth_cube_array"
        | "texture_depth_multisampled_2d"
        | "texture_external" => tokens.len() == 1,
        "texture_1d"
        | "texture_2d"
        | "texture_2d_array"
        | "texture_3d"
        | "texture_cube"
        | "texture_cube_array"
        | "texture_multisampled_2d" => {
            matches!(tokens, [_, open, _, close] if open.text == "<" && close.text == ">")
                && binding_type(&tokens[2..3], aliases)
                    .is_ok_and(|ty| ty.len() == 1 && matches!(ty[0].text, "f32" | "i32" | "u32"))
        }
        "texture_storage_1d"
        | "texture_storage_2d"
        | "texture_storage_2d_array"
        | "texture_storage_3d" => {
            matches!(tokens,[_,open,_,comma,_,close] if open.text=="<" && comma.text=="," && close.text==">")
        }
        _ => false,
    }
}

#[derive(Default)]
struct MaterialResourceCounts {
    textures: u32,
    samplers: u32,
    storage_buffers: u32,
    uniform_buffers: u32,
}

impl MaterialResourceCounts {
    fn add(
        &mut self,
        summary: MaterialBindingSummary,
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(), MaterialAdmissionError> {
        use MaterialBindingKind as Kind;
        let (resource, count, limit) = match summary.kind {
            Kind::StorageBufferReadWrite if !policy.allow_read_write_storage => {
                return Err(MaterialAdmissionError::ReadWriteStorageDisallowed);
            }
            Kind::Texture
            | Kind::StorageTexture
            | Kind::TextureBindingArray
            | Kind::StorageTextureBindingArray => {
                ("texture", &mut self.textures, policy.max_texture_bindings)
            }
            Kind::Sampler | Kind::SamplerBindingArray => {
                ("sampler", &mut self.samplers, policy.max_sampler_bindings)
            }
            Kind::UniformBuffer => (
                "uniform buffer",
                &mut self.uniform_buffers,
                policy.max_uniform_buffer_bindings,
            ),
            Kind::StorageBufferReadOnly | Kind::StorageBufferReadWrite => (
                "storage buffer",
                &mut self.storage_buffers,
                policy.max_storage_buffer_bindings,
            ),
        };
        *count = count.saturating_add(summary.array_len.unwrap_or(1));
        if *count > limit {
            return Err(MaterialAdmissionError::ResourceBudgetExceeded {
                resource,
                count: *count,
                limit,
            });
        }
        Ok(())
    }
}

fn reflect_payload_field(
    args: &[ShaderToken<'_>],
    attribute: ShaderToken<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialPayloadFieldReflection, MaterialAdmissionError> {
    let syntax = || {
        material_syntax(
            attribute,
            "@payload(name, offset_bytes, size_bytes) with whole payload words",
        )
    };
    let [name, first_comma, offset, second_comma, size] = trim_token_comma(args) else {
        return Err(syntax());
    };
    if !name.text.starts_with(shader_identifier_start)
        || first_comma.text != ","
        || second_comma.text != ","
    {
        return Err(syntax());
    }
    let offset_bytes = shader_u32(offset.text).ok_or_else(syntax)?;
    let size_bytes = shader_u32(size.text).ok_or_else(syntax)?;
    let word_bytes = PAYLOAD_WORD_BYTES as u32;
    if size_bytes == 0
        || !size_bytes.is_multiple_of(word_bytes)
        || !offset_bytes.is_multiple_of(word_bytes)
    {
        return Err(syntax());
    }
    check_payload_extent(
        (offset_bytes as usize).saturating_add(size_bytes as usize),
        policy,
    )?;
    Ok(MaterialPayloadFieldReflection {
        name: name.text.into(),
        offset_bytes,
        size_bytes,
    })
}

fn check_payload_extent(
    accessed_bytes: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<(), MaterialAdmissionError> {
    if accessed_bytes > policy.max_payload_bytes {
        return Err(MaterialAdmissionError::PayloadOutOfRange {
            accessed_bytes,
            limit: policy.max_payload_bytes,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingKind<'a> {
    Instance,
    InstanceArray,
    PayloadArray,
    Struct(&'a str),
    Other,
}

struct MaterialTypeEnv<'a, 'b> {
    aliases: &'b MaterialAliases<'a, 'b>,
    struct_names: BTreeSet<&'a str>,
    struct_fields: BTreeMap<&'a str, BTreeMap<&'a str, BindingKind<'a>>>,
    instance_returning_fns: BTreeSet<&'a str>,
    module_bindings: BTreeMap<&'a str, BindingKind<'a>>,
}

impl<'a, 'b> MaterialTypeEnv<'a, 'b> {
    fn collect(
        all_tokens: &[ShaderToken<'a>],
        items: &[ParsedMaterialItem<'a>],
        aliases: &'b MaterialAliases<'a, 'b>,
    ) -> Self {
        let mut struct_names = BTreeSet::new();
        for item in items {
            let tokens = &all_tokens[item.tokens.clone()];
            if tokens.first().is_some_and(|t| t.text == "struct")
                && let Some(name) = item.symbol
            {
                struct_names.insert(name);
            }
        }
        let mut struct_fields: BTreeMap<&'a str, BTreeMap<&'a str, BindingKind<'a>>> =
            BTreeMap::new();
        let mut instance_returning_fns = BTreeSet::from(["fret_material_instance"]);
        let mut module_bindings = BTreeMap::from([
            ("fret_instances", BindingKind::InstanceArray),
            ("fret_material_instances", BindingKind::InstanceArray),
        ]);
        for item in items {
            let tokens = &all_tokens[item.tokens.clone()];
            let Some(kind) = tokens.first().map(|t| t.text) else {
                continue;
            };
            match kind {
                "struct" => {
                    let Some(struct_name) = item.symbol else {
                        continue;
                    };
                    let Some(open) = tokens.iter().position(|t| t.text == "{") else {
                        continue;
                    };
                    let Some(close) = find_matching_delimiter(tokens, open, "{", "}") else {
                        continue;
                    };
                    let fields = struct_fields.entry(struct_name).or_default();
                    for member in split_top_level_commas(&tokens[open + 1..close]) {
                        let member = strip_leading_attributes(member);
                        if let Some(colon) = member.iter().position(|t| t.text == ":")
                            && colon == 1
                        {
                            let field_kind =
                                classify_type(&member[colon + 1..], aliases, &struct_names);
                            fields.insert(member[0].text, field_kind);
                        }
                    }
                }
                "fn" => {
                    let Some(fn_name) = item.symbol else {
                        continue;
                    };
                    let Some(body_start) = tokens.iter().position(|t| t.text == "{") else {
                        continue;
                    };
                    let header = &tokens[..body_start];
                    if let Some(arrow) = header
                        .windows(2)
                        .position(|pair| pair[0].text == "-" && pair[1].text == ">")
                    {
                        let ret_tokens = strip_leading_attributes(&header[arrow + 2..]);
                        if classify_type(ret_tokens, aliases, &struct_names)
                            == BindingKind::Instance
                        {
                            instance_returning_fns.insert(fn_name);
                        }
                    }
                }
                "var" | "const" | "override" => {
                    let Some(name) = item.symbol else {
                        continue;
                    };
                    let mut cur = 1;
                    if kind == "var"
                        && tokens.get(cur).is_some_and(|t| t.text == "<")
                        && let Some(close) = find_matching_delimiter(tokens, cur, "<", ">")
                    {
                        cur = close + 1;
                    }
                    // Skip the variable identifier.
                    cur += 1;
                    if tokens.get(cur).is_some_and(|t| t.text == ":") {
                        let end = find_type_end(tokens, cur + 1);
                        let binding = classify_type(&tokens[cur + 1..end], aliases, &struct_names);
                        module_bindings.insert(name, binding);
                    }
                }
                _ => {}
            }
        }
        Self {
            aliases,
            struct_names,
            struct_fields,
            instance_returning_fns,
            module_bindings,
        }
    }

    fn classify_type(&self, tokens: &[ShaderToken<'a>]) -> BindingKind<'a> {
        classify_type(tokens, self.aliases, &self.struct_names)
    }
}

fn resolve_alias<'a>(mut name: &'a str, aliases: &MaterialAliases<'a, '_>) -> &'a str {
    for _ in 0..aliases.len() {
        let Some(&next) = aliases.get(name) else {
            break;
        };
        name = next[0].text;
    }
    name
}

fn strip_leading_attributes<'a, 'b>(mut tokens: &'b [ShaderToken<'a>]) -> &'b [ShaderToken<'a>] {
    while let Some(first) = tokens.first() {
        if first.text != "@" {
            break;
        }
        let mut next = 2;
        if tokens.get(next).is_some_and(|t| t.text == "(")
            && let Some(close) = find_matching_delimiter(tokens, next, "(", ")")
        {
            next = close + 1;
        }
        if next > tokens.len() {
            break;
        }
        tokens = &tokens[next..];
    }
    tokens
}

fn find_matching_delimiter(
    tokens: &[ShaderToken<'_>],
    open_idx: usize,
    open: &str,
    close: &str,
) -> Option<usize> {
    let mut depth = 0_usize;
    for (idx, token) in tokens.iter().enumerate().skip(open_idx) {
        if token.text == open {
            depth += 1;
        } else if token.text == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn find_matching_delimiter_backward(
    tokens: &[ShaderToken<'_>],
    close_idx: usize,
    open: &str,
    close: &str,
) -> Option<usize> {
    let mut depth = 0_usize;
    for idx in (0..=close_idx).rev() {
        let text = tokens[idx].text;
        if text == close {
            depth += 1;
        } else if text == open {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn split_top_level_commas<'a, 'b>(tokens: &'b [ShaderToken<'a>]) -> Vec<&'b [ShaderToken<'a>]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut paren = 0_usize;
    let mut angle = 0_usize;
    let mut bracket = 0_usize;
    let mut brace = 0_usize;
    for (idx, token) in tokens.iter().enumerate() {
        match token.text {
            "(" => paren += 1,
            ")" => paren = paren.saturating_sub(1),
            "<" => angle += 1,
            ">" => angle = angle.saturating_sub(1),
            "[" => bracket += 1,
            "]" => bracket = bracket.saturating_sub(1),
            "{" => brace += 1,
            "}" => brace = brace.saturating_sub(1),
            "," if paren == 0 && angle == 0 && bracket == 0 && brace == 0 => {
                if start < idx {
                    parts.push(&tokens[start..idx]);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn find_type_end(tokens: &[ShaderToken<'_>], start: usize) -> usize {
    let mut angle = 0_usize;
    let mut paren = 0_usize;
    let mut bracket = 0_usize;
    for (idx, token) in tokens.iter().enumerate().skip(start) {
        match token.text {
            "<" => angle += 1,
            ">" => angle = angle.saturating_sub(1),
            "(" => paren += 1,
            ")" if paren == 0 && angle == 0 && bracket == 0 => return idx,
            ")" => paren = paren.saturating_sub(1),
            "[" => bracket += 1,
            "]" => bracket = bracket.saturating_sub(1),
            "=" | ";" | "," if angle == 0 && paren == 0 && bracket == 0 => return idx,
            _ => {}
        }
    }
    tokens.len()
}

fn find_expr_end(tokens: &[ShaderToken<'_>], start: usize) -> usize {
    let mut paren = 0_usize;
    let mut bracket = 0_usize;
    let mut brace = 0_usize;
    for (idx, token) in tokens.iter().enumerate().skip(start) {
        match token.text {
            "(" => paren += 1,
            ")" if paren == 0 && bracket == 0 && brace == 0 => return idx,
            ")" => paren = paren.saturating_sub(1),
            "[" => bracket += 1,
            "]" => bracket = bracket.saturating_sub(1),
            "{" => brace += 1,
            "}" if paren == 0 && bracket == 0 && brace == 0 => return idx,
            "}" => brace = brace.saturating_sub(1),
            ";" if paren == 0 && bracket == 0 && brace == 0 => return idx,
            _ => {}
        }
    }
    tokens.len()
}

fn classify_type<'a>(
    tokens: &[ShaderToken<'a>],
    aliases: &MaterialAliases<'a, '_>,
    struct_names: &BTreeSet<&'a str>,
) -> BindingKind<'a> {
    let tokens = strip_leading_attributes(tokens);
    let Some(head) = tokens.first() else {
        return BindingKind::Other;
    };
    let resolved = resolve_alias(head.text, aliases);
    if resolved == "FretMaterialInstance" {
        return BindingKind::Instance;
    }
    if resolved == "ptr"
        && tokens.get(1).is_some_and(|t| t.text == "<")
        && let Some(close) = find_matching_delimiter(tokens, 1, "<", ">")
    {
        let args = split_top_level_commas(&tokens[2..close]);
        if let Some(pointee) = args.get(1) {
            return classify_type(pointee, aliases, struct_names);
        }
    }
    if resolved == "array"
        && tokens.get(1).is_some_and(|t| t.text == "<")
        && let Some(close) = find_matching_delimiter(tokens, 1, "<", ">")
    {
        let args = split_top_level_commas(&tokens[2..close]);
        if let Some(elem) = args.first()
            && classify_type(elem, aliases, struct_names) == BindingKind::Instance
        {
            return BindingKind::InstanceArray;
        }
        return BindingKind::Other;
    }
    if struct_names.contains(resolved) {
        return BindingKind::Struct(resolved);
    }
    BindingKind::Other
}

fn lookup_binding<'a>(
    scopes: &[BTreeMap<&'a str, BindingKind<'a>>],
    name: &str,
) -> BindingKind<'a> {
    for scope in scopes.iter().rev() {
        if let Some(&kind) = scope.get(name) {
            return kind;
        }
    }
    BindingKind::Other
}

fn classify_expr<'a>(
    mut expr: &[ShaderToken<'a>],
    scopes: &[BTreeMap<&'a str, BindingKind<'a>>],
    env: &MaterialTypeEnv<'a, '_>,
) -> BindingKind<'a> {
    loop {
        if let [open, inside @ .., close] = expr
            && open.text == "("
            && close.text == ")"
            && find_matching_delimiter(expr, 0, "(", ")") == Some(expr.len() - 1)
        {
            expr = inside;
            continue;
        }
        if let [prefix, rest @ ..] = expr
            && matches!(prefix.text, "*" | "&")
        {
            expr = rest;
            continue;
        }
        break;
    }
    if expr.is_empty() {
        return BindingKind::Other;
    }
    if let [ident] = expr {
        return lookup_binding(scopes, ident.text);
    }
    let last = expr.len() - 1;
    if expr[last].text == "]"
        && let Some(open) = find_matching_delimiter_backward(expr, last, "[", "]")
        && open > 0
    {
        return match classify_expr(&expr[..open], scopes, env) {
            BindingKind::InstanceArray => BindingKind::Instance,
            _ => BindingKind::Other,
        };
    }
    if expr[last].text == ")"
        && let Some(open) = find_matching_delimiter_backward(expr, last, "(", ")")
        && open == 1
    {
        let callee = expr[0].text;
        if env.instance_returning_fns.contains(callee) {
            return BindingKind::Instance;
        }
        let resolved = resolve_alias(callee, env.aliases);
        if resolved == "FretMaterialInstance" {
            return BindingKind::Instance;
        }
        if env.struct_names.contains(resolved) {
            return BindingKind::Struct(resolved);
        }
        return BindingKind::Other;
    }
    if expr.len() >= 3 && expr[last - 1].text == "." {
        let field = expr[last].text;
        return match classify_expr(&expr[..last - 1], scopes, env) {
            BindingKind::Instance if field == "payload" => BindingKind::PayloadArray,
            BindingKind::Struct(struct_name) => env
                .struct_fields
                .get(struct_name)
                .and_then(|fields| fields.get(field))
                .copied()
                .unwrap_or(BindingKind::Other),
            _ => BindingKind::Other,
        };
    }
    BindingKind::Other
}

fn is_receiver_ident(text: &str) -> bool {
    text.starts_with(shader_identifier_start)
        && !matches!(
            text,
            "return"
                | "let"
                | "var"
                | "const"
                | "if"
                | "else"
                | "while"
                | "for"
                | "switch"
                | "case"
                | "default"
                | "break"
                | "continue"
                | "loop"
                | "discard"
        )
}

fn receiver_before_dot<'a, 'b>(
    tokens: &'b [ShaderToken<'a>],
    dot_idx: usize,
) -> &'b [ShaderToken<'a>] {
    let mut start = dot_idx;
    loop {
        if start == 0 {
            break;
        }
        let prev = tokens[start - 1].text;
        if matches!(prev, ")" | "]") {
            let open = if prev == ")" { "(" } else { "[" };
            let Some(matching) = find_matching_delimiter_backward(tokens, start - 1, open, prev)
            else {
                break;
            };
            start = matching;
            if start > 0 && is_receiver_ident(tokens[start - 1].text) {
                start -= 1;
                if start > 0 && tokens[start - 1].text == "." {
                    start -= 1;
                    continue;
                }
            }
            if start > 0 && matches!(tokens[start - 1].text, ")" | "]") {
                continue;
            }
            break;
        } else if is_receiver_ident(prev) {
            start -= 1;
            if start > 0 && tokens[start - 1].text == "." {
                start -= 1;
                continue;
            }
            break;
        } else {
            break;
        }
    }
    &tokens[start..dot_idx]
}

fn collect_function_callees<'a>(body_tokens: &[ShaderToken<'a>]) -> BTreeSet<&'a str> {
    let mut callees = BTreeSet::new();
    for (index, token) in body_tokens.iter().enumerate() {
        let prev = index.checked_sub(1).map(|i| body_tokens[i].text);
        let next = body_tokens.get(index + 1).map(|t| t.text);
        if next == Some("(")
            && token.text.starts_with(shader_identifier_start)
            && !matches!(
                token.text,
                "if" | "else" | "while" | "for" | "switch" | "return"
            )
            && !matches!(prev, Some("@" | "fn"))
        {
            callees.insert(token.text);
        }
    }
    callees
}

fn reaches_clip_coverage<'a>(
    fragment_callees: &BTreeSet<&'a str>,
    fn_callees: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> bool {
    if fragment_callees.contains("fret_clip_coverage") {
        return true;
    }
    let mut visited = BTreeSet::new();
    let mut stack: Vec<&'a str> = fragment_callees.iter().copied().collect();
    while let Some(callee) = stack.pop() {
        if !visited.insert(callee) {
            continue;
        }
        if let Some(nested) = fn_callees.get(callee) {
            if nested.contains("fret_clip_coverage") {
                return true;
            }
            for &next in nested {
                if fn_callees.contains_key(next) && !visited.contains(next) {
                    stack.push(next);
                }
            }
        }
    }
    false
}

fn check_bounded_loop(loop_tokens: &[ShaderToken<'_>]) -> Result<(), MaterialAdmissionError> {
    let Some(open) = loop_tokens.iter().position(|token| token.text == "{") else {
        return Ok(());
    };
    let Some(close) = find_matching_delimiter(loop_tokens, open, "{", "}") else {
        return Ok(());
    };
    let mut block_stack: Vec<bool> = Vec::new();
    let mut pending_break_target = false;
    for token in &loop_tokens[open + 1..close] {
        match token.text {
            "for" | "while" | "loop" | "switch" => pending_break_target = true,
            "{" => {
                block_stack.push(pending_break_target);
                pending_break_target = false;
            }
            "}" => {
                block_stack.pop();
                pending_break_target = false;
            }
            "return" | "discard" => return Ok(()),
            "break" if !block_stack.iter().any(|&captures| captures) => return Ok(()),
            _ => {}
        }
    }
    Err(MaterialAdmissionError::UnboundedLoop)
}

#[derive(Default)]
struct MaterialShaderUsage {
    complexity: usize,
    payload_words: u16,
}

struct ShaderDelimiter {
    start: usize,
    last_comma: Option<usize>,
}

impl MaterialShaderUsage {
    fn scan<'a>(
        &mut self,
        tokens: &[ShaderToken<'a>],
        env: &MaterialTypeEnv<'a, '_>,
        policy: &MaterialAdmissionPolicy,
        glyph: bool,
    ) -> Result<(), MaterialAdmissionError> {
        let mut scopes = vec![env.module_bindings.clone()];
        let body_start = if tokens.first().is_some_and(|t| t.text == "fn")
            && tokens.get(2).is_some_and(|t| t.text == "(")
        {
            let body = tokens.iter().position(|t| t.text == "{");
            let mut param_scope = BTreeMap::new();
            if let Some(param_end) = find_matching_delimiter(tokens, 2, "(", ")")
                && body.is_none_or(|b| param_end < b)
            {
                for param in split_top_level_commas(&tokens[3..param_end]) {
                    let param = strip_leading_attributes(param);
                    if let Some(colon) = param.iter().position(|t| t.text == ":")
                        && colon == 1
                    {
                        let kind = env.classify_type(&param[colon + 1..]);
                        param_scope.insert(param[0].text, kind);
                    }
                }
            }
            scopes.push(param_scope);
            body
        } else {
            None
        };
        let min_scopes = scopes.len();
        let mut pending_binding: Option<(usize, &'a str, BindingKind<'a>)> = None;
        let mut delimiters: Vec<ShaderDelimiter> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if let Some((commit_at, var_name, binding)) = pending_binding
                && index >= commit_at
            {
                if let Some(scope) = scopes.last_mut() {
                    scope.insert(var_name, binding);
                }
                pending_binding = None;
            }
            let prev = index.checked_sub(1).map(|i| tokens[i].text);
            let next = tokens.get(index + 1).map(|token| token.text);
            let in_body = body_start.is_some_and(|start| index > start);
            if in_body && token.text == "loop" {
                check_bounded_loop(&tokens[index..])?;
            }
            let is_call = in_body
                && token.text.starts_with(shader_identifier_start)
                && next == Some("(")
                && !matches!(
                    token.text,
                    "if" | "else" | "while" | "for" | "switch" | "return"
                )
                && !matches!(prev, Some("fn" | "@"));
            let is_expr_op = in_body
                && match token.text {
                    "+" => prev != Some("+"),
                    "-" => prev != Some("-") && next != Some(">"),
                    "*" | "/" | "%" | "^" | "!" | "~" => true,
                    "&" => prev != Some("&"),
                    "|" => prev != Some("|"),
                    "=" => prev == Some("="),
                    _ => false,
                };
            let delta = match token.text {
                "for" | "while" => 32,
                "loop" => 64,
                "if" | "else" | "switch" | "case" | "default" | "continuing" => 4,
                ";" => 1,
                _ if is_call || is_expr_op => 1,
                _ => 0,
            };
            self.complexity = self.complexity.saturating_add(delta);
            if self.complexity > policy.max_statement_complexity {
                return Err(MaterialAdmissionError::ComplexityBudgetExceeded {
                    score: self.complexity,
                    limit: policy.max_statement_complexity,
                });
            }
            if !policy.allow_atomics && is_shader_atomic(token.text) {
                return Err(MaterialAdmissionError::AtomicsDisallowed);
            }
            if in_body {
                match token.text {
                    "{" => scopes.push(BTreeMap::new()),
                    "}" if scopes.len() > min_scopes => {
                        scopes.pop();
                    }
                    "let" | "var" | "const" => {
                        let mut cur = index + 1;
                        if token.text == "var"
                            && tokens.get(cur).is_some_and(|t| t.text == "<")
                            && let Some(close) = find_matching_delimiter(tokens, cur, "<", ">")
                        {
                            cur = close + 1;
                        }
                        if let Some(name_tok) = tokens.get(cur)
                            && name_tok.text.starts_with(shader_identifier_start)
                        {
                            let var_name = name_tok.text;
                            cur += 1;
                            let mut binding = BindingKind::Other;
                            let mut commit_at = cur;
                            if tokens.get(cur).is_some_and(|t| t.text == ":") {
                                let type_end = find_type_end(tokens, cur + 1);
                                binding = env.classify_type(&tokens[cur + 1..type_end]);
                                cur = type_end;
                                commit_at = type_end;
                            }
                            if tokens.get(cur).is_some_and(|t| t.text == "=") {
                                let expr_end = find_expr_end(tokens, cur + 1);
                                let init_kind =
                                    classify_expr(&tokens[cur + 1..expr_end], &scopes, env);
                                if binding == BindingKind::Other {
                                    binding = init_kind;
                                }
                                commit_at = expr_end;
                            }
                            pending_binding = Some((commit_at, var_name, binding));
                        }
                    }
                    _ => {}
                }
            }
            match token.text {
                "(" | "[" => delimiters.push(ShaderDelimiter {
                    start: index,
                    last_comma: None,
                }),
                "," if next != Some(")") => {
                    if let Some(delimiter) = delimiters.last_mut() {
                        delimiter.last_comma = Some(index);
                    }
                }
                ")" | "]" => {
                    let Some(delimiter) = delimiters.pop() else {
                        continue;
                    };
                    let Some(ident_idx) = delimiter.start.checked_sub(1) else {
                        continue;
                    };
                    let preceding = tokens[ident_idx].text;
                    let slot = match (token.text, preceding, delimiter.last_comma) {
                        ("]", "payload", _)
                            if ident_idx >= 2 && tokens[ident_idx - 1].text == "." =>
                        {
                            let receiver = receiver_before_dot(tokens, ident_idx - 1);
                            if classify_expr(receiver, &scopes, env) != BindingKind::Instance {
                                continue;
                            }
                            &tokens[delimiter.start + 1..index]
                        }
                        ("]", ident, _)
                            if (ident_idx == 0 || tokens[ident_idx - 1].text != ".")
                                && lookup_binding(&scopes, ident) == BindingKind::PayloadArray =>
                        {
                            &tokens[delimiter.start + 1..index]
                        }
                        (")", "fret_glyph_payload_vec4", None) if glyph && in_body => {
                            trim_token_comma(&tokens[delimiter.start + 1..index])
                        }
                        (")", "fret_material_payload_vec4", Some(comma)) => {
                            trim_token_comma(&tokens[comma + 1..index])
                        }
                        _ => continue,
                    };
                    self.record_payload_access(slot, &tokens[index + 1..], policy)?;
                }
                "payload" if next != Some("[") && index >= 2 && tokens[index - 1].text == "." => {
                    let receiver = receiver_before_dot(tokens, index - 1);
                    if classify_expr(receiver, &scopes, env) == BindingKind::Instance {
                        // Taking the entire array can make every word available through an alias.
                        check_payload_extent(MAX_PAYLOAD_BYTES, policy)?;
                        self.payload_words = u16::MAX;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn record_payload_access(
        &mut self,
        slot: &[ShaderToken<'_>],
        suffix: &[ShaderToken<'_>],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(), MaterialAdmissionError> {
        let slot = payload_literal_index(slot);
        if let Some(slot) = slot
            && slot >= MAX_PAYLOAD_BYTES / PAYLOAD_SLOT_BYTES
        {
            let accessed_bytes = slot.saturating_add(1).saturating_mul(PAYLOAD_SLOT_BYTES);
            return Err(MaterialAdmissionError::PayloadOutOfRange {
                accessed_bytes,
                limit: policy.max_payload_bytes,
            });
        }
        let components = match suffix {
            [dot, swizzle, ..] if dot.text == "." => payload_swizzle(swizzle.text),
            [open, index, close, ..] if open.text == "[" && close.text == "]" => {
                shader_u32(index.text)
                    .filter(|&index| index < 4)
                    .map_or(0b1111, |index| 1 << index)
            }
            _ => 0b1111,
        };
        let words = slot.map_or(components * 0x1111, |slot| components << (slot * 4));
        let end_word = (u16::BITS - words.leading_zeros()) as usize;
        check_payload_extent(end_word * PAYLOAD_WORD_BYTES, policy)?;
        self.payload_words |= words;
        Ok(())
    }
}

fn payload_literal_index(mut tokens: &[ShaderToken<'_>]) -> Option<usize> {
    while let [open, inside @ .., close] = tokens {
        if open.text != "(" || close.text != ")" {
            break;
        }
        tokens = inside;
    }
    match tokens {
        [value] => shader_u32(value.text).map(|value| value as usize),
        [minus, value] if minus.text == "-" => {
            shader_u32(value.text).map(|value| if value == 0 { 0 } else { usize::MAX })
        }
        _ => None,
    }
}

fn payload_swizzle(text: &str) -> u16 {
    let mut components = 0;
    for component in text.bytes() {
        components |= match component {
            b'x' | b'r' => 1,
            b'y' | b'g' => 2,
            b'z' | b'b' => 4,
            b'w' | b'a' => 8,
            _ => return 0b1111,
        };
    }
    components
}

fn is_shader_atomic(token: &str) -> bool {
    matches!(
        token,
        "atomic"
            | "atomicLoad"
            | "atomicStore"
            | "atomicAdd"
            | "atomicSub"
            | "atomicMax"
            | "atomicMin"
            | "atomicAnd"
            | "atomicOr"
            | "atomicXor"
            | "atomicExchange"
            | "atomicCompareExchangeWeak"
            | "textureAtomicAdd"
            | "textureAtomicMin"
            | "textureAtomicMax"
            | "textureAtomicAnd"
            | "textureAtomicOr"
            | "textureAtomicXor"
    )
}

// FIPS 180-4 SHA-256 for fingerprints in the hostless renderer.
const SHA256_ROUND_CONSTANTS: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(bytes);
    digest.finish()
}

// Stream collection-sized font sources directly from borrowed memory.
pub(crate) struct Sha256 {
    hash: [u32; 8],
    tail: [u8; 64],
    len: u64,
}

impl Sha256 {
    pub(crate) fn new() -> Self {
        Self {
            tail: [0; 64],
            len: 0,
            hash: [
                0x6a09e667_u32,
                0xbb67ae85,
                0x3c6ef372,
                0xa54ff53a,
                0x510e527f,
                0x9b05688c,
                0x1f83d9ab,
                0x5be0cd19,
            ],
        }
    }

    pub(crate) fn update(&mut self, mut bytes: &[u8]) {
        let used = (self.len % 64) as usize;
        self.len = self.len.wrapping_add(bytes.len() as u64);
        if used != 0 {
            let count = (64 - used).min(bytes.len());
            self.tail[used..used + count].copy_from_slice(&bytes[..count]);
            if used + count < 64 {
                return;
            }
            sha256_compress(&mut self.hash, &self.tail);
            bytes = &bytes[count..];
        }
        let (blocks, tail) = bytes.as_chunks::<64>();
        for block in blocks {
            sha256_compress(&mut self.hash, block);
        }
        self.tail[..tail.len()].copy_from_slice(tail);
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        let mut hash = self.hash;
        let tail = &self.tail[..(self.len % 64) as usize];
        let mut last = [0; 64];
        last[..tail.len()].copy_from_slice(tail);
        last[tail.len()] = 0x80;
        if tail.len() >= 56 {
            sha256_compress(&mut hash, &last);
            last = [0; 64];
        }
        last[56..].copy_from_slice(&self.len.wrapping_mul(8).to_be_bytes());
        sha256_compress(&mut hash, &last);

        let mut digest = [0; 32];
        for (output, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(hash) {
            *output = word.to_be_bytes();
        }
        digest
    }
}

fn sha256_compress(hash: &mut [u32; 8], block: &[u8; 64]) {
    let mut words = [0_u32; 64];
    for (word, chunk) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*chunk);
    }
    for i in 16..64 {
        let x = words[i - 15];
        let y = words[i - 2];
        words[i] = words[i - 16]
            .wrapping_add(x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3))
            .wrapping_add(words[i - 7])
            .wrapping_add(y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10));
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *hash;
    for (constant, word) in SHA256_ROUND_CONSTANTS.into_iter().zip(words) {
        let t1 = h
            .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(constant)
            .wrapping_add(word);
        let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
            .wrapping_add((a & b) ^ (a & c) ^ (b & c));
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (state, word) in hash.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *state = state.wrapping_add(word);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod admission;

    const GLYPH_FUNCTION: &str = "fn fret_glyph_material(input: GlyphMaterialInput) -> vec4<f32> { return vec4<f32>(input.coverage); }";

    #[test]
    fn glyph_storage_arrays_retain_their_kind_and_explicit_permission() {
        let source = "alias Img = texture_storage_2d<rgba8unorm,write>;
            @group(2) @binding(0) var dst: binding_array<Img, 3>;
            fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {return input.color;}";
        let policy = MaterialAdmissionPolicy::native_with_resource_permissions(true, false, false);
        let reflected = admit_glyph_material_wgsl(source, &policy).unwrap();
        assert_eq!(
            reflected.bindings()[0].kind(),
            MaterialBindingKind::StorageTextureBindingArray
        );
        assert_eq!(reflected.bindings()[0].summary().array_len(), Some(3));
        assert!(admit_glyph_material_wgsl(source, &policy.with_max_texture_bindings(2)).is_err());
        for restricted in [
            policy.tighten(MaterialAdmissionPolicy::native()),
            MaterialAdmissionPolicy::native().tighten(policy),
        ] {
            assert_eq!(
                admit_glyph_material_wgsl(source, &restricted),
                Err(MaterialAdmissionError::StorageTexturesDisallowed)
            );
        }
        assert!(matches!(
            admit_glyph_material_wgsl(&format!("struct FretVertex {{ a: f32 }} {source}"), &policy),
            Err(MaterialAdmissionError::ReservedGlyphIdentifier(_))
        ));
    }

    #[test]
    fn glyph_bindings_start_after_the_atlas_and_obey_layout_limits() {
        for group in 0..=4 {
            let binding = format!("@group({group}u) @binding(0) var tex: texture_2d<f32>;");
            let source = format!("{binding} {GLYPH_FUNCTION}");
            let module = format!("import fret::prelude::{{GlyphMaterialInput}}; {source}");
            for limit in 0..=3 {
                let policy = MaterialAdmissionPolicy::default().with_max_extra_bind_groups(limit);
                let wgsl = admit_glyph_material_wgsl(&source, &policy);
                let wesl = admit_glyph_material_wesl(
                    &[ShaderModuleSource::new("app::glyph", &module)],
                    "app::glyph",
                    ShaderFeatureFlags::default(),
                    &policy,
                );
                if (2..=3).contains(&group) && group - 1 <= limit {
                    let (code, reflected) = wesl.unwrap();
                    assert_eq!(code.matches("struct GlyphMaterialInput").count(), 1);
                    assert!(!code.contains("FretMaterialInstance"));
                    for reflection in [wgsl.unwrap(), reflected] {
                        assert_eq!(reflection.bindings()[0].group(), group);
                        assert_eq!(reflection.extra_bind_group_count(), group - 1);
                        assert_eq!(reflection.texture_binding_count(), 1);
                        assert_eq!(reflection.fragment_entry(), "fret_glyph_material");
                        assert_eq!(reflection.vertex_entry(), "");
                    }
                } else {
                    assert!(
                        wgsl.is_err() && wesl.is_err(),
                        "group={group} limit={limit}"
                    );
                }
            }
        }
        let source = format!(
            "enable f16; @group(2) @binding(0) var a: sampler; @group(3) @binding(0) var b: texture_2d<f32>; {GLYPH_FUNCTION}"
        );
        assert!(matches!(
            admit_glyph_material_wgsl(&source, &MaterialAdmissionPolicy::portable()),
            Err(MaterialAdmissionError::ExtensionDisallowed(_))
        ));
        let (code, reflection) =
            custom_glyph_material_wgsl_source(&source, &MaterialAdmissionPolicy::native()).unwrap();
        assert!(code.starts_with("enable f16;"));
        assert_eq!(reflection.extra_bind_group_count(), 2);
        assert_eq!(reflection.bindings().len(), 2);
        assert!(
            admit_glyph_material_wgsl(
                &source,
                &MaterialAdmissionPolicy::native().with_max_texture_bindings(0)
            )
            .is_err()
        );
    }

    #[test]
    fn glyph_admission_requires_one_managed_function_with_the_exact_signature() {
        let policy = MaterialAdmissionPolicy::default();
        for bad in [
            format!("// {GLYPH_FUNCTION}"),
            format!("@fragment {GLYPH_FUNCTION}"),
            format!("{GLYPH_FUNCTION} {GLYPH_FUNCTION}"),
            format!("struct GlyphMaterialInput {{ x:f32 }} {GLYPH_FUNCTION}"),
            GLYPH_FUNCTION.replace("GlyphMaterialInput", "FretVertex"),
            GLYPH_FUNCTION.replace("input: GlyphMaterialInput", ""),
            GLYPH_FUNCTION.replace(
                "input: GlyphMaterialInput",
                "input: GlyphMaterialInput, other: f32",
            ),
            GLYPH_FUNCTION.replace("vec4<f32>", "vec4<u32>"),
            GLYPH_FUNCTION.replace("vec4<f32>", "vec3<f32>"),
            GLYPH_FUNCTION.replace("fret_glyph_material", "other"),
        ] {
            assert!(admit_glyph_material_wgsl(&bad, &policy).is_err(), "{bad}");
            assert!(
                admit_glyph_material_wesl(
                    &[ShaderModuleSource::new("app::bad", &bad)],
                    "app::bad",
                    ShaderFeatureFlags::default(),
                    &policy
                )
                .is_err(),
                "{bad}"
            );
        }
    }

    const ENTRY_POINTS: &str = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    return vec4f(fret_clip_coverage(input, fret_instances[input.instance].clip));
}
";

    fn admit(source: &str) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
        admit_material_wgsl(
            source,
            "vs_main",
            "fs_main",
            &MaterialAdmissionPolicy::default(),
        )
    }

    #[test]
    fn wgsl_reflects_groups_payload_words_and_a_stable_digest() {
        let source = format!(
            r"
// @group(0) @binding(0) var reserved: sampler;
/* ignored /* @group(4) */ and atomic<u32> */
diagnostic(off, derivative_uniformity);
alias Sampled = texture_2d<f32>;
@binding(5u) @group(0x3) var tex: Sampled;
@group(1) @binding(2) var samp: sampler_comparison;
@payload(tint, 16, 16)
fn tint(material: FretMaterialInstance) -> vec4f {{
    let first = fret_material_payload_vec4(material, 0u,).g;
    let last = material.payload[(3)][2];
    return vec4f(first + f32(last));
}}
{ENTRY_POINTS}"
        );
        let (wgsl, reflected) = custom_material_wgsl_source(
            &source,
            "vs_main",
            "fs_main",
            &MaterialAdmissionPolicy::default(),
        )
        .unwrap();
        assert_eq!(reflected, admit(&source).unwrap());
        assert_eq!(
            reflected.digest(),
            admit(&source.replace('\n', "\r\n")).unwrap().digest()
        );
        assert_eq!(reflected.source_bytes(), source.len());
        assert_eq!(
            (reflected.vertex_entry(), reflected.fragment_entry()),
            ("vs_main", "fs_main")
        );
        assert_eq!(reflected.extra_bind_group_count(), 3);
        assert_eq!(
            (
                reflected.texture_binding_count(),
                reflected.sampler_binding_count()
            ),
            (1, 1)
        );
        assert!(reflected.uses_fret_clip_coverage());
        let [sampler, texture] = reflected.bindings() else {
            panic!("expected two bindings");
        };
        assert_eq!(
            (
                sampler.group(),
                sampler.binding(),
                sampler.kind(),
                sampler.name()
            ),
            (1, 2, MaterialBindingKind::Sampler, "samp")
        );
        assert_eq!(
            (
                texture.group(),
                texture.binding(),
                texture.kind(),
                texture.name()
            ),
            (3, 5, MaterialBindingKind::Texture, "tex")
        );
        let [tint] = reflected.payload_fields() else {
            panic!("expected tint annotation");
        };
        assert_eq!(
            (
                tint.name(),
                tint.slot_index(),
                tint.offset_bytes(),
                tint.size_bytes()
            ),
            ("tint", 1, 16, 16)
        );
        assert_eq!(
            reflected.payload_words_referenced(),
            (1 << 1) | (0b1111 << 4) | (1 << 14)
        );
        assert!(!wgsl.contains("@payload"));
        assert!(
            wgsl.find("diagnostic(off, derivative_uniformity);")
                .unwrap()
                < wgsl.find("struct FretGlobals").unwrap()
        );
        assert_eq!(wgsl.matches("var<uniform> fret_globals").count(), 1);
    }

    #[test]
    fn wesl_admission_links_dependencies_and_budgets_the_authored_modules() {
        let root = format!(
            "import fret::prelude;\nimport hud::color::{{gain}};\n{ENTRY_POINTS}\nfn tone() -> f32 {{ return gain(); }}"
        );
        let color = "import fret::prelude;\n@group(1) @binding(0) var<uniform> intensity: f32;\nfn gain() -> f32 { return intensity; }\n@if(experimental) fn unselected() { let x = atomicLoad(); }";
        let modules = [
            ShaderModuleSource::new("hud::main", &root),
            ShaderModuleSource::new("hud::color", color),
        ];
        let policy = MaterialAdmissionPolicy::default();
        let admit = |modules: &[ShaderModuleSource<'_>], policy: &MaterialAdmissionPolicy| {
            admit_material_wesl(
                modules,
                "hud::main",
                ShaderFeatureFlags::default(),
                "vs_main",
                "fs_main",
                policy,
            )
        };
        let (wgsl, reflection) = admit(&modules, &policy).unwrap();
        assert_eq!(wgsl.matches("var<uniform> fret_globals").count(), 1);
        assert!(wgsl.contains("return intensity;"));
        assert!(!wgsl.contains("unselected"));
        assert_eq!(
            reflection.bindings()[0].kind(),
            MaterialBindingKind::UniformBuffer
        );
        assert_eq!(reflection.source_bytes(), root.len() + color.len());
        let root_crlf = root.replace('\n', "\r\n");
        let color_crlf = color.replace('\n', "\r\n");
        let crlf = [
            ShaderModuleSource::new("hud::color", &color_crlf),
            ShaderModuleSource::new("hud::main", &root_crlf),
        ];
        assert_eq!(
            reflection.digest(),
            admit(&crlf, &policy).unwrap().1.digest()
        );
        assert_eq!(
            admit(&modules, &policy.with_max_module_count(1)),
            Err(MaterialAdmissionError::TooManyModules { count: 2, limit: 1 })
        );
        assert_eq!(
            admit(&modules, &policy.with_max_source_bytes(root.len())),
            Err(MaterialAdmissionError::SourceTooLarge {
                bytes: root.len() + color.len(),
                limit: root.len()
            })
        );
        assert!(matches!(
            admit(&modules[..1], &policy),
            Err(MaterialAdmissionError::ComposeFailed(
                ShaderComposeError::MissingModule { .. }
            ))
        ));
        let rogue = ShaderModuleSource::new(
            "hud::color",
            "@group(0) @binding(3) var<uniform> intensity: f32; fn gain() -> f32 { return intensity; }",
        );
        assert_eq!(
            admit(&[modules[0], rogue], &policy),
            Err(MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 3 })
        );
    }

    #[test]
    fn every_policy_limit_and_permission_is_monotonic() {
        let policy = MaterialAdmissionPolicy::default();
        macro_rules! limit {
            ($get:ident, $set:ident, $default:expr) => {{
                assert_eq!(policy.$get(), $default);
                assert_eq!(policy.$set(1_000_000), policy);
                let tight = policy.$set(1);
                assert_eq!(tight.$get(), 1);
                assert_eq!(tight.$set(2), tight);
                assert_eq!(tight.$set(0).$get(), 0);
                assert_eq!(policy.tighten(tight), tight);
                assert_eq!(tight.tighten(policy), tight);
            }};
        }
        limit!(max_source_bytes, with_max_source_bytes, 65_536);
        limit!(max_module_count, with_max_module_count, 16);
        limit!(max_extra_bind_groups, with_max_extra_bind_groups, 3);
        limit!(max_bindings_per_group, with_max_bindings_per_group, 8);
        limit!(max_texture_bindings, with_max_texture_bindings, 4);
        limit!(max_sampler_bindings, with_max_sampler_bindings, 4);
        limit!(
            max_storage_buffer_bindings,
            with_max_storage_buffer_bindings,
            2
        );
        limit!(
            max_uniform_buffer_bindings,
            with_max_uniform_buffer_bindings,
            4
        );
        limit!(max_payload_bytes, with_max_payload_bytes, 64);
        limit!(
            max_statement_complexity,
            with_max_statement_complexity,
            2_048
        );
        let enabled = MaterialAdmissionPolicy::with_resource_permissions(true, true, true);
        assert_eq!(enabled.tighten(policy), policy);
        assert_eq!(policy.tighten(enabled), policy);
        let first = MaterialAdmissionPolicy::with_resource_permissions(true, false, true)
            .with_max_payload_bytes(16);
        let second = MaterialAdmissionPolicy::with_resource_permissions(false, true, true)
            .with_max_texture_bindings(1);
        let intersected = first.tighten(second);
        assert_eq!(intersected, second.tighten(first));
        assert_eq!(intersected, intersected.tighten(intersected));
        assert!(
            !intersected.allow_storage_textures()
                && !intersected.allow_read_write_storage()
                && intersected.allow_atomics()
        );
        assert_eq!(
            (
                intersected.max_payload_bytes(),
                intersected.max_texture_bindings()
            ),
            (16, 1)
        );
    }

    #[test]
    fn rejects_missing_or_spoofed_entry_points() {
        let fragment = "@fragment fn fs_main() -> @location(0) vec4f { return vec4f(0.0); }";
        for prefix in [
            "// @vertex fn vs_main() {}\n",
            "/* @vertex fn vs_main() {} /* inner */ */",
            r#"fn quoted() { let x = "\" @vertex fn vs_main() {}"; }"#,
            "@fragment fn vs_main() {}",
        ] {
            assert_eq!(
                admit(&format!("{prefix}{fragment}")),
                Err(MaterialAdmissionError::MissingEntryPoint {
                    stage: "vertex",
                    expected: "vs_main".into()
                })
            );
        }
        assert_eq!(
            admit(&ENTRY_POINTS.replace("fs_main", "not_the_fragment")),
            Err(MaterialAdmissionError::MissingEntryPoint {
                stage: "fragment",
                expected: "fs_main".into()
            })
        );
    }

    #[test]
    fn rejects_reserved_groups_duplicates_and_unpermitted_resources() {
        for (declarations, expected) in [
            (
                "// line comment\r@binding(2) @group(0x0u) var<uniform> own_clip: vec4f;",
                MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 2 },
            ),
            (
                "// line comment\u{2028}@group(0) @binding(9) var<uniform> own: f32;",
                MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 9 },
            ),
            (
                "@group(4u) @binding(0) var tex: texture_2d<f32>;",
                MaterialAdmissionError::BindGroupOutOfRange {
                    group: 4,
                    max_group: 3,
                },
            ),
            (
                "@group(1) @binding(2) var a: sampler; @binding(0x2) @group(1) var b: sampler;",
                MaterialAdmissionError::DuplicateBinding {
                    group: 1,
                    binding: 2,
                },
            ),
            (
                "alias Image = texture_storage_2d<rgba8unorm, write>; @group(1) @binding(0) var tex: Image;",
                MaterialAdmissionError::StorageTexturesDisallowed,
            ),
            (
                "@group(1) @binding(0) var<storage, read_write> data: array<u32>;",
                MaterialAdmissionError::ReadWriteStorageDisallowed,
            ),
            (
                "var<workgroup> state: atomic<u32>;",
                MaterialAdmissionError::AtomicsDisallowed,
            ),
            (
                "fn update() { atomicAdd(&state, 1u); }",
                MaterialAdmissionError::AtomicsDisallowed,
            ),
        ] {
            assert_eq!(
                admit(&format!("{declarations}\n{ENTRY_POINTS}")),
                Err(expected)
            );
        }
        assert!(matches!(
            admit(&format!(
                "const GROUP: u32 = 0u; @group(GROUP) @binding(0) var tex: sampler; {ENTRY_POINTS}"
            )),
            Err(MaterialAdmissionError::ComposeFailed(
                ShaderComposeError::Syntax { .. }
            ))
        ));
        assert!(matches!(
            admit(&format!(
                "@group(1) @binding(0) var<uniform> values: binding_array<vec4f, 8>; {ENTRY_POINTS}"
            )),
            Err(MaterialAdmissionError::BindingArraysDisallowed)
        ));

        let source = format!(
            "
            @group(1) @binding(0) var storage_image: texture_storage_2d<rgba8unorm, write>;
            @group(2) @binding(0) var<storage, read_write> counters: array<atomic<u32>>;
            {ENTRY_POINTS}"
        );
        let policy = MaterialAdmissionPolicy::with_resource_permissions(true, true, true);
        let reflection = admit_material_wgsl(&source, "vs_main", "fs_main", &policy).unwrap();
        assert_eq!(
            reflection.bindings()[0].kind(),
            MaterialBindingKind::StorageTexture
        );
        assert_eq!(
            reflection.bindings()[1].kind(),
            MaterialBindingKind::StorageBufferReadWrite
        );
    }

    #[test]
    fn enforces_source_binding_and_complexity_budgets() {
        let policy = MaterialAdmissionPolicy::default();
        let admit = |source: &str, policy: MaterialAdmissionPolicy| {
            admit_material_wgsl(source, "vs_main", "fs_main", &policy)
        };
        assert_eq!(
            admit(ENTRY_POINTS, policy.with_max_source_bytes(1)),
            Err(MaterialAdmissionError::SourceTooLarge {
                bytes: ENTRY_POINTS.len(),
                limit: 1
            })
        );
        assert_eq!(
            admit(ENTRY_POINTS, policy.with_max_module_count(0)),
            Err(MaterialAdmissionError::TooManyModules { count: 1, limit: 0 })
        );
        let loops =
            format!("fn loops() {{ for (var i = 0; i < 2; i++) {{ continue; }} }} {ENTRY_POINTS}");
        assert_eq!(
            admit(&loops, policy.with_max_statement_complexity(31)),
            Err(MaterialAdmissionError::ComplexityBudgetExceeded {
                score: 32,
                limit: 31
            })
        );
        let grouped = format!(
            "@group(1) @binding(0) var a: sampler; @group(1) @binding(1) var b: sampler; {ENTRY_POINTS}"
        );
        assert_eq!(
            admit(&grouped, policy.with_max_bindings_per_group(1)),
            Err(MaterialAdmissionError::TooManyBindingsInGroup {
                group: 1,
                count: 2,
                limit: 1
            })
        );
        for (declaration, resource, limited) in [
            (
                "var tex: texture_2d<f32>;",
                "texture",
                policy.with_max_texture_bindings(0),
            ),
            (
                "var samp: sampler;",
                "sampler",
                policy.with_max_sampler_bindings(0),
            ),
            (
                "var<uniform> gain: f32;",
                "uniform buffer",
                policy.with_max_uniform_buffer_bindings(0),
            ),
            (
                "var<storage, read> samples: array<u32>;",
                "storage buffer",
                policy.with_max_storage_buffer_bindings(0),
            ),
        ] {
            let source = format!("@group(1) @binding(0) {declaration} {ENTRY_POINTS}");
            assert_eq!(
                admit(&source, limited),
                Err(MaterialAdmissionError::ResourceBudgetExceeded {
                    resource,
                    count: 1,
                    limit: 0
                })
            );
        }
    }

    #[test]
    fn payload_indices_and_dynamic_reads_obey_the_byte_ceiling() {
        for read in [
            "material.payload[4]",
            "material.payload[0x4u].x",
            "fret_material_payload_vec4(material, (4u)).r",
        ] {
            let source = format!(
                "fn read(material: FretMaterialInstance) {{ let x = {read}; }} {ENTRY_POINTS}"
            );
            assert_eq!(
                admit(&source),
                Err(MaterialAdmissionError::PayloadOutOfRange {
                    accessed_bytes: 80,
                    limit: 64
                })
            );
        }
        let dynamic = format!(
            "fn read(item: FretMaterialInstance, i: u32) -> u32 {{ return item.payload[i].x; }} {ENTRY_POINTS}"
        );
        assert_eq!(admit(&dynamic).unwrap().payload_words_referenced(), 0x1111);
        let limited = MaterialAdmissionPolicy::default().with_max_payload_bytes(51);
        assert_eq!(
            admit_material_wgsl(&dynamic, "vs_main", "fs_main", &limited),
            Err(MaterialAdmissionError::PayloadOutOfRange {
                accessed_bytes: 52,
                limit: 51
            })
        );
        assert_eq!(
            admit(&format!("@payload(over, 60, 8) {ENTRY_POINTS}")),
            Err(MaterialAdmissionError::PayloadOutOfRange {
                accessed_bytes: 68,
                limit: 64
            })
        );
    }

    #[test]
    fn clip_coverage_requires_fragment_entry_reachability() {
        let unused_helper = r"
            fn dead_clip(input: FretVertex) -> f32 {
                return fret_clip_coverage(input, fret_instances[input.instance].clip);
            }
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
                return fret_quad_vertex(v, i, 0.0);
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
                return vec4f(1.0);
            }
        ";
        assert!(!admit(unused_helper).unwrap().uses_fret_clip_coverage());

        let vertex_only = r"
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
                let out = fret_quad_vertex(v, i, 0.0);
                let cov = fret_clip_coverage(out, 0u);
                return out;
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
                return vec4f(1.0);
            }
        ";
        assert!(!admit(vertex_only).unwrap().uses_fret_clip_coverage());

        let transitive_helper = r"
            fn inner_clip(input: FretVertex, clip: u32) -> f32 {
                return fret_clip_coverage(input, clip);
            }
            fn outer_clip(input: FretVertex) -> f32 {
                return inner_clip(input, fret_instances[input.instance].clip);
            }
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
                return fret_quad_vertex(v, i, 0.0);
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
                return vec4f(outer_clip(input));
            }
        ";
        assert!(admit(transitive_helper).unwrap().uses_fret_clip_coverage());
    }

    #[test]
    fn payload_inspection_scopes_to_material_instances_and_ignores_local_arrays() {
        let local_array = format!(
            r"
            struct LocalPacket {{
                payload: array<f32, 8>,
            }}
            fn sample_local(pkt: LocalPacket) -> f32 {{
                var payload: array<f32, 8>;
                let copy = pkt.payload;
                return payload[4] + pkt.payload[6] + copy[7];
            }}
            {ENTRY_POINTS}"
        );
        let reflected = admit(&local_array).unwrap();
        assert_eq!(reflected.payload_words_referenced(), 0);

        for bad in [
            "let inst = fret_instances[input.instance]; let x = inst.payload[4];",
            "let x = fret_instances[input.instance].payload[4];",
            "let x = fret_material_instances[input.instance].payload[4];",
            "let x = fret_material_instance(input.instance).payload[4];",
            "let inst = fret_instances[input.instance]; let alias = inst; let x = alias.payload[4];",
            "let inst = fret_instances[input.instance]; let p = inst.payload; let x = p[4];",
        ] {
            let source = format!(
                r"
                @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{
                    return fret_quad_vertex(v, i, 0.0);
                }}
                @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{
                    {bad}
                    return vec4f(f32(x.x));
                }}"
            );
            assert_eq!(
                admit(&source),
                Err(MaterialAdmissionError::PayloadOutOfRange {
                    accessed_bytes: 80,
                    limit: 64
                }),
                "{bad}"
            );
        }
    }

    #[test]
    fn complexity_scores_expressions_and_rejects_unbounded_loops() {
        for bad_loop in [
            "fn spin() { var x = 0.0; loop { x = x + 1.0; } }",
            "fn nested_for() { loop { for (var i = 0; i < 4; i++) { break; } } }",
            "fn nested_switch(v: u32) { loop { switch v { case 0u: { break; } default: {} } } }",
        ] {
            assert_eq!(
                admit(&format!("{bad_loop}\n{ENTRY_POINTS}")),
                Err(MaterialAdmissionError::UnboundedLoop),
                "{bad_loop}"
            );
        }

        let bounded_loop = format!(
            "fn bounded() -> f32 {{ var i = 0u; loop {{ i = i + 1u; if i >= 4u {{ break; }} }} return f32(i); }}\n{ENTRY_POINTS}"
        );
        let reflected = admit(&bounded_loop).unwrap();
        assert!(reflected.statement_complexity() >= 64);

        let continuing_loop = format!(
            "fn bounded_cont() -> f32 {{ var i = 0u; loop {{ continuing {{ i = i + 1u; break if i >= 4u; }} }} return f32(i); }}\n{ENTRY_POINTS}"
        );
        assert!(admit(&continuing_loop).is_ok());

        let expr_chain = "x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x";
        let heavy_single_stmt =
            format!("fn heavy(x: f32) -> f32 {{ return {expr_chain}; }}\n{ENTRY_POINTS}");
        let policy = MaterialAdmissionPolicy::default().with_max_statement_complexity(32);
        assert!(matches!(
            admit_material_wgsl(&heavy_single_stmt, "vs_main", "fs_main", &policy),
            Err(MaterialAdmissionError::ComplexityBudgetExceeded { score, limit: 32 }) if score > 32
        ));
    }

    #[test]
    fn streaming_sha256_matches_known_answers_across_block_boundaries() {
        let million = vec![b'a'; 1_000_000];
        for (input, expected) in [
            (
                &b""[..],
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                &[b'a'; 64],
                "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
            ),
            (
                million.as_slice(),
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            for chunk_size in [1, 7, 55, 63, 64, 65, 131, input.len().max(1)] {
                let mut stream = Sha256::new();
                for chunk in input.chunks(chunk_size) {
                    stream.update(chunk);
                    stream.update(&[]);
                }
                assert_eq!(
                    MaterialShaderDigest(stream.finish()).to_hex(),
                    expected,
                    "length {}, chunk {chunk_size}",
                    input.len()
                );
            }
        }
    }

    #[test]
    fn shader_sha256_matches_reference_vectors_and_binds_digest_inputs() {
        assert_eq!(
            MaterialShaderDigest(sha256(b"abc")).to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let input: [u8; 56] = std::array::from_fn(|i| i as u8);
        assert_eq!(
            MaterialShaderDigest(sha256(&input)).to_string(),
            "da2ae4d6b36748f2a318f23e7ab1dfdf45acdc9d049bd80e59de82a60895f562"
        );
        let digest = MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_main", "fs_main", 0);
        assert_ne!(
            digest,
            MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_other", "fs_main", 0)
        );
        assert_ne!(
            digest,
            MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_main", "fs_other", 0)
        );
        assert_ne!(
            digest,
            MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_main", "fs_main", 1)
        );
    }

    fn compose(modules: &[ShaderModuleSource<'_>]) -> Result<String, ShaderComposeError> {
        ShaderComposer::new(modules).compose("hud::main", ShaderFeatureFlags::default())
    }

    #[test]
    fn includes_private_dependencies_once_across_named_imports_and_guards() {
        let source = [
            ShaderModuleSource::new(
                "hud::main",
                r"
                /* ignore /* a nested comment */ import hud::missing; */
                import hud::left::{left};
                import hud::right::{right};
                @if(!unknown) { @if(unknown) import hud::missing::{none}; }
                fn entry() -> f32 { return left() + right(); }
            ",
            ),
            ShaderModuleSource::new(
                "hud::left",
                r"
                import fret::prelude;
                import hud::shared::{shared};
                fn left() -> f32 { return shared(); }
            ",
            ),
            ShaderModuleSource::new(
                "hud::right",
                r"
                import fret::prelude;
                import hud::shared::{shared};
                fn right() -> f32 { return shared(); }
            ",
            ),
            ShaderModuleSource::new(
                "hud::shared",
                r"
                const SHARED_GAIN: f32 = 0.6;
                fn shared() -> f32 { return SHARED_GAIN; }
                fn unused() -> f32 { return 0.0; }
            ",
            ),
        ];
        let output = compose(&source).unwrap();
        assert_eq!(output.matches("@group(0) @binding(1)").count(), 1);
        assert_eq!(output.matches("fn shared(").count(), 1);
        assert_eq!(output.matches("const SHARED_GAIN").count(), 1);
        assert!(!output.contains("fn unused("));
        assert!(!output.contains("hud::missing"));
        assert_eq!(
            output,
            compose(&source.into_iter().rev().collect::<Vec<_>>()).unwrap()
        );
    }

    #[test]
    fn reports_missing_modules_symbols_cycles_and_abi_collisions() {
        let main = ShaderModuleSource::new("hud::main", "import hud::dep::{gain};");
        assert_eq!(
            compose(&[main]),
            Err(ShaderComposeError::MissingModule {
                module: "hud::dep".into()
            })
        );
        let empty = ShaderModuleSource::new("hud::dep", "fn other() {}");
        assert_eq!(
            compose(&[main, empty]),
            Err(ShaderComposeError::MissingSymbol {
                module: "hud::dep".into(),
                symbol: "gain".into()
            })
        );
        let cyclic = ShaderModuleSource::new("hud::dep", "import hud::main::{entry}; fn gain() {}");
        assert_eq!(
            compose(&[main, cyclic]),
            Err(ShaderComposeError::ImportCycle {
                chain: ["hud::main", "hud::dep", "hud::main"]
                    .map(str::to_owned)
                    .to_vec()
            })
        );
        let colliding = ShaderModuleSource::new(
            "hud::main",
            "import fret::prelude; fn fret_quad_vertex() {}",
        );
        assert_eq!(
            compose(&[colliding]),
            Err(ShaderComposeError::DuplicateSymbol {
                symbol: "fret_quad_vertex".into(),
                first: "fret::prelude".into(),
                second: "hud::main".into()
            })
        );
    }
}
