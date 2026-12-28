//! An external host using only published editor extension points.
use fret_core::{
    layout::Length,
    paint::EditorPaintContext,
    text::{LineHeight, ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle},
};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_editor::*;
use fret_render::{Color, DamageRegion, DrawList, Rect};
use std::{cell::Cell, rc::Rc};

struct Collaboration {
    ghost: ShapedParagraph,
    suggestion: usize,
    remote: usize,
}
impl EditorLayer for Collaboration {
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::ContentOverlay
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        if let Some(r) = f.byte_rect(self.suggestion, VisualAffinity::Downstream) {
            let _ = self.ghost.paint_glyphs(
                [r.x, r.y],
                Color::from_srgb8(133, 148, 180, 255),
                &[],
                ctx,
            );
        }
        if let Some(r) = f.byte_rect(self.remote, VisualAffinity::Downstream) {
            let c = Color::from_srgb8(51, 228, 192, 255);
            ctx.fill_rect(Rect::new(r.x, r.y, 2., r.height), c);
            ctx.fill_rect(Rect::new(r.x, r.y, 8., 4.), c);
        }
    }
}
struct Breakpoints(Rc<Cell<Option<usize>>>);
impl GutterColumn for Breakpoints {
    fn width(&self, _: &PreparedViewportSnapshot) -> f32 {
        22.
    }
    fn on_click(&mut self, _: &PreparedViewportSnapshot, line: usize, _: [f32; 2]) -> bool {
        self.0.set((self.0.get() != Some(line)).then_some(line));
        true
    }
    fn paint(&self, f: &PreparedViewportSnapshot, rect: Rect, ctx: &mut EditorPaintContext<'_>) {
        for (line, _, p, origin) in f.display_map().paragraphs() {
            if Some(line) == self.0.get() {
                ctx.fill_rect(
                    Rect::new(rect.x + 6., origin[1] + p.height() / 2. - 5., 10., 10.),
                    Color::from_srgb8(255, 102, 119, 255),
                );
            }
        }
    }
}
struct ReviewTrack;
impl OverviewContributor for ReviewTrack {
    fn contribute(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>) {
        out.push(OverviewMarker::new(8, DiagnosticSeverity::Warning));
    }
}
const SOURCE: &str = r#"// Resample the trail at a constant distance.
use crate::geometry::{Point, Trail};

pub fn resample(path: &[Point], step: f32) -> Trail {
    let mut trail = Trail::new();
    let mut distance = 0.0;

    for segment in path.windows(2) {
        let delta = segment[1] - segment[0];
        distance += delta.length();
        if distance >= step {
            trail.push(segment[1]);
            distance -= stride;
        }
    }

    trail
}

