const OUTSET_AA_FLAG: u32 = 2u;
const RING_FLAG: u32 = 4u;
const PROJECTED_AA_FLAG: u32 = 8u;

fn static_quad_vertex(vertex: u32, word: u32, style: vec4<f32>, flags: u32) -> FretVertex {
    var pad = style.w;
    if (flags & OUTSET_AA_FLAG) != 0u {
        pad += 1.5 / max(fret_globals.scale_factor, 0.00001);
    }
    let bounds = fret_float_word(word);
    let base = fret_vertex_from_bounds(vertex, word, bounds, vec2<f32>(pad));
    if (flags & PROJECTED_AA_FLAG) != 0u {
        return pad_projected_vertex(base, bounds.zw);
    }
    return base;
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    let word = instance * 4u;
    let style = fret_float_word(word + 2u);
    return static_quad_vertex(vertex, word, style, bitcast<u32>(style.y));
}

@vertex
fn vs_scroll(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    let word = instance * 4u;
    let style = fret_float_word(word + 2u);
    let flags = bitcast<u32>(style.y);
    let refs = fret_instances[word + 3u];
    if refs.w != 0u && (flags & RING_FLAG) == 0u {
        return scroll_vertex(vertex, word, refs);
    }
    return static_quad_vertex(vertex, word, style, flags);
}

fn scroll_bounds(word: u32, offset: vec4<f32>) -> vec4<f32> {
    let edges = fret_float_word(word);
    let remainder = fret_float_word(fret_aux_record(fret_instances[word + 2u].x));
    let shift = offset.xyxy;
    let sum = edges + shift;
    // Recover the roundoff from adding the high parts before testing the half-pixel edge.
    let added = sum - edges;
    let error = (edges - (sum - added)) + (shift - added);
    let whole = floor(sum);
    let snapped = whole + select(vec4<f32>(0.0), vec4<f32>(1.0),
                                 error + (remainder + offset.zwzw) >= whole + 0.5 - sum);
    return vec4<f32>(snapped.xy, max(vec2<f32>(1.0), snapped.zw - snapped.xy))
        / fret_globals.scale_factor;
}

fn scroll_vertex(vertex: u32, word: u32, refs: vec4<u32>) -> FretVertex {
    let offset = fret_float_word(fret_aux_record(refs.w));
    let bounds = scroll_bounds(word, offset);
    let projected = any(offset != vec4<f32>(0.0));
    let pad = select(vec2<f32>(0.0), projected_max_pad(bounds.zw), projected);
    var clip_rect = fret_viewport_clip();
    if refs.x != 0u {
        clip_rect = fret_clips[refs.x - 1u].rect;
    }
    if any(bounds.xy + bounds.zw + pad <= clip_rect.xy)
        || any(bounds.xy - pad >= clip_rect.zw) {
        let zero = vec2<f32>(0.0);
        let point = vec4<f32>(zero, 0.0, 1.0);
        return FretVertex(point, zero, zero, point, word);
    }
    let base = fret_vertex_from_bounds(vertex, word, bounds, vec2<f32>(0.0));
    if projected {
        return pad_projected_vertex(base, bounds.zw);
    }
    return base;
}

fn projected_max_pad(size: vec2<f32>) -> vec2<f32> {
    return clamp(size * 0.25, vec2<f32>(1.0), vec2<f32>(32.0));
}

fn pad_projected_vertex(base: FretVertex, size: vec2<f32>) -> FretVertex {
    let w = base.position.w;
    if w <= 0.0 || base.surface_position.w <= FRET_MIN_SURFACE_W { return base; }
    let axis_x = fret_globals.view_proj * fret_globals.local_transform[0];
    let axis_y = fret_globals.view_proj * fret_globals.local_transform[1];
    let ndc = base.position.xy / w;
    let pixel_scale = fret_globals.attachment_size * 0.5;
    // These are the screen-space Jacobian columns multiplied by clip w.
    let dx = (axis_x.xy - ndc * axis_x.w) * pixel_scale;
    let dy = (axis_y.xy - ndc * axis_y.w) * pixel_scale;
    let area = abs(dx.x * dy.y - dx.y * dy.x);
    if !(area > 0.0) { return base; }
    // Move to the intersection of the adjacent edges offset by 1.5 attachment pixels.
    let outward = 2.0 * base.unit - 1.0;
    let step = 1.5 * outward * vec2<f32>(length(dy), length(dx)) / area;
    // Invert the perspective divide to recover the local displacement on the same plane.
    let factor = 1.0 - dot(step, vec2<f32>(axis_x.w, axis_y.w));
    if !(factor > 0.0) { return base; }
    // Bound local fringe growth when the UI plane is nearly edge-on.
    let max_pad = projected_max_pad(size);
    let point = base.point + clamp(step * (w / factor), -max_pad, max_pad);
    let surface = fret_globals.local_transform * vec4<f32>(point, 0.0, 1.0);
    let position = fret_globals.view_proj * surface;
    if position.w > 0.0 && surface.w > FRET_MIN_SURFACE_W && all(abs(position) <= vec4<f32>(3.4e38)) {
        return FretVertex(position, point, base.unit, surface, base.instance);
    }
    return base;
}

@fragment
fn fs_simple(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let clip = fret_simple_clip_coverage(input, fret_instances[word + 3u].x);
    if clip == 0.0 { discard; }
    let opacity = fret_float_word(word + 2u).z;
    let fill = fret_premultiply(fret_float_word(word + 1u));
    let color = fill * (clip * opacity);
    fret_discard_transparent(color.a);
    return fret_dither_sdr(fret_target_color(color), input.position.xy);
}

