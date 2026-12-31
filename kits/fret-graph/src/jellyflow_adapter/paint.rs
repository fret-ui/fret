mod wire;

use fret_canvas::{Painter2D, Stroke};
use fret_render::{
    Affine2d, BorderWidths, ClipPolygon, ClipShape, Color, Corners, DrawCmd, DrawList, MaterialId,
    QuadPaint, Rect, SnapMode,
};
use jellyflow::{
    CanvasPalette, CanvasView, DebugOverlayScene, EdgeId, EdgeInkPlanOptions, EdgeVisualRole,
    FramePlan, MiniMapNodeStyle, MiniMapPalette, MiniMapScene, NodeId as JfNodeId, NodeLayoutItem,
    OffscreenIndicatorStyle, ViewPoint, ViewRect, resolve_exiting_node_style,
    resolve_indicator_geometry, resolve_minimap_node_ink,
};

use super::EdgeInk;

/// Stable custom material name for the procedural single-quad graph dot grid.
pub const GRAPH_GRID_MATERIAL: &str = "@fret_ui/graph/dot-grid";

/// Stable custom material name for batched zero-transform GPU graph wire segments.
pub const GRAPH_WIRE_MATERIAL: &str = "@fret_ui/graph/wire-segment";

/// WGSL source (append after `fret_render::QUAD_SHADER_PRELUDE`) that renders the adaptive
/// minor/major dot grid in a single batched quad, replacing thousands of per-dot `SdfQuad`s.
pub const GRAPH_GRID_SHADER_WGSL: &str = r"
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
";

/// WGSL source (append after `fret_render::QUAD_SHADER_PRELUDE`) that renders oriented graph
/// wire and minimap edge segments in a single batched draw call with tight oriented-quad vertex
/// expansion, analytical SDF anti-aliasing, independent start/end cap modes (butt, round, or
/// half-open angle-bisector miter/seam), and premultiplied linear-RGB gradient interpolation.
pub const GRAPH_WIRE_SHADER_WGSL: &str = r"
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
    let half_w = p1.x;
    let pad = half_w + 1.0 / max(p1.y, 0.25);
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
    perp: f32,
    sd_line: f32,
    mode: f32,
    is_start: bool,
) -> f32 {
    // mode < 0.5: AA butt cap; 0.5..1.5: round join; >= 1.5: half-open bisector miter/seam with k = mode - 10.0.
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
    let half_w = p1.x;
    let scale = max(p1.y, 0.25);

    let perp = abs(side);
    let sd_line = perp - half_w;
    let sd_start = wire_cap_sd(-proj, side, half_w, perp, sd_line, p1.z, true);
    let sd_end = wire_cap_sd(proj - len, side, half_w, perp, sd_line, p1.w, false);
    let sd = max(sd_start, sd_end);

    let stroke_cov = clamp(0.5 - sd * scale, 0.0, 1.0);
    // Interpolate in premultiplied linear RGBA so transparent endpoints never bleed chroma.
    let premul_a = vec4f(col_a.rgb * col_a.a, col_a.a);
    let premul_b = vec4f(col_b.rgb * col_b.a, col_b.a);
    let premul = mix(premul_a, premul_b, t);
    return fret_target_color(premul * (stroke_cov * clip_cov));
}
";

/// Palette and rendering knobs for [`crate::JellyflowFretBridge`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GraphPaint {
    /// Grid pitch in canvas units.
    pub grid_spacing: f32,
    /// Dot diameter in logical pixels.
    pub dot_size: f32,
    /// Opt into the open arrow inherited from Jellyflow edge constructors.
    pub show_default_arrows: bool,
    /// Surface display scale factor for physical pixel snapping.
    pub scale_factor: f32,
    /// Whether to draw the background dot grid.
    pub show_grid: bool,
    /// Optional registered [`GRAPH_GRID_MATERIAL`] ID to render the dot grid in a single GPU quad.
    /// When `None`, the painter falls back to CPU/standard `SdfQuad` dots.
    pub grid_material: Option<MaterialId>,
    /// Optional registered [`GRAPH_WIRE_MATERIAL`] ID to batch wire and minimap segments in a
    /// single transform-free GPU draw call. When `None`, falls back to CPU/standard segments.
    pub wire_material: Option<MaterialId>,
    /// Canvas backdrop fill.
    pub background: Color,
    /// Minor dot grid ink.
    pub grid_minor: Color,
    /// Major (4x4 octave) dot grid ink.
    pub grid_major: Color,
    /// Group / comment container fill.
    pub group: Color,
    /// Default node card body fill.
    pub node: Color,
    /// Default node card header and border ink.
    pub header: Color,
    /// Default port and resting wire ink.
    pub port: Color,
    /// Selection ring, active wire, and focus indicator ink.
    pub selection: Color,
    /// Valid connection preview and splice indicator ink.
    pub connection_ok: Color,
    /// Rejected connection preview and knife-cut ink.
    pub connection_rejected: Color,
    /// Translucent marquee and minimap viewport lens fill.
    pub selection_fill: Color,
}

