@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct BgImagePayload {
    asset_id: u32,
    modes: u32,
    reserved: vec2<u32>,
    tint: vec4<f32>,
    insets: vec4<f32>,
}

@group(2) @binding(0) var<storage, read> bg_images: array<BgImagePayload>;
@group(2) @binding(1) var bg_image_linear: sampler;
@group(2) @binding(2) var bg_image_nearest: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    return fret_image_vertex(vertex, instance * 4u);
}

const SLICE_EPSILON: f32 = 0.00001;
const FIT_EDGE_EPSILON: f32 = 0.000001;
const TAU: f32 = 6.283185307179586;

struct SliceSample {
    unit: f32,
    center: bool,
    slope: f32,
}

fn slice_axis(t: f32, dst_size: f32, src_size: f32, borders: vec2<f32>, inset_scale: f32, mode: u32) -> SliceSample {
    let largest = max(borders.x, borders.y);
    if largest == 0.0 && mode == 0u { return SliceSample(t, true, 1.0); }
    var dst = vec2<f32>(0.0);
    var src = vec2<f32>(0.0);
    if largest > 0.0 {
        // Normalize before adding so even oversized finite borders retain their weights.
        let weights = borders / largest;
        let total = weights.x + weights.y;
        dst = weights * min(largest / inset_scale, dst_size / total);
        src = weights * min(largest, src_size / total);
    }
    let x = t * dst_size;
    let extent = max(src_size, SLICE_EPSILON);
    if x < dst.x && dst.x > 0.0 {
        return SliceSample(x / dst.x * src.x / extent, false, (dst_size / dst.x) * (src.x / extent));
    }
    if x > dst_size - dst.y && dst.y > 0.0 {
        let texel = src_size - (dst_size - x) / dst.y * src.y;
        return SliceSample(texel / extent, false, (dst_size / dst.y) * (src.y / extent));
    }
    let dst_center = max(dst_size - dst.x - dst.y, SLICE_EPSILON);
    let src_center = src_size - src.x - src.y;
    if mode == 0u || src_center <= SLICE_EPSILON {
        let texel = src.x + (x - dst.x) / dst_center * src_center;
        return SliceSample(texel / extent, true, (dst_size / dst_center) * (max(src_center, 0.0) / extent));
    }
    let natural = max(src_center / inset_scale, SLICE_EPSILON);
    var phase = (x - dst.x) / natural;
    var rate = 1.0 / natural;
    if mode == 2u {
        let repeats = max(floor(dst_center / natural + 0.5), 1.0);
        phase = (x - dst.x) / dst_center * repeats;
        rate = repeats / dst_center;
    }
    let inset = min(0.5, src_center * 0.5);
    let texel = clamp((phase - floor(phase)) * src_center, inset, src_center - inset);
    return SliceSample((src.x + texel) / extent, true, rate * (src_center / extent) * dst_size);
}

fn radial_contains(t: vec2<f32>, amount: f32, start_angle: f32, direction: f32) -> bool {
    if amount <= 0.0 { return false; }
    if amount >= 1.0 || all(t == vec2<f32>(0.5)) { return true; }
    let angle = atan2(t.x - 0.5, 0.5 - t.y);
    let turns = direction * (angle - start_angle) / TAU;
    return turns - floor(turns) <= amount;
}

struct FittedImage {
    unit: vec2<f32>,
    size: vec2<f32>,
    outside: bool,
}

fn fit_image(raw_unit: vec2<f32>, dst_size: vec2<f32>, image_size: vec2<f32>, fit: u32) -> FittedImage {
    let unit = saturate(raw_unit);
    if fit >= 1u && fit <= 3u && all(image_size > vec2<f32>(0.0)) {
        // Use the live view extent so a texture swap can reuse prepared instance data.
        let ratio = dst_size / image_size;
        let contain = min(ratio.x, ratio.y);
        var scale = select(contain, max(ratio.x, ratio.y), fit == 2u);
        if fit == 3u { scale = min(contain, 1.0); }
        let fitted = image_size * scale;
        if !all(fitted > vec2<f32>(0.0)) {
            return FittedImage(unit, dst_size, true);
        }
        let point = unit * dst_size;
        let start = (dst_size - fitted) * 0.5;
        let low = max(start, vec2<f32>(0.0));
        let high = min(start + fitted, dst_size);
        // Bias both sides toward the included leading edge in destination pixels.
        let epsilon = min(FIT_EDGE_EPSILON * dst_size, 0.25 * fitted);
        let outside = fit != 2u && (any(point < low - epsilon) || any(point >= high - epsilon));
        return FittedImage((point - start) / fitted, fitted, outside);
    }
    return FittedImage(unit, dst_size, false);
}

