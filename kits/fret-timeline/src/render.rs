//! Timeline painting in the shared DrawList ABI, with reusable GPU stroke batches.

use fret_canvas::{
    CanvasCmd, Painter2D, PathBuilder, Stroke, StrokeBatch, StrokeMesh, StrokeOptions, StrokePaint,
    VectorPath,
};
use fret_core::{
    NodeId, UiTree,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_render::{BorderWidths, ClipShape, Color, DrawCmd, DrawList, QuadPaint, Rect};
use smallvec::SmallVec;

use crate::{
    CurveEditor, CurveSegment, TimelineController, TimelineMode, TimelinePanes, TimelineSelectId,
    TrackId,
    dopesheet::{bottom, right},
};

const TOLERANCE: f32 = 0.25;

/// Palette for painting timeline panes and their interaction feedback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineStyle {
    /// Base fill behind tracks and curves.
    pub background: Color,
    /// Stripe fill distinguishing adjacent track rows.
    pub alternate_row: Color,
    /// Row fill for a selected track.
    pub selected_row: Color,
    /// Color of secondary divisions and row separators.
    pub minor_grid: Color,
    /// Color emphasizing primary grid divisions.
    pub major_grid: Color,
    /// Fill for unselected key markers.
    pub key: Color,
    /// Highlight for selected key markers.
    pub selected_key: Color,
    /// Stroke marking the current playback time.
    pub playhead: Color,
    /// Curve colors indexed by track ID modulo four.
    pub curves: [Color; 4],
}

impl Default for TimelineStyle {
    fn default() -> Self {
        Self {
            background: rgb(20, 24, 34),
            alternate_row: rgb(24, 29, 40),
            selected_row: rgb(37, 49, 65),
            minor_grid: rgb(35, 41, 55),
            major_grid: rgb(49, 58, 74),
            key: rgb(138, 156, 179),
            selected_key: rgb(242, 214, 140),
            playhead: rgb(248, 132, 124),
            curves: [
                rgb(129, 174, 255),
                rgb(115, 211, 174),
                rgb(242, 185, 106),
                rgb(206, 161, 251),
            ],
        }
    }
}

/// All inputs to curve geometry and selection paint. The playhead is a separate overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CurveFrame {
    rows: fret_core::TransactionId,
    curves: fret_core::TransactionId,
    time: crate::TimeAxisTransform,
    value: crate::ValueAxisTransform,
    rate: f64,
    scroll: f64,
    pane: Rect,
    height: f64,
    style: TimelineStyle,
}

impl CurveFrame {
    fn new(timeline: &TimelineController, pane: Rect, height: f64, style: TimelineStyle) -> Self {
        Self {
            rows: timeline.rows_revision,
            curves: timeline.curve_revision,
            time: *timeline.time_axis(),
            value: *timeline.value_axis(),
            rate: timeline.frame_rate().fps(),
            scroll: timeline.scroll_offset(),
            pane,
            height,
            style,
        }
    }
}

// DrawList::clear retains all columns. Compact on a fourfold drop after a large
// projection, even if the new frame is then replayed indefinitely without rebuilding.
#[derive(Debug, Default)]
struct CurveLayer {
    draws: DrawList,
    peak: usize,
}

impl CurveLayer {
    fn finish(&mut self) -> bool {
        let count = self.draws.commands().len();
        if reclaim(&mut self.peak, count) {
            let previous = std::mem::take(&mut self.draws);
            append(&mut self.draws, &previous);
            return true;
        }
        false
    }
}

fn reclaim(peak: &mut usize, count: usize) -> bool {
    let trim = *peak > count.saturating_mul(4).max(4096);
    *peak = if trim { count } else { (*peak).max(count) };
    trim
}

fn append(out: &mut DrawList, layer: &DrawList) {
    out.append_remapped(layer, None, std::convert::identity)
        .expect("balanced canvas layer without text or external slots");
}

