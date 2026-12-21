use std::fmt;

use dopesheet::{
    TickRange,
    model::TimelineDoc,
    view::{TimelineViewSnapshot, Viewport2D, VisibleClip, VisibleClipMediaSegment},
};
use fret_base::OccupantId;
use fret_canvas::{Painter2D, PathBuilder, Stroke};
use fret_core::{
    NodeId, UiTree,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_render::{
    Affine2d, BlendMode, BorderWidths, ClipPolygon, ClipShape, Color, Corners, DrawCmd, DrawList,
    QuadPaint, Rect,
};

use crate::DopesheetStyle;

mod axes;
pub(crate) use axes::value_bounds;
mod graph;
mod sheet;

const TOLERANCE: f32 = 0.25;

/// Host-provided waveforms, thumbnails or other media inside timeline clips.
pub trait DopesheetClipPainter {
    /// Record canvas-local commands for one visible body. The rectangle excludes
    /// row padding and is intersected with the sheet and destination pane. Media
    /// segments retain the snapshot's original coordinates and source mapping.
    fn paint_clip(
        &mut self,
        painter: &mut Painter2D,
        clip: &VisibleClip,
        segments: &[VisibleClipMediaSegment],
        rect: Rect,
    );
}

/// Retained painter for one view. Reuse the renderer and destination list across frames.
#[derive(Default)]
pub struct DopesheetRenderer {
    /// Palette and dimensions applied on the next paint.
    pub style: DopesheetStyle,
    /// Optional host work interval, independent of the transport loop.
    pub work_range: Option<TickRange>,
    layer: StaticLayer,
    media: Option<Box<dyn DopesheetClipPainter>>,
    painter: Painter2D,
    path: PathBuilder,
}

impl fmt::Debug for DopesheetRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DopesheetRenderer")
            .field("style", &self.style)
            .field("work_range", &self.work_range)
            .field("has_clip_painter", &self.media.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct StaticLayer {
    frame: Option<(Viewport2D, DopesheetStyle, Option<TickRange>)>,
    projection: TimelineViewSnapshot,
    base: DrawList,
    details: DrawList,
}

impl StaticLayer {
    // Publication identity excludes view-local selection, hover, filters,
    // normalization locks and live reflow. Compare the flat visible columns
    // exactly, keeping capacity on a miss. Transport and gestures stay live.
    fn changed(
        &mut self,
        s: &TimelineViewSnapshot,
        frame: (Viewport2D, DopesheetStyle, Option<TickRange>),
    ) -> bool {
        let old = &mut self.projection;
        macro_rules! update {
            ($($column:ident),+) => {
                if self.frame == Some(frame)
                    && old.identity == s.identity
                    && old.loop_range_x_px == s.loop_range_x_px
                    && old.y_axis_info.min_label == s.y_axis_info.min_label
                    && old.y_axis_info.max_label == s.y_axis_info.max_label
                    && old.y_axis_info.unit == s.y_axis_info.unit
                    $(&& old.$column == s.$column)+ {
                    return false;
                }
                $(
                    old.$column.clone_from(&s.$column);
                    if oversized(old.$column.capacity(), old.$column.len()) {
                        old.$column.shrink_to_fit();
                    }
                )+
            };
        }
        update!(
            ruler_ticks,
            visible_rows,
            dopesheet_keys,
            summary_keys,
            density_spans,
            curve_segments,
            polyline_points,
            m4_strips,
            m4_points,
            graph_keys,
            tangent_handles,
            clips,
            clip_media_segments,
            crossfades,
            markers
        );
        old.identity = s.identity;
        old.loop_range_x_px = s.loop_range_x_px;
        old.y_axis_info.min_label = s.y_axis_info.min_label;
        old.y_axis_info.max_label = s.y_axis_info.max_label;
        old.y_axis_info.unit = s.y_axis_info.unit;
        self.frame = Some(frame);
        self.base.clear();
        self.details.clear();
        true
    }

    // DrawList retains all side tables on clear. Compact after leaving a
    // large projection, including when subsequent frames only move the head.
    fn finish(&mut self) {
        for list in [&mut self.base, &mut self.details] {
            if oversized(list.capacities().0, list.commands().len()) {
                let previous = std::mem::take(list);
                append(list, &previous);
            }
        }
    }
}

fn oversized(capacity: usize, len: usize) -> bool {
    capacity > len.saturating_mul(4).max(4096)
}

impl DopesheetRenderer {
    /// Install or remove a media painter. Its commands are refreshed even on cache hits.
    pub fn set_clip_painter(&mut self, painter: Option<Box<dyn DopesheetClipPainter>>) {
        self.media = painter;
    }

    /// Bind this frame to a specific live canvas occupant.
    pub fn overlay<'a>(
        &'a mut self,
        target: OccupantId,
        snapshot: &'a TimelineViewSnapshot,
        doc: &'a TimelineDoc,
        viewport: &'a Viewport2D,
    ) -> DopesheetOverlay<'a> {
        DopesheetOverlay {
            renderer: self,
            target,
            snapshot,
            doc,
            viewport,
        }
    }

    /// Append a projected canvas at the pane origin. The viewport excludes the external
    /// track header column. A smaller pane crops the projection without rescaling it.
    pub fn render_snapshot(
        &mut self,
        snapshot: &TimelineViewSnapshot,
        doc: &TimelineDoc,
        viewport: &Viewport2D,
        pane: Rect,
        opacity: f32,
        out: &mut DrawList,
    ) {
        if !valid(pane)
            || crate::session::validate_viewport(viewport).is_err()
            || !opacity.is_finite()
            || opacity <= 0.0
        {
            return;
        }
        let (w, h) = viewport.canvas_px;
        let canvas = Rect::new(0.0, 0.0, w, h);
        let visible = Rect::new(0.0, 0.0, w.min(pane.width), h.min(pane.height));
        let style = self.style.sanitized();
        let panes = viewport.pane_y_ranges();
        let sheet = panes
            .dopesheet
            .and_then(|(top, bottom)| canvas.intersection(Rect::new(0.0, top, w, bottom - top)));
        let graph = panes
            .graph
            .and_then(|(top, bottom)| canvas.intersection(Rect::new(0.0, top, w, bottom - top)));
        let layer = &mut self.layer;
        if layer.changed(snapshot, (*viewport, style, self.work_range)) {
            let base = &mut layer.base;
            quad(base, canvas, style.background);
            if let Some(area) = sheet {
                clip(base, area);
                sheet::rows(base, snapshot, viewport, style);
                base.push(DrawCmd::PopClip);
            }
            axes::ruler(base, snapshot, viewport, doc, self.work_range, style);
            if let Some(area) = sheet {
                clip(base, area);
                sheet::content(base, snapshot, viewport.layout.row_height_px, style);
                base.push(DrawCmd::PopClip);
                clip(&mut layer.details, area);
                sheet::details(&mut layer.details, snapshot, style);
                layer.details.push(DrawCmd::PopClip);
            }
            if let Some(area) = graph {
                clip(base, area);
                axes::value_grid(base, snapshot, area, style);
                graph::curves(
                    base,
                    snapshot,
                    doc,
                    style,
                    &mut self.painter,
                    &mut self.path,
                );
                axes::value_labels(base, snapshot, area, style);
                graph::controls(base, snapshot, style);
                base.push(DrawCmd::PopClip);
                if sheet.is_some() {
                    quad(base, Rect::new(0.0, area.y - 1.0, w, 2.0), style.divider);
                }
            }
            layer.finish();
        }
        out.push_transform(Affine2d::translation([pane.x, pane.y]).matrix());
        clip(out, visible);
        if opacity < 1.0 {
            out.push(DrawCmd::PushLayer {
                opacity,
                blend_mode: BlendMode::SrcOver,
                bounds: visible,
                effect: None,
            });
        }
        append(out, &layer.base);
        if let Some(area) = sheet.and_then(|r| r.intersection(visible)) {
            if let Some(media) = &mut self.media {
                sheet::media(
                    out,
                    snapshot,
                    area,
                    style,
                    &mut self.painter,
                    media.as_mut(),
                );
            }
            append(out, &layer.details);
            clip(out, area);
            sheet::ghosts(out, snapshot, style, doc, viewport);
            out.push(DrawCmd::PopClip);
        }
        if let Some(area) = graph {
            clip(out, area);
            graph::ghosts(out, snapshot, style, doc, viewport, area);
            out.push(DrawCmd::PopClip);
        }
        feedback(
            out,
            snapshot,
            canvas,
            viewport.layout.ruler_height_px,
            style,
        );
        if opacity < 1.0 {
            out.push(DrawCmd::PopLayer);
        }
        out.push(DrawCmd::PopClip);
        out.push(DrawCmd::PopTransform);
    }
}