impl GraphPaint {
    /// Studio dark slate palette.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            grid_spacing: 24.0,
            dot_size: 1.6,
            scale_factor: 1.0,
            show_default_arrows: false,
            show_grid: true,
            grid_material: None,
            wire_material: None,
            background: Color::from_srgb8(22, 26, 33, 255),
            grid_minor: Color::from_srgb8(55, 62, 75, 255),
            grid_major: Color::from_srgb8(76, 85, 99, 255),
            group: Color::from_srgb8(89, 109, 139, 24),
            node: Color::from_srgb8(44, 52, 65, 255),
            header: Color::from_srgb8(65, 78, 97, 255),
            port: Color::from_srgb8(169, 184, 204, 255),
            selection: Color::from_srgb8(105, 174, 255, 255),
            connection_ok: Color::from_srgb8(93, 221, 167, 255),
            connection_rejected: Color::from_srgb8(255, 110, 112, 255),
            selection_fill: Color::from_srgb8(105, 174, 255, 38),
        }
    }

    /// Clean daylight canvas palette meeting WCAG AA contrast floors.
    #[must_use]
    pub fn light() -> Self {
        Self {
            grid_spacing: 24.0,
            dot_size: 1.6,
            scale_factor: 1.0,
            show_default_arrows: false,
            show_grid: true,
            grid_material: None,
            wire_material: None,
            background: Color::from_srgb8(245, 247, 250, 255),
            grid_minor: Color::from_srgb8(204, 211, 222, 255),
            grid_major: Color::from_srgb8(162, 172, 188, 255),
            group: Color::from_srgb8(100, 116, 139, 28),
            node: Color::from_srgb8(255, 255, 255, 255),
            header: Color::from_srgb8(110, 120, 136, 255),
            port: Color::from_srgb8(72, 82, 98, 255),
            selection: Color::from_srgb8(25, 104, 184, 255),
            connection_ok: Color::from_srgb8(11, 118, 82, 255),
            connection_rejected: Color::from_srgb8(196, 49, 49, 255),
            selection_fill: Color::from_srgb8(25, 104, 184, 34),
        }
    }

    /// High-contrast accessibility palette meeting WCAG AAA contrast floors.
    #[must_use]
    pub fn high_contrast() -> Self {
        Self {
            grid_spacing: 24.0,
            dot_size: 2.0,
            scale_factor: 1.0,
            show_default_arrows: false,
            show_grid: true,
            grid_material: None,
            wire_material: None,
            background: Color::from_srgb8(0, 0, 0, 255),
            grid_minor: Color::from_srgb8(118, 118, 118, 255),
            grid_major: Color::from_srgb8(192, 192, 192, 255),
            group: Color::from_srgb8(255, 255, 255, 36),
            node: Color::from_srgb8(16, 16, 16, 255),
            header: Color::from_srgb8(255, 255, 255, 255),
            port: Color::from_srgb8(255, 255, 255, 255),
            selection: Color::from_srgb8(255, 255, 0, 255),
            connection_ok: Color::from_srgb8(0, 255, 255, 255),
            connection_rejected: Color::from_srgb8(255, 120, 120, 255),
            selection_fill: Color::from_srgb8(255, 255, 0, 56),
        }
    }
}

impl Default for GraphPaint {
    fn default() -> Self {
        Self::dark()
    }
}

pub(super) struct UnderlayCtx<'a> {
    pub panel: Rect,
    pub paint: GraphPaint,
    pub frame: &'a FramePlan,
    pub view: &'a CanvasView,
    pub options: EdgeInkPlanOptions,
    pub custom_card_chrome: bool,
    pub node_accent: &'a dyn Fn(JfNodeId, bool) -> Option<Color>,
    pub edge_style: &'a dyn Fn(EdgeId, EdgeVisualRole) -> Option<EdgeInk>,
}

