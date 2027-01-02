const FRET_GLYPH_DISPLAY_SRGB: u32 = 2u;
const FRET_TUNE_GLYPH_COVERAGE: u32 = 8u;
const FRET_EXACT_GLYPH_GRID: u32 = 16u;
const DISTANCE_MTSDF: u32 = 1u << 3u;
const GLYPH_AUX: u32 = 1u << 4u;
const PIXEL_BOX_AA: u32 = 1u << 6u;
const PIXEL_CRISP: u32 = (1u << 5u) | PIXEL_BOX_AA;

@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(0) var distance_atlas: texture_2d_array<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    return fret_primitive_vertex(vertex, instance * 3u);
}

fn fret_glyph_encode_srgb(linear: f32) -> f32 {
    if linear <= 0.0031308 { return 12.92 * linear; }
    return 1.055 * pow(linear, 1.0 / 2.4) - 0.055;
}

fn fret_glyph_decode_srgb(value: f32) -> f32 {
    return fret_srgb_to_linear(vec3<f32>(value)).x;
}

fn fret_clamp_unit(value: f32) -> f32 {
    return saturate(value);
}

fn fret_glyph_coverage(mask: f32, color: vec3<f32>, packed_mask: u32) -> f32 {
    if (packed_mask & PIXEL_CRISP) != 0u { return mask; }
    // Preserve blank pixels and solid stems.
    if mask == 0.0 || mask == 1.0 { return mask; }
    var coverage = mask;
    let strength = fret_glyph_strength(packed_mask);
    if strength > 0.0 && (fret_globals.flags & FRET_TUNE_GLYPH_COVERAGE) != 0u {
        let brightness = fret_glyph_brightness(color.r, color.g, color.b);
        let ratios = fret_globals.gamma_ratios;
        coverage = fret_glyph_calibrate(mask, fret_glyph_contrast(brightness, fret_globals.glyph_contrast),
                                   ratios.x * brightness + ratios.y, ratios.z * brightness + ratios.w,
                                   strength);
    }
    if (fret_globals.flags & FRET_GLYPH_DISPLAY_SRGB) != 0u {
        coverage = fret_glyph_display_coverage(coverage, fret_glyph_display_lightness(color.r, color.g, color.b));
    }
    return coverage;
}

// --- simple glyph ---
fn fret_simple_glyph(input: FretVertex, refs: vec4<u32>, clip: f32) -> vec4<f32> {
    let low = vec2<f32>(vec2<u32>(refs.y & 0xffffu, refs.y >> 16u));
    let high = vec2<f32>(vec2<u32>(refs.z & 0xffffu, refs.z >> 16u));
    let pos = mix(low, high, input.unit);
    var texel: vec4<f32>;
    if (refs.w & PIXEL_CRISP) != 0u || ((refs.w & EXACT_TEXEL) != 0u && (fret_globals.flags & FRET_EXACT_GLYPH_GRID) != 0u) {
        let coord = clamp(vec2<i32>(pos), vec2<i32>(low), vec2<i32>(high) - vec2<i32>(1));
        texel = textureLoad(atlas, coord, 0);
    } else {
        texel = textureSampleLevel(atlas, atlas_sampler, pos / vec2<f32>(textureDimensions(atlas)), 0.0);
    }
    if clip == 0.0 { discard; }
    let color = fret_float_word(input.instance + 1u);
    let kind = refs.w & GLYPH_KIND_MASK;
    var coverage = select(texel.r, texel.a, kind == COLOR_TINT_MASK);
    if kind == MONOCHROME_TEXT {
        coverage = fret_glyph_coverage(coverage, color.rgb, refs.w);
    }
    let out = fret_target_color(fret_premultiply(color) * coverage * clip);
    fret_discard_transparent(out.a);
    return out;
}

@fragment
fn fs_simple(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 2u];
    let clip = fret_simple_clip_coverage(input, refs.x);
    return fret_simple_glyph(input, refs, clip);
}

@fragment
fn fs_simple_clipped(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 2u];
    let clip = fret_clip_coverage(input, refs.x);
    return fret_simple_glyph(input, refs, clip);
}

// --- glyph paint ---
fn fret_glyph_clip(input: FretVertex, refs: vec4<u32>) -> f32 {
    var handle = refs.x;
    if (refs.w & GLYPH_AUX) != 0u {
        handle = fret_instances[fret_aux_record(handle)].x;
    }
    return fret_clip_coverage(input, handle);
}

// The managed shader linker replaces only this identity function's body.
fn fret_shade_glyph(input: FretVertex, refs: vec4<u32>, color: vec4<f32>, mask: f32,
                    sd: f32, base_color: vec4<f32>) -> vec4<f32> {
    /* managed glyph hook */ return base_color;
}