/// Reusable drawing buffers and cached geometry for both timeline panes.
#[derive(Debug, Default)]
pub struct TimelineRenderer {
    /// Palette applied to subsequent draw calls.
    pub style: TimelineStyle,
    path: PathBuilder,
    painter: Painter2D,
    grid_layer: DrawList,
    curve_layer: CurveLayer,
    feedback: CurveLayer,
    mesh_peak: usize,
    painted: Option<(CurveFrame, f32)>,
    stroked: Option<(CurveFrame, f32)>,
    mesh: StrokeMesh,
    batches: SmallVec<[StrokeBatch; 2]>,
}

impl TimelineRenderer {
    /// Binds painting to the controller and mounted pane occupants for this overlay.
    pub fn overlay<'a>(
        &'a mut self,
        timeline: &'a TimelineController,
        panes: TimelinePanes,
    ) -> TimelineOverlay<'a> {
        TimelineOverlay {
            renderer: self,
            timeline,
            panes,
        }
    }

    /// Appends clipped row, key and playhead drawing commands at the requested opacity.
    pub fn paint_dope_sheet(
        &mut self,
        timeline: &TimelineController,
        pane: Rect,
        opacity: f32,
        out: &mut DrawList,
    ) {
        if !valid_pane(pane) {
            return;
        }
        push_clip(out, pane);
        quad(out, pane, self.style.background, opacity);
        let view = timeline.dope_sheet(pane);
        for row in view.rows() {
            let selected = timeline
                .selection()
                .contains(&TimelineSelectId::Track(row.track.id));
            if selected || row.index % 2 == 1 {
                let fill = if selected {
                    self.style.selected_row
                } else {
                    self.style.alternate_row
                };
                quad(out, row.bounds, fill, opacity);
            }
            quad(
                out,
                Rect::new(pane.x, bottom(row.bounds) as f32 - 1.0, pane.width, 1.0),
                self.style.minor_grid,
                opacity,
            );
        }
        for tick in timeline
            .time_axis()
            .ruler_marks(f64::from(pane.x)..right(pane), timeline.frame_rate())
        {
            let color = if tick.major {
                self.style.major_grid
            } else {
                self.style.minor_grid
            };
            quad(
                out,
                Rect::new(tick.screen_x as f32 - 0.5, pane.y, 1.0, pane.height),
                color,
                opacity,
            );
        }
        let axis = view.time_axis();
        self.painter.clear();
        if let Some(range) = axis.visible_time(f64::from(pane.x)..right(pane)) {
            for row in view.rows() {
                for key in row.track.keys_in(range) {
                    let center = [axis.time_to_screen(key.time_secs) as f32, row.key_y()];
                    let selected = timeline
                        .selection()
                        .contains(&TimelineSelectId::Key(row.track.id, key.id));
                    let color = if selected {
                        self.style.selected_key
                    } else {
                        self.style.key
                    };
                    let opacity = if row.track.muted || row.track.locked {
                        opacity * 0.48
                    } else {
                        opacity
                    };
                    self.painter.push(CanvasCmd::Polygon {
                        points: diamond(center, if selected { 5.5 } else { 4.0 }).into(),
                        fill_color: faded(color, opacity),
                        stroke: None,
                    });
                }
            }
        }
        self.painter.emit_draw_list(out, TOLERANCE);
        playhead(timeline, pane, self.style.playhead, opacity, out);
        out.push(DrawCmd::PopClip);
    }

    /// Appends the value grid, curves and editing feedback for the given pane.
    pub fn paint_curve_editor(
        &mut self,
        timeline: &TimelineController,
        pane: Rect,
        track_viewport_height: f64,
        opacity: f32,
        out: &mut DrawList,
    ) {
        if !valid_pane(pane) {
            return;
        }
        push_clip(out, pane);
        quad(out, pane, self.style.background, opacity);
        let frame = CurveFrame::new(timeline, pane, track_viewport_height, self.style);
        if self.painted != Some((frame, opacity)) {
            let editor = timeline.curve_editor(pane, track_viewport_height);
            if self.painted.is_none_or(|(old, alpha)| {
                old.time != frame.time
                    || old.value != frame.value
                    || old.pane != pane
                    || old.rate != frame.rate
                    || old.style.minor_grid != frame.style.minor_grid
                    || old.style.major_grid != frame.style.major_grid
                    || alpha != opacity
            }) {
                self.grid_layer.clear();
                grid_paths(
                    &editor,
                    timeline,
                    self.style,
                    &mut self.path,
                    |path, mut stroke| {
                        stroke.color = faded(stroke.color, opacity);
                        self.painter
                            .emit_path(path, stroke, TOLERANCE, &mut self.grid_layer);
                    },
                );
            }
            self.curve_layer.draws.clear();
            curve_paths(&editor, self.style, &mut self.path, |path, mut stroke| {
                stroke.color = faded(stroke.color, opacity);
                self.painter.emit_dynamic_path(
                    path,
                    stroke,
                    TOLERANCE,
                    &mut self.curve_layer.draws,
                );
            });
            if self.curve_layer.finish() {
                self.path = PathBuilder::new();
            }
            self.feedback.draws.clear();
            self.record_feedback(&editor, timeline, opacity);
            if self.feedback.finish() {
                self.painter = Painter2D::new();
            }
            self.painted = Some((frame, opacity));
        }
        for layer in [
            &self.grid_layer,
            &self.curve_layer.draws,
            &self.feedback.draws,
        ] {
            append(out, layer);
        }
        playhead(timeline, pane, self.style.playhead, opacity, out);
        out.push(DrawCmd::PopClip);
    }

    fn record_feedback(
        &mut self,
        editor: &CurveEditor<'_>,
        timeline: &TimelineController,
        opacity: f32,
    ) {
        self.painter.clear();
        let painter = &mut self.painter;
        let style = self.style;
        for handle in editor.tangents() {
            let position = editor
                .data_to_screen(handle.point)
                .map(|coord| coord as f32);
            let track = timeline.snapshot().track(handle.track);
            if let Some(key) = track.and_then(|track| track.key_position(handle.key.into())) {
                let color = faded(style.selected_key, opacity * 0.8);
                Painter2D::emit_segments(
                    &mut self.feedback.draws,
                    [[
                        editor.data_to_screen(key).map(|coord| coord as f32),
                        position,
                    ]],
                    Stroke { width: 1.0, color },
                );
                painter.push(CanvasCmd::Circle {
                    center: position,
                    radius: crate::curve_editor::TANGENT_HANDLE_RADIUS,
                    fill_color: color,
                    stroke: None,
                });
            }
        }
        for track in editor.tracks() {
            for key in editor.keys(track.id) {
                if let Some(center) = editor.visible_key_center(key) {
                    let selected = timeline
                        .selection()
                        .contains(&TimelineSelectId::Key(track.id, key.id.into()));
                    let (radius, color) = if selected {
                        (4.4, style.selected_key)
                    } else {
                        (3.1, curve_color(style, track.id, track.muted))
                    };
                    painter.push(CanvasCmd::Circle {
                        center,
                        radius,
                        fill_color: faded(color, opacity),
                        stroke: Some(Stroke {
                            width: 1.0,
                            color: faded(style.background, opacity),
                        }),
                    });
                }
            }
        }
        painter.emit_draw_list(&mut self.feedback.draws, TOLERANCE);
    }

    /// Builds shared grid and curve batches in surface coordinates. The caller uploads the
    /// mesh and emits the batches inside the pane clip, using its registered stroke material.
    pub fn curve_strokes(
        &mut self,
        timeline: &TimelineController,
        pane: Rect,
        track_viewport_height: f64,
        scale_factor: f32,
    ) -> (&StrokeMesh, &[StrokeBatch]) {
        let frame = CurveFrame::new(timeline, pane, track_viewport_height, self.style);
        if self.stroked == Some((frame, scale_factor)) {
            return (&self.mesh, &self.batches);
        }
        self.stroked = Some((frame, scale_factor));
        self.mesh.clear();
        self.batches.clear();
        if valid_pane(pane) && scale_factor.is_finite() && scale_factor > 0.0 {
            let editor = timeline.curve_editor(pane, track_viewport_height);
            let mesh = &mut self.mesh;
            let append = |mesh: &mut StrokeMesh, path: &VectorPath, stroke: Stroke| {
                mesh.append_path(
                    path,
                    StrokeOptions {
                        width: stroke.width,
                        paint: StrokePaint::Solid(stroke.color),
                        ..Default::default()
                    },
                    scale_factor,
                    TOLERANCE / scale_factor,
                    Some(pane),
                );
            };
            grid_paths(
                &editor,
                timeline,
                self.style,
                &mut self.path,
                |path, stroke| append(mesh, path, stroke),
            );
            self.batches.extend(mesh.finish_batch());
            curve_paths(&editor, self.style, &mut self.path, |path, stroke| {
                append(mesh, path, stroke)
            });
            self.batches.extend(mesh.finish_batch());
        }
        if reclaim(&mut self.mesh_peak, self.mesh.vertices.len()) {
            // Drop internal tessellation scratch along with the upload buffers.
            self.mesh.shrink_to_fit();
            self.path = PathBuilder::new();
        }
        (&self.mesh, &self.batches)
    }
}