#[derive(Debug, Default)]
pub(super) struct FramePainter {
    wires: wire::WirePainter,
}

impl FramePainter {
    pub(super) fn underlay(&mut self, out: &mut DrawList, ctx: UnderlayCtx<'_>) {
        let UnderlayCtx {
            panel,
            paint,
            frame,
            view,
            options,
            custom_card_chrome,
            node_accent,
            edge_style,
        } = ctx;
        quad(out, panel, paint.background, Color::TRANSPARENT, 0.0);
        if paint.show_grid {
            grid(out, panel, paint, frame.viewport);
        }
        let z = frame.viewport.zoom.clamp(0.45, 1.45);
        for item in &frame.backdrop_nodes {
            let bounds = rect(item.screen_rect());
            let dim = 1.0 - 0.55 * item.emphasis_dim;
            let radius = 12.0 * z;
            let accent = node_accent(item.id, item.selected);
            let fill = accent.map_or(fade(paint.group, dim), |c| {
                fade(mix(paint.background, c, 0.10), 0.18 * dim)
            });
            let border = if item.selected {
                accent.unwrap_or(paint.selection)
            } else {
                fade(accent.unwrap_or(paint.header), 0.32 * dim)
            };
            quad(out, bounds, fill, border, radius);
            let header_h = (28.0 * z).min(bounds.height * 0.4);
            if header_h >= 12.0 && bounds.width > 16.0 {
                let header_fill = accent.map_or(fade(paint.header, 0.13 * dim), |c| {
                    fade(mix(paint.background, c, 0.18), 0.28 * dim)
                });
                let inner_r = (radius - 1.0).max(0.0);
                out.push_quad(
                    Rect::new(
                        bounds.x + 1.0,
                        bounds.y + 1.0,
                        (bounds.width - 2.0).max(0.0),
                        header_h,
                    ),
                    header_fill,
                    BorderWidths::default(),
                    1.0,
                    QuadPaint::default().with(|p| {
                        p.corners = Corners {
                            top_left: inner_r,
                            top_right: inner_r,
                            bottom_left: 0.0,
                            bottom_right: 0.0,
                        };
                    }),
                );
                quad(
                    out,
                    Rect::new(
                        bounds.x + 1.0,
                        bounds.y + 1.0 + header_h,
                        (bounds.width - 2.0).max(0.0),
                        1.0,
                    ),
                    fade(border, 0.65),
                    Color::TRANSPARENT,
                    0.0,
                );
            }
        }
        self.wires
            .paint(out, frame, view, paint, options, edge_style);
        if !frame.exiting_nodes.is_empty() {
            let mut palette = CanvasPalette::dark().map_color(|_| paint.header);
            for item in &frame.exiting_nodes {
                palette.surface.card = if item.is_container {
                    paint.group
                } else {
                    paint.node
                };
                let style = resolve_exiting_node_style(item, &palette, fade);
                bordered_quad(
                    out,
                    rect(item.scaled_screen_rect()),
                    style.fill,
                    style.border,
                    style.border_width_px,
                    style.corner_radius_px,
                );
            }
        }
        if !custom_card_chrome {
            for item in &frame.foreground_nodes {
                let accent = node_accent(item.id, item.selected);
                paint_card(out, paint, item, z, accent);
            }
        }
    }

