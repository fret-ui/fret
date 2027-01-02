//! Shared private ABI for the shaders that read the packed primitive stream.

pub(super) const PRIMITIVE_SHADER_PRELUDE: &str = r"
@group(0) @binding(1) var<storage, read> fret_instances: array<vec4<u32>>;
const FRET_WORLD_RASTER_FILTER: u32 = 4u;
override FRET_DISCARD_TRANSPARENT: bool = false;

fn fret_discard_transparent(alpha: f32) {
    if FRET_DISCARD_TRANSPARENT && alpha <= 0.0 { discard; }
}

fn fret_float_word(word: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(fret_instances[word]);
}

fn fret_primitive_vertex(vertex: u32, first_word: u32) -> FretVertex {
    return fret_vertex_from_bounds(vertex, first_word, fret_float_word(first_word), vec2<f32>(0.0));
}

fn fret_aux_record(handle: u32) -> u32 {
    return fret_globals.primitive_aux_start + handle - 1u;
}
";

pub(super) const LINEAR_GRADIENT: &str = r"
fn fret_oklab_to_linear(lab: vec3<f32>) -> vec3<f32> {
    let root = vec3<f32>(
        dot(lab, vec3<f32>(1.0, 0.3963377774, 0.2158037573)),
        dot(lab, vec3<f32>(1.0, -0.1055613458, -0.0638541728)),
        dot(lab, vec3<f32>(1.0, -0.0894841775, -1.2914855480)),
    );
    let lms = root * root * root;
    return vec3<f32>(
        dot(lms, vec3<f32>(4.0767416621, -3.3077115913, 0.2309699292)),
        dot(lms, vec3<f32>(-1.2684380046, 2.6097574011, -0.3413193965)),
        dot(lms, vec3<f32>(-0.0041960863, -0.7034186147, 1.7076147010)),
    );
}

fn fret_linear_position(params: vec4<f32>, p: vec2<f32>, size: vec2<f32>) -> f32 {
    let span = max(dot(abs(params.xy), size), 0.00001);
    return 0.5 + dot(p, params.xy) / span;
}

fn fret_gradient_offset(base: u32, index: u32) -> f32 {
    return fret_float_word(base + index / 4u)[index % 4u];
}

fn fret_inline_to_linear(color: vec4<f32>, space: u32) -> vec4<f32> {
    if space == 0u || color.a <= 0.0 { return color; }
    let straight = color.rgb / color.a;
    if space == 1u {
        return vec4<f32>(fret_srgb_to_linear(straight) * color.a, color.a);
    }
    return vec4<f32>(max(fret_oklab_to_linear(straight), vec3<f32>(0.0)) * color.a, color.a);
}

fn fret_inline_color_basic(base: u32, count: u32, space: u32, amount: f32) -> vec4<f32> {
    let colors = base + 1u;
    let offsets = colors + count;
    var color = fret_float_word(colors);
    var left = fret_gradient_offset(offsets, 0u);
    if amount >= left {
        for (var index = 1u; index < count; index += 1u) {
            let right = fret_gradient_offset(offsets, index);
            let next = fret_float_word(colors + index);
            if amount < right {
                let weight = (amount - left) / (right - left);
                color = mix(color, next, weight);
                break;
            }
            color = next;
            left = right;
        }
    }
    return fret_inline_to_linear(color, space);
}
";

pub(super) const GRADIENT: &str = r"
fn fret_gradient_position(params: vec4<f32>, kind: u32, p: vec2<f32>, size: vec2<f32>) -> f32 {
    if kind == 1u {
        return fret_linear_position(params, p, size);
    }
    let delta = p / size + 0.5 - params.xy;
    if kind == 2u {
        return length(delta / params.zw);
    }
    let local = delta * size;
    if all(local == vec2<f32>(0.0)) { return 0.0; }
    return fract(atan2(local.y, local.x) * 0.15915494309189535 - params.z);
}

