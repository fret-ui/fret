use std::fmt;

use dopesheet::{
    InstanceId, TickRange,
    model::{TimelineDoc, UnitTag},
    view::{
        LayerRevisions, TimelineViewSnapshot, Viewport2D, VisibleClip, VisibleClipMediaSegment,
    },
};
use fret_base::OccupantId;
use fret_canvas::{CanvasMaterials, Painter2D, PathBuilder, SegmentCap, SegmentInstance, Stroke};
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

/// Renderer-local registrations and physical pixel settings. Defaults to portable painting.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DopesheetGpuConfig {
    /// Optional canvas GPU material IDs. Missing registrations use portable primitives.
    pub materials: CanvasMaterials,
    /// Physical pixels per logical pixel for antialiasing and subpixel attenuation.
    pub scale_factor: f32,
    /// Bump when recreating the renderer or switching to or from CPU painting.
    pub generation: u64,
    /// Maximum clipped cubic bounding box area in physical pixels before flattening.
    pub max_cubic_sdf_area_px: f32,
}

impl Default for DopesheetGpuConfig {
    fn default() -> Self {
        Self {
            materials: CanvasMaterials::default(),
            scale_factor: 1.0,
            generation: 0,
            max_cubic_sdf_area_px: 120_000.0,
        }
    }
}

impl DopesheetGpuConfig {
    /// Use registrations belonging to the active renderer.
    #[must_use]
    pub const fn with_materials(mut self, materials: CanvasMaterials) -> Self {
        self.materials = materials;
        self
    }

    /// Set the surface's physical scale.
    #[must_use]
    pub const fn with_scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    /// Identify a new renderer even when it reuses material IDs.
    #[must_use]
    pub const fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    /// Set the cubic overdraw budget. Zero always selects chords.
    #[must_use]
    pub const fn with_max_cubic_sdf_area_px(mut self, area: f32) -> Self {
        self.max_cubic_sdf_area_px = area;
        self
    }

    fn sanitized(mut self) -> Self {
        self.scale_factor = if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor.clamp(0.25, 8.0)
        } else {
            1.0
        };
        self.max_cubic_sdf_area_px = if self.max_cubic_sdf_area_px.is_finite() {
            self.max_cubic_sdf_area_px.max(0.0)
        } else {
            Self::default().max_cubic_sdf_area_px
        };
        self
    }

    fn line(self, out: &mut DrawList, a: [f32; 2], b: [f32; 2], color: Color, width: f32) {
        let stroke = Stroke::new(width, color);
        if !self.polyline(out, &[a, b], stroke) {
            Painter2D::emit_segments(out, [[a, b]], stroke);
        }
    }
}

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
    /// Opt into registered GPU materials for this surface.
    pub gpu: DopesheetGpuConfig,
    /// Optional host work interval, independent of the transport loop.
    pub work_range: Option<TickRange>,
    layers: RetainedLayers,
    media: Option<Box<dyn DopesheetClipPainter>>,
    painter: Painter2D,
    path: PathBuilder,
}

