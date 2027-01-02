@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var image_sampler: sampler;
@group(1) @binding(2) var filtered_image: texture_2d<f32>;

struct FilterParams {
    offset: vec2<f32>,
    step: vec2<f32>,
    flags: u32,
    white: f32,
    sigma: f32,
    saturation: f32,
    extent: vec2<u32>,
    padding: vec2<u32>,
    tint: vec4<f32>,
}
@group(1) @binding(3) var<uniform> blur_params: FilterParams;
@group(1) @binding(4) var scene_underlay: texture_2d<f32>;
@group(1) @binding(5) var scene_destination: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    return fret_image_vertex(vertex, instance * 4u);
}

@vertex
fn vs_filter(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    return vec4<f32>(2.0 * unit.x - 1.0, 1.0 - 2.0 * unit.y, 0.0, 1.0);
}

override FRET_PRESENT_PREMULTIPLIED: bool = false;

@fragment
fn fs_present_srgb(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let color = textureLoad(image, vec2<i32>(position.xy), 0);
    if FRET_PRESENT_PREMULTIPLIED {
        if color.a > 0.0 {
            return vec4<f32>(fret_linear_to_srgb(color.rgb / color.a) * color.a, color.a);
        }
        return vec4<f32>(0.0);
    }
    return vec4<f32>(fret_linear_to_srgb(color.rgb), color.a);
}

fn load_linear(pixel: vec2<i32>) -> vec4<f32> {
    let last = vec2<i32>(blur_params.extent) - 1;
    if (blur_params.flags & 2u) != 0u && (any(pixel < vec2<i32>(0)) || any(pixel > last)) {
        return vec4<f32>(0.0);
    }
    let texel = textureLoad(image, clamp(pixel, vec2<i32>(0), last), 0);
    if (blur_params.flags & 4u) != 0u {
        return vec4<f32>(0.0, 0.0, 0.0, texel.a);
    }
    if (blur_params.flags & 1u) != 0u && texel.a > 0.0 {
        return vec4<f32>(fret_srgb_to_linear(texel.rgb / texel.a) * texel.a, texel.a);
    }
    return texel;
}

@fragment
fn fs_scene_copy(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = load_linear(vec2<i32>(position.xy + blur_params.offset));
    return vec4<f32>(texel.rgb / blur_params.white, texel.a);
}

fn karis_weight(color: vec4<f32>) -> f32 {
    if (blur_params.flags & 16u) != 0u { return 1.0; }
    let scale = max(color.a * blur_params.white, 1e-6);
    let luma = max(0.0, dot(color.rgb / scale, vec3<f32>(0.2126, 0.7152, 0.0722)));
    return mix(1.0, 1.0 / (1.0 + luma), smoothstep(1.0, 2.0, luma));
}

fn filter_linear(pixel: vec2<f32>) -> vec4<f32> {
    let hi = vec2<f32>(blur_params.extent) - 0.5;
    let uv = clamp(pixel, vec2<f32>(0.5), hi) / vec2<f32>(textureDimensions(image));
    var tap = textureSampleLevel(image, image_sampler, uv, 0.0);
    if (blur_params.flags & 2u) != 0u {
        // For a bilinear footprint straddling a transparent border, retain
        // only the in-bounds fraction on each axis. Clamp to the used extent
        // before sampling so a pooled attachment's slack never contributes.
        let weight = saturate(min(pixel + 0.5, hi + 1.0 - pixel));
        tap *= weight.x * weight.y;
    }
    return select(tap, vec4<f32>(0.0, 0.0, 0.0, tap.a), (blur_params.flags & 4u) != 0u);
}

// Dual-Kawase reduction for wide SDR filters. Resolve with a complementary diamond.
fn kawase_down(p: vec2<f32>) -> vec4<f32> {
    let d = vec2<f32>(1.0, -1.0);
    return (4.0 * filter_linear(p) + filter_linear(p+d.xx) + filter_linear(p-d.xx)
          + filter_linear(p+d) + filter_linear(p-d)) * 0.125;
}

