mod wire;

use fret_canvas::{Painter2D, Stroke};
use fret_render::{
    Affine2d, BorderWidths, ClipPolygon, ClipShape, Color, Corners, DrawCmd, DrawList, QuadPaint,
    Rect, SnapMode,
};
use jellyflow::{
    CanvasPalette, CanvasView, DebugOverlayScene, EdgeId, EdgeInkPlanOptions, EdgeVisualRole,
    FramePlan, MiniMapNodeStyle, MiniMapPalette, MiniMapScene, NodeId as JfNodeId, NodeLayoutItem,
    OffscreenIndicatorStyle, ViewPoint, ViewRect, resolve_exiting_node_style,
    resolve_indicator_geometry, resolve_minimap_node_ink,
};

use super::EdgeInk;
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GraphPaint {
    /// Grid pitch in canvas units and dot diameter in logical pixels.
    pub grid_spacing: f32,
    pub dot_size: f32,
    /// Opt into the open arrow inherited from Jellyflow edge constructors.
    pub show_default_arrows: bool,
    pub scale_factor: f32,
    pub show_grid: bool,
    pub background: Color,
    pub grid_minor: Color,
    pub grid_major: Color,
    pub group: Color,
    pub node: Color,
    pub header: Color,
    pub port: Color,
    pub selection: Color,
    pub connection_ok: Color,
    pub connection_rejected: Color,
    pub selection_fill: Color,
}

impl Default for GraphPaint {
    fn default() -> Self {
        Self {
            grid_spacing: 24.0,
            dot_size: 1.6,
            scale_factor: 1.0,
            show_default_arrows: false,
            show_grid: true,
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
}

#[derive(Debug, Default)]
pub(super) struct FramePainter {
    wires: wire::WirePainter,
}

impl FramePainter {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn underlay(
        &mut self,
        out: &mut DrawList,
        panel: Rect,
        paint: GraphPaint,
        frame: &FramePlan,
        view: &CanvasView,
        options: EdgeInkPlanOptions,
        custom_card_chrome: bool,
        node_accent: &dyn Fn(JfNodeId, bool) -> Option<Color>,
        edge_style: &dyn Fn(EdgeId, EdgeVisualRole) -> Option<EdgeInk>,
    ) {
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
    Painter2D::emit_segments(
        out,
        scene.edges.iter().map(|&(a, b)| [xy(a), xy(b)]),
        stroke(palette.edge, 1.0),
    );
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
    Color::from_linear(
        a.r * inv + b.r * t,
        a.g * inv + b.g * t,
        a.b * inv + b.b * t,
        a.a * inv + b.a * t,
    )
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