@fragment
fn fs_simple_clipped(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let clip = fret_clip_coverage(input, fret_instances[word + 3u].x);
    if clip == 0.0 { discard; }
    let opacity = fret_float_word(word + 2u).z;
    let fill = fret_premultiply(fret_float_word(word + 1u));
    let color = fill * (clip * opacity);
    fret_discard_transparent(color.a);
    return fret_dither_sdr(fret_target_color(color), input.position.xy);
}

fn sdf_coverage(distance: f32, aa: f32) -> f32 {
    return clamp(0.5 - distance / aa, 0.0, 1.0);
}

fn inner_contour_coverage(p: vec2<f32>, half_size: vec2<f32>, radii: FretRadii,
                          elliptical: bool, exponent: f32, pixel_to_local: mat2x2<f32>) -> f32 {
    if elliptical {
        let contour = fret_padding_contour(p + half_size, half_size * 2.0, radii, exponent, pixel_to_local);
        return sdf_coverage(contour.x, contour.y);
    }
    let contour = fret_round_contour(p, half_size, radii.x, exponent, pixel_to_local);
    return sdf_coverage(contour.x, contour.y);
}

fn src_over(source: vec4<f32>, destination: vec4<f32>) -> vec4<f32> {
    return source + destination * (1.0 - source.a);
}

struct QuadContour {
    border: vec4<f32>,
    radii: vec4<f32>,
    widths: vec4<f32>,
    distance: f32,
    aa: f32,
    coverage: f32,
    inner_size: vec2<f32>,
    inner_p: vec2<f32>,
    inner_radii: FretRadii,
    inner_coverage: f32,
    elliptical: bool,
}

fn quad_contour(handle: u32, flags: u32, half_size: vec2<f32>, p: vec2<f32>,
                pixel_to_local: mat2x2<f32>) -> QuadContour {
    var border = vec4<f32>(0.0);
    var radii = vec4<f32>(0.0);
    var widths = vec4<f32>(0.0);
    if handle != 0u {
        let base = fret_aux_record(handle);
        border = fret_premultiply(fret_float_word(base));
        radii = min(fret_float_word(base + 1u), vec4<f32>(min(half_size.x, half_size.y)));
        widths = fret_float_word(base + 2u);
    }
    let exponent = fret_corner_exponent(flags);
    let contour = fret_round_contour(p, half_size, radii, exponent, pixel_to_local);
    let distance = contour.x;
    let aa = contour.y;
    let coverage = sdf_coverage(distance, aa);
    var inner_size = half_size;
    var inner_p = p;
    var inner_radii = FretRadii(radii, radii);
    var inner_coverage = coverage;
    let asymmetric = any(widths != widths.xxxx);
    let elliptical = asymmetric && any(radii > max(widths.xyyx, widths.zzww));
    if any(widths > vec4<f32>(0.0)) {
        inner_size -= 0.5 * (widths.xz + widths.yw);
        inner_p += 0.5 * (widths.yw - widths.xz);
        inner_coverage = 0.0;
        if all(inner_size > vec2<f32>(0.0)) {
            if elliptical {
                // Match FretClip's packed radius deductions. Straight edges keep the exact widths.
                let insets = vec4<f32>(fret_decode_inset(fret_encode_inset(widths.x)),
                                       fret_decode_inset(fret_encode_inset(widths.y)),
                                       fret_decode_inset(fret_encode_inset(widths.z)),
                                       fret_decode_inset(fret_encode_inset(widths.w)));
                inner_radii = fret_padding_radii(inner_size * 2.0, radii, insets);
            } else if asymmetric {
                inner_radii = FretRadii(vec4<f32>(0.0), vec4<f32>(0.0));
            } else {
                inner_radii = fret_padding_radii(inner_size * 2.0, radii, widths);
            }
            if !asymmetric && exponent > 2.0 {
                // Parallel SDF offset keeps uniform border thickness around superellipse corners
                // (shrinking R -> R - w thickens 45 deg corners by 2^(1/2 - 1/n), e.g. +21% at n=4.4).
                inner_coverage = min(sdf_coverage(distance + widths.x, aa), coverage);
            } else {
                inner_coverage = min(inner_contour_coverage(inner_p, inner_size, inner_radii,
                                                            elliptical, exponent, pixel_to_local), coverage);
            }
        }
    }
    return QuadContour(border, radii, widths, distance, aa, coverage, inner_size,
                       inner_p, inner_radii, inner_coverage, elliptical);
}

fn quad_contour_simple(handle: u32, flags: u32, half_size: vec2<f32>, p: vec2<f32>,
                       pixel_to_local: mat2x2<f32>) -> QuadContour {
    var border = vec4<f32>(0.0);
    var radii = vec4<f32>(0.0);
    var widths = vec4<f32>(0.0);
    if handle != 0u {
        let base = fret_aux_record(handle);
        border = fret_premultiply(fret_float_word(base));
        radii = min(fret_float_word(base + 1u), vec4<f32>(min(half_size.x, half_size.y)));
        widths = fret_float_word(base + 2u);
    }
    let exponent = fret_corner_exponent(flags);
    let contour = fret_round_contour(p, half_size, radii, exponent, pixel_to_local);
    let distance = contour.x;
    let aa = contour.y;
    let coverage = sdf_coverage(distance, aa);
    var inner_size = half_size;
    var inner_p = p;
    var inner_radii = FretRadii(radii, radii);
    var inner_coverage = coverage;
    let asymmetric = any(widths != widths.xxxx);
    if any(widths > vec4<f32>(0.0)) {
        inner_size -= 0.5 * (widths.xz + widths.yw);
        inner_p += 0.5 * (widths.yw - widths.xz);
        inner_coverage = 0.0;
        if all(inner_size > vec2<f32>(0.0)) {
            if asymmetric {
                inner_radii = FretRadii(vec4<f32>(0.0), vec4<f32>(0.0));
            } else {
                inner_radii = fret_padding_radii(inner_size * 2.0, radii, widths);
            }
            if !asymmetric && exponent > 2.0 {
                inner_coverage = min(sdf_coverage(distance + widths.x, aa), coverage);
            } else {
                let inner = fret_round_contour(inner_p, inner_size, inner_radii.x, exponent, pixel_to_local);
                inner_coverage = min(sdf_coverage(inner.x, inner.y), coverage);
            }
        }
    }
    return QuadContour(border, radii, widths, distance, aa, coverage, inner_size,
                       inner_p, inner_radii, inner_coverage, false);
}