#[test]
fn preserves_endpoints() {
    let points = [Point::ZERO, Point::X];
    let trail = resample(&points, 1.0);
    assert_eq!(trail.last(), Some(&Point::X));
}
"#;
#[test]
fn plugin_scene() {
    let (width, height) = (856, 540);
    let bounds = Rect::new(0., 0., width as f32, height as f32);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let config = EditorViewConfig::default().with(|c| {
        c.font_size = 18.;
        c.line_height_multiplier = 1.5;
        c.minimap.width = 112.;
    });
    let mut view =
        EditorView::with_grammar(SOURCE, Box::new(RustGrammar), config, EditorTheme::dark());
    let mut ghost = ShapedParagraph::default();
    let style = TextStyle::default().with(|s| {
        s.font_family = "monospace".into();
        s.font_size = Length::Px(18.);
        s.line_height = LineHeight::FontSizeRelative(1.5);
    });
    cache.shape_paragraph(
        &ParagraphShapeRequest::new(" // emit sample", style),
        &mut ghost,
    );
    let suggestion =
        SOURCE.find("trail.push(segment[1]);").unwrap() + "trail.push(segment[1]);".len();
    let remote = SOURCE.find("Trail::new").unwrap();
    let enabled = Rc::new(Cell::new(None));
    view.add_layer(Collaboration {
        ghost,
        suggestion,
        remote,
    });
    view.add_gutter_column(Breakpoints(enabled.clone()));
    view.add_overview_contributor(ReviewTrack);
    let start = SOURCE.find("segment[1] - segment[0]").unwrap();
    let bad = SOURCE.find("stride").unwrap();
    let mut marks = RangeSetBuilder::new();
    marks.add(
        bad,
        bad + 6,
        Decoration::wavy_underline(palette_color(Color::from_srgb8(255, 89, 106, 255))),
    );
    view.set_diagnostics(
        marks.build(),
        vec![OverviewMarker::new(12, DiagnosticSeverity::Error)],
    );
    view.set_git_diffs(vec![
        GitDiffMarker::new(7, GitDiffKind::Added),
        GitDiffMarker::new(8, GitDiffKind::Added),
    ]);
    view.set_selection(SelectionSet::single(SelectionRange::new(start, start + 23)));
    let frame = view.prepare_frame(bounds, &mut cache);
    let regions = frame.regions();
    let point = [regions.code_rect.x - 11., 10.5 * 27.];
    for expected in [Some(10), None, Some(10)] {
        assert!(
            view.pointer_down(point, 1, EditorModifiers::default(), 0, &mut cache)
                .handled
        );
        view.pointer_up();
        assert_eq!(enabled.get(), expected);
    }
    let border = Color::from_srgb8(78, 208, 245, 255);
    let visual =
        InlayVisual::new(": Trail", view.theme().inlay_fill, view.theme().inlay_ink).with(|v| {
            v.border = border;
            v.border_width = 2.;
            v.radius = 7.;
        });
    view.set_inlay_hints(vec![InlayHint::new(
        SOURCE.find("trail =").unwrap() + 5,
        InlayHintKind::Type,
        visual,
    )]);
    view.set_search_query(SearchQuery::literal("resample", Default::default()))
        .unwrap();
    let rope = view.rope().clone();
    assert!(view.search_mut().find_next(&rope, 0).is_some());
    view.set_selection(SelectionSet::single(SelectionRange::new(start, start + 23)));
    let mut list = DrawList::new();
    view.paint(bounds, 1., &mut cache, &mut list);
    let stroke = |color, width, radius| {
        list.commands()
            .iter()
            .find_map(|cmd| {
                let fret_render::DrawCmd::SdfQuad {
                    bounds,
                    border_width,
                    paint: Some(id),
                    ..
                } = cmd
                else {
                    return None;
                };
                let paint = list.quad_paint(*id)?;
                (paint.border_color == color
                    && *border_width == fret_render::BorderWidths::all(width)
                    && paint.corners == fret_render::Corners::all(radius))
                .then_some(*bounds)
            })
            .expect("expected themed stroke")
    };
    let pill = stroke(border, 2., 7.);
    let active = stroke(view.theme().search_active_match_border, 1., 0.);
    let bracket = stroke(view.theme().matching_bracket_border, 1., 0.);
    assert!(list.is_balanced());
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    CpuUiRenderer::default()
        .render(
            &list,
            CpuTarget {
                pixels: &mut pixels,
                width,
                height,
                stride,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.,
            },
            DamageRegion::FULL,
            &cache,
        )
        .unwrap();
    if let Some(path) = std::env::var_os("FRET_EDITOR_PNG") {
        let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), width, height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    let at = |byte| {
        view.snapshot()
            .byte_rect(byte, VisualAffinity::Downstream)
            .unwrap()
    };
    let count = |r: Rect, accept: fn(u8, u8, u8) -> bool| {
        let mut n = 0;
        for y in r.y as usize..((r.y + r.height) as usize).min(height as usize) {
            for x in r.x as usize..((r.x + r.width) as usize).min(width as usize) {
                let p = &pixels[y * stride + x * 4..];
                n += usize::from(accept(p[0], p[1], p[2]));
            }
        }
        n
    };
    assert!(count(pill, |r, g, b| r < 100 && g > 185 && b > 220) > 30);
    assert!(count(active, |r, g, b| r > 180 && g > 140 && b < 155) > 15);
    assert!(count(bracket, |r, g, b| r < 140 && g > 90 && b > 145) > 5);
    assert!(count(regions.gutter_rect, |r, _, _| r > 85) > 50);
    assert!(count(regions.fold_column_rect, |r, _, _| r > 70) > 8);
    assert!(count(regions.code_rect, |r, g, b| r > 120 && g > 120 && b > 120) > 100);
    assert!(
        count(
            Rect::new(point[0] - 5., point[1] - 5., 10., 10.),
            |r, g, _| r > 200 && g < 125
        ) > 50
    );
    assert!(
        count(Rect::new(at(start).x, at(start).y, 130., 27.), |r, _, b| b
            > 80
            && b > r.saturating_add(30))
            > 300
    );
    assert!(
        count(Rect::new(at(bad).x, at(bad).y + 22., 58., 5.), |r, g, _| r
            > 120
            && g < 120)
            > 5
    );
    assert!(
        count(
            Rect::new(at(suggestion).x, at(suggestion).y, 170., 27.),
            |r, _, b| r > 70 && b > 100
        ) > 30
    );
    assert!(
        count(Rect::new(at(remote).x, at(remote).y, 3., 27.), |r, g, _| r
            < 80
            && g > 190)
            > 20
    );
    assert!(count(regions.minimap_rect, |_, g, _| g > 65) > 50);
    assert!(
        count(regions.minimap_rect, |r, g, b| r > 170
            && g > 110
            && b < 140)
            > 0
    );
}

