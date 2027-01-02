
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    let item = fret_instances[i];
    let p0 = fret_material_payload_vec4(item, 0u);
    let p1 = fret_material_payload_vec4(item, 1u);
    let a = p0.xy;
    let b = p0.zw;
    let ab = b - a;
    let len = max(length(ab), 1e-4);
    let dir = ab / len;
    let norm = vec2f(-dir.y, dir.x);
    let scale = max(p1.y, 0.25);
    let half_w = max(p1.x, 0.5 / scale);
    let pad = half_w + 1.0 / scale;
    let start_extra = select(0.0, half_w * abs(p1.z - 10.0), p1.z >= 1.5);
    let end_extra = select(0.0, half_w * abs(p1.w - 10.0), p1.w >= 1.5);
    let unit = vec2f(f32(v >> 1u), f32(v & 1u));
    let along = mix(-pad - start_extra, len + pad + end_extra, unit.x);
    let across = mix(-pad, pad, unit.y);
    let point = a + dir * along + norm * across;
    return fret_vertex(point, unit, i);
}

fn wire_cap_sd(
    axial: f32,
    side: f32,
    half_w: f32,
    mode: f32,
    is_start: bool,
) -> f32 {
    // mode < 0.5: AA butt cap; 0.5..1.5: round join; >= 1.5: half-open bisector miter/seam with k = mode - 10.0.
    let perp = abs(side);
    let sd_line = perp - half_w;
    let q = vec2f(axial, sd_line);
    let sd_butt = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0);
    let sd_round = length(vec2f(max(axial, 0.0), perp)) - half_w;
    let k = mode - 10.0;
    let signed_plane = select(axial + k * side, -axial + k * side, is_start);
    let seam_out = select(signed_plane >= 0.0, signed_plane < 0.0, is_start);
    let sd_seam = select(sd_line, 1e4, seam_out);
    return select(select(sd_butt, sd_round, mode >= 0.5), sd_seam, mode >= 1.5);
}

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let clip_cov = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    let p0 = fret_material_payload_vec4(item, 0u);
    let p1 = fret_material_payload_vec4(item, 1u);
    let col_a = fret_material_payload_vec4(item, 2u);
    let col_b = fret_material_payload_vec4(item, 3u);

    let pos = input.point;
    let a = p0.xy;
    let b = p0.zw;
    let ab = b - a;
    let len = max(length(ab), 1e-4);
    let dir = ab / len;
    let pa = pos - a;
    let proj = dot(pa, dir);
    let side = -pa.x * dir.y + pa.y * dir.x;
    let t = clamp(proj / len, 0.0, 1.0);
    let scale = max(p1.y, 0.25);
    let half_w = max(p1.x, 0.5 / scale);
    let attenuation = clamp(2.0 * p1.x * scale, 0.0, 1.0);

    let pb = pos - b;
    let side_end = -pb.x * dir.y + pb.y * dir.x;
    let sd_start = wire_cap_sd(-proj, side, half_w, p1.z, true);
    let sd_end = wire_cap_sd(dot(pb, dir), side_end, half_w, p1.w, false);
    let sd = max(sd_start, sd_end);

    let stroke_cov = fret_edge_coverage(sd, 1.0 / scale) * attenuation;
    // Interpolate in premultiplied linear RGBA so transparent endpoints never bleed chroma.
    let premul_a = vec4f(col_a.rgb * col_a.a, col_a.a);
    let premul_b = vec4f(col_b.rgb * col_b.a, col_b.a);
    let premul = mix(premul_a, premul_b, t);
    return fret_target_color(premul * (stroke_cov * clip_cov));
}