@fragment
fn fs_rounded(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let style = fret_float_word(word + 2u);
    let bounds = fret_float_word(word);
    let half_size = bounds.zw * 0.5;
    let p = input.point - bounds.xy - half_size;
    let pixel_to_local = mat2x2<f32>(dpdx(p), dpdy(p));
    let clip = fret_clip_coverage(input, refs.x);
    if clip == 0.0 { discard; }
    let fill = fret_premultiply(fret_float_word(word + 1u));
    let shape = quad_contour(refs.y, bitcast<u32>(style.y), half_size, p, pixel_to_local);
    let band = max(shape.coverage - shape.inner_coverage, 0.0);
    let color = fill * shape.inner_coverage + src_over(shape.border, fill) * band;
    let faded = (color * clip) * style.z;
    fret_discard_transparent(faded.a);
    return fret_dither_sdr(fret_target_color(faded), input.position.xy);
}

fn erf7(input: f32) -> f32 {
    let x = clamp(input, -10.0, 10.0) * 1.128379167;
    let xx = x * x;
    let y = x + (0.24295 + (0.03395 + 0.0104 * xx) * xx) * (x * xx);
    return y * inverseSqrt(1.0 + y * y);
}

// Raph Levien's Gaussian-blurred rounded rectangle approximation.
// https://raphlinus.github.io/graphics/2020/04/21/blurred-rounded-rects.html
fn blurred_rounded_rect(p: vec2<f32>, size: vec2<f32>, radii: vec4<f32>, sigma: f32,
                        corner_exponent: f32) -> f32 {
    let s = max(sigma * sqrt(2.0), 0.00001);
    let min_edge = min(size.x, size.y);
    let radius = clamp(fret_corner_radius(p, radii), 0.0, 0.5 * min_edge);
    let r0 = min(length(vec2<f32>(radius, 1.15 * s)), 0.5 * min_edge);
    let r1 = min(length(vec2<f32>(radius, 2.0 * s)), 0.5 * min_edge);
    let exponent = 2.0 * r1 / max(r0, 0.00001);
    let scaled = size / (2.0 * s);
    let delta = 1.25 * s * (exp(-scaled.x * scaled.x) - exp(-scaled.y * scaled.y));
    let adjusted = size + vec2<f32>(min(delta, 0.0), -max(delta, 0.0));
    let peak = (max(adjusted.x, adjusted.y) - 0.5 * radius) / (2.0 * s);
    let q = abs(p) - 0.5 * adjusted + r1;
    let positive = max(q, vec2<f32>(0.0));
    let major = max(positive.x, positive.y);
    let minor = min(positive.x, positive.y);
    var outer = major;
    if minor > 0.0 {
        let ratio = minor / major;
        if ratio > 0.0 {
            // Normalize the corner distance so both power bases stay positive.
            outer = major * pow(1.0 + pow(ratio, exponent), 1.0 / exponent);
        }
    }
    var distance = outer + min(max(q.x, q.y), 0.0) - r1;
    if corner_exponent > 2.0 && radius > 0.0 && minor > 0.0 {
        distance = fret_superellipse_edge(positive, vec2<f32>(r1), exponent + (corner_exponent - 2.0)).x;
    }
    return clamp(0.5 * erf7(peak) * (erf7((min_edge + distance) / s) - erf7(distance / s)), 0.0, 1.0);
}

fn outer_shadow_mask(p: vec2<f32>, size: vec2<f32>, radii: vec4<f32>,
                     shadow: vec4<f32>, exponent: f32, pixel_to_local: mat2x2<f32>) -> f32 {
    let spread = shadow.w;
    let caster_size = size + 2.0 * spread;
    if any(caster_size <= vec2<f32>(0.0)) { return 0.0; }
    let caster_radii = max(radii + spread, vec4<f32>(0.0));
    let caster_point = p - shadow.xy;
    if shadow.z == 0.0 {
        let contour = fret_round_contour(caster_point, 0.5 * caster_size, caster_radii, exponent, pixel_to_local);
        return sdf_coverage(contour.x, contour.y);
    }
    return blurred_rounded_rect(caster_point, caster_size, caster_radii, shadow.z, exponent);
}

fn inset_hole_mask(p: vec2<f32>, half_size: vec2<f32>, radii: FretRadii, elliptical: bool,
                   offset: vec2<f32>, spread: vec2<f32>, blur: f32, exponent: f32,
                   pixel_to_local: mat2x2<f32>) -> f32 {
    let hole_size = half_size - spread;
    if any(hole_size <= vec2<f32>(0.0)) { return 0.0; }
    let shifted = p - offset;
    let radius_x = max(radii.x - spread.x, vec4<f32>(0.0));
    let radius_y = max(radii.y - spread.y, vec4<f32>(0.0));
    if blur > 0.0 {
        return blurred_rounded_rect(shifted, 2.0 * hole_size, min(radius_x, radius_y), blur, exponent);
    }
    if elliptical && any(spread != vec2<f32>(0.0)) {
        let span = vec2<f32>(max(radius_x.x + radius_x.y, radius_x.w + radius_x.z),
                             max(radius_y.x + radius_y.w, radius_y.y + radius_y.z));
        let fit = 2.0 * hole_size / max(span, vec2<f32>(1e-20));
        let scale = min(1.0, min(fit.x, fit.y));
        return inner_contour_coverage(shifted, hole_size, FretRadii(radius_x * scale, radius_y * scale),
                                      true, exponent, pixel_to_local);
    }
    return inner_contour_coverage(shifted, hole_size, FretRadii(radius_x, radius_y),
                                  elliptical, exponent, pixel_to_local);
}