@fragment
fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let uv = fret_float_word(word + 2u);
    let atlas_size = vec2<f32>(textureDimensions(atlas));
    let image_size = abs(uv.zw - uv.xy) * atlas_size;
    let fitted = fit_image(input.unit, fret_float_word(word).zw, image_size, (refs.y >> 3u) & 3u);
    let size = fitted.size;
    var t = saturate(fitted.unit);
    var outside = fitted.outside;
    var inset_scale = bitcast<f32>(refs.w);
    if (refs.y & (1u << 10u)) != 0u {
        let fill = fret_float_word(fret_aux_record(refs.w));
        inset_scale = fill.x;
        outside = outside || !radial_contains(t, fill.y, fill.z, fill.w);
    }
    // Letterbox fragments still supply the unclamped neighbors for texture gradients.
    let fit_scale = fret_float_word(word).zw / size;
    let fitted_dx = dpdx(input.unit) * fit_scale;
    let fitted_dy = dpdy(input.unit) * fit_scale;
    var grad_scale = uv.zw - uv.xy;
    if refs.z != 0u {
        let insets = fret_float_word(fret_aux_record(refs.z));
        let horizontal = slice_axis(t.x, size.x, image_size.x, insets.xy, inset_scale, (refs.y >> 5u) & 3u);
        let vertical = slice_axis(t.y, size.y, image_size.y, insets.zw, inset_scale, (refs.y >> 7u) & 3u);
        outside = outside || ((refs.y & (1u << 9u)) != 0u && horizontal.center && vertical.center);
        t = vec2<f32>(horizontal.unit, vertical.unit);
        grad_scale *= vec2<f32>(horizontal.slope, vertical.slope);
    }
    let raw_coord = fret_mix_uv(uv, t);
    let coverage = fret_clip_coverage(input, refs.x);
    if coverage == 0.0 || outside { discard; }
    let texel = fret_sample_image(atlas, atlas_sampler, raw_coord, uv,
                                  fitted_dx * grad_scale, fitted_dy * grad_scale, refs.y);
    let color = fret_target_color(texel * fret_premultiply(fret_float_word(word + 1u)));
    let out = color * coverage;
    fret_discard_transparent(out.a);
    return out;
}

@fragment
fn fs_bg_image(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let payload = bg_images[refs.z];
    let image_size = vec2<f32>(textureDimensions(atlas));
    let fitted = fit_image(input.unit, fret_float_word(word).zw, image_size, payload.modes & 255u);
    let coverage = fret_clip_coverage(input, refs.x);
    if coverage == 0.0 || fitted.outside { discard; }
    let rtl = (refs.y & 4u) != 0u;
    let x_insets = select(payload.insets.zw, payload.insets.wz, rtl);
    let repeat = payload.modes >> 8u;
    let unit = saturate(fitted.unit);
    let x = slice_axis(unit.x, fitted.size.x, image_size.x, x_insets, 1.0, repeat & 1u);
    let y = slice_axis(unit.y, fitted.size.y, image_size.y, payload.insets.xy, 1.0, (repeat >> 1u) & 1u);
    let coord = vec2<f32>(x.unit, y.unit);
    // The payload selects base-level filtering with clamp addressing, as on the CPU.
    var linear: vec4<f32>;
    if ((payload.modes >> 16u) & 255u) == 1u {
        linear = fret_sampled_linear(textureSampleLevel(atlas, bg_image_nearest, coord, 0.0), refs.y);
    } else if (refs.y & 3u) != 1u {
        linear = fret_sample_image_level(atlas, coord, FRET_FULL_UV, 0u, vec2<u32>(0u), refs.y, true);
    } else {
        linear = textureSampleLevel(atlas, bg_image_linear, coord, 0.0);
    }
    let out = fret_target_color(linear * payload.tint * (bitcast<f32>(refs.w) * coverage));
    fret_discard_transparent(out.a);
    return out;
}
