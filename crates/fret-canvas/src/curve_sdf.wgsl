// Degree reduction follows the pixel-error budgeting of Wang's formula, as used in
// Skia's src/gpu/tessellate/WangsFormula.h. Here the third difference, rather than
// the second difference, controls the cubic-to-quadratic bound. Matching both
// endpoints and the midpoint leaves d*t*(t-0.5)*(t-1), where d is the cubic coefficient.
// Its maximum norm is |d|*sqrt(3)/36. Equal-parameter subdivision divides d by n^3.
// Quadratic distance minimizes |Q(t)-p|^2 using the cubic stationarity equation
// (see Inigo Quilez, https://iquilezles.org/articles/distfunctions2d/).

const CURVE_ERROR: f32 = 0.04811252243;
const CURVE_TOLERANCE: f32 = 0.03125;
const CURVE_MAX_PIECES: f32 = 64.0;
const CURVE_NO_CAP_FACE: u32 = 2u;

struct CurvePoints {
    start: vec2<f32>,
    first: vec2<f32>,
    second: vec2<f32>,
    end: vec2<f32>,
}

fn curve_eval(points: CurvePoints, fraction: f32) -> vec2<f32> {
    let left = mix(points.start, points.first, fraction);
    let middle = mix(points.first, points.second, fraction);
    let right = mix(points.second, points.end, fraction);
    return mix(mix(left, middle, fraction), mix(middle, right, fraction), fraction);
}

fn curve_stationary(coefficients: vec4<f32>, fraction: f32) -> f32 {
    return ((coefficients.x * fraction + coefficients.y) * fraction + coefficients.z) * fraction
        + coefficients.w;
}

fn curve_extrema(coefficients: vec4<f32>) -> vec2<f32> {
    let leading = coefficients.x;
    let middle = coefficients.y;
    let constant = coefficients.z;
    let discriminant = middle * middle - 3.0 * leading * constant;
    if leading <= 0.0 || discriminant <= 0.0 {
        return vec2<f32>(0.0);
    }
    let root = sqrt(discriminant);
    let stable = -middle - select(-root, root, middle >= 0.0);
    let first = stable / (3.0 * leading);
    let second = constant / stable;
    return clamp(vec2<f32>(min(first, second), max(first, second)), vec2<f32>(0.0), vec2<f32>(1.0));
}

fn curve_quadratic_interior_distance(
    start: vec2<f32>, control: vec2<f32>, end: vec2<f32>, excluded_ends: vec2<bool>,
) -> f32 {
    let linear = 2.0 * (control - start);
    let quadratic = (end - control) - (control - start);
    let extent = max(abs(start), max(abs(linear), abs(quadratic)));
    let scale = max(max(extent.x, extent.y), 1e-12);
    let origin = start / scale;
    let normalized_linear = linear / scale;
    let normalized_quadratic = quadratic / scale;
    let coefficients = vec4<f32>(
        2.0 * dot(normalized_quadratic, normalized_quadratic),
        3.0 * dot(normalized_quadratic, normalized_linear),
        dot(normalized_linear, normalized_linear) + 2.0 * dot(normalized_quadratic, origin),
        dot(normalized_linear, origin),
    );
    let extrema = curve_extrema(coefficients);
    let cuts = vec4<f32>(0.0, extrema, 1.0);
    let end_stationary = 2.0 * dot(end / scale, (end - control) / scale);
    var best = 3.402823e38;
    for (var interval = 0u; interval < 3u; interval += 1u) {
        var low = cuts[interval];
        var high = cuts[interval + 1u];
        if low >= high || (excluded_ends.x && low == 0.0) || (excluded_ends.y && high == 1.0)
            || curve_stationary(coefficients, low) >= 0.0
            || select(curve_stationary(coefficients, high), end_stationary, high == 1.0) <= 0.0 {
            continue;
        }
        // Between consecutive extrema the stationarity polynomial is monotonic.
        // Only negative-to-positive crossings can minimize squared distance.
        for (var refinement = 0u; refinement < 22u; refinement += 1u) {
            let fraction = (low + high) * 0.5;
            if curve_stationary(coefficients, fraction) < 0.0 {
                low = fraction;
            } else {
                high = fraction;
            }
        }
        let fraction = (low + high) * 0.5;
        let nearest = origin + fraction * (normalized_linear + fraction * normalized_quadratic);
        best = min(best, length(nearest) * scale);
    }
    return best;
}

fn curve_tangent(endpoint: vec2<f32>, near: vec2<f32>, far: vec2<f32>, other: vec2<f32>) -> vec2<f32> {
    var tangent = near - endpoint;
    if all(tangent == vec2<f32>(0.0)) {
        tangent = far - endpoint;
    }
    if all(tangent == vec2<f32>(0.0)) {
        tangent = other - endpoint;
    }
    let extent = max(abs(tangent.x), abs(tangent.y));
    if extent == 0.0 { return vec2<f32>(0.0); }
    return normalize(tangent / extent);
}

