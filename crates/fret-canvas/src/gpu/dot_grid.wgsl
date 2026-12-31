
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}

fn fret_round_half_away(v: vec2f) -> vec2f {
    return sign(v) * floor(abs(v) + vec2f(0.5));
}

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let clip_cov = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    let p0 = fret_material_payload_vec4(item, 0u);
    let p1 = fret_material_payload_vec4(item, 1u);
    let minor_col = fret_material_payload_vec4(item, 2u);
    let major_col = fret_material_payload_vec4(item, 3u);

    let pos = input.unit * item.bounds.zw;
    let origin = p0.xy;
    let step_int = max(p0.z, 1.0);
    let step_frac = p1.w;
    let step_px = step_int + step_frac;
    let size = p0.w;
    let scale = max(p1.z, 0.25);

    let cell = fret_round_half_away((pos - origin) / step_px);
    // Evaluate origin + cell * step_frac first in a single FMA before adding exact integer
    // cell * step_int in a second FMA so Metal fast-math cannot fold step_frac back into step_px
    // or lose low bits of origin against large integer coordinates.
    let raw_center = fma(cell, vec2f(step_int), fma(cell, vec2f(step_frac), origin));
    let half = size * 0.5;
    let snapped_tl = fret_round_half_away((raw_center - vec2f(half)) * scale) / scale;
    let center = snapped_tl + vec2f(half);

    let dist = length(pos - center);
    let dot_cov = clamp(0.5 + (half - dist) * scale, 0.0, 1.0);
    let sx = cell.x + p1.x;
    let sy = cell.y + p1.y;
    let mx = abs(sx - 4.0 * round(sx * 0.25));
    let my = abs(sy - 4.0 * round(sy * 0.25));
    let is_major = (mx < 0.25) && (my < 0.25);
    let col = select(minor_col, major_col, is_major);
    let alpha = col.a * dot_cov * clip_cov;
    return fret_target_color(vec4f(col.rgb * alpha, alpha));
}