struct QuadShadows {
    outer: vec4<f32>,
    inset: vec4<f32>,
}

fn quad_shadows(shadow_base: u32, packed: u32, p: vec2<f32>, size: vec2<f32>,
                shape: QuadContour, inner_coverage: f32, exponent: f32,
                pixel_to_local: mat2x2<f32>) -> QuadShadows {
    let shadow_count = (packed >> 2u) & 15u;
    let inset_mask = (packed >> 16u) & 255u;
    let anisotropic_mask = packed >> 24u;
    let radii = shape.radii;
    let inner_p = shape.inner_p;
    let inner_size = shape.inner_size;
    let inner_radii = shape.inner_radii;
    let elliptical = shape.elliptical;
    var outer = vec4<f32>(0.0);
    var inset = vec4<f32>(0.0);
    for (var index = 0u; index < shadow_count; index += 1u) {
        let address = shadow_base + index * 2u;
        let shadow_color = fret_float_word(address);
        if shadow_color.a <= 0.0 { continue; }
        let shadow = fret_float_word(address + 1u);
        if (inset_mask & (1u << index)) == 0u {
            let weight = outer_shadow_mask(p, size, radii, shadow, exponent, pixel_to_local);
            outer = src_over(shadow_color * weight, outer);
        } else if inner_coverage > 0.0 {
            let anisotropic = (anisotropic_mask & (1u << index)) != 0u;
            let blur = select(shadow.z, 0.0, anisotropic);
            let spread = vec2<f32>(shadow.w, select(shadow.w, shadow.z, anisotropic));
            let hole = inset_hole_mask(inner_p, inner_size, inner_radii, elliptical || anisotropic,
                                       shadow.xy, spread, blur, exponent, pixel_to_local);
            var weight = 1.0 - hole;
            if blur == 0.0 {
                weight = max(inner_coverage - hole, 0.0) / inner_coverage;
            }
            inset = src_over(shadow_color * weight, inset);
        }
    }
    return QuadShadows(outer, inset);
}

fn single_outer_shadow(address: u32, p: vec2<f32>, size: vec2<f32>, radii: vec4<f32>,
                       flags: u32, pixel_to_local: mat2x2<f32>) -> vec4<f32> {
    let color = fret_float_word(address);
    if color.a <= 0.0 { return vec4<f32>(0.0); }
    return color * outer_shadow_mask(p, size, radii, fret_float_word(address + 1u),
                                     fret_corner_exponent(flags), pixel_to_local);
}

fn basic_color(shape: QuadContour, fill: vec4<f32>, padding_box: bool,
               outer: vec4<f32>) -> vec4<f32> {
    let border = select(src_over(shape.border, fill), shape.border, padding_box);
    let band = max(shape.coverage - shape.inner_coverage, 0.0);
    var color = fill * shape.inner_coverage + border * band;
    color += outer * max(1.0 - color.a, 0.0);
    return color;
}

@fragment
fn fs_shadow(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let style = fret_float_word(word + 2u);
    let flags = bitcast<u32>(style.y);
    let bounds = fret_float_word(word);
    let half_size = bounds.zw * 0.5;
    let p = input.point - bounds.xy - half_size;
    let pixel_to_local = mat2x2<f32>(dpdx(p), dpdy(p));
    let clip = fret_clip_coverage(input, refs.x);
    if clip == 0.0 { discard; }
    let fill = fret_premultiply(fret_float_word(word + 1u));
    let shape = quad_contour(refs.y, flags, half_size, p, pixel_to_local);
    var outer = vec4<f32>(0.0);
    if refs.z != 0u {
        outer = single_outer_shadow(fret_aux_record(refs.z) + 2u, p, bounds.zw, shape.radii, flags, pixel_to_local);
    }
    let faded = (basic_color(shape, fill, false, outer) * clip) * style.z;
    fret_discard_transparent(faded.a);
    return fret_dither_sdr(fret_target_color(faded), input.position.xy);
}

// Hardware sRGB encoders can disagree by a code near half-byte boundaries.
// For opaque gradients, resolve the dithered code before the attachment conversion.
// Allow interpolation noise at a fully covered edge. Partial coverage stays linear
// until blending completes.
fn quad_output(faded: vec4<f32>, position: vec2<f32>, gradient: bool) -> vec4<f32> {
    let color = fret_dither_sdr(fret_target_color(faded), position);
    if gradient && color.a >= 0.99999 && (fret_globals.flags & FRET_DITHER_HARDWARE_SRGB) != 0u {
        // Saturated sRGB codes are nonnegative. Match the CPU's upward half
        // thresholds in both transfer segments instead of WGSL ties-to-even.
        let encoded = floor(fret_linear_to_srgb(color.rgb) * 255.0 + 0.5) / 255.0;
        return vec4<f32>(fret_srgb_to_linear(encoded), color.a);
    }
    return color;
}

const PADDING_BOX_CLIP_FLAG: u32 = 2u;