/// Borrowed paint bridge created by [`DopesheetRenderer::overlay`].
#[derive(Debug)]
pub struct DopesheetOverlay<'a> {
    renderer: &'a mut DopesheetRenderer,
    target: OccupantId,
    snapshot: &'a TimelineViewSnapshot,
    doc: &'a TimelineDoc,
    viewport: &'a Viewport2D,
}

impl PaintOverlay for DopesheetOverlay<'_> {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.target.node && valid(bounds)).then_some(bounds)
    }
    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if context.node == self.target.node && self.target.is_live_in(tree) {
            self.renderer.render_snapshot(
                self.snapshot,
                self.doc,
                self.viewport,
                context.bounds,
                context.opacity,
                out,
            );
        }
    }
}

fn feedback(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    canvas: Rect,
    ruler: f32,
    style: DopesheetStyle,
) {
    if let Some(r) = s.selection_rect {
        panel(
            out,
            Rect::new(r.min_x, r.min_y, r.max_x - r.min_x, r.max_y - r.min_y),
            style.marquee_fill,
            style.marquee_border,
            style.border_width,
            0.0,
        );
    }
    for guide in &s.snap_guides_px {
        quad(
            out,
            Rect::new(guide.x_px, 0.0, 1.0, canvas.height),
            style.snap_guide,
        );
    }
    let x = s.playhead_x_px;
    if (0.0..=canvas.width).contains(&x) {
        let w = style.playhead_width;
        let r = style.cap_radius.min(ruler * 0.25);
        let top = ruler - 2.0 * r;
        // A one-pixel casing separates the playhead from clips and host media.
        if w > 0.0 {
            quad(
                out,
                Rect::new(x - w * 0.5 - 1.0, top, w + 2.0, canvas.height - top),
                style.key_stroke,
            );
        }
        quad(
            out,
            Rect::new(x - w * 0.5, top, w, canvas.height - top),
            style.playhead,
        );
        polygon(
            out,
            &[
                [x - r, top],
                [x + r, top],
                [x + r, top + r],
                [x, ruler],
                [x - r, top + r],
            ],
            style.scrubber,
        );
    }
}