    pub(super) fn feedback(
        &mut self,
        out: &mut DrawList,
        paint: GraphPaint,
        frame: &FramePlan,
        options: EdgeInkPlanOptions,
    ) {
        let select = paint.selection;
        if let Some(bounds) = frame
            .selection_screen_bounds
            .filter(|_| frame.keyboard_focus_visible)
        {
            quad(
                out,
                rect(bounds).outset(BorderWidths::default(), 3.0),
                Color::TRANSPARENT,
                select,
                6.0,
            );
        }
        if let Some(bounds) = frame
            .presentation
            .marquee_rect
            .and_then(|r| r.to_view_rect(frame.viewport))
        {
            quad(out, rect(bounds), paint.selection_fill, select, 0.0);
        }
        let lasso = &frame.presentation.lasso_polygon;
        let project = |point| frame.viewport.screen_point_for_canvas(point).map(xy);
        let lasso_lines = lasso
            .windows(2)
            .filter_map(|p| Some([project(p[0])?, project(p[1])?]));
        let lasso_end = lasso
            .last()
            .zip(lasso.first())
            .and_then(|(&a, &b)| Some([project(a)?, project(b)?]));
        Painter2D::emit_segments(out, lasso_lines.chain(lasso_end), stroke(select, 1.0));
        let cut = frame
            .presentation
            .cut_polyline
            .windows(2)
            .filter_map(|p| Some([project(p[0])?, project(p[1])?]));
        Painter2D::emit_segments(out, cut, stroke(paint.connection_rejected, 1.5));

        for item in frame
            .resize_handles()
            .iter()
            .chain(frame.group_resize_handles())
        {
            let [x, y] = xy(item.screen_pos);
            let t = item.hover_progress.clamp(0.0, 1.0);
            let half = 2.5 + 1.0 * t;
            let fill = mix(paint.background, select, 0.35 * t);
            quad(
                out,
                Rect::new(x - half, y - half, half * 2.0, half * 2.0),
                fill,
                select,
                1.0 + 0.5 * t,
            );
        }
        for handle in frame
            .connect_handles()
            .iter()
            .chain(&frame.active_connect_handle)
        {
            dot(
                out,
                handle.screen_pos,
                handle.radius_px,
                paint.port,
                paint.background,
            );
        }
        for knob in frame.reconnect_knobs() {
            let t = knob.hover_progress.clamp(0.0, 1.0);
            dot(
                out,
                knob.screen_pos,
                4.0 + 1.2 * t,
                paint.selection,
                paint.background,
            );
        }
        for handle in frame.bend_handles() {
            let t = handle.hover_progress.clamp(0.0, 1.0);
            dot(
                out,
                handle.screen_pos,
                3.0 + 1.2 * t,
                mix(paint.port, select, 0.5 * t),
                paint.background,
            );
        }
        self.wires.preview(out, frame, paint, options);
        let indicator = OffscreenIndicatorStyle::default();
        for item in frame.offscreen_indicators() {
            let color = if item.includes_selected {
                select
            } else {
                paint.port
            };
            // Keep the engine's published hit rectangle. All coordinates are logical pixels.
            let geometry = resolve_indicator_geometry(item, None, &indicator, 1.0);
            quad(
                out,
                rect(item.screen_rect),
                paint.background,
                color,
                indicator.corner_radius_px,
            );
            triangle(out, geometry.arrow.map(xy), color);
        }
    }
}

fn grid(out: &mut DrawList, panel: Rect, paint: GraphPaint, view: jellyflow::ViewportTransform) {
    let Some([layer, _]) =
        jellyflow::compute_grid_octaves(paint.grid_spacing, view.zoom, false, false)
    else {
        return;
    };
    let scale = paint.scale_factor.clamp(0.25, 8.0);
    let size = (paint.dot_size.clamp(1.0, 6.0) * scale).round().max(1.0) / scale;
    if let Some(material) = paint.grid_material {
        let axis_origin_and_phase = |pan: f32, extent: f32| -> Option<(f32, f32)> {
            let mut ticks = layer.axis_ticks(pan, 0., extent.max(layer.step_px * 5.0), Some(4));
            let first = ticks.next()?;
            let mut major_offset = if first.is_major { 0u32 } else { 4 };
            for step in 1u32..4 {
                let Some(tick) = ticks.next() else { break };
                if tick.is_major {
                    major_offset = step;
                    break;
                }
            }
            let phase = ((4 - (major_offset % 4)) % 4) as f32;
            Some((first.pos_px, phase))
        };
        if let (Some((ox, px)), Some((oy, py))) = (
            axis_origin_and_phase(view.pan.x, panel.width),
            axis_origin_and_phase(view.pan.y, panel.height),
        ) {
            let mut exact_step = f64::from(paint.grid_spacing) * f64::from(view.zoom);
            while exact_step < 14.0 {
                exact_step *= 2.0;
            }
            let step_int = exact_step.floor();
            let step_frac = (exact_step - step_int) as f32;
            let floats = [
                ox,
                oy,
                step_int as f32,
                size,
                px,
                py,
                scale,
                step_frac,
                paint.grid_minor.r,
                paint.grid_minor.g,
                paint.grid_minor.b,
                paint.grid_minor.a,
                paint.grid_major.r,
                paint.grid_major.g,
                paint.grid_major.b,
                paint.grid_major.a,
            ];
            let mut payload = [0u8; 64];
            for (dst, value) in payload.as_chunks_mut::<4>().0.iter_mut().zip(floats) {
                *dst = value.to_le_bytes();
            }
            out.push_material(panel, material, &payload, 1.0, 4);
            return;
        }
    }
    let snap = |pos: f32| ((pos - size * 0.5) * scale).round() / scale;
    let columns = layer.axis_ticks(view.pan.x, 0., panel.width, Some(4));
    for y in layer.axis_ticks(view.pan.y, 0., panel.height, Some(4)) {
        for x in columns.clone() {
            let fill = if x.is_major && y.is_major {
                paint.grid_major
            } else {
                paint.grid_minor
            };
            quad(
                out,
                Rect::new(snap(x.pos_px), snap(y.pos_px), size, size),
                fill,
                Color::TRANSPARENT,
                size * 0.5,
            );
        }
    }
}