@fragment
fn fs_decorated_flat(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let style = fret_float_word(word + 2u);
    let flags = bitcast<u32>(style.y);
    let bounds = fret_float_word(word);
    let half_size = bounds.zw * 0.5;
    let p = input.point - bounds.xy - half_size;
    let pixel_to_local = mat2x2<f32>(dpdx(p), dpdy(p));
    let clip = fret_simple_clip_coverage(input, refs.x);
    var fill = fret_premultiply(fret_float_word(word + 1u));
    var shape = quad_contour_simple(refs.y, flags, half_size, p, pixel_to_local);
    var outline = vec4<f32>(0.0);
    var padding_box = false;
    var gradient = false;
    if refs.z != 0u {
        let base = fret_aux_record(refs.z);
        let header = fret_instances[base + 1u];
        let packed = header.z;
        // A decoration with no paint bits is a solid inner outline. Its outer
        // edge coincides with the contour, but its host clip can differ.
        if packed == 0u {
            let ink = fret_float_word(base) * fret_rect_clip_coverage(input, refs.w);
            let inside = sdf_coverage(shape.distance + bitcast<f32>(header.x), shape.aa);
            let edges = vec3<f32>(shape.coverage, shape.inner_coverage, inside);
            let weights = floor(edges * 1024.0 + 0.5) / 1024.0;
            outline = ink * (weights.x - weights.z);
            shape.coverage = weights.x - outline.a;
            shape.inner_coverage = weights.y - ink.a * max(weights.y - weights.z, 0.0);
        }
        padding_box = (packed & PADDING_BOX_CLIP_FLAG) != 0u;
        gradient = header.w != 0u;
        if gradient {
            let amount = fret_linear_position(fret_float_word(base + 2u), p, bounds.zw);
            fill = fret_inline_color_basic(base + 2u, (packed >> 8u) & 15u, (packed >> 12u) & 3u, amount);
        }
    }
    let border = select(src_over(shape.border, fill), shape.border, padding_box);
    let band = max(shape.coverage - shape.inner_coverage, 0.0);
    let color = fill * shape.inner_coverage + border * band;
    let faded = (outline + color * clip) * style.z;
    fret_discard_transparent(faded.a);
    return quad_output(faded, input.position.xy, gradient);
}

@fragment
fn fs_decorated_basic(input: FretVertex) -> @location(0) vec4<f32> {
    let word = input.instance;
    let refs = fret_instances[word + 3u];
    let style = fret_float_word(word + 2u);
    let flags = bitcast<u32>(style.y);
    let bounds = fret_float_word(word);
    let half_size = bounds.zw * 0.5;
    let p = input.point - bounds.xy - half_size;
    let pixel_to_local = mat2x2<f32>(dpdx(p), dpdy(p));
    let clip = fret_clip_coverage(input, refs.x);
    var fill = fret_premultiply(fret_float_word(word + 1u));
    var shape = quad_contour(refs.y, flags, half_size, p, pixel_to_local);
    var outline = vec4<f32>(0.0);
    var outer = vec4<f32>(0.0);
    var padding_box = false;
    var gradient = false;
    if refs.z != 0u {
        let base = fret_aux_record(refs.z);
        let header = fret_instances[base + 1u];
        let packed = header.z;
        // A decoration with no paint bits is a solid inner outline. Its outer
        // edge coincides with the contour, but its host clip can differ.
        if packed == 0u {
            let ink = fret_float_word(base) * fret_clip_coverage(input, refs.w);
            let inside = sdf_coverage(shape.distance + bitcast<f32>(header.x), shape.aa);
            let edges = vec3<f32>(shape.coverage, shape.inner_coverage, inside);
            let weights = floor(edges * 1024.0 + 0.5) / 1024.0;
            outline = ink * (weights.x - weights.z);
            shape.coverage = weights.x - outline.a;
            shape.inner_coverage = weights.y - ink.a * max(weights.y - weights.z, 0.0);
        }
        padding_box = (packed & PADDING_BOX_CLIP_FLAG) != 0u;
        gradient = header.w != 0u;
        if gradient {
            let amount = fret_linear_position(fret_float_word(base + 2u), p, bounds.zw);
            fill = fret_inline_color_basic(base + 2u, (packed >> 8u) & 15u, (packed >> 12u) & 3u, amount);
        }
        if (packed & 4u) != 0u {
            outer = single_outer_shadow(base + 2u + header.w, p, bounds.zw, shape.radii, flags, pixel_to_local);
        }
    }
    let faded = (outline + basic_color(shape, fill, padding_box, outer) * clip) * style.z;
    fret_discard_transparent(faded.a);
    return quad_output(faded, input.position.xy, gradient);
}

const PATTERN_SHIFT: u32 = 4u;
const INDEXED_GRADIENT_FLAG: u32 = 1u << 6u;
const PATTERN_WAVY: u32 = 1u;
const PATTERN_DOTTED: u32 = 2u;
const DASHED_FLAG: u32 = 1u;
const PER_SIDE_BORDER_COLOR_FLAG: u32 = 1u << 14u;
const BORDER_GRADIENT_FLAG: u32 = 1u << 15u;

struct GradientPayload {
    header: u32,
    angle: f32,
    center: vec2<f32>,
    colors: array<vec4<f32>, 8>,
    positions: array<f32, 8>,
}

@group(1) @binding(0) var<storage, read> gradients: array<GradientPayload>;

// Keep the correlated ring and box weights exactly representable in binary16
// isolated attachments, matching the CPU rasterizer's coverage precision.
fn ring_coverage(coverage: f32) -> f32 {
    return floor(coverage * 1024.0 + 0.5) / 1024.0;
}