fn kawase_up(p: vec2<f32>) -> vec4<f32> {
    let d = vec2<f32>(0.5, -0.5);
    let axis = vec2<f32>(1.0, 0.0);
    return (filter_linear(p+axis) + filter_linear(p-axis) + filter_linear(p+axis.yx) + filter_linear(p-axis.yx)
          + 2.0 * (filter_linear(p+d.xx) + filter_linear(p-d.xx) + filter_linear(p+d) + filter_linear(p-d))) / 12.0;
}

@fragment
fn fs_reduce(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    if (blur_params.flags & 9u) == 8u { return kawase_down(position.xy * 2.0); }
    let pixel = vec2<i32>(position.xy) * 2;
    let top_left = load_linear(pixel);
    let top_right = load_linear(pixel + vec2<i32>(1, 0));
    let bottom_left = load_linear(pixel + vec2<i32>(0, 1));
    let bottom_right = load_linear(pixel + vec2<i32>(1, 1));
    let weights = vec4<f32>(karis_weight(top_left), karis_weight(top_right),
                            karis_weight(bottom_left), karis_weight(bottom_right));
    return (top_left * weights.x + top_right * weights.y
          + bottom_left * weights.z + bottom_right * weights.w) / dot(weights, vec4<f32>(1.0));
}

@fragment
fn fs_gaussian(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let axis = vec2<i32>(blur_params.step);
    let radius = i32(ceil(3.0 * blur_params.sigma));
    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    for (var i = -radius; i <= radius; i += 2) {
        let x = vec2<f32>(f32(i), f32(i+1)) / blur_params.sigma;
        let w = exp(-0.5 * x * x);
        let w1 = select(w.y, 0.0, i == radius);
        let pair = w.x + w1;
        let a = pixel + i * axis;
        let b = a + axis;
        let border = (blur_params.flags & 2u) != 0u && (any(a < vec2<i32>(0)) || any(b >= vec2<i32>(blur_params.extent)));
        // Decode software sRGB before mixing. Preserve zero extension at the layer edge.
        if border || (blur_params.flags & 1u) != 0u {
            let left = load_linear(a);
            let right = load_linear(b);
            let weights2 = vec2<f32>(w.x * karis_weight(left), w1 * karis_weight(right));
            sum += left * weights2.x + right * weights2.y;
            weights += weights2.x + weights2.y;
        } else {
            let tap = filter_linear(vec2<f32>(a) + 0.5 + blur_params.step * (w1 / max(pair, 1e-30)));
            let weight = pair * karis_weight(tap);
            sum += weight * tap;
            weights += weight;
        }
    }
    return sum / weights;
}

fn load_layer(tex: texture_2d<f32>, pixel: vec2<i32>) -> vec4<f32> {
    if any(pixel < vec2<i32>(0)) || any(pixel >= vec2<i32>(blur_params.extent)) {
        return vec4<f32>(0.0);
    }
    return textureLoad(tex, pixel, 0);
}

fn sample_filter(tex: texture_2d<f32>, pixel: vec2<f32>) -> vec4<f32> {
    let tap = pixel - 0.5;
    let p = vec2<i32>(floor(tap));
    let w = fract(tap);
    let top = mix(load_layer(tex, p), load_layer(tex, p + vec2<i32>(1, 0)), w.x);
    let bottom = mix(load_layer(tex, p + vec2<i32>(0, 1)), load_layer(tex, p + vec2<i32>(1, 1)), w.x);
    return mix(top, bottom, w.y);
}

@fragment
fn fs_layer_resolve(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = position.xy / blur_params.step.x;
    if (blur_params.flags & 8u) != 0u { return kawase_up(pixel); }
    return filter_linear(clamp(pixel, vec2<f32>(0.5), vec2<f32>(blur_params.extent) - 0.5));
}