// Interpolate polar hue on the shorter arc while weighting lightness and chroma by alpha.
fn fret_mix_oklch_lab(left: vec4<f32>, right: vec4<f32>, weight: f32) -> vec4<f32> {
    // fret_render::oklch_gradient_stop has already zeroed achromatic axes.
    let chroma = vec2<f32>(length(left.yz), length(right.yz));
    var h0 = 0.0;
    var h1 = 0.0;
    if chroma.x > 0.0 { h0 = atan2(left.z, left.y); }
    if chroma.y > 0.0 { h1 = atan2(right.z, right.y); }
    if chroma.x <= 0.0 { h0 = h1; }
    if chroma.y <= 0.0 { h1 = h0; }
    let pi = 3.141592653589793;
    let tau = 6.283185307179586;
    var delta = h1 - h0;
    if delta > pi {
        delta -= tau;
    } else if delta < -pi {
        delta += tau;
    }
    // Deterministic tie-break near ±pi absorbs tiny atan2 ULP differences between CPU and GPU.
    if abs(delta) >= pi - 1.0e-5 {
        delta = pi;
    }
    let hue = h0 + delta * weight;
    let c = mix(chroma.x, chroma.y, weight);
    return vec4<f32>(mix(left.x, right.x, weight), c * cos(hue), c * sin(hue), mix(left.a, right.a, weight));
}

fn fret_inline_color(base: u32, count: u32, space: u32, amount: f32) -> vec4<f32> {
    let colors = base + 1u;
    let offsets = colors + count;
    var color = fret_float_word(colors);
    var left = fret_gradient_offset(offsets, 0u);
    if amount >= left {
        for (var index = 1u; index < count; index += 1u) {
            let right = fret_gradient_offset(offsets, index);
            let next = fret_float_word(colors + index);
            if amount < right {
                let weight = (amount - left) / (right - left);
                if space == 3u {
                    color = fret_mix_oklch_lab(color, next, weight);
                } else {
                    color = mix(color, next, weight);
                }
                break;
            }
            color = next;
            left = right;
        }
    }
    return fret_inline_to_linear(color, space);
}

fn fret_gradient_fill(base: u32, kind: u32, count: u32, space: u32,
                 p: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let amount = fret_gradient_position(fret_float_word(base), kind, p, size);
    return fret_inline_color(base, count, space, amount);
}
";

pub(super) const IMAGE: &str = r"
// Address modes U/V, filter bits (mag/min/mip), and anisotropy limit.
@group(1) @binding(5) var<uniform> fret_image_sampling: vec4<u32>;
const FRET_FULL_UV: vec4<f32> = vec4<f32>(0.0, 0.0, 1.0, 1.0);
const FRET_EXPAND_AFFINE_IMAGE_EDGE: u32 = 1u << 12u;

fn fret_image_vertex(vertex: u32, word: u32) -> FretVertex {
    let bounds = fret_float_word(word);
    if (fret_instances[word + 3u].y & FRET_EXPAND_AFFINE_IMAGE_EDGE) == 0u {
        return fret_vertex_from_bounds(vertex, word, bounds, vec2<f32>(0.0));
    }
    let x = fret_globals.local_transform[0].xy;
    let y = fret_globals.local_transform[1].xy;
    let det = abs(x.x * y.y - x.y * y.x);
    // Give the analytic clip the full fringe on both sides of each edge.
    let pad = vec2<f32>(length(y), length(x)) / (det * fret_globals.scale_factor);
    var out = fret_vertex_from_bounds(vertex, word, bounds, pad);
    out.unit = (out.point - bounds.xy) / bounds.zw;
    return out;
}

fn fret_sampled_linear(texel: vec4<f32>, flags: u32) -> vec4<f32> {
    let associated = (flags & 1u) != 0u;
    var rgb = texel.rgb;
    if (flags & 2u) != 0u {
        if associated {
            if texel.a > 0.0 {
                rgb = fret_srgb_to_linear(min(rgb / texel.a, vec3<f32>(1.0))) * texel.a;
            } else {
                rgb = vec3<f32>(0.0);
            }
        } else {
            rgb = fret_srgb_to_linear(rgb);
        }
    }
    return vec4<f32>(rgb * select(texel.a, 1.0, associated), texel.a);
}

fn fret_mix_uv(rect: vec4<f32>, unit: vec2<f32>) -> vec2<f32> {
    // Match UvRect::interpolate without rounding the difference of the endpoints.
    let coord = fma(rect.xy, 1.0 - unit, rect.zw * unit);
    return select(coord, rect.xy, rect.xy == rect.zw);
}

fn fret_atlas_axes(rect: vec4<f32>) -> vec2<bool> {
    let lo = min(rect.xy, rect.zw);
    let hi = max(rect.xy, rect.zw);
    return (lo >= vec2<f32>(0.0)) & (hi <= vec2<f32>(1.0)) & (hi - lo < vec2<f32>(1.0));
}