fn dash_coverage(p: vec2<f32>, size: vec2<f32>, radii: vec4<f32>, widths: vec4<f32>,
                 pixel: f32, aa: f32, exponent: f32) -> f32 {
    // Measure clockwise along straight edges and approximate the corner arc length.
    let quarter = 1.570796327;
    var arc = quarter;
    if exponent > 2.0 {
        let diagonal = pow(0.5, 1.0 / exponent);
        // The two chords through the diagonal approximate the smoothed arc.
        arc += 2.0 * (length(vec2<f32>(1.0 - diagonal, diagonal)) - 0.765366865);
    }
    let top_end = size.x - (radii.x + radii.y);
    let right_length = size.y - (radii.y + radii.z);
    let bottom_length = size.x - (radii.z + radii.w);
    let left_length = size.y - (radii.w + radii.x);
    let right_start = top_end + arc * radii.y;
    let right_end = right_start + right_length;
    let bottom_start = right_end + arc * radii.z;
    let bottom_end = bottom_start + bottom_length;
    let left_start = bottom_end + arc * radii.w;
    let left_end = left_start + left_length;
    let perimeter = left_end + arc * radii.x;
    let edge = abs(p) - size * 0.5;
    let q = edge + fret_corner_radius(p, radii);
    let pos = p + size * 0.5;
    var along: f32;
    if all(q > vec2<f32>(0.0)) {
        var angle = atan2(q.y, q.x);
        if exponent > 2.0 { angle *= arc / quarter; }
        if p.y < 0.0 {
            along = select(left_end + angle * radii.x,
                           top_end + (arc - angle) * radii.y, p.x >= 0.0);
        } else {
            along = select(bottom_end + (arc - angle) * radii.w,
                           right_end + angle * radii.z, p.x >= 0.0);
        }
    } else if edge.y >= edge.x {
        along = select(bottom_start + clamp(size.x - radii.z - pos.x, 0.0, bottom_length),
                       clamp(pos.x - radii.x, 0.0, top_end), p.y < 0.0);
    } else {
        along = select(left_start + clamp(size.y - radii.w - pos.y, 0.0, left_length),
                       right_start + clamp(pos.y - radii.y, 0.0, right_length), p.x >= 0.0);
    }
    let width = max(max(widths.x, widths.y), max(widths.z, widths.w));
    // WGSL round uses the same nearest-even tie rule as the CPU rasterizer.
    let count = max(round(perimeter / max(6.0 * pixel, 4.0 * width)), 1.0);
    let period = max(perimeter / count, 0.00001);
    let phase = abs(fract(along / period + 0.5) - 0.5);
    return sdf_coverage((phase - 0.3) * period, aa);
}

fn premultiplied_oklab(color: vec4<f32>) -> vec4<f32> {
    if color.a <= 0.0 { return vec4<f32>(0.0); }
    let rgb = color.rgb / color.a;
    let lms = vec3<f32>(
        dot(rgb, vec3<f32>(0.4122214708, 0.5363325363, 0.0514459929)),
        dot(rgb, vec3<f32>(0.2119034982, 0.6806995451, 0.1073969566)),
        dot(rgb, vec3<f32>(0.0883024619, 0.2817188376, 0.6299787005)),
    );
    let root = pow(max(lms, vec3<f32>(0.0)), vec3<f32>(1.0 / 3.0));
    let lab = vec3<f32>(
        dot(root, vec3<f32>(0.2104542553, 0.7936177850, -0.0040720468)),
        dot(root, vec3<f32>(1.9779984951, -2.4285922050, 0.4505937099)),
        dot(root, vec3<f32>(0.0259040371, 0.7827717662, -0.8086757660)),
    );
    return vec4<f32>(lab * color.a, color.a);
}

fn premultiplied_srgb(color: vec4<f32>) -> vec4<f32> {
    if color.a <= 0.0 { return vec4<f32>(0.0); }
    let rgb = color.rgb / color.a;
    let cutoff = vec3<f32>(0.0031308);
    let encoded = select(1.055 * pow(max(rgb, cutoff), vec3<f32>(1.0 / 2.4)) - 0.055,
                         12.92 * rgb, rgb <= cutoff);
    return vec4<f32>(encoded * color.a, color.a);
}

fn underline_pattern_coverage(pattern: u32, packed: u32, p: vec2<f32>, size: vec2<f32>,
                              pixel_to_local: mat2x2<f32>) -> f32 {
    let period = max(f32(packed & 0xffffu) * (1.0 / 256.0), 0.5);
    let thickness = max(f32(packed >> 16u) * (1.0 / 256.0), 0.25);
    let half_thick = 0.5 * thickness;
    let u = p.x + 0.5 * size.x;
    let cap_aa = max(length(vec2<f32>(1.0, 0.0) * pixel_to_local), 0.00001);
    let cap_cov = sdf_coverage(abs(p.x) - 0.5 * size.x, cap_aa);
    let band_aa = max(length(vec2<f32>(0.0, 1.0) * pixel_to_local), 0.00001);
    let band_cov = sdf_coverage(abs(p.y) - 0.5 * size.y, band_aa);
    let box_cov = cap_cov * band_cov;
    if box_cov <= 0.0 { return 0.0; }
    if pattern == PATTERN_WAVY {
        // Cap amplitude relative to period so degenerate high-curvature ratios cannot
        // produce tangent-line ghost lobes, and multiply by vertical band AA coverage so
        // ink never bleeds into OUTSET_AA_FLAG padding.
        let amp = min(max(0.5 * size.y - half_thick, 0.0), 0.35 * period);
        let k = 6.283185307179586 / period;
        let theta = k * u;
        let y_wave = amp * sin(theta);
        let slope = amp * k * cos(theta);
        let inv_norm = inverseSqrt(1.0 + slope * slope);
        let dist = abs(p.y - y_wave) * inv_norm - half_thick;
        let normal = vec2<f32>(-slope * inv_norm, inv_norm);
        let aa = max(length(normal * pixel_to_local), 0.00001);
        return sdf_coverage(dist, aa) * box_cov;
    }
    let cell_x = u - (floor(u / period) + 0.5) * period;
    if pattern == PATTERN_DOTTED {
        let d_vec = vec2<f32>(cell_x, p.y);
        let dist = length(d_vec);
        var normal = vec2<f32>(1.0, 0.0);
        if dist > 0.00001 { normal = d_vec / dist; }
        let aa = max(length(normal * pixel_to_local), 0.00001);
        return sdf_coverage(dist - half_thick, aa) * box_cov;
    }
    let dash_half = 0.3 * period;
    let dx_cov = sdf_coverage(abs(cell_x) - dash_half, cap_aa);
    let dy_cov = sdf_coverage(abs(p.y) - half_thick, band_aa);
    return min(dx_cov, dy_cov) * box_cov;
}