fn fret_glyph_output(input: FretVertex, refs: vec4<u32>, mask: f32, sd: f32, clip: f32,
                native_color: vec4<f32>) -> vec4<f32> {
    var color = fret_float_word(input.instance + 1u);
    if (refs.w & GLYPH_KIND_MASK) == COLOR_BITMAP {
        color = vec4<f32>(native_color.rgb / max(native_color.a, 1e-6), color.a);
    }
    if (refs.w & GLYPH_AUX) != 0u {
        let base = fret_aux_record(refs.x);
        let table = fret_instances[base].y;
        if table != 0u {
            let gradient = fret_aux_record(table);
            let packed = fret_instances[base + 1u].y;
            let bounds = fret_float_word(gradient);
            let point = input.point - bounds.xy - bounds.zw * 0.5;
            let fill = fret_gradient_fill(gradient + 1u, (packed >> 6u) & 3u,
                                    (packed >> 8u) & 15u, (packed >> 12u) & 3u, point, bounds.zw);
            color = vec4<f32>(fill.rgb / max(fill.a, 1e-6), fill.a * color.a);
        }
    }
    var coverage = mask;
    if (refs.w & GLYPH_KIND_MASK) == MONOCHROME_TEXT {
        coverage = fret_glyph_coverage(mask, color.rgb, refs.w);
    }
    let base_color = fret_premultiply(color) * coverage;
    let shaded = fret_shade_glyph(input, refs, color, coverage, sd, base_color);
    let out = fret_target_color(shaded * clip);
    fret_discard_transparent(out.a);
    return out;
}

// --- raster glyph ---
@fragment
fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 2u];
    let texel_min = vec2<f32>(vec2<u32>(refs.y & 0xffffu, refs.y >> 16u));
    let texel_max = vec2<f32>(vec2<u32>(refs.z & 0xffffu, refs.z >> 16u));
    let pos = mix(texel_min, texel_max, input.unit);
    let dx = dpdx(pos);
    let dy = dpdy(pos);
    let fw = clamp(fwidth(pos), vec2<f32>(1e-4), vec2<f32>(1.0));
    let world = (fret_globals.flags & FRET_WORLD_RASTER_FILTER) != 0u;
    var texel: vec4<f32>;
    if (refs.w & PIXEL_BOX_AA) != 0u && world {
        // Move the origin to texel centers so only pixel boundaries interpolate.
        let uv_tex = pos - 0.5;
        let sharp = floor(uv_tex) + saturate((fract(uv_tex) - 0.5) / fw + 0.5) + 0.5;
        let uv = clamp(sharp, texel_min + 0.5, texel_max - 0.5) / vec2<f32>(textureDimensions(atlas));
        texel = textureSampleLevel(atlas, atlas_sampler, uv, 0.0);
    } else if (refs.w & PIXEL_CRISP) != 0u || (!world && (refs.w & EXACT_TEXEL) != 0u && (fret_globals.flags & FRET_EXACT_GLYPH_GRID) != 0u) {
        let coord = clamp(vec2<i32>(pos), vec2<i32>(texel_min), vec2<i32>(texel_max) - vec2<i32>(1));
        texel = textureLoad(atlas, coord, 0);
    } else if world {
        texel = fret_sample_raster_tile(atlas, atlas_sampler, pos, texel_min, texel_max, dx, dy);
    } else {
        texel = textureSampleLevel(atlas, atlas_sampler, pos / vec2<f32>(textureDimensions(atlas)), 0.0);
    }
    let clip = fret_glyph_clip(input, refs);
    if clip == 0.0 { discard; }
    let kind = refs.w & GLYPH_KIND_MASK;
    return fret_glyph_output(input, refs, select(texel.r, texel.a, kind == COLOR_TINT_MASK || kind == COLOR_BITMAP), 0.0, clip, texel);
}

// --- distance glyph ---
fn fret_median3(r: f32, g: f32, b: f32) -> f32 {
    return max(min(r, g), min(max(r, g), b));
}

fn fret_glyph_distance_texel(pos: vec2<f32>, high: vec2<f32>, layer: i32) -> vec4<f32> {
    // Keep subtexel distance precision for the gradient and its AA derivative.
    let center = pos - 0.5;
    let first = vec2<i32>(floor(center));
    let last = min(first + 1, vec2<i32>(high) - 1);
    let weight = fract(center);
    let top = mix(textureLoad(distance_atlas, first, layer, 0),
                  textureLoad(distance_atlas, vec2<i32>(last.x, first.y), layer, 0), weight.x);
    let bottom = mix(textureLoad(distance_atlas, vec2<i32>(first.x, last.y), layer, 0),
                     textureLoad(distance_atlas, last, layer, 0), weight.x);
    return mix(top, bottom, weight.y);
}

fn fret_glyph_field(raw: vec4<f32>, mtsdf: bool) -> f32 {
    if !mtsdf { return raw.r; }
    let msdf = fret_median3(raw.r, raw.g, raw.b);
    return select(msdf, raw.a, abs(msdf - raw.a) > 0.25);
}