@fragment
fn fs_layer_shadow(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let foreground = textureLoad(image, vec2<i32>(position.xy), 0);
    let shifted = position.xy - blur_params.offset;
    if any(shifted <= vec2<f32>(-0.5)) || any(shifted >= vec2<f32>(blur_params.extent) + 0.5) {
        return foreground;
    }
    let silhouette = sample_filter(filtered_image, shifted).a;
    return foreground + fret_premultiply(blur_params.tint) * (silhouette * (1.0 - foreground.a));
}

@fragment
fn fs_layer_isolate(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let foreground = textureLoad(image, pixel, 0);
    let seed = textureLoad(scene_underlay, pixel, 0);
    let coverage = textureLoad(filtered_image, pixel, 0).a;
    return foreground - seed * scene_keep(seed, foreground, coverage);
}

fn converge_highlights(color: vec4<f32>, white: f32) -> vec4<f32> {
    let hdr_headroom = bitcast<f32>(fret_globals.flags & 0xffffff00u);
    if hdr_headroom == 0.0 || color.a <= 0.0 { return color; }
    let rgb = color.rgb / (color.a * white);
    let peak = max(rgb.r, max(rgb.g, rgb.b));
    let excess = max(0.0, peak - 1.0);
    let span = hdr_headroom - 1.0;
    let shoulder = 1.0 + (excess / max(span + excess, 1e-6)) * span;
    var mapped = rgb * min(1.0, shoulder / max(peak, 1e-6));
    if hdr_headroom == 1.0 {
        let low = min(mapped.r, min(mapped.g, mapped.b));
        let luma = saturate(dot(mapped, vec3<f32>(0.2126, 0.7152, 0.0722)));
        if low < 0.0 {
            mapped = mix(vec3<f32>(luma), mapped, luma / max(luma - low, 1e-6));
        }
    }
    return vec4<f32>(mapped * (white * color.a), color.a);
}

fn backdrop_coverage(input: FretVertex) -> f32 {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    return fret_clip_coverage(input, refs.x) * fret_float_word(word + 1u).a;
}

@fragment
fn fs_backdrop_coverage(input: FretVertex) -> @location(0) vec4<f32> {
    let coverage = backdrop_coverage(input);
    if coverage == 0.0 { discard; }
    return vec4<f32>(0.0, 0.0, 0.0, coverage);
}

@vertex
fn vs_material_coverage(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    let word = instance * 6u;
    let pad = bitcast<f32>(fret_instances[word + 5u].w);
    return fret_vertex_from_bounds(vertex, word, fret_float_word(word), vec2<f32>(pad));
}

@fragment
fn fs_material_coverage(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 5u];
    let coverage = fret_clip_coverage(input, refs.x) * bitcast<f32>(refs.z);
    if coverage <= 0.0 { discard; }
    return vec4<f32>(0.0, 0.0, 0.0, coverage);
}