fn indexed_gradient_fill(index: u32, p: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let header = gradients[index].header;
    let kind = header & 255u;
    let count = (header >> 8u) & 255u;
    let interpolation = header >> 16u;
    if kind > 2u || count < 2u || count > 8u || interpolation > 3u { return vec4<f32>(0.0); }
    let angle = gradients[index].angle;
    let center = gradients[index].center;
    var params = vec4<f32>(center, 0.5, 0.5);
    if kind == 0u {
        params = vec4<f32>(cos(angle), sin(angle), 0.0, 0.0);
    } else if kind == 2u {
        params.z = fract(angle * 0.15915494309189535);
    }
    let amount = fret_gradient_position(params, kind + 1u, p, size);
    var left = 0u;
    var right = 0u;
    var weight = 0.0;
    var offset = gradients[index].positions[0u];
    if amount >= offset {
        for (var stop = 1u; stop < count; stop += 1u) {
            let next = gradients[index].positions[stop];
            right = stop;
            if amount < next {
                weight = (amount - offset) / (next - offset);
                break;
            }
            left = stop;
            offset = next;
        }
    }
    let left_color = gradients[index].colors[left];
    let right_color = gradients[index].colors[right];
    if interpolation == 0u { return mix(left_color, right_color, weight); }
    if interpolation == 2u {
        let color = mix(premultiplied_srgb(left_color), premultiplied_srgb(right_color), weight);
        if color.a <= 0.0 { return vec4<f32>(0.0); }
        return vec4<f32>(fret_srgb_to_linear(color.rgb / color.a) * color.a, color.a);
    }
    var color: vec4<f32>;
    if interpolation == 3u {
        // Polar stops arrive in premultiplied Lab from the upload path.
        color = fret_mix_oklch_lab(left_color, right_color, weight);
    } else {
        color = mix(premultiplied_oklab(left_color), premultiplied_oklab(right_color), weight);
    }
    if color.a <= 0.0 { return vec4<f32>(0.0); }
    let rgb = max(fret_oklab_to_linear(color.rgb / color.a), vec3<f32>(0.0));
    return vec4<f32>(rgb * color.a, color.a);
}

struct QuadFragment {
    style: vec4<f32>,
    refs: vec4<u32>,
    size: vec2<f32>,
    p: vec2<f32>,
    pixel_to_local: mat2x2<f32>,
    clip: f32,
    ring_clip: f32,
    simple_scroll: bool,
}

fn quad_fragment(input: FretVertex) -> QuadFragment {
    let word = input.instance;
    var bounds = fret_float_word(word);
    let style = fret_float_word(word + 2u);
    let refs = fret_instances[word + 3u];
    var simple_scroll = false;
    let has_ring = (bitcast<u32>(style.y) & RING_FLAG) != 0u;
    if refs.w != 0u && !has_ring {
        let offset = fret_float_word(fret_aux_record(refs.w));
        bounds = scroll_bounds(word, offset);
        simple_scroll = refs.y == 0u && all(offset == vec4<f32>(0.0));
    }
    let size = bounds.zw;
    let p = input.point - bounds.xy - size * 0.5;
    // Derivatives must run before the clip discard.
    // Taking them on the smooth coordinates keeps both sides of a thin quad from cancelling.
    let pixel_to_local = mat2x2<f32>(dpdx(p), dpdy(p));
    let clip = fret_clip_coverage(input, refs.x);
    let ring_clip = fret_clip_coverage(input, select(0u, refs.w, has_ring));
    return QuadFragment(style, refs, size, p, pixel_to_local, clip, ring_clip, simple_scroll);
}

fn border_side(p: vec2<f32>, half_size: vec2<f32>, widths: vec4<f32>) -> u32 {
    let distances = vec4<f32>(p.x + half_size.x, half_size.x - p.x,
                              p.y + half_size.y, half_size.y - p.y);
    let t = select(vec4<f32>(1e30), distances / max(widths, vec4<f32>(1e-6)), widths > vec4<f32>(0.0));
    var side = 0u;
    for (var candidate = 1u; candidate < 4u; candidate += 1u) {
        if t[candidate] < t[side] { side = candidate; }
    }
    return side;
}