fn paint_card(
    out: &mut DrawList,
    paint: GraphPaint,
    item: &NodeLayoutItem,
    z: f32,
    accent: Option<Color>,
) {
    let bounds = rect(item.screen_rect());
    let alpha = (1.0 - 0.6 * item.emphasis_dim) * if item.muted { 0.55 } else { 1.0 };
    let radius = (8.0 * z).clamp(4.0, 12.0);
    let border = if item.selected {
        accent.unwrap_or(paint.selection)
    } else if item.hovered {
        accent.map_or(paint.port, |c| fade(c, 0.78))
    } else {
        paint.header
    };
    quad(
        out,
        bounds,
        fade(paint.node, alpha),
        fade(border, alpha),
        radius,
    );
    let header_h = (26.0 * z).min(bounds.height * 0.45);
    if item.shows_full_detail() && bounds.width > 16.0 && header_h >= 12.0 {
        let header_fill = accent.map_or(fade(paint.header, 0.35 * alpha), |c| {
            fade(mix(paint.node, c, 0.28), alpha)
        });
        let inner_r = (radius - 1.0).max(0.0);
        out.push_quad(
            Rect::new(
                bounds.x + 1.0,
                bounds.y + 1.0,
                (bounds.width - 2.0).max(0.0),
                header_h,
            ),
            header_fill,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|p| {
                p.corners = Corners {
                    top_left: inner_r,
                    top_right: inner_r,
                    bottom_left: 0.0,
                    bottom_right: 0.0,
                };
            }),
        );
    }
}

pub(super) fn minimap(
    out: &mut DrawList,
    paint: GraphPaint,
    panel: ViewRect,
    scene: &MiniMapScene,
    node_accent: &dyn Fn(JfNodeId, bool) -> Option<Color>,
) {
    let palette = MiniMapPalette {
        background: paint.background,
        border: paint.header,
        container: paint.group,
        node: paint.port,
        node_selected: paint.selection,
        edge: fade(paint.header, 0.75),
        viewport_fill: paint.selection_fill,
        viewport_stroke: paint.selection,
    };
    quad(out, rect(panel), palette.background, palette.border, 8.0);
    out.push(DrawCmd::PushClip(ClipShape::new(
        rect(panel),
        Corners::all(8.0),
    )));
    let paint_node = |out: &mut DrawList, item: &jellyflow::MiniMapNodeRect| {
        let accent = node_accent(item.node, item.selected);
        let style = if item.is_container {
            // Containers need a translucent fill even when the selection color is opaque.
            let fallback = if item.selected {
                paint.selection_fill
            } else {
                paint.group
            };
            let fill = accent.map_or(fallback, |c| fade(mix(paint.background, c, 0.4), 0.30));
            let border = accent.map_or(paint.header, |c| fade(c, 0.55));
            Some(MiniMapNodeStyle::new().with_fill(fill).with_border(border))
        } else {
            accent.map(|c| MiniMapNodeStyle::new().with_fill(c))
        };
        let ink = resolve_minimap_node_ink(item, &palette, style.as_ref());
        let (border, width) = ink.border.unwrap_or((Color::TRANSPARENT, 0.0));
        bordered_quad(out, rect(item.rect), ink.fill, border, width, 2.0);
    };
    for item in &scene.containers {
        paint_node(out, item);
    }
    if let Some(material) = paint.wire_material {
        let scale = paint.scale_factor.clamp(0.25, 8.0);
        for &(a, b) in &scene.edges {
            wire_segment(
                out,
                WireSegmentDesc {
                    material,
                    start: xy(a),
                    end: xy(b),
                    width: 1.0,
                    scale,
                    start_cap: WireCap::Butt,
                    end_cap: WireCap::Butt,
                    start_color: palette.edge,
                    end_color: palette.edge,
                },
            );
        }
    } else {
        Painter2D::emit_segments(
            out,
            scene.edges.iter().map(|&(a, b)| [xy(a), xy(b)]),
            stroke(palette.edge, 1.0),
        );
    }
    for item in &scene.nodes {
        paint_node(out, item);
    }
    quad(
        out,
        rect(scene.viewport_rect),
        palette.viewport_fill,
        palette.viewport_stroke,
        2.0,
    );
    out.push(DrawCmd::PopClip);
}