fn append(out: &mut DrawList, layer: &DrawList) {
    out.append_remapped(layer, None, std::convert::identity)
        .expect("balanced canvas primitives");
}

fn valid(r: Rect) -> bool {
    r.width > 0.0
        && r.height > 0.0
        && [r.x, r.y, r.x + r.width, r.y + r.height]
            .into_iter()
            .all(f32::is_finite)
}
fn clip(out: &mut DrawList, r: Rect) {
    out.push(DrawCmd::PushClip(ClipShape::rect(r)));
}
fn faded(mut color: Color, alpha: f32) -> Color {
    color.a *= alpha;
    color
}
fn quad(out: &mut DrawList, r: Rect, color: Color) {
    if valid(r) {
        out.push_quad(r, color, BorderWidths::default(), 1.0, QuadPaint::default());
    }
}
fn panel(out: &mut DrawList, r: Rect, fill: Color, edge: Color, width: f32, radius: f32) {
    if valid(r) {
        out.push_quad(
            r,
            fill,
            BorderWidths::all(width),
            1.0,
            QuadPaint::default().with(|paint| {
                paint.border_color = edge;
                paint.corners = Corners::all(radius);
                paint.decoration = None;
            }),
        );
    }
}
fn polygon(out: &mut DrawList, points: &[[f32; 2]], color: Color) {
    if let Some(p) = ClipPolygon::new(points) {
        let r = p.bounds();
        out.push_clip_polygon(p);
        quad(out, r, color);
        out.push(DrawCmd::PopClip);
    }
}
fn line(out: &mut DrawList, a: [f32; 2], b: [f32; 2], color: Color, width: f32) {
    Painter2D::emit_segments(out, [[a, b]], Stroke { width, color });
}