fn quad_color(input: FretVertex, quad: QuadFragment, initial_fill: vec4<f32>) -> vec4<f32> {
    let style = quad.style;
    let refs = quad.refs;
    let flags = bitcast<u32>(style.y);
    let size = quad.size;
    let half_size = size * 0.5;
    let p = quad.p;
    let pixel_to_local = quad.pixel_to_local;
    let clip = quad.clip;
    let has_ring = (flags & RING_FLAG) != 0u;
    if clip == 0.0 && !has_ring { discard; }
    var fill = initial_fill;
    var gradient = (flags & INDEXED_GRADIENT_FLAG) != 0u;
    if quad.simple_scroll {
        let color = fill * (clip * style.z);
        fret_discard_transparent(color.a);
        return quad_output(color, input.position.xy, gradient);
    }
    let pattern = (flags >> PATTERN_SHIFT) & 3u;
    if pattern != 0u {
        if refs.z != 0u {
            let base = fret_aux_record(refs.z);
            let packed = fret_instances[base + 1u].z;
            let kind = (packed >> 6u) & 3u;
            let stop_count = (packed >> 8u) & 15u;
            if kind != 0u {
                gradient = true;
                fill = fret_gradient_fill(base + 2u, kind, stop_count, (packed >> 12u) & 3u, p, size);
            }
        }
        let pattern_cov = underline_pattern_coverage(pattern, bitcast<u32>(style.x), p, size, pixel_to_local);
        let faded = fill * (pattern_cov * clip * style.z);
        fret_discard_transparent(faded.a);
        return quad_output(faded, input.position.xy, gradient);
    }
    let shape = quad_contour(refs.y, flags, half_size, p, pixel_to_local);
    var border = shape.border;
    let radii = shape.radii;
    let widths = shape.widths;
    let exponent = fret_corner_exponent(flags);
    let distance = shape.distance;
    let aa = shape.aa;
    var coverage = shape.coverage;
    var inner_coverage = shape.inner_coverage;
    if has_ring {
        coverage = ring_coverage(coverage);
        inner_coverage = ring_coverage(inner_coverage);
    }
    var inner_weight = inner_coverage;
    var box_weight = coverage;
    var dash = 1.0;
    var padding_box = false;
    var ring = vec4<f32>(0.0);
    var outer = vec4<f32>(0.0);
    var inset = vec4<f32>(0.0);
    if refs.z != 0u {
        let base = fret_aux_record(refs.z);
        let header = fret_instances[base + 1u];
        let packed = header.z;
        let dashed = (packed & DASHED_FLAG) != 0u;
        let gradient_border = (packed & BORDER_GRADIENT_FLAG) != 0u;
        padding_box = (!dashed || gradient_border) && (packed & PADDING_BOX_CLIP_FLAG) != 0u;
        let kind = (packed >> 6u) & 3u;
        let stop_count = (packed >> 8u) & 15u;
        if kind != 0u {
            gradient = true;
            fill = fret_gradient_fill(base + 2u, kind, stop_count, (packed >> 12u) & 3u, p, size);
        }
        if dashed && coverage > inner_coverage {
            let pixel = max(length(pixel_to_local[0]), length(pixel_to_local[1]));
            dash = dash_coverage(p, size, radii, widths, pixel, aa, exponent);
        }
        if has_ring && quad.ring_clip > 0.0 {
            let offset = bitcast<f32>(header.y);
            let width = bitcast<f32>(header.x);
            let far_edge = ring_coverage(sdf_coverage(distance - (offset + width), aa));
            let near_edge = ring_coverage(sdf_coverage(distance - offset, aa));
            let ring_color = fret_float_word(base) * quad.ring_clip;
            ring = ring_color * (far_edge - near_edge);
            // Subtract the ring's overlap with each contour before partitioning into
            // fill and border bands. Coincident AA edges share the same samples.
            let inner_overlap = min(inner_coverage, far_edge) - min(inner_coverage, near_edge);
            let box_overlap = min(coverage, far_edge) - min(coverage, near_edge);
            inner_weight -= ring_color.a * inner_overlap;
            box_weight -= ring_color.a * box_overlap;
        }
        let shadow_count = (packed >> 2u) & 15u;
        let shadow_base = base + 2u + header.w;
        if box_weight > inner_weight {
            let border_base = shadow_base + shadow_count * 2u;
            if gradient_border {
                let gradient_header = fret_instances[border_base].x;
                border = fret_gradient_fill(border_base + 1u, (gradient_header >> 6u) & 3u,
                                       (gradient_header >> 8u) & 15u, (gradient_header >> 12u) & 3u, p, size);
            } else if (packed & PER_SIDE_BORDER_COLOR_FLAG) != 0u {
                border = fret_float_word(border_base + border_side(p, half_size, widths));
            }
        }
        let shadows = quad_shadows(shadow_base, packed, p, size, shape, inner_coverage, exponent, pixel_to_local);
        outer = shadows.outer;
        inset = shadows.inset;
    }
    let band = max(box_weight - inner_weight, 0.0);
    let border_coverage = band * dash;
    let inner_fill = src_over(inset, fill) * inner_weight;
    var color = inner_fill + border * border_coverage;
    if !padding_box {
        color = inner_fill + src_over(border, fill) * border_coverage + fill * (band - border_coverage);
    }
    color += outer * max(1.0 - color.a - ring.a, 0.0);
    // Fade the entire quad after blending its premultiplied paint layers.
    let faded = (ring + color * clip) * style.z;
    fret_discard_transparent(faded.a);
    return quad_output(faded, input.position.xy, gradient);
}

@fragment
fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let fill = fret_premultiply(fret_float_word(input.instance + 1u));
    return quad_color(input, quad_fragment(input), fill);
}

@fragment
fn fs_gradient(input: FretVertex) -> @location(0) vec4<f32> {
    let quad = quad_fragment(input);
    var fill: vec4<f32>;
    if (bitcast<u32>(quad.style.y) & INDEXED_GRADIENT_FLAG) != 0u {
        let index = fret_instances[input.instance + 1u].x;
        fill = indexed_gradient_fill(index, quad.p, quad.size);
    } else {
        fill = fret_premultiply(fret_float_word(input.instance + 1u));
    }
    return quad_color(input, quad, fill);
}