fn fret_atlas_coord(coord: vec2<f32>, rect: vec4<f32>, size: vec2<f32>) -> vec2<f32> {
    let lo = min(rect.xy, rect.zw);
    let hi = max(rect.xy, rect.zw);
    let inset = min(0.5 / size, 0.5 * (hi - lo));
    return select(coord, clamp(coord, lo + inset, hi - inset), fret_atlas_axes(rect));
}

fn fret_mip_atlas_axes(rect: vec4<f32>) -> vec2<bool> {
    return fret_atlas_axes(rect) & (rect.xy != rect.zw);
}

fn fret_mip_atlas_texels(rect: vec4<f32>, size: vec2<f32>) -> vec4<f32> {
    // Round inward to texel boundaries, allowing for normalized UV roundoff.
    let epsilon = size * 1.0e-7;
    let first = ceil(saturate(min(rect.xy, rect.zw)) * size - epsilon);
    let end = floor(saturate(max(rect.xy, rect.zw)) * size + epsilon);
    return vec4<f32>(first, end);
}

fn fret_atlas_lod(tex: texture_2d<f32>, rect: vec4<f32>, lod: f32) -> f32 {
    let axes = fret_mip_atlas_axes(rect);
    if !any(axes) { return lod; }
    // A mip with no texel wholly inside a partial axis cannot isolate this region.
    var level = u32(ceil(lod));
    while level > 0u {
        let bounds = fret_mip_atlas_texels(rect, vec2<f32>(textureDimensions(tex, level)));
        if !any(axes & (bounds.xy >= bounds.zw)) { break; }
        level -= 1u;
    }
    return min(lod, f32(level));
}

fn fret_texel_axis(uv: f32, size: f32, mode: u32) -> f32 {
    if mode == 0u || mode == 3u { return clamp(uv, -1.0, 2.0) * size; }
    let pixel = uv * size;
    // Reduce very large tiled UVs before the signed integer conversion can overflow.
    if abs(pixel) >= 2147483520.0 { return (uv % f32(mode)) * size; }
    return pixel;
}

fn fret_address_texel(pixel: i32, size: i32, mode: u32) -> i32 {
    if mode == 1u || mode == 2u {
        let period = size * i32(mode);
        let tile = ((pixel % period) + period) % period;
        return select(tile, min(tile, period - 1 - tile), mode == 2u);
    }
    if mode == 3u && (pixel < 0 || pixel >= size) { return -1; }
    return clamp(pixel, 0, size - 1);
}

fn fret_load_linear(tex: texture_2d<f32>, pixel: vec2<i32>, level: u32,
                    size: vec2<i32>, address: vec2<u32>, flags: u32) -> vec4<f32> {
    let xy = vec2<i32>(fret_address_texel(pixel.x, size.x, address.x),
                       fret_address_texel(pixel.y, size.y, address.y));
    if any(xy < vec2<i32>(0)) { return vec4<f32>(0.0); }
    return fret_sampled_linear(textureLoad(tex, xy, level), flags);
}

fn fret_nearest_pixel(position: vec2<f32>, rect: vec4<f32>, size: vec2<i32>) -> vec2<i32> {
    let extent = vec2<f32>(size);
    let pixel = vec2<i32>(floor(position));
    let lo = saturate(min(rect.xy, rect.zw));
    let hi = saturate(max(rect.xy, rect.zw));
    let first = clamp(vec2<i32>(floor(lo * extent)), vec2<i32>(0), size - 1);
    let last = clamp(vec2<i32>(ceil(hi * extent)) - 1, first, size - 1);
    return select(pixel, clamp(pixel, first, last), fret_atlas_axes(rect));
}