#[cfg(test)]
mod tests {
    use super::*;
    use dopesheet::{DocId, DopesheetWorkspace, FLICKS_PER_SECOND, Tick};

    #[test]
    fn changing_only_the_axis_unit_repaints_labels_without_allocating() {
        use dopesheet::{model::UnitTag, view::ViewMode};
        let viewport = Viewport2D {
            mode: ViewMode::GraphEditor {
                y_mode: Default::default(),
            },
            ..Default::default()
        };
        let mut ws = DopesheetWorkspace::new(DocId(47), viewport);
        let mut snapshot = TimelineViewSnapshot::default();
        snapshot
            .ruler_ticks
            .clone_from(&ws.rebuild_snapshot().unwrap().ruler_ticks);
        let mut renderer = DopesheetRenderer::default();
        let mut list = DrawList::new();
        let mut paint = |unit| {
            snapshot.y_axis_info.unit = unit;
            list.clear();
            renderer.render_snapshot(
                &snapshot,
                ws.doc(),
                &viewport,
                Rect::new(0., 0., 960., 480.),
                1.,
                &mut list,
            );
            list.commands().len()
        };
        let with_units = paint(Some(UnitTag::Degrees));
        let plain = paint(None);
        assert!(with_units > plain);
        let stats = allocation_counter::measure(|| {
            assert_eq!(paint(Some(UnitTag::Degrees)), with_units);
            assert_eq!(paint(None), plain);
        });
        assert_eq!(stats.count_total, 0);
    }

    #[test]
    fn scrub_reuses_static_commands_and_smaller_projections_release_storage() {
        let viewport = Viewport2D::default();
        let mut ws = DopesheetWorkspace::new(DocId(43), viewport);
        let mut renderer = DopesheetRenderer::default();
        let mut list = DrawList::new();
        let pane = Rect::new(0.0, 0.0, 960.0, 480.0);
        let mut frame = |renderer: &mut DopesheetRenderer, tick| {
            ws.session_mut().playback.playhead = Tick(tick).into();
            ws.rebuild_snapshot().unwrap();
            list.clear();
            renderer.render_snapshot(ws.snapshot(), ws.doc(), &viewport, pane, 1.0, &mut list);
            renderer.layer.base.cache_key()
        };
        let initial = frame(&mut renderer, 0);
        assert_eq!(frame(&mut renderer, FLICKS_PER_SECOND), initial);
        renderer.style = DopesheetStyle::light();
        assert_ne!(frame(&mut renderer, 0), initial);

        let layer = &mut renderer.layer;
        for _ in 0..10_000 {
            quad(&mut layer.base, pane, Color::WHITE);
        }
        layer.projection.polyline_points.resize(10_000, [0.0; 2]);
        frame(&mut renderer, 0);
        assert!(renderer.layer.base.capacities().0 < 4096);
        assert!(renderer.layer.projection.polyline_points.capacity() < 4096);
    }
}