fn curve_cap(endpoint: vec2<f32>, tangent: vec2<f32>, radius: f32, extension: f32) -> f32 {
    if all(tangent == vec2<f32>(0.0)) { return length(endpoint) - radius; }
    let outside = dot(endpoint, tangent);
    let across = abs(dot(endpoint, vec2<f32>(tangent.y, -tangent.x))) - radius;
    if outside < 0.0 { return length(vec2<f32>(-outside, max(across, 0.0))); }
    let far = outside - extension;
    return length(max(vec2<f32>(far, across), vec2<f32>(0.0))) + min(max(far, across), 0.0);
}

fn curve_interior_distance(points: CurvePoints, pieces: u32, radius: f32, limit: f32,
                           constraints: array<vec2<f32>, 2>, min_handle: f32, cap_face: u32) -> f32 {
    let spacing = 1.0 / f32(pieces);
    var best = limit;
    var start = points.start;
    var incoming = 0.0;
    for (var piece = 0u; piece < pieces; piece += 1u) {
        let end = select(curve_eval(points, f32(piece + 1u) * spacing), points.end, piece + 1u == pieces);
        let mid = curve_eval(points, (f32(piece) + 0.5) * spacing);
        var control = 2.0 * mid - mix(start, end, 0.5);
        if piece == 0u && any(constraints[0u] != vec2<f32>(0.0)) {
            let tangent = constraints[0u];
            control = start + tangent * max(dot(control - start, tangent), min_handle);
        }
        if piece + 1u == pieces && any(constraints[1u] != vec2<f32>(0.0)) {
            let tangent = constraints[1u];
            control = end + tangent * max(dot(control - end, tangent), min_handle);
        }
        let lower = min(min(start, control), end);
        let upper = max(max(start, control), end);
        if length(max(max(lower, -upper), vec2<f32>(0.0))) - radius <= best {
            // A subdivision point must minimize distance from both sides of the seam.
            if piece != 0u && incoming <= 0.0 && dot(start, control - start) >= 0.0 {
                best = min(best, length(start) - radius);
            }
            let excluded_ends = vec2<bool>(piece == 0u && cap_face == 0u,
                piece + 1u == pieces && cap_face == 1u);
            best = min(best, curve_quadratic_interior_distance(start, control, end, excluded_ends) - radius);
        }
        incoming = dot(end, end - control);
        start = end;
    }
    return best;
}

fn curve_at_query(points: CurvePoints, query: vec2<f32>) -> CurvePoints {
    return CurvePoints(points.start - query, points.first - query, points.second - query, points.end - query);
}

fn curve_distance(original: CurvePoints, query: vec2<f32>, radius: f32, cap: u32, scale: f32) -> f32 {
    let chord = original.end - original.start;
    let chord_squared = dot(chord, chord);
    let first = original.first - original.start;
    let second = original.second - original.start;
    let extension = select(0.0, radius, cap == 2u);
    if chord_squared > 0.0 && first.x * chord.y == first.y * chord.x
        && second.x * chord.y == second.y * chord.x {
        let a = dot(first, chord) / chord_squared;
        let b = dot(second, chord) / chord_squared;
        // The quadratic derivative stays nonnegative, so the geometry is a segment.
        if a >= 0.0 && b <= 1.0 && b - a >= -sqrt(a * (1.0 - b)) {
            let axis = chord * inverseSqrt(chord_squared);
            let start = original.start - query;
            let far = max(dot(start, axis), -dot(original.end - query, axis));
            let across = abs(dot(start, vec2<f32>(axis.y, -axis.x)));
            if cap == 0u { return length(vec2<f32>(max(far, 0.0), across)) - radius; }
            let edge = vec2<f32>(far - extension, across - radius);
            return length(max(edge, vec2<f32>(0.0))) + min(max(edge.x, edge.y), 0.0);
        }
    }
    let points = curve_at_query(original, query);
    let endpoints = array(points.start, points.end);
    var tangents = array(vec2<f32>(0.0), vec2<f32>(0.0));
    if cap != 0u {
        tangents[0u] = curve_tangent(original.start, original.first, original.second, original.end);
        tangents[1u] = curve_tangent(original.end, original.second, original.first, original.start);
    }
    let constraints = array(
        select(vec2<f32>(0.0), tangents[0u], all(original.start == original.first)),
        select(vec2<f32>(0.0), tangents[1u], all(original.end == original.second)));
    let constrained = any(constraints[0u] != vec2<f32>(0.0)) || any(constraints[1u] != vec2<f32>(0.0));
    let error = CURVE_ERROR + select(0.0, 0.140625, constrained);
    let third_difference = length(chord + 3.0 * (original.first - original.second));
    let estimate = pow(error * third_difference * scale / CURVE_TOLERANCE, 1.0 / 3.0);
    let pieces = u32(clamp(ceil(estimate), 1.0, CURVE_MAX_PIECES));
    let count = f32(pieces);
    let min_handle = third_difference / (32.0 * count * count * count);
    let endpoint_distance = min(curve_cap(points.start, tangents[0u], radius, extension),
        curve_cap(points.end, tangents[1u], radius, extension));
    var best = curve_interior_distance(points, pieces, radius, endpoint_distance,
        constraints, min_handle, CURVE_NO_CAP_FACE);

    // The finite cap face limits inward AA only where another part of the stroke leaves it exposed.
    for (var index = 0u; index < 2u; index += 1u) {
        let tangent = tangents[index];
        let endpoint = endpoints[index];
        let plane = dot(endpoint, tangent) - extension;
        let across = abs(dot(endpoint, vec2<f32>(tangent.y, -tangent.x)));
        if all(tangent == vec2<f32>(0.0)) || plane > 0.0 || plane <= best || across > radius {
            continue;
        }
        let shift = tangent * plane;
        let other = 1u - index;
        let other_distance = curve_cap(endpoints[other] - shift, tangents[other], radius, extension);
        if other_distance >= 0.0
            && curve_interior_distance(curve_at_query(points, shift), pieces, radius, 0.0,
                constraints, min_handle, index) >= 0.0 {
            best = plane;
        }
    }
    return best;
}