pub(super) fn debug_overlay(out: &mut DrawList, paint: GraphPaint, scene: &DebugOverlayScene) {
    for &bounds in &scene.spatial_bounds {
        quad(
            out,
            rect(bounds),
            Color::TRANSPARENT,
            paint.connection_ok,
            0.0,
        );
    }
    for &bounds in &scene.label_obstacles {
        quad(
            out,
            rect(bounds),
            Color::TRANSPARENT,
            paint.connection_rejected,
            0.0,
        );
    }
    for &anchor in &scene.port_anchors {
        dot(out, anchor, 3.0, paint.selection, Color::TRANSPARENT);
    }
    for &bounds in &scene.hit_rects {
        quad(out, rect(bounds), Color::TRANSPARENT, paint.port, 0.0);
    }
    for hit in &scene.hit_circles {
        dot(
            out,
            hit.center,
            hit.radius_px,
            Color::TRANSPARENT,
            paint.port,
        );
    }
    for badge in &scene.lod_badges {
        let [x, y] = xy(badge.position);
        quad(
            out,
            Rect::new(x, y, 5.0, 5.0),
            paint.connection_ok,
            Color::TRANSPARENT,
            1.0,
        );
    }
}

pub(super) fn begin_pane(out: &mut DrawList, bounds: Rect) -> Rect {
    out.push(DrawCmd::PushClip(ClipShape::new(
        bounds,
        Corners::default(),
    )));
    if bounds.x != 0.0 || bounds.y != 0.0 {
        out.push_transform_with_snap(
            Affine2d::translation([bounds.x, bounds.y]).matrix(),
            SnapMode::Preserve,
        );
    }
    Rect::new(0.0, 0.0, bounds.width, bounds.height)
}

pub(super) fn end_pane(out: &mut DrawList, bounds: Rect) {
    if bounds.x != 0.0 || bounds.y != 0.0 {
        out.push(DrawCmd::PopTransform);
    }
    out.push(DrawCmd::PopClip);
}

pub(super) fn valid_bounds(bounds: Rect) -> bool {
    bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.width > 0.0
        && bounds.height > 0.0
        && (bounds.x + bounds.width).is_finite()
        && (bounds.y + bounds.height).is_finite()
}

pub(super) fn with_opacity(mut paint: GraphPaint, opacity: f32) -> GraphPaint {
    let GraphPaint {
        grid_spacing: _,
        dot_size: _,
        scale_factor: _,
        show_default_arrows: _,
        show_grid: _,
        grid_material: _,
        wire_material: _,
        background,
        grid_minor,
        grid_major,
        group,
        node,
        header,
        port,
        selection,
        connection_ok,
        connection_rejected,
        selection_fill,
    } = &mut paint;
    for color in [
        background,
        grid_minor,
        grid_major,
        group,
        node,
        header,
        port,
        selection,
        connection_ok,
        connection_rejected,
        selection_fill,
    ] {
        color.a *= opacity;
    }
    paint
}

fn xy(point: ViewPoint) -> [f32; 2] {
    [point.x, point.y]
}

fn rect(bounds: ViewRect) -> Rect {
    Rect::new(
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
    )
}

fn fade(mut color: Color, opacity: f32) -> Color {
    color.a *= opacity.clamp(0.0, 1.0);
    color
}

pub(super) fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let alpha = a.a * inv + b.a * t;
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let pr = a.r * a.a * inv + b.r * b.a * t;
    let pg = a.g * a.a * inv + b.g * b.a * t;
    let pb = a.b * a.a * inv + b.b * b.a * t;
    Color::from_linear(pr / alpha, pg / alpha, pb / alpha, alpha)
}

fn stroke(color: Color, width: f32) -> Stroke {
    Stroke { color, width }
}