impl fmt::Debug for DopesheetRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DopesheetRenderer")
            .field("style", &self.style)
            .field("gpu", &self.gpu)
            .field("work_range", &self.work_range)
            .field("has_clip_painter", &self.media.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct PaintFrame {
    document: InstanceId,
    gpu: DopesheetGpuConfig,
    visible: Rect,
    viewport: Viewport2D,
    style: DopesheetStyle,
    work_range: Option<TickRange>,
    loop_range: Option<(f32, f32)>,
    value_labels: (f64, f64, Option<UnitTag>),
}

#[derive(Default)]
struct RetainedLayers {
    frame: Option<PaintFrame>,
    revisions: Option<LayerRevisions>,
    background: DrawList,
    selected_rows: DrawList,
    base: DrawList,
    selection: DrawList,
    accents: DrawList,
    controls: DrawList,
    details: DrawList,
    overlay: DrawList,
    playhead: DrawList,
}

// DrawList retains all side tables on clear. Compact after leaving a large projection.
fn compact(list: &mut DrawList) {
    if list.capacities().0 > list.commands().len().saturating_mul(4).max(4096) {
        let previous = std::mem::take(list);
        append(list, &previous);
    }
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
    /// Use snapshots rebuilt by the engine so their layer revisions track geometry changes.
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
            || viewport.validate_for_projection().is_err()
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
        let gpu = self.gpu.sanitized();
        let frame = PaintFrame {
            gpu,
            visible,
            document: doc.instance_id(),
            viewport: *viewport,
            style,
            work_range: self.work_range,
            loop_range: snapshot.loop_range_x_px,
            value_labels: (
                snapshot.y_axis_info.min_label,
                snapshot.y_axis_info.max_label,
                snapshot.y_axis_info.unit,
            ),
        };
        let layers = &mut self.layers;
        let revisions = snapshot.layer_revisions;
        let previous = layers.revisions.replace(revisions);
        let same_frame = layers.frame.replace(frame) == Some(frame);
        let previous =
            previous.filter(|old| same_frame && old.snapshot_id == revisions.snapshot_id);
        let static_dirty =
            previous.is_none_or(|old| old.static_content != revisions.static_content);
        if static_dirty {
            let base = &mut layers.base;
            base.clear();
            layers.details.clear();
            let background = &mut layers.background;
            background.clear();
            quad(background, canvas, style.background);
            if let Some(area) = sheet {
                clip(background, area);
                sheet::rows(background, snapshot, viewport, style);
                background.push(DrawCmd::PopClip);
            }
            axes::ruler(base, snapshot, viewport, doc, self.work_range, style);
            if let Some(area) = sheet {
                clip(base, area);
                sheet::content(base, snapshot, style);
                base.push(DrawCmd::PopClip);
                clip(&mut layers.details, area);
                sheet::details(&mut layers.details, snapshot, style, gpu);
                layers.details.push(DrawCmd::PopClip);
            }
            if let Some(area) = graph {
                clip(base, area);
                let ticks = axes::value_ticks(snapshot, viewport);
                axes::value_grid(base, ticks.clone(), area, style);
                graph::curves(
                    base,
                    snapshot,
                    doc,
                    &frame,
                    area,
                    &mut self.painter,
                    &mut self.path,
                );
                let details = &mut layers.details;
                clip(details, area);
                axes::value_labels(details, ticks, snapshot.y_axis_info.unit, area, style);
                for k in &snapshot.graph_keys {
                    sheet::key(details, k.position_px, k.interpolation, false, style);
                }
                details.push(DrawCmd::PopClip);
                base.push(DrawCmd::PopClip);
                if sheet.is_some() {
                    quad(base, Rect::new(0.0, area.y - 1.0, w, 2.0), style.divider);
                }
            }
            compact(background);
            compact(base);
            compact(&mut layers.details);
        }
        if static_dirty || previous.is_some_and(|old| old.selection != revisions.selection) {
            let rows = &mut layers.selected_rows;
            let selection = &mut layers.selection;
            let accents = &mut layers.accents;
            accents.clear();
            rows.clear();
            selection.clear();
            if let Some(area) = sheet {
                clip(rows, area);
                clip(selection, area);
                sheet::selection(rows, selection, snapshot, &frame);
                clip(accents, area);
                for &i in &snapshot.interaction.selected_clips {
                    sheet::clip_outline(accents, &snapshot.clips[i as usize], style);
                }
                accents.push(DrawCmd::PopClip);
                rows.push(DrawCmd::PopClip);
                selection.push(DrawCmd::PopClip);
            }
            if let Some(area) = graph {
                clip(selection, area);
                graph::selection(
                    selection,
                    snapshot,
                    &frame,
                    area,
                    &mut self.painter,
                    &mut self.path,
                );
                selection.push(DrawCmd::PopClip);
                clip(accents, area);
                graph::selected_keys(accents, snapshot, style);
                accents.push(DrawCmd::PopClip);
            }
            compact(accents);
            compact(rows);
            compact(selection);
        }
        if static_dirty || previous.is_some_and(|old| old.interaction != revisions.interaction) {
            let controls = &mut layers.controls;
            controls.clear();
            if let Some(area) = sheet {
                clip(controls, area);
                sheet::controls(controls, snapshot, style);
                controls.push(DrawCmd::PopClip);
            }
            if let Some(area) = graph {
                clip(controls, area);
                graph::controls(controls, snapshot, style, gpu);
                controls.push(DrawCmd::PopClip);
            }
            compact(controls);
        }
        if static_dirty || previous.is_some_and(|old| old.overlay != revisions.overlay) {
            let out = &mut layers.overlay;
            out.clear();
            if let Some(area) = sheet {
                clip(out, area);
                sheet::ghosts(out, snapshot, style, doc, viewport);
                if let Some(cage) = snapshot.retime_cage_px {
                    retime_cage(out, cage, false, style, gpu);
                }
                out.push(DrawCmd::PopClip);
            }
            if let Some(area) = graph {
                clip(out, area);
                graph::ghosts(out, snapshot, style, doc, viewport);
                if let Some(cage) = snapshot.retime_cage_px {
                    retime_cage(out, cage, true, style, gpu);
                }
                out.push(DrawCmd::PopClip);
            }
            feedback(out, snapshot, canvas, style);
            compact(out);
        }
        if previous.is_none_or(|old| old.playhead != revisions.playhead) {
            layers.playhead.clear();
            playhead(
                &mut layers.playhead,
                snapshot.playhead_x_px,
                canvas,
                viewport.layout.ruler_height_px,
                style,
            );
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
        append(out, &layers.background);
        append(out, &layers.selected_rows);
        append(out, &layers.base);
        append(out, &layers.selection);
        if let Some(area) = sheet.and_then(|r| r.intersection(visible))
            && let Some(media) = &mut self.media
        {
            sheet::media(
                out,
                snapshot,
                area,
                style,
                &mut self.painter,
                media.as_mut(),
            );
        }
        append(out, &layers.details);
        append(out, &layers.controls);
        append(out, &layers.accents);
        append(out, &layers.overlay);
        append(out, &layers.playhead);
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
        (node == self.target.node() && valid(bounds)).then_some(bounds)
    }
    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if context.node == self.target.node() && self.target.is_live_in(tree) {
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

fn feedback(out: &mut DrawList, s: &TimelineViewSnapshot, canvas: Rect, style: DopesheetStyle) {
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
}

fn playhead(out: &mut DrawList, x: f32, canvas: Rect, ruler: f32, style: DopesheetStyle) {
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

fn retime_cage(
    out: &mut DrawList,
    cage: dopesheet::view::VisibleRetimeCage,
    graph: bool,
    style: DopesheetStyle,
    gpu: DopesheetGpuConfig,
) {
    let range = if graph {
        cage.y_range_px
    } else {
        cage.sheet_y_range_px
    };
    let Some((top, bottom)) = range else {
        return;
    };
    let (left, right) = (cage.x0, cage.x1);
    let color = style.snap_guide;
    let width = style.border_width.max(1.0);
    let middle = top.midpoint(bottom);
    for (a, b) in [
        ([left, top], [right, top]),
        ([left, bottom], [right, bottom]),
        ([left, top], [left, bottom]),
        ([right, top], [right, bottom]),
    ] {
        gpu.line(out, a, b, color, width);
    }
    let pivot = cage.pivot_x_px;
    if left < pivot && pivot < right {
        gpu.line(
            out,
            [pivot, top],
            [pivot, bottom],
            faded(color, 0.55),
            width,
        );
    }
    let mut handle = |x, y| {
        let r = style.handle_radius;
        panel(
            out,
            Rect::new(x - r, y - r, r * 2.0, r * 2.0),
            color,
            style.key_stroke,
            style.border_width,
            1.0,
        );
    };
    handle(left, middle);
    handle(right, middle);
    if graph && top < bottom {
        handle(left.midpoint(right), top);
        handle(left.midpoint(right), bottom);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DopesheetSession;
    use dopesheet::{
        DocId, DopesheetWorkspace, FLICKS_PER_SECOND, Tick,
        model::{CurveKey, CurveTrack, TrackKind},
        view::{UpdatedLayers, ViewMode},
    };
    use fret_render::MaterialId;

    fn materials() -> CanvasMaterials {
        CanvasMaterials::default()
            .with_curve(MaterialId(1))
            .with_segment(MaterialId(2))
    }

    #[test]
    fn cubic_budget_uses_visible_physical_area_and_rebinds_reused_material_ids() {
        use dopesheet::view::VisibleCurveSegment;
        let mut doc = TimelineDoc::new(DocId(12));
        let track_id = doc
            .add_track(None, TrackKind::Curve(CurveTrack::default()))
            .unwrap();
        let viewport = Viewport2D {
            mode: ViewMode::GraphEditor {
                y_mode: Default::default(),
            },
            ..Default::default()
        };
        let mut snapshot = TimelineViewSnapshot::default();
        snapshot
            .curve_segments
            .push(VisibleCurveSegment::CubicBezier {
                track_id,
                p0: [10., 40.],
                p1: [80., 450.],
                p2: [840., 50.],
                p3: [900., 460.],
                color_token: 0,
                endpoints: Default::default(),
                origin: Default::default(),
            });
        let mut renderer = DopesheetRenderer::default();
        let mut list = DrawList::new();
        let mut paint = |gpu, width| {
            renderer.gpu = gpu;
            list.clear();
            renderer.render_snapshot(
                &snapshot,
                &doc,
                &viewport,
                Rect::new(0., 0., width, 480.),
                1.,
                &mut list,
            );
            let mut counts = [0usize; 2];
            for cmd in list.commands() {
                if let DrawCmd::CustomMaterial {
                    material,
                    payload,
                    vertex_count,
                    ..
                } = cmd
                {
                    assert_eq!(*vertex_count, 4);
                    counts[material.0 as usize - 1] += 1;
                    assert!(list.material_payload(*payload).is_some());
                }
            }
            if counts != [0, 0] {
                assert!(
                    !renderer
                        .layers
                        .base
                        .commands()
                        .iter()
                        .any(|c| matches!(c, DrawCmd::PushTransform(_)))
                );
            }
            (renderer.layers.base.cache_key(), counts)
        };
        let gpu = DopesheetGpuConfig::default().with_materials(materials());
        let (base, counts) = paint(gpu, 960.);
        assert!(counts[0] == 0 && counts[1] > 1);
        assert_eq!(paint(gpu, 960.).0, base);
        let gpu = gpu.with_generation(1);
        assert_ne!(paint(gpu, 960.).0, base);
        assert_eq!(paint(gpu, 100.).1, [1, 0]);
        assert!(paint(gpu, 960.).1[1] > 1);
        let gpu = gpu.with_max_cubic_sdf_area_px(500_000.);
        assert_eq!(paint(gpu, 960.).1, [1, 0]);
        assert!(paint(gpu.with_scale_factor(2.), 960.).1[1] > 1);
        let segments = CanvasMaterials::default().with_segment(MaterialId(2));
        assert!(paint(gpu.with_materials(segments), 960.).1[1] > 1);
        let curves = CanvasMaterials::default().with_curve(MaterialId(1));
        let curve_only = gpu.with_materials(curves);
        assert_eq!(paint(curve_only, 960.).1, [1, 0]);
        assert_eq!(
            paint(curve_only.with_max_cubic_sdf_area_px(0.), 960.).1,
            [0, 0]
        );
        assert_eq!(
            paint(gpu.with_materials(CanvasMaterials::default()), 960.).1,
            [0, 0]
        );
        assert!(
            list.commands()
                .iter()
                .filter(|c| matches!(c, DrawCmd::PushTransform(_)))
                .count()
                > 1
        );
    }

    #[test]
    fn changing_only_the_axis_unit_repaints_labels_without_allocating() {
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
    fn hover_and_selection_retain_static_draw_lists() {
        use dopesheet::{TimelineCommand, TimelineInput};
        let viewport = Viewport2D {
            mode: ViewMode::Split {
                split_ratio: 0.5,
                y_mode: Default::default(),
            },
            ..Default::default()
        };
        let mut doc = TimelineDoc::new(DocId(1));
        let mut curve = CurveTrack::default();
        for i in 1..=2 {
            curve
                .insert_key(CurveKey::new(
                    Tick(FLICKS_PER_SECOND * i),
                    0.,
                    Default::default(),
                ))
                .unwrap();
        }
        doc.add_track(None, TrackKind::Curve(curve)).unwrap();
        let mut session = DopesheetSession::from_doc(doc, viewport).unwrap();
        let key = session.rebuild_snapshot().unwrap().dopesheet_keys[0];
        let mut renderer = DopesheetRenderer::default();
        renderer.gpu.materials = materials();
        let mut list = DrawList::new();
        let mut paint = |s: &mut DopesheetSession| {
            s.rebuild_snapshot().unwrap();
            list.clear();
            renderer.render_snapshot(
                s.snapshot(),
                s.doc(),
                s.viewport(),
                Rect::new(0., 0., 960., 480.),
                1.,
                &mut list,
            );
            let l = &renderer.layers;
            (
                [
                    l.background.cache_key(),
                    l.base.cache_key(),
                    l.details.cache_key(),
                ],
                (l.selection.cache_key(), l.accents.cache_key()),
                l.controls.cache_key(),
            )
        };
        let (base, selection, controls) = paint(&mut session);
        let hover = |s: &mut DopesheetSession, x| {
            s.dispatch_input(TimelineInput::PointerMove {
                pointer_px: (x, key.row_y_px),
                modifiers: Default::default(),
            })
            .unwrap();
        };
        hover(&mut session, key.x_px);
        let (after, selected, hovered) = paint(&mut session);
        assert_eq!(after, base);
        assert_eq!(selection, selected);
        assert_ne!(controls, hovered);
        session.execute_command(TimelineCommand::SelectAll).unwrap();
        let (after, selected, _) = paint(&mut session);
        assert_eq!(after, base);
        assert_ne!(selection, selected);
        // The first hit test after SelectAll prepares the engine's selection scratch.
        // Even on that transition the projection and drawing must reuse their buffers.
        hover(&mut session, key.x_px + 30.);
        let transition = allocation_counter::measure(|| {
            let (after, selection, _) = paint(&mut session);
            assert_eq!(after, base);
            assert_eq!(selection, selected);
        });
        assert_eq!(transition.bytes_total, 0);
        let allocations = allocation_counter::measure(|| {
            for _ in 0..8 {
                for x in [key.x_px, key.x_px + 30.] {
                    hover(&mut session, x);
                    let (after, selection, _) = paint(&mut session);
                    assert_eq!(after, base);
                    assert_eq!(selection, selected);
                }
            }
        });
        assert_eq!(allocations.bytes_total, 0);
    }

    #[test]
    fn playhead_only_frames_rebuild_no_static_or_overlay_commands_and_allocate_nothing() {
        for materials in [CanvasMaterials::default(), materials()] {
            scrub(materials);
        }
    }

    fn scrub(materials: CanvasMaterials) {
        let viewport = Viewport2D {
            mode: ViewMode::Split {
                split_ratio: 0.5,
                y_mode: Default::default(),
            },
            ..Default::default()
        };
        let mut doc = TimelineDoc::new(DocId(43));
        let mut curve = CurveTrack::default();
        for (tick, value) in [(0, 0.0), (FLICKS_PER_SECOND, 0.9)] {
            curve
                .insert_key(CurveKey::new(Tick(tick), value, Default::default()))
                .unwrap();
        }
        doc.add_track(None, TrackKind::Curve(curve)).unwrap();
        let mut session = DopesheetSession::from_doc(doc, viewport).unwrap();
        let mut renderer = DopesheetRenderer::default();
        let mut list = DrawList::new();
        renderer.gpu = DopesheetGpuConfig::default()
            .with_materials(materials)
            .with_scale_factor(2.0);
        let pane = Rect::new(0.0, 0.0, 960.0, 480.0);
        let mut frame = |renderer: &mut DopesheetRenderer, session: &DopesheetSession| {
            list.clear();
            renderer.render_snapshot(
                session.snapshot(),
                session.doc(),
                &viewport,
                pane,
                1.0,
                &mut list,
            );
        };
        session.set_playhead(Tick(FLICKS_PER_SECOND / 32));
        let snapshot = session.rebuild_snapshot().unwrap();
        assert_eq!(snapshot.visible_rows.len(), 1);
        assert!(!snapshot.curve_segments.is_empty());
        let initial = snapshot.layer_revisions;
        frame(&mut renderer, &session);
        assert_eq!(
            renderer
                .layers
                .base
                .commands()
                .iter()
                .any(|c| matches!(c, DrawCmd::CustomMaterial { .. })),
            !materials.is_empty()
        );
        let base = renderer.layers.base.cache_key();
        let details = renderer.layers.details.cache_key();
        let overlay = renderer.layers.overlay.cache_key();
        let stats = allocation_counter::measure(|| {
            for i in 2..32 {
                let head = renderer.layers.playhead.cache_key();
                session.set_playhead(Tick(FLICKS_PER_SECOND / 32 * i));
                let (updated, snapshot) = session.update_snapshot().unwrap();
                assert_eq!(
                    updated,
                    UpdatedLayers {
                        playhead: true,
                        ..Default::default()
                    }
                );
                let rev = snapshot.layer_revisions;
                assert_eq!(rev.static_content, initial.static_content);
                assert_eq!(rev.non_playhead, initial.non_playhead);
                assert_eq!(rev.overlay, initial.overlay);
                assert!(rev.playhead > initial.playhead);
                frame(&mut renderer, &session);
                assert_eq!(renderer.layers.base.cache_key(), base);
                assert_eq!(renderer.layers.details.cache_key(), details);
                assert_eq!(renderer.layers.overlay.cache_key(), overlay);
                assert_ne!(renderer.layers.playhead.cache_key(), head);
            }
        });
        assert_eq!(stats.count_total, 0);
        assert_eq!(stats.bytes_total, 0);

        for _ in 0..10_000 {
            quad(&mut renderer.layers.base, pane, Color::WHITE);
        }
        renderer.style = DopesheetStyle::light();
        frame(&mut renderer, &session);
        assert_ne!(renderer.layers.base.cache_key(), base);
        assert!(renderer.layers.base.capacities().0 < 4096);
    }
}