fn curve_join_distance(outline: CurvePoints) -> f32 {
    let points = array(outline.start, outline.first, outline.second, outline.end);
    var best = 3.402823e38;
    var positive = true;
    var negative = true;
    for (var index = 0u; index < 4u; index += 1u) {
        let start = points[index];
        let end = points[(index + 1u) % 4u];
        let edge = end - start;
        let size = dot(edge, edge);
        if size > 0.0 {
            let nearest = start + edge * clamp(-dot(start, edge) / size, 0.0, 1.0);
            best = min(best, dot(nearest, nearest));
        }
        let side = start.x * end.y - start.y * end.x;
        positive = positive && side >= 0.0;
        negative = negative && side <= 0.0;
    }
    return sqrt(best) * select(1.0, -1.0, positive || negative);
}

fn curve_half_color(word: u32) -> f32 {
    let sign = (word & 0x8000u) << 16u;
    let exponent = (word >> 10u) & 31u;
    let fraction = word & 1023u;
    if exponent == 0u {
        return bitcast<f32>(sign | 0x33800000u) * f32(fraction);
    }
    return bitcast<f32>(sign | ((exponent + 112u) << 23u) | (fraction << 13u));
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    return fret_quad_vertex(vertex, instance, 0.0);
}

@fragment
fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let item = fret_instances[input.instance];
    let clip = fret_clip_coverage(input, item.clip);
    let first_pair = fret_material_payload_vec4(item, 0u);
    let second_pair = fret_material_payload_vec4(item, 1u);
    let stroke = item.payload[2u];
    let points = CurvePoints(first_pair.xy, first_pair.zw, second_pair.xy, second_pair.zw);
    let dx = dpdx(input.point);
    let dy = dpdy(input.point);
    // The largest singular value of the inverse local-to-pixel transform bounds the AA fringe.
    let footprint = mat2x2<f32>(dx, dy);
    let span = vec2<f32>(dot(dx, dx), dot(dy, dy));
    let shear = dot(dx, dy);
    let trace = span.x + span.y;
    let spread = length(vec2<f32>(span.x - span.y, 2.0 * shear));
    let pixel = max(sqrt(0.5 * (trace + spread)), 1e-5);
    let area = max(abs(determinant(footprint)), 1e-10);
    let min_pixel = min(pixel, max(area / pixel, 1e-5));
    let cap = stroke.y;
    var attenuation = 1.0;
    var distance: f32;
    if cap == 3u {
        distance = curve_join_distance(curve_at_query(points, input.point));
    } else {
        let radius = bitcast<f32>(stroke.x);
        let base_aa = max(min_pixel, 1e-5);
        let eff_radius = max(radius, 0.5 * base_aa);
        attenuation = clamp(2.0 * radius / base_aa, 0.0, 1.0);
        distance = curve_distance(points, input.point, eff_radius, cap, pixel / area);
    }
    let gradient = length(vec2<f32>(dpdx(distance), dpdy(distance)));
    let aa = clamp(gradient, min_pixel, pixel);
    let coverage = clamp(0.5 - distance / aa, 0.0, 1.0) * attenuation * clip * fret_material_opacity(item);
    let color = vec4<f32>(curve_half_color(stroke.z), curve_half_color(stroke.z >> 16u),
        curve_half_color(stroke.w), curve_half_color(stroke.w >> 16u));
    return fret_target_color(fret_premultiply(color) * coverage);
}