fn quad(out: &mut DrawList, bounds: Rect, fill: Color, border: Color, radius: f32) {
    bordered_quad(out, bounds, fill, border, 1.0, radius);
}

fn bordered_quad(
    out: &mut DrawList,
    bounds: Rect,
    fill: Color,
    border: Color,
    width: f32,
    radius: f32,
) {
    if valid_bounds(bounds) {
        out.push_quad(
            bounds,
            fill,
            BorderWidths::all(if border.a > 0.0 { width } else { 0.0 }),
            1.0,
            QuadPaint::default().with(|p| {
                p.border_color = border;
                p.corners = Corners::all(radius);
            }),
        );
    }
}

fn dot(out: &mut DrawList, center: ViewPoint, radius: f32, fill: Color, border: Color) {
    quad(
        out,
        Rect::new(
            center.x - radius,
            center.y - radius,
            2.0 * radius,
            2.0 * radius,
        ),
        fill,
        border,
        radius,
    );
}

fn triangle(out: &mut DrawList, points: [[f32; 2]; 3], color: Color) {
    polygon(out, &points, color);
}

#[derive(Clone, Copy)]
pub(super) enum WireCap {
    Butt,
    Round,
    /// Half-open angle-bisector plane (`k = 0.0` is a perpendicular collinear seam).
    Miter(f32),
}

impl WireCap {
    const MAX_MITER_K: f32 = 1.25;

    fn encode(self) -> f32 {
        match self {
            Self::Butt => 0.0,
            Self::Round => 1.0,
            Self::Miter(k) => 10.0 + k.clamp(-Self::MAX_MITER_K, Self::MAX_MITER_K),
        }
    }

    fn extra_extent(self, half_w: f32) -> f32 {
        match self {
            Self::Miter(k) => half_w * k.abs().min(Self::MAX_MITER_K),
            Self::Butt | Self::Round => 0.0,
        }
    }
}

pub(super) struct WireSegmentDesc {
    pub material: MaterialId,
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub width: f32,
    pub scale: f32,
    pub start_cap: WireCap,
    pub end_cap: WireCap,
    pub start_color: Color,
    pub end_color: Color,
}

pub(super) fn wire_segment(out: &mut DrawList, seg: WireSegmentDesc) {
    let half_w = seg.width * 0.5;
    if !(half_w > 0.0 && half_w.is_finite()) {
        return;
    }
    let dx = seg.end[0] - seg.start[0];
    let dy = seg.end[1] - seg.start[1];
    if !(dx.is_finite() && dy.is_finite()) || dx * dx + dy * dy <= 1e-8 {
        return;
    }
    let scale = seg.scale.clamp(0.25, 8.0);
    let pad = half_w
        + 1.0 / scale
        + seg
            .start_cap
            .extra_extent(half_w)
            .max(seg.end_cap.extra_extent(half_w));
    let min_x = seg.start[0].min(seg.end[0]) - pad;
    let min_y = seg.start[1].min(seg.end[1]) - pad;
    let max_x = seg.start[0].max(seg.end[0]) + pad;
    let max_y = seg.start[1].max(seg.end[1]) + pad;
    let bounds = Rect::new(min_x, min_y, max_x - min_x, max_y - min_y);
    if !valid_bounds(bounds) {
        return;
    }
    let floats = [
        seg.start[0],
        seg.start[1],
        seg.end[0],
        seg.end[1],
        half_w,
        scale,
        seg.start_cap.encode(),
        seg.end_cap.encode(),
        seg.start_color.r,
        seg.start_color.g,
        seg.start_color.b,
        seg.start_color.a,
        seg.end_color.r,
        seg.end_color.g,
        seg.end_color.b,
        seg.end_color.a,
    ];
    let mut payload = [0u8; 64];
    for (dst, value) in payload.as_chunks_mut::<4>().0.iter_mut().zip(floats) {
        *dst = value.to_le_bytes();
    }
    out.push_material(bounds, seg.material, &payload, 1.0, 4);
}

fn polygon(out: &mut DrawList, points: &[[f32; 2]], color: Color) -> bool {
    if let Some(clip) = ClipPolygon::new(points) {
        let bounds = clip.bounds();
        out.push_clip_polygon(clip);
        quad(out, bounds, color, Color::TRANSPARENT, 0.0);
        out.push(DrawCmd::PopClip);
        true
    } else {
        false
    }
}