fn filtered_backdrop(pixel: vec2<f32>) -> vec4<f32> {
    let stride = blur_params.step.x;
    let sample_pixel = clamp(pixel / stride, vec2<f32>(0.5), ceil(vec2<f32>(blur_params.extent) / stride) - 0.5);
    let uv = sample_pixel / vec2<f32>(textureDimensions(filtered_image));
    let color = textureSampleLevel(filtered_image, image_sampler, uv, 0.0);
    let luma = dot(color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let saturated = vec4<f32>(mix(vec3<f32>(luma), color.rgb, blur_params.saturation), color.a);
    return converge_highlights(saturated, blur_params.white);
}

fn backdrop_target_color(color: vec4<f32>) -> vec4<f32> {
    if (fret_globals.flags & FRET_SOFTWARE_SRGB) != 0u {
        return fret_target_color(vec4<f32>(color.rgb / fret_globals.hdr_white_scale, color.a));
    }
    return color;
}

@fragment
fn fs_backdrop_source(input: FretVertex) -> @location(0) vec4<f32> {
    let coverage = backdrop_coverage(input);
    if coverage == 0.0 { discard; }
    return backdrop_target_color(filtered_backdrop(input.position.xy - blur_params.offset)) * coverage;
}

const FRET_LAYER_IMAGE: u32 = 4u;
override FRET_COLOR_MATRIX: bool = false;

fn apply_color_matrix(color: vec4<f32>, handle: u32, clip: f32) -> vec4<f32> {
    let base = fret_aux_record(handle);
    var straight = vec4<f32>(0.0);
    if color.a > 0.0 {
        straight = vec4<f32>(color.rgb / color.a, color.a);
    }
    let mapped = vec4<f32>(dot(fret_float_word(base), straight),
                           dot(fret_float_word(base + 1u), straight),
                           dot(fret_float_word(base + 2u), straight),
                           dot(fret_float_word(base + 3u), straight))
                 + fret_float_word(base + 4u);
    let alpha = clamp(mapped.a, 0.0, 1.0);
    let clipped_alpha = min(mix(min(max(color.a, 0.0), alpha), alpha, clip), clip);
    return fret_premultiply(vec4<f32>(mapped.rgb, clipped_alpha));
}

fn sample_layer_texture(rect: vec4<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(image));
    let half_texel = 0.5 / size;
    let coord = clamp(uv, rect.xy + half_texel, rect.zw - half_texel);
    if (fret_globals.flags & FRET_WORLD_RASTER_FILTER) != 0u {
        return fret_sample_raster_tile(image, image_sampler, coord * size, rect.xy * size, rect.zw * size,
                                       dx * size, dy * size);
    }
    return sample_screen_layer(coord, size, dx, dy);
}

fn sample_screen_layer(coord: vec2<f32>, size: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    // Read directly when a cropped layer maps to the same physical pixel grid.
    let pixel = coord * size;
    let epsilon = vec2<f32>(0.0001);
    if all(abs(dx * size - vec2<f32>(1.0, 0.0)) < epsilon) &&
       all(abs(dy * size - vec2<f32>(0.0, 1.0)) < epsilon) &&
       all(abs(fract(pixel) - 0.5) < epsilon) {
        return textureLoad(image, vec2<i32>(pixel), 0);
    }
    return textureSampleGrad(image, image_sampler, coord, dx, dy);
}

// Straight alpha must be associated before interpolation, even for a linear view.
fn load_straight(pixel: vec2<i32>, last: vec2<i32>) -> vec4<f32> {
    return fret_premultiply(textureLoad(image, clamp(pixel, vec2<i32>(0), last), 0));
}

fn sample_simple_image(uv: vec2<f32>, rect: vec4<f32>, dx: vec2<f32>, dy: vec2<f32>, flags: u32) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(image));
    if (flags & FRET_LAYER_IMAGE) != 0u {
        let half_texel = 0.5 / size;
        return sample_screen_layer(clamp(uv, rect.xy + half_texel, rect.zw - half_texel), size, dx, dy);
    }
    let associated = (flags & 1u) != 0u;
    let nearest = (flags & (1u << 11u)) != 0u;
    let linear = (fret_image_sampling.z & 1u) != 0u;
    if associated && !nearest && !any(fret_atlas_axes(rect)) {
        return textureSampleGrad(image, image_sampler, uv, dx, dy);
    }
    let last = vec2<i32>(size) - 1;
    if nearest || !linear {
        let pixel = fret_nearest_pixel(clamp(uv, vec2<f32>(-1.0), vec2<f32>(2.0)) * size, rect, vec2<i32>(size));
        let texel = textureLoad(image, clamp(pixel, vec2<i32>(0), last), 0);
        return select(fret_premultiply(texel), texel, associated);
    }
    let coord = fret_atlas_coord(uv, rect, size);
    if associated { return textureSampleGrad(image, image_sampler, coord, dx, dy); }
    let p = clamp(coord, vec2<f32>(-1.0), vec2<f32>(2.0)) * size - 0.5;
    let base = vec2<i32>(floor(p));
    let w = fract(p);
    let top = mix(load_straight(base, last), load_straight(base + vec2<i32>(1, 0), last), w.x);
    let bottom = mix(load_straight(base + vec2<i32>(0, 1), last), load_straight(base + 1, last), w.x);
    return mix(top, bottom, w.y);
}

