// Append after QUAD_SHADER_PRELUDE and CURVE_SDF_SHADER_WGSL. Dispatch one workgroup
// per case and read its u32 at group 1, binding 0. Each value must be 1.
@group(1) @binding(0) var<storage, read_write> caps_result: array<u32>;

struct CapCase {
    shape: u32,
    cap: u32,
    query: vec2<f32>,
    distance: f32,
}

@compute @workgroup_size(1)
fn folded_caps_test(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let folded = CurvePoints(vec2<f32>(0.0), vec2<f32>(20.0, 0.0),
        vec2<f32>(10.0, 10.0), vec2<f32>(-30.0, 30.0));
    let reverse = CurvePoints(folded.end, folded.second, folded.first, folded.start);
    let center = vec2<f32>(-9.6, 19.2);
    let outside = vec2<f32>(-3.0, 0.0);
    let line = CurvePoints(vec2<f32>(0.0), vec2<f32>(4.0, 0.0),
        vec2<f32>(8.0, 0.0), vec2<f32>(12.0, 0.0));
    let overlap = CurvePoints(vec2<f32>(0.0), vec2<f32>(20.0, 0.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(-60.0, 3.0));
    let short = CurvePoints(vec2<f32>(0.0), vec2<f32>(0.125, 0.0),
        vec2<f32>(0.25, 0.0), vec2<f32>(0.375, 0.0));
    let stationary_start = CurvePoints(vec2<f32>(0.0), vec2<f32>(0.0),
        vec2<f32>(0.0), vec2<f32>(12.0, 0.0));
    let stationary_end = CurvePoints(vec2<f32>(0.0), vec2<f32>(2.0, 0.0),
        vec2<f32>(3.0, 0.0), vec2<f32>(3.0, 0.0));
    let diagonal = CurvePoints(vec2<f32>(0.0), vec2<f32>(0.0), vec2<f32>(0.2), vec2<f32>(24.0));
    let stationary = CurvePoints(vec2<f32>(0.0), vec2<f32>(0.0), vec2<f32>(1.0, 0.0), vec2<f32>(27.0, 1.0));
    let stationary_reverse = CurvePoints(stationary.end, stationary.second, stationary.first, stationary.start);
    let steep = CurvePoints(vec2<f32>(0.0), vec2<f32>(0.0), vec2<f32>(1.0, 0.0), vec2<f32>(27.0, 24.0));
    let steep_reverse = CurvePoints(steep.end, steep.second, steep.first, steep.start);
    let shapes = array(folded, reverse, line, overlap, short, stationary_start, stationary_end, diagonal,
        stationary, stationary_reverse, steep, steep_reverse);
    let cases = array(
        CapCase(0u, 1u, center, -2.0),
        CapCase(0u, 2u, center, -2.0),
        CapCase(1u, 1u, center, -2.0),
        CapCase(1u, 2u, center, -2.0),
        CapCase(0u, 1u, outside, 3.0),
        CapCase(0u, 2u, outside, 1.0),
        CapCase(2u, 1u, vec2<f32>(0.25, 0.0), -0.25),
        CapCase(2u, 1u, vec2<f32>(-0.25, 0.0), 0.25),
        CapCase(2u, 2u, vec2<f32>(-1.75, 0.0), -0.25),
        CapCase(2u, 2u, vec2<f32>(-2.25, 0.0), 0.25),
        CapCase(3u, 1u, vec2<f32>(0.23808, 0.738048), -2.0),
        CapCase(4u, 1u, vec2<f32>(0.125, 0.0), -0.125),
        CapCase(4u, 1u, vec2<f32>(-0.125, 0.0), 0.125),
        CapCase(4u, 2u, vec2<f32>(0.0, 0.0), -2.0),
        CapCase(5u, 1u, vec2<f32>(-1.0, 0.0), 1.0),
        CapCase(5u, 2u, vec2<f32>(-1.0, 0.0), -1.0),
        CapCase(6u, 1u, vec2<f32>(4.0, 0.0), 1.0),
        CapCase(6u, 2u, vec2<f32>(4.0, 0.0), -1.0),
        CapCase(7u, 0u, vec2<f32>(-1.5, -0.5), sqrt(2.5) - 2.0),
        CapCase(7u, 1u, vec2<f32>(-1.5, -0.5), sqrt(2.0)),
        CapCase(7u, 2u, vec2<f32>(-1.5, -0.5), sqrt(2.0) - 2.0),
        CapCase(8u, 1u, vec2<f32>(-1.0, 0.0), 1.0),
        CapCase(9u, 1u, vec2<f32>(-1.0, 0.0), 1.0),
        CapCase(8u, 2u, vec2<f32>(-1.0, 0.0), -1.0),
        CapCase(10u, 1u, vec2<f32>(0.5, -1.5), -0.419395),
        CapCase(10u, 1u, vec2<f32>(-0.5, -1.5), 0.5),
        CapCase(10u, 2u, vec2<f32>(0.5, -1.5), -0.419395),
        CapCase(10u, 2u, vec2<f32>(-2.5, -1.5), 0.5),
        CapCase(11u, 1u, vec2<f32>(0.5, -1.5), -0.419395),
        CapCase(11u, 1u, vec2<f32>(-0.5, -1.5), 0.5),
        CapCase(11u, 2u, vec2<f32>(0.5, -1.5), -0.419395),
        CapCase(11u, 2u, vec2<f32>(-2.5, -1.5), 0.5),
    );
    if invocation.x < 32u {
        let test = cases[invocation.x];
        let distance = curve_distance(shapes[test.shape], test.query, 2.0, test.cap, 1.0);
        caps_result[invocation.x] = select(0u, 1u, abs(distance - test.distance) < 0.001);
    }
}
