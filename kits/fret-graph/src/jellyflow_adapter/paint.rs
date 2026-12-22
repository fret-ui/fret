mod wire;

use fret_canvas::{CanvasCmd, Painter2D, Stroke};
use fret_render::{
    Affine2d, BorderWidths, ClipPolygon, ClipShape, Color, Corners, DrawCmd, DrawList, QuadPaint,
    Rect, SnapMode,
};
use jellyflow::{
    CanvasView, DebugOverlayScene, FramePlan, MiniMapScene, NodeLayoutItem, ViewPoint, ViewRect,
};

use crate::GraphPaint;

#[derive(Debug, Default)]
pub(super) struct FramePainter {
    wires: wire::WirePainter,
    grid: Painter2D,
}

impl FramePainter {
    pub(super) fn underlay(
        &mut self,
        out: &mut DrawList,
        panel: Rect,
        paint: GraphPaint,
        frame: &FramePlan,
        view: &CanvasView,
    ) {
        quad(out, panel, paint.background, Color::TRANSPARENT, 0.0);
        if paint.show_grid {
            self.grid.clear();
            self.grid.push(CanvasCmd::Grid {
                rect: panel,
                spacing_x: (24.0 * frame.viewport.zoom).clamp(12.0, 96.0),
                spacing_y: (24.0 * frame.viewport.zoom).clamp(12.0, 96.0),
                origin: [
                    frame.viewport.pan.x * frame.viewport.zoom,
                    frame.viewport.pan.y * frame.viewport.zoom,
                ],
                major_every: 4,
                minor_color: paint.grid_minor,
                major_color: paint.grid_major,
                line_width: 1.0,
            });
            self.grid.emit_draw_list(out, 0.5);
        }
        for item in &frame.backdrop_nodes {
            quad(
                out,
                rect(item.screen_rect()),
                fade(paint.group, 1.0 - 0.55 * item.emphasis_dim),
                paint.header,
                8.0,
            );
        }
        self.wires.paint(out, frame, view, paint);
        for item in &frame.exiting_nodes {
            let bounds = rect(ViewRect::new(item.screen_top_left, item.screen_size));
            let color = if item.is_container {
                paint.group
            } else {
                paint.node
            };
            quad(
                out,
                bounds,
                fade(color, item.opacity),
                Color::TRANSPARENT,
                6.0,
            );
        }
        for item in &frame.foreground_nodes {
            paint_card(out, paint, item);
        }
    }

    pub(super) fn feedback(&mut self, out: &mut DrawList, paint: GraphPaint, frame: &FramePlan) {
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
            .resize_handles
            .iter()
            .chain(&frame.group_resize_handles)
        {
            let [x, y] = xy(item.screen_pos);
            quad(
                out,
                Rect::new(x - 2.5, y - 2.5, 5.0, 5.0),
                paint.background,
                select,
                1.0,
            );
        }
        for handle in frame
            .connect_handles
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
        for knob in &frame.reconnect_knobs {
            dot(out, knob.screen_pos, 4.0, paint.selection, paint.background);
        }
        for handle in &frame.bend_handles {
            dot(out, handle.screen_pos, 3.0, paint.port, paint.background);
        }
        if let Some(preview) = &frame.presentation.connection_preview
            && let Some(path) = &preview.path
        {
            let color = match preview.target {
                Some((_, jellyflow::ConnectionDecision::Rejected(_))) => paint.connection_rejected,
                _ => paint.connection_ok,
            };
            self.wires
                .plain(out, path, frame.viewport, stroke(color, 2.0));
        }
        for item in &frame.offscreen_indicators {
            let color = if item.includes_selected {
                select
            } else {
                paint.port
            };
            // The engine already publishes this exact logical hit rectangle.
            quad(out, rect(item.screen_rect), paint.background, color, 8.0);
            let Some(center) = item.screen_rect.center() else {
                continue;
            };
            let center = xy(center);
            let [dx, dy] = xy(item.direction);
            let len = if item.count > 1 { 7.0 } else { 5.0 };
            triangle(
                out,
                [
                    [center[0] + dx * len, center[1] + dy * len],
                    [
                        center[0] - dx * len - dy * 4.0,
                        center[1] - dy * len + dx * 4.0,
                    ],
                    [
                        center[0] - dx * len + dy * 4.0,
                        center[1] - dy * len - dx * 4.0,
                    ],
                ],
                color,
            );
        }
    }
}

fn paint_card(out: &mut DrawList, paint: GraphPaint, item: &NodeLayoutItem) {
    let bounds = rect(item.screen_rect());
    let alpha = (1.0 - 0.6 * item.emphasis_dim) * if item.muted { 0.6 } else { 1.0 };
    let border = if item.selected {
        paint.selection
    } else if item.hovered {
        paint.port
    } else {
        paint.header
    };
    quad(
        out,
        bounds,
        fade(paint.node, alpha),
        fade(border, alpha),
        6.0,
    );
    if item.shows_full_detail() && bounds.width > 10.0 && bounds.height > 14.0 {
        quad(
            out,
            Rect::new(bounds.x + 4.0, bounds.y + 4.0, bounds.width - 8.0, 4.0),
            fade(paint.header, alpha),
            Color::TRANSPARENT,
            2.0,
        );
    }
}

pub(super) fn minimap(
    out: &mut DrawList,
    paint: GraphPaint,
    panel: ViewRect,
    scene: &MiniMapScene,
) {
    quad(out, rect(panel), paint.background, paint.header, 6.0);
    out.push(DrawCmd::PushClip(ClipShape::new(
        rect(panel),
        Corners::all(6.0),
    )));
    for item in &scene.containers {
        quad(out, rect(item.rect), paint.group, paint.header, 0.0);
    }
    Painter2D::emit_segments(
        out,
        scene.edges.iter().map(|&(a, b)| [xy(a), xy(b)]),
        stroke(paint.header, 1.0),
    );
    for item in &scene.nodes {
        let color = if item.selected {
            paint.selection
        } else {
            paint.port
        };
        quad(out, rect(item.rect), color, Color::TRANSPARENT, 0.0);
    }
    quad(
        out,
        rect(scene.viewport_rect),
        paint.selection_fill,
        paint.selection,
        0.0,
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
        scale_factor: _,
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

fn stroke(color: Color, width: f32) -> Stroke {
    Stroke { color, width }
}

fn quad(out: &mut DrawList, bounds: Rect, fill: Color, border: Color, radius: f32) {
    if valid_bounds(bounds) {
        out.push_quad(
            bounds,
            fill,
            BorderWidths::all(if border.a > 0.0 { 1.0 } else { 0.0 }),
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
    if let Some(clip) = ClipPolygon::new(&points) {
        let bounds = clip.bounds();
        out.push_clip_polygon(clip);
        quad(out, bounds, color, Color::TRANSPARENT, 0.0);
        out.push(DrawCmd::PopClip);
    }
}