/// Lends the same shared controller to both authored panes during extraction.
#[derive(Debug)]
pub struct TimelineOverlay<'a> {
    renderer: &'a mut TimelineRenderer,
    timeline: &'a TimelineController,
    panes: TimelinePanes,
}

impl PaintOverlay for TimelineOverlay<'_> {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        let mode = self.timeline.mode();
        let dope = mode != TimelineMode::CurveEditor
            && self
                .panes
                .dope_sheet
                .is_some_and(|owner| owner.node == node);
        let curve = mode != TimelineMode::DopeSheet
            && self
                .panes
                .curve_editor
                .is_some_and(|owner| owner.node == node);
        ((dope || curve) && valid_pane(bounds)).then_some(bounds)
    }

    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        let PaintOverlayContext {
            node,
            bounds,
            opacity,
            ..
        } = context;
        if self
            .panes
            .dope_sheet
            .is_some_and(|owner| owner.node == node && owner.is_live_in(tree))
        {
            self.renderer
                .paint_dope_sheet(self.timeline, bounds, opacity, out);
        } else if self
            .panes
            .curve_editor
            .is_some_and(|owner| owner.node == node && owner.is_live_in(tree))
        {
            let track_height = if self.timeline.mode() == TimelineMode::Split {
                self.panes
                    .dope_sheet
                    .filter(|owner| owner.is_live_in(tree))
                    .and_then(|owner| tree.bounds(owner.node))
                    .map_or(bounds.height, |pane| pane.height)
            } else {
                bounds.height
            };
            self.renderer.paint_curve_editor(
                self.timeline,
                bounds,
                f64::from(track_height),
                opacity,
                out,
            );
        }
    }
}