const FRET_SPRITE: u32 = 1u << 13u;

@fragment
fn fs_external_simple(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let rect = fret_float_word(word + 2u);
    let sprite = (refs.y & FRET_SPRITE) != 0u;
    let uv = fret_mix_uv(rect, select(input.unit, saturate(input.unit), sprite));
    let span = rect.zw - rect.xy;
    let texel = sample_simple_image(uv, rect, dpdx(input.unit) * span, dpdy(input.unit) * span, refs.y);
    if refs.x != FRET_CLIP_NONE {
        if fret_outside_clip(input, fret_clips[refs.x - 1u].rect) { discard; }
    } else if (fret_globals.flags & FRET_ISOLATED_ATTACHMENT) != 0u {
        if !(input.surface_position.w > FRET_MIN_SURFACE_W) { discard; }
    } else if fret_outside_clip(input, fret_viewport_clip()) { discard; }
    let color = fret_target_color(texel * fret_premultiply(fret_float_word(word + 1u)));
    fret_discard_transparent(color.a);
    if sprite { return color; }
    return fret_dither_sdr(color, input.position.xy);
}

@fragment
fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let rect = fret_float_word(word + 2u);
    let unit = select(input.unit, saturate(input.unit), (refs.y & FRET_EXPAND_AFFINE_IMAGE_EDGE) != 0u);
    let uv = fret_mix_uv(rect, unit);
    let span = rect.zw - rect.xy;
    let dx = dpdx(input.unit) * span;
    let dy = dpdy(input.unit) * span;
    var texel: vec4<f32>;
    if (refs.y & FRET_LAYER_IMAGE) != 0u {
        texel = filter_layer_sample(input, refs, sample_layer_texture(rect, uv, dx, dy));
    } else {
        texel = fret_sample_image(image, image_sampler, uv, rect, dx, dy, refs.y);
    }
    let color = external_color(input, refs, texel);
    fret_discard_transparent(color.a);
    return fret_dither_sdr(color, input.position.xy);
}

fn external_color(input: FretVertex, refs: vec4<u32>, texel: vec4<f32>) -> vec4<f32> {
    let coverage = fret_clip_coverage(input, refs.x);
    if coverage == 0.0 { discard; }
    let color = texel * fret_premultiply(fret_float_word(input.instance + 1u));
    return fret_target_color(converge_highlights(color, 1.0)) * coverage;
}

fn layer_sample(input: FretVertex, refs: vec4<u32>) -> vec4<f32> {
    let rect = fret_float_word(input.instance + 2u);
    let uv = mix(rect.xy, rect.zw, input.unit);
    return filter_layer_sample(input, refs, sample_layer_texture(rect, uv, dpdx(uv), dpdy(uv)));
}

fn filter_layer_sample(input: FretVertex, refs: vec4<u32>, texel: vec4<f32>) -> vec4<f32> {
    if FRET_COLOR_MATRIX {
        return apply_color_matrix(texel, refs.z, fret_clip_coverage(input, refs.w));
    }
    return texel;
}

@fragment
fn fs_darken(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 3u];
    let color = external_color(input, refs, layer_sample(input, refs));
    if color.a == 0.0 { discard; }
    return fret_dither_sdr(color, input.position.xy);
}

fn layer_keep(input: FretVertex, invert: bool) -> f32 {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let alpha = clamp(layer_sample(input, refs).a * fret_float_word(word + 1u).a, 0.0, 1.0);
    let clip = fret_clip_coverage(input, refs.x);
    if clip == 0.0 { discard; }
    return 1.0 - clip * select(1.0 - alpha, alpha, invert);
}