fn fret_sample_image_level(tex: texture_2d<f32>, coord: vec2<f32>, rect: vec4<f32>, level: u32,
                           address: vec2<u32>, flags: u32, linear: bool) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(tex, level));
    let extent = vec2<f32>(size);
    var uv = coord;
    if level == 0u && linear {
        uv = fret_atlas_coord(coord, rect, extent);
    }
    var position = vec2<f32>(fret_texel_axis(uv.x, extent.x, address.x),
                            fret_texel_axis(uv.y, extent.y, address.y));
    if level > 0u {
        let axes = fret_mip_atlas_axes(rect);
        if any(axes) {
            let bounds = fret_mip_atlas_texels(rect, extent);
            let lo = bounds.xy + 0.5;
            let hi = bounds.zw - 0.5;
            position = select(position, clamp(position, lo, max(lo, hi)), axes);
        }
    }
    if !linear {
        let limited = fret_nearest_pixel(position, rect, size);
        return fret_load_linear(tex, limited, level, size, address, flags);
    }
    let p = position - 0.5;
    let base = vec2<i32>(floor(p));
    let w = fract(p);
    let top = mix(fret_load_linear(tex, base, level, size, address, flags),
                  fret_load_linear(tex, base + vec2<i32>(1, 0), level, size, address, flags), w.x);
    let bottom = mix(fret_load_linear(tex, base + vec2<i32>(0, 1), level, size, address, flags),
                     fret_load_linear(tex, base + vec2<i32>(1, 1), level, size, address, flags), w.x);
    return mix(top, bottom, w.y);
}

fn fret_sample_image(tex: texture_2d<f32>, samp: sampler, coord: vec2<f32>, rect: vec4<f32>,
                     dx: vec2<f32>, dy: vec2<f32>, flags: u32) -> vec4<f32> {
    let params = fret_image_sampling;
    if (flags & (1u << 11u)) != 0u {
        return fret_sample_image_level(tex, coord, rect, 0u, params.xy, flags, false);
    }
    let size = vec2<f32>(textureDimensions(tex));
    let levels = textureNumLevels(tex);
    let hardware = (flags & 3u) == 1u;
    if hardware && !any(fret_atlas_axes(rect)) {
        return textureSampleGrad(tex, samp, coord, dx, dy);
    }
    // A partial atlas can use the half-texel inset only for linear filtering.
    if hardware && levels == 1u && params.w == 1u && (params.z & 3u) == 3u {
        return textureSampleGrad(tex, samp, fret_atlas_coord(coord, rect, size), dx, dy);
    }

    // Decode and premultiply each tap before filtering. Clamp atlas axes per mip level.
    let lengths = vec2<f32>(length(dx * size), length(dy * size));
    let major = max(lengths.x, lengths.y);
    let minor = min(lengths.x, lengths.y);
    let taps = u32(clamp(ceil(major / max(minor, 1.0)), 1.0, f32(params.w)));
    let footprint = max(minor, major / f32(taps));
    let linear = (params.z & select(1u, 2u, footprint > 1.0)) != 0u;
    let lod = fret_atlas_lod(tex, rect, clamp(log2(max(footprint, 1.0e-8)), 0.0, f32(levels - 1u)));
    let mip_linear = (params.z & 4u) != 0u;
    let low = u32(select(floor(lod + 0.5), floor(lod), mip_linear));
    let high = min(low + 1u, levels - 1u);
    let axis = select(dy, dx, lengths.x >= lengths.y);
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < taps; i += 1u) {
        let uv = coord + ((f32(i) + 0.5) / f32(taps) - 0.5) * axis;
        let a = fret_sample_image_level(tex, uv, rect, low, params.xy, flags, linear);
        if mip_linear && high != low && fract(lod) > 0.0 {
            let b = fret_sample_image_level(tex, uv, rect, high, params.xy, flags, linear);
            sum += mix(a, b, fract(lod));
        } else {
            sum += a;
        }
    }
    return sum / f32(taps);
}
";

pub(super) const RASTER_TILE: &str = r"
fn fret_sample_raster_tile(tex: texture_2d<f32>, samp: sampler, texel: vec2<f32>,
                           texel_min: vec2<f32>, texel_max: vec2<f32>,
                           dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(tex));
    let lo = texel_min + 0.5;
    let hi = texel_max - 0.5;
    // Bilinear filtering covers unit footprints. Supersample steeper projections.
    if max(dot(dx, dx), dot(dy, dy)) > 1.25 * 1.25 {
        let a = (3.0 * dx + dy) * 0.125;
        let b = (3.0 * dy - dx) * 0.125;
        return 0.25 * (textureSampleLevel(tex, samp, clamp(texel + a, lo, hi) / size, 0.0)
            + textureSampleLevel(tex, samp, clamp(texel - a, lo, hi) / size, 0.0)
            + textureSampleLevel(tex, samp, clamp(texel + b, lo, hi) / size, 0.0)
            + textureSampleLevel(tex, samp, clamp(texel - b, lo, hi) / size, 0.0));
    }
    return textureSampleLevel(tex, samp, texel / size, 0.0);
}
";