fn grid_paths(
    editor: &CurveEditor<'_>,
    timeline: &TimelineController,
    style: TimelineStyle,
    path: &mut PathBuilder,
    mut visit: impl FnMut(&VectorPath, Stroke),
) {
    let pane = editor.bounds();
    let right = right(pane);
    let bottom = bottom(pane) as f32;
    let value_grid = editor.value_axis().ticks(pane);
    for (major, color) in [(false, style.minor_grid), (true, style.major_grid)] {
        path.clear();
        for tick in timeline
            .time_axis()
            .ruler_marks(f64::from(pane.x)..right, timeline.frame_rate())
            .filter(|tick| tick.major == major)
        {
            let x = tick.screen_x as f32;
            path.move_to([x, pane.y]).line_to([x, bottom]);
        }
        for tick in value_grid
            .clone()
            .into_iter()
            .flatten()
            .filter(|tick| tick.major == major)
        {
            let y = tick.screen as f32;
            path.move_to([pane.x, y]).line_to([right as f32, y]);
        }
        visit(path.as_path(), Stroke { width: 1.0, color });
    }
}

fn curve_paths(
    editor: &CurveEditor<'_>,
    style: TimelineStyle,
    path: &mut PathBuilder,
    mut visit: impl FnMut(&VectorPath, Stroke),
) {
    let project = |point| editor.data_to_screen(point).map(|value| value as f32);
    for track in editor.tracks() {
        path.clear();
        let mut last = None;
        for segment in editor.segments(track.id) {
            match segment {
                CurveSegment::Bezier(points) => {
                    let [start, a, b, end] = points.map(project);
                    if last != Some(start) {
                        path.move_to(start);
                    }
                    path.cubic_to(a, b, end);
                    last = Some(end);
                }
                CurveSegment::Constant { start, end } => {
                    let (start, end) = (project(start), project(end));
                    if last != Some(start) {
                        path.move_to(start);
                    }
                    path.line_to([end[0], start[1]]).line_to(end);
                    last = Some(end);
                }
            }
        }
        visit(
            path.as_path(),
            Stroke {
                width: 2.0,
                color: curve_color(style, track.id, track.muted),
            },
        );
    }
}