@fragment
fn fs_dst_in(input: FretVertex) -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, layer_keep(input, false));
}

@fragment
fn fs_dst_out(input: FretVertex) -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, layer_keep(input, true));
}

fn restore_underlay(input: FretVertex, invert: bool) -> vec4<f32> {
    let restore = 1.0 - layer_keep(input, invert);
    if restore == 0.0 { discard; }
    let pixel = vec2<i32>(input.position.xy);
    return textureLoad(scene_underlay, pixel, 0) * restore;
}

@fragment
fn fs_scene_dst_in_underlay(input: FretVertex) -> @location(0) vec4<f32> {
    return restore_underlay(input, false);
}

@fragment
fn fs_scene_dst_out_underlay(input: FretVertex) -> @location(0) vec4<f32> {
    return restore_underlay(input, true);
}

fn destination_sample(input: FretVertex, destination: texture_2d<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(destination));
    let rect = fret_float_word(input.instance + 2u);
    let last = vec2<i32>(round(rect.zw * size)) - 1;
    let pixel = clamp(vec2<i32>(mix(rect.xy, rect.zw, input.unit) * size), vec2<i32>(0), last);
    let color = textureLoad(destination, pixel, 0);
    var linear = color.rgb;
    if (fret_globals.flags & FRET_SOFTWARE_SRGB) != 0u && color.a > 0.0 {
        linear = fret_srgb_to_linear(color.rgb / color.a) * color.a;
    }
    return vec4<f32>(linear / fret_globals.hdr_white_scale, color.a);
}

@fragment
fn fs_src_in(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 3u];
    let clip = fret_clip_coverage(input, refs.x);
    if clip == 0.0 { discard; }
    let src = layer_sample(input, refs) * (clip * fret_float_word(input.instance + 1u).a);
    let dst = destination_sample(input, scene_underlay);
    return fret_target_color(converge_highlights(src, 1.0) * dst.a + dst * (1.0 - clip));
}

@fragment
fn fs_scene_src_in(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 3u];
    let clip = fret_clip_coverage(input, refs.x);
    if clip == 0.0 { discard; }
    let src = layer_sample(input, refs) * (clip * fret_float_word(input.instance + 1u).a);
    let dst = destination_sample(input, scene_destination);
    let pixel = vec2<i32>(input.position.xy);
    let seed = textureLoad(scene_underlay, pixel, 0);
    let coverage = textureLoad(filtered_image, pixel, 0).a;
    let dst_alpha = clamp(dst.a - seed.a * scene_keep(seed, dst, coverage), 0.0, 1.0);
    let masked = src * dst_alpha;
    return masked + dst * (1.0 - clip) + seed * (clip - masked.a);
}

fn layer_contrast(input: FretVertex, exclusion: bool) -> vec4<f32> {
    let refs = fret_instances[input.instance + 3u];
    let clip = fret_clip_coverage(input, refs.x);
    let src = converge_highlights(layer_sample(input, refs), 1.0) * (clip * fret_float_word(input.instance + 1u).a);
    if src.a == 0.0 { discard; }
    let dst = destination_sample(input, scene_underlay);
    let overlap = select(min(src.a * dst.rgb, dst.a * src.rgb), src.rgb * dst.rgb, exclusion);
    return fret_target_color(vec4<f32>(dst.rgb + src.rgb - 2.0 * overlap,
                                      src.a + dst.a - src.a * dst.a));
}

@fragment
fn fs_difference(input: FretVertex) -> @location(0) vec4<f32> {
    return layer_contrast(input, false);
}

@fragment
fn fs_exclusion(input: FretVertex) -> @location(0) vec4<f32> {
    return layer_contrast(input, true);
}