#[test]
fn gutter_measures_previous_publication_across_metric_changes() {
    struct Measure(Rc<Cell<usize>>);
    impl GutterColumn for Measure {
        fn width(&self, frame: &PreparedViewportSnapshot) -> f32 {
            let n = frame
                .display_map()
                .paragraphs()
                .filter(|(_, _, p, _)| p.width() > 0.)
                .count();
            self.0.set(n);
            n as f32
        }
        fn paint(&self, _: &PreparedViewportSnapshot, _: Rect, _: &mut EditorPaintContext<'_>) {}
    }
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut view = EditorView::from_text("first\nsecond");
    let count = Rc::new(Cell::new(0));
    view.add_gutter_column(Measure(count.clone()));
    let bounds = Rect::new(0., 0., 640., 180.);
    view.prepare_frame(bounds, &mut cache);
    for i in 0..3 {
        match i {
            0 => view.set_config(view.config().clone().with(|c| c.font_size += 2.)),
            1 => view.set_config(view.config().clone().with(|c| c.scale_factor = 2.)),
            _ => cache = TextLayoutCache::with_bundled_fonts(),
        }
        view.prepare_frame(bounds, &mut cache);
        assert_eq!(count.get(), 2);
        assert_eq!(view.snapshot().font_scope(), cache.font_scope());
    }
}

#[test]
fn replacing_underlay_context_cannot_redirect_later_passes() {
    struct Swap;
    impl EditorLayer for Swap {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::SurfaceUnderlay
        }
        fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
            let output = Box::leak(Box::new(DrawList::new()));
            let replacement = EditorPaintContext::new(
                output,
                fret_render::FontScope::new(0, 0),
                f.regions().surface_bounds,
                1.,
            );
            drop(std::mem::replace(ctx, replacement));
        }
    }
    let mut view = EditorView::from_text("proof\nsecond");
    let bounds = Rect::new(0., 0., 640., 180.);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    view.set_focused(true, 0);
    let mut expected = DrawList::new();
    view.paint(bounds, 1., &mut cache, &mut expected);
    assert!(!expected.glyphs().is_empty());
    assert!(expected.commands().iter().any(
        |c| matches!(c,fret_render::DrawCmd::SdfQuad{fill,..} if *fill==view.theme().caret_primary)
    ));
    view.add_layer(Swap);
    let mut actual = DrawList::new();
    view.paint_prepared(bounds, 1., &mut actual);
    assert!(actual.is_balanced());
    assert_eq!(actual.font_scope(), cache.font_scope());
    assert_eq!(actual.commands(), expected.commands());
    assert_eq!(actual.glyphs(), expected.glyphs());
}