fn playhead(
    timeline: &TimelineController,
    pane: Rect,
    color: Color,
    opacity: f32,
    out: &mut DrawList,
) {
    let x = timeline.time_axis().time_to_screen(timeline.playhead());
    if x >= f64::from(pane.x) && x < right(pane) {
        quad(
            out,
            Rect::new(x as f32 - 0.5, pane.y, 1.0, pane.height),
            color,
            opacity,
        );
    }
}

fn diamond([x, y]: [f32; 2], size: f32) -> [[f32; 2]; 4] {
    [[x - size, y], [x, y - size], [x + size, y], [x, y + size]]
}

fn curve_color(style: TimelineStyle, track: TrackId, muted: bool) -> Color {
    faded(
        style.curves[(track.0 % 4) as usize],
        if muted { 0.45 } else { 1.0 },
    )
}

fn faded(mut color: Color, opacity: f32) -> Color {
    color.a *= opacity;
    color
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_srgb8(r, g, b, 255)
}

fn quad(out: &mut DrawList, bounds: Rect, color: Color, opacity: f32) {
    out.push_quad(
        bounds,
        color,
        BorderWidths::default(),
        opacity,
        QuadPaint::default(),
    );
}

fn push_clip(out: &mut DrawList, pane: Rect) {
    out.push(DrawCmd::PushClip(ClipShape::rect(pane)));
}

fn valid_pane(pane: Rect) -> bool {
    // DrawList rectangles use f32 logical edges.
    pane.width > 0.0
        && pane.height > 0.0
        && [pane.x, pane.y, pane.x + pane.width, pane.y + pane.height]
            .into_iter()
            .all(f32::is_finite)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TimelinePane, TimelineSnapshot, TimelineTrack};
    use fret_canvas::BezierCurve;
    use fret_core::{Modifiers, SeatId};

    #[test]
    fn smaller_cached_frames_release_peak_selection_and_stroke_storage() {
        let pane = Rect::new(0.0, 0.0, 800.0, 160.0);
        let mut curve = BezierCurve::new(0.0..=8.0, -1.0..=1.0).unwrap();
        curve
            .insert_keys_f64(
                (0..10_000).map(|i| [f64::from(i) * 0.0007, (f64::from(i) * 0.1).sin()]),
            )
            .unwrap();
        let snapshot =
            TimelineSnapshot::new(vec![TimelineTrack::numeric(TrackId(1), "X", curve)]).unwrap();
        let mut t = TimelineController::new(snapshot);
        t.select_marquee(
            SeatId::PRIMARY,
            TimelinePane::CurveEditor,
            pane,
            pane,
            Modifiers::default(),
        );
        let mut renderer = TimelineRenderer::default();
        let mut out = DrawList::new();
        renderer.paint_curve_editor(&t, pane, 160.0, 1.0, &mut out);
        let peak = renderer.feedback.draws.capacities().0;
        let strokes = renderer
            .curve_strokes(&t, pane, 160.0, 1.0)
            .0
            .vertices
            .capacity();
        assert!(peak > 40_000);
        t.clear_selection();
        out.clear();
        renderer.paint_curve_editor(&t, pane, 160.0, 1.0, &mut out);
        assert!(renderer.feedback.draws.capacities().0 < peak / 2);
        assert!(t.time_axis_mut().zoom_at(300.0, 100.0));
        out.clear();
        renderer.paint_curve_editor(&t, pane, 160.0, 1.0, &mut out);
        assert!(renderer.curve_layer.draws.capacities().0 < 4096);
        assert!(
            renderer
                .curve_strokes(&t, pane, 160.0, 1.0)
                .0
                .vertices
                .capacity()
                < strokes / 4
        );
    }
}