fn layer_mask(input: FretVertex) -> vec4<f32> {
    // Layer textures store premultiplied linear color at SDR white = 1.
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let source = layer_sample(input, refs) * (fret_clip_coverage(input, refs.x) * fret_float_word(word + 1u).a);
    return vec4<f32>(clamp(source.rgb, vec3<f32>(0.0), vec3<f32>(source.a)), source.a);
}

@fragment
fn fs_scene_mask(input: FretVertex) -> @location(0) vec4<f32> {
    let paint = scene_layer_paint(input);
    return vec4<f32>(0.0, 0.0, 0.0, paint.coverage);
}

@fragment
fn fs_scene_source(input: FretVertex) -> @location(0) vec4<f32> {
    return scene_layer_paint(input).color;
}

struct SceneLayerPaint {
    color: vec4<f32>,
    coverage: f32,
}

fn scene_keep(underlay: vec4<f32>, final_color: vec4<f32>, coverage: f32) -> f32 {
    // A destination-dependent draw can attenuate RGB without reducing alpha.
    let ratio = select(vec4<f32>(1.0), final_color / max(underlay, vec4<f32>(1e-20)),
                       underlay > vec4<f32>(0.0));
    return clamp(min(1.0 - coverage, min(min(ratio.x, ratio.y), min(ratio.z, ratio.w))), 0.0, 1.0);
}

fn scene_layer_paint(input: FretVertex) -> SceneLayerPaint {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let clip = fret_clip_coverage(input, select(refs.x, refs.w, FRET_COLOR_MATRIX));
    if !FRET_COLOR_MATRIX && clip == 0.0 { discard; }
    let rect = fret_float_word(word + 2u);
    let size = vec2<f32>(textureDimensions(image));
    let last_pixel = max(vec2<i32>(round(rect.zw * size)) - 1, vec2<i32>(0));
    let pixel = clamp(vec2<i32>(mix(rect.xy, rect.zw, input.unit) * size), vec2<i32>(0), last_pixel);
    let coverage = clamp(textureLoad(filtered_image, pixel, 0).a, 0.0, 1.0);
    let linear_underlay = textureLoad(scene_underlay, pixel, 0);
    let linear_final = textureLoad(image, pixel, 0);
    let opacity = fret_float_word(word + 1u).a;
    if FRET_COLOR_MATRIX {
        let keep = scene_keep(linear_underlay, linear_final, coverage);
        let isolated = linear_final - linear_underlay * keep;
        let mapped = apply_color_matrix(isolated, refs.z, clip);
        if coverage == 0.0 && all(linear_final == linear_underlay) && all(mapped == vec4<f32>(0.0)) {
            discard;
        }
        let max_keep = select(1.0, (1.0 - mapped.a) / linear_underlay.a, linear_underlay.a > 0.0);
        let filtered_keep = clamp(keep + isolated.a - mapped.a, 0.0, min(1.0, max_keep));
        let linear_result = linear_underlay * filtered_keep + mapped;
        let underlay = fret_target_color(linear_underlay);
        let final_color = fret_target_color(linear_result);
        let target_keep = scene_keep(underlay, final_color, 1.0 - filtered_keep);
        return SceneLayerPaint((final_color - underlay * target_keep) * opacity,
                               (1.0 - target_keep) * opacity);
    }
    let underlay = fret_target_color(linear_underlay);
    let final_color = fret_target_color(linear_final);
    if coverage == 0.0 && all(final_color == underlay) { discard; }
    let keep = scene_keep(underlay, final_color, coverage);
    let weight = clip * opacity;
    return SceneLayerPaint((final_color - underlay * keep) * weight, (1.0 - keep) * weight);
}

@fragment
fn fs_screen_mask(input: FretVertex) -> @location(0) vec4<f32> {
    return layer_mask(input);
}

@fragment
fn fs_multiply_mask(input: FretVertex) -> @location(0) vec4<f32> {
    let source = layer_mask(input);
    return vec4<f32>(vec3<f32>(source.a) - source.rgb, source.a);
}