fn fret_glyph_distance_mask(raw: vec4<f32>, mtsdf: bool, aa: f32, distance_scale: f32, reach: f32, effects: vec3<f32>) -> f32 {
    let field = fret_glyph_field(raw, mtsdf);
    // The median derivative can jump along edge extensions. Convert alpha
    // using the projected scale of the baked field, independently of RGB.
    let sd = (select(raw.r, raw.a, mtsdf) - 128.0 / 255.0) * distance_scale;
    var mask = saturate((field - 128.0 / 255.0) / aa + 0.5);
    // A centered stroke has two edges. Soften the ring itself when a
    // shadow pass requests both effects, preserving the hollow interior.
    if effects.x > 0.0 {
        mask = saturate(sd + effects.x + 0.5) - saturate(sd - effects.x + 0.5);
    }
    if effects.y > 0.0 {
        let width = min(max(0.5, effects.y), max(reach - effects.x, 1e-4));
        mask = smoothstep(-width, width, sd + effects.x);
        if effects.x > 0.0 {
            mask -= smoothstep(-width, width, sd - effects.x);
        }
    }
    if effects.z > 0.0 {
        let edge = sd + effects.x;
        let width = min(effects.z, max(reach - effects.x, 1e-4));
        // Join the halo to the opaque side of the AA ramp. Taper inside
        // the stroke so a hollow outline keeps its transparent center.
        let halo = smoothstep(-width, 0.0, edge) * saturate(1.5 - edge);
        mask = max(mask, halo);
    }
    return mask;
}

@fragment
fn fs_distance(input: FretVertex) -> @location(0) vec4<f32> {
    let refs = fret_instances[input.instance + 2u];
    let low = vec2<f32>(vec2<u32>(refs.y & 0xffffu, refs.y >> 16u));
    let high = vec2<f32>(vec2<u32>(refs.z & 0xffffu, refs.z >> 16u));
    let center = mix(low, high, input.unit);
    let dx = dpdx(center);
    let dy = dpdy(center);
    let pos = clamp(center, low + 0.5, high - 0.5);
    let size = vec2<f32>(textureDimensions(distance_atlas));
    let layer = i32((refs.w >> 16u) & 0xffu);
    let spread_texels = f32((refs.w >> 24u) & 0xffu);
    let spread = select(6.0, spread_texels, spread_texels > 0.0);
    let mtsdf = (refs.w & DISTANCE_MTSDF) != 0u;
    var effects = vec3<f32>(0.0);
    var gradient = false;
    if (refs.w & GLYPH_AUX) != 0u {
        let base = fret_aux_record(refs.x);
        gradient = fret_instances[base].y != 0u;
        effects = vec3<f32>(fret_float_word(base).zw, fret_float_word(base + 1u).x);
    }
    var raw: vec4<f32>;
    if gradient { raw = fret_glyph_distance_texel(pos, high, layer); }
    else { raw = textureSampleLevel(distance_atlas, atlas_sampler, pos / size, layer, 0.0); }
    let logical_per_pixel = max(length(dpdx(input.point)), length(dpdy(input.point)));
    effects /= max(logical_per_pixel, 1e-4);
    let field = fret_glyph_field(raw, mtsdf);
    let derivative = select(fwidth(field), fwidthFine(field), gradient);
    let major = max(max(length(dx), length(dy)), 1e-4);
    let minor = abs(dx.x * dy.y - dx.y * dy.x) / major;
    let screen_px_range = 2.0 * spread / major;
    let world = (fret_globals.flags & FRET_WORLD_RASTER_FILTER) != 0u;
    let far = select(0.0, 1.0 - smoothstep(1.0, 4.0, screen_px_range), world);
    let footprint = min(1.0, 1.0 / max(screen_px_range, 1e-4));
    let aa = max(mix(derivative, footprint, far), 1.0 / 255.0);
    // Leave the last texel transparent even when a requested blur exceeds the field.
    let reach = max(spread - 1.0, 1e-4) / major;
    let distance_scale = spread * (255.0 / 127.0) / major;
    var mask = fret_glyph_distance_mask(raw, mtsdf, aa, distance_scale, reach, effects);
    if world && major > 1.25 && major > 2.0 * minor {
        let a = (3.0 * dx + dy) * 0.125;
        let b = (3.0 * dy - dx) * 0.125;
        mask = 0.0;
        for (var i = 0u; i < 4u; i++) {
            let delta = select(a, b, i >= 2u) * select(1.0, -1.0, (i & 1u) != 0u);
            let uv = clamp(center + delta, low + 0.5, high - 0.5) / size;
            let tap = textureSampleLevel(distance_atlas, atlas_sampler, uv, layer, 0.0);
            mask += 0.25 * fret_glyph_distance_mask(tap, mtsdf, aa, distance_scale, reach, effects);
        }
    }
    let clip = fret_glyph_clip(input, refs);
    if clip == 0.0 { discard; }
    return fret_glyph_output(input, refs, mask, (select(raw.r,raw.a,mtsdf) - 128.0 / 255.0) * distance_scale, clip, raw);
}
