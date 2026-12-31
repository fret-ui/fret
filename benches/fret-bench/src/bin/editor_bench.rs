//! Stage profiles for retained editor surfaces, independent of the blueprint VM.
#![forbid(unsafe_code)]

#[path = "../fret/editor.rs"]
mod editor;
#[path = "../fret/rich_doc.rs"]
mod rich_doc;
use editor::{
    Ai, BUDGET, CATCHUP_STEPS, EDIT_LINE, EDIT_MODULE, STATIC_HUNKS, StreamCounts, SyntaxCounts,
    SyntaxMode, SyntaxTelemetry, rust_source, settle, syntax_view, type_rust,
};
use fret_bench::{
    Report,
    fret_support::{
        FrameOutput,
        offscreen::{Offscreen, check_glyphs},
    },
    print_reports,
    profile::{ChromeTraceRecorder, FrameTimeline, GpuMetrics, measure_frame, profile_with},
    samples, wanted, warmup,
};
use fret_core::{
    WakeDemand,
    text::{Blob, GenericFamily},
};
use fret_editor::{BlockBandKind, BlockPlacement, EditorView, StickyScrollHandle, VisualAffinity};
use fret_editor_ai::{GhostDiffAction, HunkState};
use fret_editor_core::{HighlightTokenKind, RustGrammar};
use fret_editor_diff::{
    DiffOptions, DiffPane, DiffTheme, HunkKind, SideBySideDiffCoordinator, diff,
};
use fret_render::{ClipShape, Color, DrawCmd, DrawList, GlyphRunSource, Rect};
use serde_json::{Value, json};
use std::{env, sync::Arc, time::Instant};

const SIZE: [u32; 2] = [1280, 800];
const FULL: Rect = Rect::new(0., 0., 1280., 800.);
const PANES: [Rect; 2] = [
    Rect::new(0., 0., 640., 800.),
    Rect::new(640., 0., 640., 800.),
];
const MONO: &[u8] =
    include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf");
const RESIDENT_DELTAS: [f32; 8] = [16., 24., 32., 24., -16., -24., -32., -24.];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Cold,
    DiffScroll,
    DiffResident,
    SyntaxScroll,
    Typing,
    Stream,
    Resident,
}
use Case::*;
const CASES: [Case; 7] = [
    Cold,
    DiffScroll,
    DiffResident,
    SyntaxScroll,
    Typing,
    Stream,
    Resident,
];
impl Case {
    fn id(self) -> &'static str {
        match self {
            Cold => "EditorDiff2x100k.cold",
            DiffScroll => "EditorDiff2x100k.scroll_120hz",
            DiffResident => "EditorDiff2x100k.resident_scroll_120hz",
            SyntaxScroll => "EditorSyntaxWrap200k.scroll_120hz",
            Typing => "EditorSyntaxWrap200k.type_120hz",
            Stream => "EditorAiStream60Hz.stream_and_scroll",
            Resident => "EditorAiStream60Hz.resident_scroll_120hz",
        }
    }
    fn matches_prefix(self, prefix: &str) -> bool {
        !prefix.is_empty() && self.id().starts_with(prefix)
    }
    fn resident(self) -> bool {
        matches!(self, DiffResident | Resident)
    }
    fn hz(self) -> Option<u32> {
        match self {
            Cold => None,
            Stream => Some(60),
            _ => Some(120),
        }
    }
}

enum Work {
    Diff(Option<Box<SideBySideDiffCoordinator>>),
    Syntax(StickyScrollHandle, Arc<SyntaxTelemetry>),
    Ghost(Box<Ai>),
}
struct Scene {
    case: Case,
    views: Vec<EditorView>,
    work: Work,
    output: FrameOutput,
    line_count: usize,
    doc_bytes: usize,
    left_commands: usize,
    syntax_steps: usize,
}

impl Scene {
    fn new(case: Case) -> Self {
        Self::new_with_mode(case, SyntaxMode::Live)
    }

    #[cfg(test)]
    fn new_deterministic(case: Case) -> Self {
        Self::new_with_mode(case, SyntaxMode::Deterministic)
    }

    fn new_with_mode(case: Case, syntax_mode: SyntaxMode) -> Self {
        // FrameOutput registers Noto Sans Regular as the SansSerif generic.
        let mut output = FrameOutput::default();
        let fonts = output.text.font_collection_mut();
        let mono = fonts.register_fonts(Blob::new(Arc::new(MONO)), None);
        fonts.set_generic_families(GenericFamily::Monospace, mono.into_iter().map(|(id, _)| id));
        let (views, work) = match case {
            Cold | DiffScroll | DiffResident => {
                let views = [false, true]
                    .into_iter()
                    .map(|modified| {
                        let mut v = EditorView::with_grammar(
                            &rust_source(1000, modified),
                            Box::new(RustGrammar),
                            Default::default(),
                            Default::default(),
                        );
                        settle(&mut v);
                        v
                    })
                    .collect();
                (views, Work::Diff(None))
            }
            SyntaxScroll | Typing => {
                let (view, sticky, telemetry) = syntax_view(case == Typing, syntax_mode);
                (vec![view], Work::Syntax(sticky, telemetry))
            }
            Stream | Resident => {
                let (view, ai) = Ai::new(case == Resident);
                (vec![view], Work::Ghost(Box::new(ai)))
            }
        };
        let mut scene = Self {
            case,
            left_commands: 0,
            syntax_steps: 0,
            line_count: views[0].rope().line_count(),
            doc_bytes: views[0].rope().len_bytes(),
            views,
            work,
            output,
        };
        if case != Cold {
            scene.setup();
            scene.sync();
            scene.layout();
            let start = match case {
                // Reach the insertion at 50,027 after the default warmup.
                DiffScroll => 49_900,
                DiffResident => 50_000,
                SyntaxScroll => 100_020,
                Typing => 100_040,
                Stream => 86,
                Resident => 100,
                Cold => unreachable!(),
            };
            scene.position(start);
        }
        scene
    }

    fn position(&mut self, line: usize) {
        self.views[0].scroll_line_to_viewport_y(line, 0.);
        self.sync();
        self.layout();
        self.paint();
    }

    fn setup(&mut self) {
        if let Work::Diff(pair) = &mut self.work {
            let [left, right] = self.views.as_mut_slice() else {
                unreachable!()
            };
            let doc = diff(left.rope(), right.rope(), DiffOptions::default());
            assert!(!doc.was_truncated(), "expected an exact histogram diff");
            *pair = Some(Box::new(
                SideBySideDiffCoordinator::attach(doc, left, right).unwrap(),
            ));
        }
    }
    fn input(&mut self, i: usize) {
        let view = &mut self.views[0];
        match self.case {
            Cold => (),
            DiffScroll | SyntaxScroll => {
                let dy = if (i / 256).is_multiple_of(2) {
                    84.
                } else {
                    -84.
                };
                view.scroll_at([320., 360.], [0., dy]);
            }
            Typing => type_rust(view, i),
            Stream => Ai::input(view, i),
            DiffResident | Resident => self.resident_input(i),
        }
    }
    fn resident_input(&mut self, i: usize) {
        self.views[0].scroll_at(
            [320., 360.],
            [0., RESIDENT_DELTAS[i % RESIDENT_DELTAS.len()]],
        );
    }
    fn sync(&mut self) {
        match &mut self.work {
            // prepare_frame owns scroll sync as well as alignment.
            Work::Diff(_) => (),
            Work::Syntax(..) => {
                self.views[0].advance_background_work(BUDGET);
            }
            Work::Ghost(ai) => ai
                .ghost
                .sync(&ai.session, &mut self.views[0], &mut self.output.text)
                .unwrap(),
        }
    }
    fn layout(&mut self) {
        let text = &mut self.output.text;
        if let Work::Diff(pair) = &mut self.work {
            let [left, right] = self.views.as_mut_slice() else {
                unreachable!()
            };
            // The solver owns both prepare_frame calls and any reprojection.
            pair.as_mut()
                .unwrap()
                .prepare_frame(DiffPane::Left, left, right, PANES, text)
                .unwrap();
        } else {
            self.views[0].prepare_frame(FULL, text);
        }
    }
    fn paint(&mut self) {
        self.output.list.clear();
        for (i, view) in self.views.iter().enumerate() {
            let bounds = if self.views.len() == 2 {
                PANES[i]
            } else {
                FULL
            };
            // paint() would run prepare_frame again and reset the frame counters.
            view.paint_prepared(bounds, 1., &mut self.output.list);
            if i == 0 && self.views.len() == 2 {
                self.left_commands = self.output.list.commands().len();
            }
        }
    }
    fn frame(
        &mut self,
        i: usize,
        render: impl FnOnce(&FrameOutput) -> (GpuMetrics, Instant, Instant),
    ) -> (GpuMetrics, FrameTimeline, u64) {
        let mut stamps = None;
        let cpu = allocation_counter::measure(|| {
            let setup = (self.case == Cold).then(|| {
                let start = Instant::now();
                self.setup();
                start..Instant::now()
            });
            let start = Instant::now();
            self.input(i);
            let input = Instant::now();
            if self.case == Stream
                && let Work::Ghost(ai) = &mut self.work
            {
                ai.stream(&mut self.views[0], i);
            }
            if self.case == Typing && editor::catching_up(i) {
                // Keep every grant, worker wait and publication in controls.
                self.syntax_steps = 0;
                while self.syntax_steps < CATCHUP_STEPS && self.views[0].background_pending() {
                    self.views[0].advance_background_work(BUDGET);
                    self.syntax_steps += 1;
                }
            } else {
                self.syntax_steps = 1;
                self.sync();
            }
            let controls = Instant::now();
            self.layout();
            let layout = Instant::now();
            self.paint();
            stamps = Some((setup, start, input, controls, layout, Instant::now()));
        });
        let (setup, start, input, controls, layout, painted) = stamps.unwrap();
        let resize = Instant::now();
        let (metrics, prepared, completed) = render(&self.output);
        (
            metrics,
            FrameTimeline {
                setup,
                input: start..input,
                controls: input..controls,
                vm_flush: controls..controls,
                layout_text: controls..layout,
                paint_extract: layout..painted,
                wgpu_prepare: resize..prepared,
                wgpu_render: prepared..completed,
            },
            cpu.bytes_total,
        )
    }
    fn resident_check(&mut self) -> u64 {
        assert!(self.views.iter().any(|v| !v.snapshot().bands().is_empty()));
        let mut cycle = || {
            for i in 0..RESIDENT_DELTAS.len() {
                let y = self.views[0].scroll_offset().1;
                self.resident_input(i);
                self.sync();
                self.layout();
                self.paint();
                assert_ne!(self.views[0].scroll_offset().1, y);
                for view in &self.views {
                    let t = view.snapshot().telemetry();
                    assert!(t.visited_bands() <= 80);
                    assert_eq!(t.alignment_rounds(), 0);
                    assert_eq!(view.wake_demand(0), WakeDemand::Parked);
                }
            }
        };
        cycle();
        cycle();
        let bytes = allocation_counter::measure(cycle).bytes_total;
        assert_eq!(bytes, 0, "resident editor scroll must not allocate");
        bytes
    }
    // Run after the end-of-window receipts have been captured. A fling can
    // end between hunks, so revisit a known insertion for the geometry check.
    fn verify_draw(&mut self) {
        check_glyphs(&self.output.list);
        if matches!(self.work, Work::Diff(_)) {
            self.verify_panes();
            if self.case == DiffScroll {
                self.position(50_000);
                self.verify_panes();
            }
        }
        let view = &self.views[0];
        let snapshot = view.snapshot();
        match &self.work {
            Work::Diff(Some(pair)) => {
                let padding = snapshot
                    .bands()
                    .iter()
                    .find(|b| {
                        b.band().owner() == pair.owner()
                            && b.band().kind() == BlockBandKind::AlignmentPadding
                            && b.clipped_rect().height > 0.
                    })
                    .expect("visible owned alignment padding");
                let BlockPlacement::AfterLine(before) = padding.band().placement() else {
                    panic!("expected insertion gap")
                };
                let h = pair
                    .document()
                    .hunks()
                    .iter()
                    .find(|h| h.kind == HunkKind::Insert && h.base_lines.start == before + 1)
                    .unwrap();
                let y = |v: &EditorView, line| {
                    let byte = v.rope().line_start_byte(line).unwrap();
                    let y = v
                        .snapshot()
                        .byte_rect(byte, VisualAffinity::Downstream)
                        .unwrap()
                        .y;
                    assert!((0.0..FULL.height).contains(&y));
                    y
                };
                let right = &self.views[1];
                assert_eq!(y(view, before), y(right, h.target_lines.start - 1));
                assert_eq!(y(view, h.base_lines.end), y(right, h.target_lines.end));
                assert!(
                    snapshot
                        .row_height(before)
                        .unwrap()
                        .alignment_padding_after_f64()
                        > 0.
                );
            }
            Work::Ghost(ai) => {
                verify_ghost_draw_list(view, ai, &self.output.list, self.case)
                    .unwrap_or_else(|err| panic!("{err}"));
            }
            Work::Syntax(..) => (),
            Work::Diff(None) => unreachable!(),
        }
    }

    fn verify_panes(&self) {
        let list = &self.output.list;
        let (left, right) = list.commands().split_at(self.left_commands);
        for (i, commands) in [left, right].into_iter().enumerate() {
            let code = self.views[i].snapshot().interactive_code_rect();
            let area = code.intersection(PANES[i]).expect("code inside pane");
            assert!(
                count_clipped_glyphs(list, commands, area, None) > 0,
                "no code glyphs in pane {i}"
            );
        }
    }
}

const GHOST_HEADER_PX: f32 = 30.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GhostFrameCheck {
    BeginOnly,
    TextBearing { ready: bool, body_glyphs: usize },
}

fn verify_ghost_draw_list(
    view: &EditorView,
    ai: &Ai,
    list: &DrawList,
    case: Case,
) -> Result<GhostFrameCheck, String> {
    let snapshot = view.snapshot();
    let theme = DiffTheme::resolve(None, snapshot);
    let commands = list.commands();
    let code_rect = snapshot.interactive_code_rect();
    let fg = view.theme().foreground;
    let fills = |ink| {
        commands.iter().filter_map(move |cmd| match cmd {
            DrawCmd::SdfQuad {
                bounds,
                fill,
                opacity,
                ..
            } if *fill == ink && *opacity > 0. => Some(*bounds),
            _ => None,
        })
    };
    if !fills(theme.deleted.line).any(|rect| rect.intersection(code_rect).is_some()) {
        return Err("missing deletion underlay".into());
    }
    let check_ready_actions = |hunk_id, band_rect: Rect| -> Result<(), String> {
        let mut accept_rect = None;
        let mut reject_rect = None;
        for hit in snapshot.overlay_hits() {
            match ai.ghost.resolve_hit(hit) {
                Some(GhostDiffAction::Accept(id)) if id == hunk_id => {
                    accept_rect = Some(hit.bounds());
                }
                Some(GhostDiffAction::Reject(id)) if id == hunk_id => {
                    reject_rect = Some(hit.bounds());
                }
                _ => {}
            }
        }
        let (Some(accept), Some(reject)) = (accept_rect, reject_rect) else {
            return Err(format!(
                "missing Ready Accept/Reject hit regions for {hunk_id:?}"
            ));
        };
        for (name, rect, colors) in [
            ("Accept", accept, theme.accept),
            ("Reject", reject, theme.reject),
        ] {
            if rect.intersection(band_rect).is_none() || rect.intersection(code_rect).is_none() {
                return Err(format!("{name} pill outside visible band/code rect"));
            }
            if !has_clipped_fill(list, commands, rect, colors.fill) {
                return Err(format!("missing painted fill inside {name} action pill"));
            }
            if count_clipped_glyphs(list, commands, rect, Some(colors.text)) == 0 {
                return Err(format!("missing painted glyphs inside {name} action pill"));
            }
        }
        Ok(())
    };

    if case == Stream {
        let current = ai
            .session
            .hunks()
            .last()
            .ok_or_else(|| "missing active streaming hunk".to_string())?;
        let anchor_line = view.rope().byte_to_line(current.anchor_range().start);
        let band = snapshot
            .bands()
            .iter()
            .find(|b| {
                b.band().owner() == ai.ghost.owner()
                    && b.band().placement() == BlockPlacement::AfterLine(anchor_line)
                    && b.clipped_rect().height > 0.
                    && fills(theme.inserted.line).any(|rect| rect == b.rect())
            })
            .ok_or_else(|| {
                format!("missing visible ghost overlay for active hunk on line {anchor_line}")
            })?;
        let visible = band
            .clipped_rect()
            .intersection(code_rect)
            .ok_or_else(|| "active ghost band outside interactive code rect".to_string())?;
        let header_bottom = (band.rect().y + GHOST_HEADER_PX).min(visible.y + visible.height);
        let header_rect = Rect::new(
            visible.x,
            visible.y,
            visible.width,
            (header_bottom - visible.y).max(0.),
        );
        if header_rect.height > 0.
            && count_clipped_glyphs(list, commands, header_rect, Some(fg)) == 0
        {
            return Err("missing painted status badge glyphs in ghost header".into());
        }
        if current.replacement().is_empty() {
            if current.state() != HunkState::Streaming {
                return Err("empty replacement must be Streaming BeginHunk".into());
            }
            return Ok(GhostFrameCheck::BeginOnly);
        }
        let body_top = (band.rect().y + GHOST_HEADER_PX).max(visible.y);
        let body_rect = Rect::new(
            visible.x,
            body_top,
            visible.width,
            (visible.y + visible.height - body_top).max(0.),
        );
        if body_rect.height <= 0. {
            return Err("active text-bearing ghost band has no visible body height".into());
        }
        let line_h = view.viewport().extents().default_line_height();
        let non_blank_lines: Vec<usize> = current
            .replacement()
            .lines()
            .enumerate()
            .filter_map(|(idx, line)| line.chars().any(|c| !c.is_whitespace()).then_some(idx))
            .collect();
        let body_glyphs = count_clipped_glyphs(list, commands, body_rect, Some(fg));
        if body_glyphs < non_blank_lines.len().max(1) {
            return Err(format!(
                "missing virtual suggestion glyphs in ghost body: got {body_glyphs}, expected >= {}",
                non_blank_lines.len().max(1)
            ));
        }
        for row_idx in non_blank_lines {
            let row_top = band.rect().y + GHOST_HEADER_PX + row_idx as f32 * line_h;
            let row_rect = Rect::new(visible.x, row_top, visible.width, line_h);
            if let Some(in_view) = row_rect.intersection(body_rect)
                && in_view.height >= line_h * 0.5
                && count_clipped_glyphs(list, commands, in_view, Some(fg)) == 0
            {
                return Err(format!(
                    "missing virtual glyphs on visible ghost row {row_idx}"
                ));
            }
        }
        let ready = current.state() == HunkState::Ready;
        if ready {
            check_ready_actions(current.id(), band.rect())?;
        }
        return Ok(GhostFrameCheck::TextBearing { ready, body_glyphs });
    }

    // Resident ghost scroll: verify at least one visible owned band paints virtual body glyphs
    // and exposes Ready action pills.
    let mut found = None;
    for band in snapshot.bands() {
        if band.band().owner() != ai.ghost.owner()
            || band.clipped_rect().height <= 0.
            || !fills(theme.inserted.line).any(|rect| rect == band.rect())
        {
            continue;
        }
        let Some(visible) = band.clipped_rect().intersection(code_rect) else {
            continue;
        };
        let body_top = (band.rect().y + GHOST_HEADER_PX).max(visible.y);
        let body_rect = Rect::new(
            visible.x,
            body_top,
            visible.width,
            (visible.y + visible.height - body_top).max(0.),
        );
        if body_rect.height <= 0. {
            continue;
        }
        let body_glyphs = count_clipped_glyphs(list, commands, body_rect, Some(fg));
        if body_glyphs == 0 {
            return Err("visible resident ghost band has no virtual body glyphs".into());
        }
        let BlockPlacement::AfterLine(anchor_line) = band.band().placement() else {
            continue;
        };
        if let Some(hunk) = ai
            .session
            .hunks()
            .find(|h| view.rope().byte_to_line(h.anchor_range().start) == anchor_line)
            && hunk.state() == HunkState::Ready
            && band.rect().y >= visible.y
            && band.rect().y + GHOST_HEADER_PX <= visible.y + visible.height
        {
            check_ready_actions(hunk.id(), band.rect())?;
            found = Some(GhostFrameCheck::TextBearing {
                ready: true,
                body_glyphs,
            });
            break;
        }
        found.get_or_insert(GhostFrameCheck::TextBearing {
            ready: false,
            body_glyphs,
        });
    }
    found.ok_or_else(|| "missing visible resident ghost band with virtual text".into())
}

fn clip_bounds(list: &DrawList, shape: ClipShape) -> Rect {
    match shape {
        ClipShape::Box(clip) => clip.bounds,
        ClipShape::Polygon(id) => list
            .clip_polygon(id)
            .map_or(Rect::new(0., 0., 0., 0.), |p| p.bounds()),
    }
}

fn clip_contains(list: &DrawList, shape: ClipShape, point: [f32; 2]) -> bool {
    match shape {
        ClipShape::Box(clip) => clip.contains(point),
        ClipShape::Polygon(id) => list
            .clip_polygon(id)
            .is_some_and(|poly| poly.contour().contains(point)),
    }
}

fn convex_clipped_area_lower_bound(
    rect: Rect,
    depth: u8,
    inside: &impl Fn([f32; 2]) -> bool,
) -> f64 {
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;
    let c00 = inside([x0, y0]);
    let c10 = inside([x1, y0]);
    let c01 = inside([x0, y1]);
    let c11 = inside([x1, y1]);
    if c00 && c10 && c01 && c11 {
        return f64::from(rect.width) * f64::from(rect.height);
    }
    if depth == 0 || !(c00 || c10 || c01 || c11) {
        return 0.;
    }
    let hw = rect.width * 0.5;
    let hh = rect.height * 0.5;
    let mx = x0 + hw;
    let my = y0 + hh;
    convex_clipped_area_lower_bound(Rect::new(x0, y0, hw, hh), depth - 1, inside)
        + convex_clipped_area_lower_bound(Rect::new(mx, y0, hw, hh), depth - 1, inside)
        + convex_clipped_area_lower_bound(Rect::new(x0, my, hw, hh), depth - 1, inside)
        + convex_clipped_area_lower_bound(Rect::new(mx, my, hw, hh), depth - 1, inside)
}

fn has_clipped_fill(list: &DrawList, commands: &[DrawCmd], area: Rect, fill_color: Color) -> bool {
    if area.width <= 0. || area.height <= 0. {
        return false;
    }
    const COARSE_GRID: usize = 8;
    const SUBDIV_DEPTH: u8 = 2;
    let min_area = f64::from(area.width) * f64::from(area.height) * 0.5;
    let mut clips: Vec<(ClipShape, Option<Rect>)> = Vec::new();
    for cmd in commands {
        match cmd {
            DrawCmd::PushClip(shape) => {
                let next = clip_bounds(list, *shape);
                let effective = match clips.last() {
                    None => (next.width > 0. && next.height > 0.).then_some(next),
                    Some((_, None)) => None,
                    Some((_, Some(prev))) => prev
                        .intersection(next)
                        .filter(|r| r.width > 0. && r.height > 0.),
                };
                clips.push((*shape, effective));
            }
            DrawCmd::PopClip => {
                clips.pop();
            }
            DrawCmd::SdfQuad {
                bounds,
                fill,
                paint,
                opacity,
                ..
            } if *fill == fill_color && *opacity > 0. => {
                let visible = match clips.last() {
                    None => area,
                    Some((_, None)) => continue,
                    Some((_, Some(clip))) => match area.intersection(*clip) {
                        Some(r) if r.width > 0. && r.height > 0. => r,
                        _ => continue,
                    },
                };
                let Some(hit) = bounds.intersection(visible) else {
                    continue;
                };
                if f64::from(hit.width) * f64::from(hit.height) < min_area {
                    continue;
                }
                let (corners, smoothing) = paint
                    .and_then(|id| list.quad_paint(id))
                    .map_or((fret_render::Corners::default(), 0.), |qp| {
                        (qp.corners, qp.corner_smoothing)
                    });
                let sdf_contour =
                    fret_render::ClipBox::new(*bounds, corners).with_corner_smoothing(smoothing);
                // Because `hit`, `sdf_contour`, and every active `ClipBox`/`ClipPolygon` are
                // convex, a sub-cell whose four corners all lie inside is guaranteed to lie
                // strictly inside the clipped fill — yielding a conservative area lower bound.
                let inside = |pt: [f32; 2]| {
                    sdf_contour.contains(pt)
                        && clips
                            .iter()
                            .all(|(shape, _)| clip_contains(list, *shape, pt))
                };
                let cw = hit.width / COARSE_GRID as f32;
                let ch = hit.height / COARSE_GRID as f32;
                let mut covered_area = 0.0f64;
                for iy in 0..COARSE_GRID {
                    let y = hit.y + iy as f32 * ch;
                    for ix in 0..COARSE_GRID {
                        let x = hit.x + ix as f32 * cw;
                        covered_area += convex_clipped_area_lower_bound(
                            Rect::new(x, y, cw, ch),
                            SUBDIV_DEPTH,
                            &inside,
                        );
                        if covered_area >= min_area {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn count_clipped_glyphs_after(
    list: &DrawList,
    commands: &[DrawCmd],
    min_cmd_index: usize,
    area: Rect,
    ink: Option<Color>,
) -> usize {
    if area.width <= 0. || area.height <= 0. {
        return 0;
    }
    let mut clips: Vec<(ClipShape, Option<Rect>)> = Vec::new();
    let mut total = 0usize;
    for (cmd_idx, cmd) in commands.iter().enumerate() {
        match cmd {
            DrawCmd::PushClip(shape) => {
                let next = clip_bounds(list, *shape);
                let effective = match clips.last() {
                    None => (next.width > 0. && next.height > 0.).then_some(next),
                    Some((_, None)) => None,
                    Some((_, Some(prev))) => prev
                        .intersection(next)
                        .filter(|r| r.width > 0. && r.height > 0.),
                };
                clips.push((*shape, effective));
            }
            DrawCmd::PopClip => {
                clips.pop();
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                offset,
                color,
                ..
            } if cmd_idx >= min_cmd_index && ink.is_none_or(|want| want == *color) => {
                let visible = match clips.last() {
                    None => area,
                    Some((_, None)) => continue,
                    Some((_, Some(clip))) => match area.intersection(*clip) {
                        Some(r) if r.width > 0. && r.height > 0. => r,
                        _ => continue,
                    },
                };
                let start = *start as usize;
                for g in &list.glyphs()[start..start + *count as usize] {
                    let pt = [g.x + offset[0], g.y + offset[1]];
                    if visible.contains(pt[0], pt[1])
                        && clips
                            .iter()
                            .all(|(shape, _)| clip_contains(list, *shape, pt))
                    {
                        total += 1;
                    }
                }
            }
            _ => {}
        }
    }
    total
}

fn count_clipped_glyphs(
    list: &DrawList,
    commands: &[DrawCmd],
    area: Rect,
    ink: Option<Color>,
) -> usize {
    count_clipped_glyphs_after(list, commands, 0, area, ink)
}

fn has_text(list: &DrawList, commands: &[DrawCmd], area: Rect, ink: Option<Color>) -> bool {
    count_clipped_glyphs(list, commands, area, ink) > 0
}

fn span_screen_rect(
    snapshot: &fret_editor::PreparedViewportSnapshot,
    range: std::ops::Range<usize>,
    code_rect: Rect,
) -> Option<Rect> {
    let start_r = snapshot.byte_rect(range.start, VisualAffinity::Downstream)?;
    let end_r = snapshot
        .byte_rect(range.end, VisualAffinity::Upstream)
        .unwrap_or(start_r);
    let x0 = (start_r.x - 1.).max(code_rect.x);
    let x1 = if (end_r.y - start_r.y).abs() <= 1. {
        (end_r.x.max(start_r.x + start_r.width) + 1.).min(code_rect.x + code_rect.width)
    } else {
        code_rect.x + code_rect.width
    };
    Rect::new(x0, start_r.y, (x1 - x0).max(0.), start_r.height)
        .intersection(code_rect)
        .filter(|r| r.width > 0. && r.height > 0.)
}

fn verify_typing_publication(
    view: &EditorView,
    snapshot: &fret_editor::PreparedViewportSnapshot,
    pass: &fret_editor_core::SyntaxPassResult,
    sticky: &StickyScrollHandle,
    list: &DrawList,
) -> Result<bool, String> {
    let code_rect = snapshot.interactive_code_rect();
    let header_code_rect = view.layout_regions().code_rect;
    let line_range = view
        .rope()
        .line_content_range(EDIT_LINE)
        .ok_or_else(|| "missing EDIT_LINE range".to_string())?;
    let line_text = view
        .rope()
        .line_text(EDIT_LINE)
        .ok_or_else(|| "missing EDIT_LINE text".to_string())?;
    let hex_rel = line_text
        .find("0x9e37_79b9")
        .ok_or_else(|| "missing hex literal on EDIT_LINE".to_string())?;
    let hex_start = line_range.start + hex_rel;
    let hex_end = hex_start + "0x9e37_79b9".len();
    // tree-sitter-rust's upstream HIGHLIGHTS_QUERY captures `(integer_literal)` as
    // `@constant.builtin`, which `TreeSitterCaptureStyle` maps to `Keyword`.
    let expected_lit_kind = HighlightTokenKind::Keyword;
    let hex_span = pass
        .spans_in(hex_start..hex_end)
        .find(|s| s.start == hex_start && s.end == hex_end && s.kind == expected_lit_kind)
        .ok_or_else(|| {
            format!(
                "edited line hex literal {hex_start}..{hex_end} missing exact {expected_lit_kind:?} span"
            )
        })?;
    let hex_ink = view.theme().syntax_color(hex_span.kind);
    let hex_rect = span_screen_rect(snapshot, hex_start..hex_end, code_rect)
        .ok_or_else(|| "edited line hex literal has no visible screen rect".to_string())?;
    if !has_text(list, list.commands(), hex_rect, Some(hex_ink)) {
        return Err("edited line hex literal highlight did not reach paint at target rect".into());
    }
    let mut verified_max17 = false;
    if let Some(rel) = line_text.find(".max(17)") {
        let open_paren = line_range.start + rel + ".max".len();
        let lit = open_paren + 1;
        let lit_end = lit + 2;
        let close_paren = lit_end;
        let lit_span = pass
            .spans_in(lit..lit_end)
            .find(|s| s.start == lit && s.end == lit_end && s.kind == expected_lit_kind)
            .ok_or_else(|| {
                format!(
                    "typed integer literal 17 ({lit}..{lit_end}) missing exact {expected_lit_kind:?} span"
                )
            })?;
        let lit_ink = view.theme().syntax_color(lit_span.kind);
        let lit_rect = span_screen_rect(snapshot, lit..lit_end, code_rect)
            .ok_or_else(|| "typed integer literal 17 has no visible screen rect".to_string())?;
        if !has_text(list, list.commands(), lit_rect, Some(lit_ink)) {
            return Err("typed integer literal 17 did not reach paint at target rect".into());
        }
        // Caret sits right after `)` once `.max(17)` finishes; verify TreeSitter bracket
        // matching highlighted both `(` and `)`.
        if view.selection().primary().head == close_paren + 1 {
            for (name, byte) in [("open '('", open_paren), ("close ')'", close_paren)] {
                let b_rect = span_screen_rect(snapshot, byte..byte + 1, code_rect)
                    .ok_or_else(|| format!("missing bracket rect for {name}"))?;
                if !has_clipped_fill(
                    list,
                    list.commands(),
                    b_rect,
                    view.theme().matching_bracket_bg,
                ) {
                    return Err(format!(
                        "missing matching bracket highlight fill for {name} in .max(17)"
                    ));
                }
            }
        }
        verified_max17 = true;
    }
    let commands = list.commands();
    let sticky_bg = view.theme().sticky_scroll_bg;
    let sticky_hover_bg = view.theme().sticky_scroll_hover_bg;
    let mut pinned_lines = Vec::new();
    for hit in snapshot.overlay_hits() {
        let Some(header) = sticky.decode_hit_action(hit.action()) else {
            continue;
        };
        let header_code = hit
            .bounds()
            .intersection(header_code_rect)
            .ok_or_else(|| format!("sticky header {:?} outside code column", header.header_line))?;
        let bg_idx = commands
            .iter()
            .enumerate()
            .find_map(|(idx, cmd)| match cmd {
                DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    opacity,
                    ..
                } if *opacity > 0.
                    && (*fill == sticky_bg || *fill == sticky_hover_bg)
                    && bounds.intersection(hit.bounds()).is_some_and(|r| {
                        r.width >= hit.bounds().width * 0.5 && r.height >= hit.bounds().height * 0.5
                    }) =>
                {
                    Some(idx)
                }
                _ => None,
            })
            .ok_or_else(|| {
                format!(
                    "pinned sticky header line {} missing opaque sticky background quad",
                    header.header_line
                )
            })?;
        // Only count glyphs emitted AFTER this sticky header's opaque background so
        // occluded document body glyphs underneath can never satisfy the check.
        if count_clipped_glyphs_after(
            list,
            commands,
            bg_idx + 1,
            header_code,
            Some(view.theme().syntax_keyword),
        ) == 0
        {
            return Err(format!(
                "pinned sticky header line {} missing highlighted code glyphs above its background",
                header.header_line
            ));
        }
        pinned_lines.push(header.header_line);
    }
    pinned_lines.sort_unstable();
    let expected = vec![
        EDIT_MODULE * 100,
        EDIT_MODULE * 100 + 2,
        EDIT_MODULE * 100 + 3,
    ];
    if pinned_lines != expected {
        return Err(format!(
            "sticky headers pinned {pinned_lines:?}, expected {expected:?}"
        ));
    }
    Ok(verified_max17)
}

fn first_visible_keyword_rect(
    view: &EditorView,
    snapshot: &fret_editor::PreparedViewportSnapshot,
    pass: &fret_editor_core::SyntaxPassResult,
) -> Option<Rect> {
    let code_rect = snapshot.interactive_code_rect();
    for (line, _, _, _) in snapshot.display_map().paragraphs() {
        let Some(y) = snapshot.line_screen_y_range(line) else {
            continue;
        };
        if y.start < code_rect.y || y.end > code_rect.y + code_rect.height {
            continue;
        }
        let Some(lr) = view.rope().line_content_range(line) else {
            continue;
        };
        for kw in pass
            .spans_in(lr)
            .filter(|s| s.kind == HighlightTokenKind::Keyword)
        {
            if let Some(token_rect) = span_screen_rect(snapshot, kw.start..kw.end, code_rect)
                && token_rect.height >= 4.
            {
                return Some(token_rect);
            }
        }
    }
    None
}

fn verify_syntax_scroll_frame(
    view: &EditorView,
    snapshot: &fret_editor::PreparedViewportSnapshot,
    pass: &fret_editor_core::SyntaxPassResult,
    list: &DrawList,
) -> bool {
    let Some(target_rect) = first_visible_keyword_rect(view, snapshot, pass) else {
        return false;
    };
    has_text(
        list,
        list.commands(),
        target_rect,
        Some(view.theme().syntax_keyword),
    )
}

#[derive(Default)]
struct Stats {
    measured_samples: usize,
    visited: usize,
    rounds: u64,
    offscreen: usize,
    sticky: usize,
    background_pending_frames: usize,
    resident_bytes: Option<u64>,
    warmup_edits: u64,
    warmup_stream: StreamCounts,
    warmup_syntax: SyntaxCounts,
    previous_revision: u64,
    pending: bool,
    prev_edited: bool,
    missed_catchup_windows: usize,
    syntax_pass_frames: usize,
    publications: usize,
    inserted_publications: usize,
    reverted_publications: usize,
    highlighted: usize,
    cancellations: usize,
    catchup: usize,
    steps: usize,
    height: f64,
    grew: usize,
    shrank: usize,
    ghost_begin_only_frames: usize,
    ghost_text_bearing_frames: usize,
    ghost_ready_action_frames: usize,
}
impl Stats {
    fn begin(&mut self, scene: &Scene) {
        let view = &scene.views[0];
        self.warmup_edits = view.revision();
        self.previous_revision = view.revision();
        self.pending = view.background_pending();
        self.prev_edited = false;
        if let Work::Ghost(ai) = &scene.work {
            self.warmup_stream = ai.counts;
        }
        if let Work::Syntax(_, telemetry) = &scene.work {
            self.warmup_syntax = telemetry.snapshot();
        }
        if scene.case == Typing {
            self.height = view
                .snapshot()
                .row_height(EDIT_LINE)
                .unwrap()
                .natural_content_f64();
        }
    }
    fn observe(&mut self, scene: &Scene) {
        self.measured_samples += 1;
        for view in &scene.views {
            let t = view.snapshot().telemetry();
            self.visited = self.visited.max(t.visited_bands());
            self.rounds = self.rounds.max(t.alignment_rounds());
            self.offscreen = self.offscreen.max(t.offscreen_measurements());
        }
        let view = &scene.views[0];
        self.background_pending_frames += usize::from(view.background_pending());
        if let Work::Ghost(ai) = &scene.work {
            let check = verify_ghost_draw_list(view, ai, &scene.output.list, scene.case)
                .unwrap_or_else(|err| panic!("{err}"));
            match check {
                GhostFrameCheck::BeginOnly => self.ghost_begin_only_frames += 1,
                GhostFrameCheck::TextBearing { ready, .. } => {
                    self.ghost_text_bearing_frames += 1;
                    self.ghost_ready_action_frames += usize::from(ready);
                }
            }
        }
        if let Work::Syntax(sticky, _) = &scene.work {
            self.sticky = self.sticky.max(sticky.pinned_count());
            self.steps += scene.syntax_steps;
            let edited = view.revision() != self.previous_revision;
            if scene.case == Typing && edited && !self.prev_edited && self.pending {
                self.missed_catchup_windows += 1;
            }
            self.cancellations += usize::from(self.pending && edited);
            self.catchup += usize::from(self.pending && !edited && scene.case == Typing);
            let snapshot = view.snapshot();
            let code_rect = snapshot.interactive_code_rect();
            let mut area = code_rect;
            let list = &scene.output.list;
            if scene.case == Typing {
                let row = snapshot.row_height(EDIT_LINE).unwrap();
                assert!(row.measured());
                let height = row.natural_content_f64();
                let y = snapshot.line_screen_y_range(EDIT_LINE).unwrap();
                assert!(y.start >= area.y && y.end <= area.y + area.height);
                area.y = y.start;
                area.height = height as f32;
                let mut last = area;
                last.height = view.viewport().extents().default_line_height();
                last.y += area.height - last.height;
                assert!(
                    has_text(list, list.commands(), last, None),
                    "wrapped row must reach paint"
                );
                if height != self.height {
                    assert!(edited, "wrap transition without an edit");
                    self.grew += usize::from(height > self.height);
                    self.shrank += usize::from(height < self.height);
                }
                self.height = height;
            }
            if let Some(pass) = snapshot.syntax_pass() {
                self.syntax_pass_frames += 1;
                assert_eq!(pass.scope_headers().rope_id(), view.rope().id());
                let new_pub = self.pending && !view.background_pending();
                if new_pub {
                    self.publications += 1;
                    if scene.case == Typing {
                        let verified_insert =
                            verify_typing_publication(view, snapshot, pass, sticky, list)
                                .unwrap_or_else(|err| panic!("{err}"));
                        if verified_insert {
                            self.inserted_publications += 1;
                        } else {
                            self.reverted_publications += 1;
                        }
                    }
                }
                if scene.case == SyntaxScroll {
                    if verify_syntax_scroll_frame(view, snapshot, pass, list) {
                        self.highlighted += 1;
                    }
                } else if has_text(
                    list,
                    list.commands(),
                    area,
                    Some(view.theme().syntax_keyword),
                ) {
                    self.highlighted += 1;
                }
            }
            self.pending = view.background_pending();
            self.previous_revision = view.revision();
            self.prev_edited = edited;
        }
    }
    fn verify_syntax_scroll(&self) -> Result<(), String> {
        if self.measured_samples == 0 || self.syntax_pass_frames != self.measured_samples {
            return Err(format!(
                "SyntaxScroll observed syntax_pass on {} of {} measured frames",
                self.syntax_pass_frames, self.measured_samples
            ));
        }
        if self.highlighted != self.measured_samples {
            return Err(format!(
                "SyntaxScroll highlighted {} of {} measured frames",
                self.highlighted, self.measured_samples
            ));
        }
        if self.sticky < 3 {
            return Err(format!(
                "SyntaxScroll pinned {} sticky headers, expected >= 3",
                self.sticky
            ));
        }
        Ok(())
    }
    fn verify_typing(&self) -> Result<(), String> {
        if self.cancellations < 1 {
            return Err("Typing observed zero syntax cancellations".into());
        }
        if self.publications < 1 {
            return Err("Typing observed zero measured syntax publications".into());
        }
        if self.measured_samples >= 32
            && (self.inserted_publications < 1 || self.reverted_publications < 1)
        {
            return Err(format!(
                "Typing must verify both inserted (.max(17)) and reverted syntax publications (inserted={}, reverted={})",
                self.inserted_publications, self.reverted_publications
            ));
        }
        if self.highlighted < 1 {
            return Err("Typing observed zero highlighted frames".into());
        }
        if self.sticky < 3 {
            return Err(format!(
                "Typing pinned {} sticky headers, expected >= 3",
                self.sticky
            ));
        }
        if self.grew == 0 || self.shrank == 0 {
            return Err(format!(
                "Typing expected wrap growth and shrink, got grew={} shrank={}",
                self.grew, self.shrank
            ));
        }
        Ok(())
    }
    fn details(
        &self,
        scene: &mut Scene,
        target: Value,
        setup_ms: f64,
        quality_error: Option<&str>,
    ) -> Value {
        let end_wake = scene
            .views
            .iter()
            .map(|v| v.wake_demand(0))
            .fold(WakeDemand::Parked, WakeDemand::combine);
        let end_pending = scene.views.iter().any(EditorView::background_pending);
        let syntax_end = match &scene.work {
            Work::Syntax(_, telemetry) => Some(telemetry.snapshot()),
            _ => None,
        };
        let start = Instant::now();
        for view in &mut scene.views {
            settle(view);
        }
        let settle_ms = start.elapsed().as_secs_f64() * 1000.;
        for view in &scene.views {
            assert_eq!(view.wake_demand(0), WakeDemand::Parked);
        }
        let view = &scene.views[0];
        let mut details = json!({
            "render_target": target, "size_px": SIZE,
            "end_wake_demand": format!("{end_wake:?}"), "end_background_pending": end_pending,
            "settle_ms": settle_ms, "post_settle_rss_bytes": memory_stats::memory_stats().map(|m| m.physical_mem),
            "line_count": scene.line_count, "doc_bytes": scene.doc_bytes,
            "final_line_count": view.rope().line_count(), "final_doc_bytes": view.rope().len_bytes(),
            "visited_bands_max": self.visited, "alignment_rounds_max": self.rounds,
            "offscreen_measurements_max": self.offscreen, "resident_scroll_alloc_bytes": self.resident_bytes,
            "warmup_edits": self.warmup_edits, "measured_edits": view.revision()-self.warmup_edits, "final_revision": view.revision(),
            "background_pending_frames": self.background_pending_frames,
            "idle_wake_demand": format!("{:?}", view.wake_demand(0)),
        });
        match &scene.work {
            Work::Diff(pair) => {
                let doc = pair.as_ref().unwrap().document();
                details["diff_hunks"] = json!(doc.hunks().len());
                details["left_lines"] = json!(doc.base().line_count());
                details["right_lines"] = json!(doc.target().line_count());
                details["right_bytes"] = json!(doc.target().len_bytes());
                details["setup_ms"] = json!(setup_ms);
            }
            Work::Syntax(..) => {
                let after = syntax_end.unwrap_or_default();
                details["sticky_headers_visible"] = json!(self.sticky);
                details["syntax_pass_frames"] = json!(self.syntax_pass_frames);
                details["measured_syntax_publications"] = json!(self.publications);
                details["inserted_syntax_publications"] = json!(self.inserted_publications);
                details["reverted_syntax_publications"] = json!(self.reverted_publications);
                details["highlighted_frames"] = json!(self.highlighted);
                details["syntax_cancellations"] = json!(self.cancellations);
                details["catchup_frames"] = json!(self.catchup);
                details["missed_catchup_windows"] = json!(self.missed_catchup_windows);
                details["syntax_steps"] = json!(self.steps);
                details["syntax_polls"] = json!(after.polls - self.warmup_syntax.polls);
                details["syntax_grants"] = json!(after.grants - self.warmup_syntax.grants);
                details["syntax_timeouts"] = json!(after.timeouts - self.warmup_syntax.timeouts);
                details["syntax_session_publications"] =
                    json!(after.publications - self.warmup_syntax.publications);
                details["wrap_growths"] = json!(self.grew);
                details["wrap_shrinks"] = json!(self.shrank);
                details["word_wrap"] = json!(view.config().word_wrap);
                details["minimap"] = json!(view.snapshot().minimap().bounds.width > 0.);
                details["syntax"] = json!(view.grammar().id());
                if scene.case == Typing {
                    details["coverage_sufficient"] = json!(self.measured_samples >= 32);
                    details["typing_quality_passed"] = json!(quality_error.is_none());
                    if let Some(err) = quality_error {
                        details["typing_quality_error"] = json!(err);
                    }
                }
                details["step_budget"] = json!({
                    "lines": BUDGET.max_lines, "bytes": BUDGET.max_bytes, "steps": BUDGET.max_steps,
                    "max_grants_per_frame": if scene.case == Typing { CATCHUP_STEPS } else { 1 },
                });
            }
            Work::Ghost(ai) => {
                let begins = ai.counts.begins - self.warmup_stream.begins;
                let chunks = ai.counts.chunks - self.warmup_stream.chunks;
                let finishes = ai.counts.finishes - self.warmup_stream.finishes;
                details["static_hunks"] = json!(STATIC_HUNKS);
                details["hunk_count"] = json!(ai.session.hunks().len());
                details["streamed_packets"] = json!(begins + chunks + finishes);
                details["measured_begin_hunks"] = json!(begins);
                details["measured_delta_chunks"] = json!(chunks);
                details["measured_finish_hunks"] = json!(finishes);
                details["measured_rebases"] = json!(ai.counts.rebases - self.warmup_stream.rebases);
                details["measured_reconciles"] =
                    json!(ai.counts.reconciles - self.warmup_stream.reconciles);
                details["ghost_begin_only_frames"] = json!(self.ghost_begin_only_frames);
                details["ghost_text_bearing_frames"] = json!(self.ghost_text_bearing_frames);
                details["ghost_ready_action_frames"] = json!(self.ghost_ready_action_frames);
            }
        }
        details
    }
}

fn run(case: Case, trace: &mut ChromeTraceRecorder) -> (Report, Option<String>) {
    let mut gpu = Offscreen::new(SIZE, false).expect("offscreen wgpu adapter");
    let mut scene = Scene::new(case);
    let mut stats = Stats::default();
    if case.resident() {
        stats.resident_bytes = Some(scene.resident_check());
    }
    let (warm, count) = if case == Cold {
        (0, 1)
    } else {
        // The shared suite defaults to 128 samples. Editor runs default to 64.
        (
            warmup(),
            env::var_os("FRET_BENCH_SAMPLES").map_or(64, |_| samples()),
        )
    };
    let report = profile_with(case.id(), warm, count, case.hz(), trace, |i| {
        if i == warm {
            stats.begin(&scene);
        }
        let measured = measure_frame(|| {
            scene.frame(i, |output| {
                gpu.resize(SIZE);
                gpu.render_stamped(output)
            })
        });
        if i >= warm {
            stats.observe(&scene);
        }
        measured
    });
    let profile = report.profile().unwrap();
    let mut quality_error = None;
    if profile.gpu_metrics.glyph_instances == 0 {
        quality_error = Some(format!("{}: zero GPU glyph instances", case.id()));
    }
    if quality_error.is_none() && case == SyntaxScroll {
        quality_error = stats.verify_syntax_scroll().err();
    }
    if quality_error.is_none() && case == Typing && count >= 32 {
        quality_error = stats.verify_typing().err();
    }
    if quality_error.is_none()
        && case == Stream
        && count >= editor::PERIOD
        && (stats.ghost_begin_only_frames == 0
            || stats.ghost_text_bearing_frames == 0
            || stats.ghost_ready_action_frames == 0)
    {
        quality_error = Some(format!(
            "{}: missing ghost frame coverage (begin={}, text={}, ready={})",
            case.id(),
            stats.ghost_begin_only_frames,
            stats.ghost_text_bearing_frames,
            stats.ghost_ready_action_frames
        ));
    }
    if case.resident() {
        assert_eq!(profile.cpu_max_allocated_bytes, 0);
        assert_eq!(stats.resident_bytes, Some(0));
        assert!((1..=80).contains(&stats.visited));
        assert_eq!(stats.rounds, 0);
    }
    let details = stats.details(
        &mut scene,
        gpu.receipt(),
        profile.stage_breakdown.setup.max_ms,
        quality_error.as_deref(),
    );
    scene.verify_draw();
    (report.with_details(details), quality_error)
}
fn main() {
    let mut trace = ChromeTraceRecorder::from_env();
    let mut reports = Vec::new();
    let mut failures = Vec::new();
    let filter = env::var("FRET_BENCH_WORKLOAD").ok();
    for case in CASES {
        if wanted(case.id())
            || filter
                .as_deref()
                .is_some_and(|prefix| case.matches_prefix(prefix))
        {
            let (report, err) = run(case, &mut trace);
            reports.push(report);
            if let Some(err) = err {
                failures.push(format!("{}: {err}", case.id()));
            }
        }
    }
    for case in rich_doc::CASES {
        if wanted(case.id())
            || filter
                .as_deref()
                .is_some_and(|prefix| !prefix.is_empty() && case.id().starts_with(prefix))
        {
            reports.push(rich_doc::run(case, &mut trace));
        }
    }
    assert!(!reports.is_empty(), "unknown FRET_BENCH_WORKLOAD");
    trace.write().expect("write Chrome trace");
    print_reports("editor-bench", &reports);
    if !failures.is_empty() {
        panic!("editor-bench quality gate failed:\n{}", failures.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu(_: &FrameOutput) -> (GpuMetrics, Instant, Instant) {
        let now = Instant::now();
        (GpuMetrics::default(), now, now)
    }
    #[test]
    fn rich_document_scenes() {
        use rich_doc::Case::*;
        for case in rich_doc::CASES {
            let mut scene = None;
            let count = if case == Cold { 1 } else { 64 };
            if case != Cold {
                for i in 0..16 {
                    rich_doc::frame(
                        &mut scene,
                        if case == Resident { Resident } else { Cold },
                        i,
                        count,
                        cpu,
                    );
                }
            }
            for i in 0..count {
                let (_, timeline, bytes) = rich_doc::frame(&mut scene, case, i, count, cpu);
                let s = scene.as_ref().unwrap();
                assert_eq!(timeline.setup.is_some(), case == Cold);
                assert!(
                    s.view.state().total_blocks() >= 10_000 && s.view.mounted_code_slots() <= 16
                );
                if case == Resident {
                    assert_eq!(bytes, 0, "resident frame {i}");
                }
            }
            let mut s = scene.unwrap();
            s.verify(case);
            if case == Cold {
                let id = s.sources[0];
                for _ in 0..256 {
                    if !s.view.mounted(id).unwrap().background_pending() {
                        break;
                    }
                    s.layout();
                }
                let code = s.view.mounted(id).unwrap();
                assert!(code.grammar().create_session().is_some());
                assert!(
                    code.syntax_pass()
                        .unwrap()
                        .iter_spans()
                        .any(|span| span.kind == HighlightTokenKind::Keyword)
                );
            }
            if case == Sweep {
                assert_eq!(s.view.mounted_code_slots(), 16);
                assert!(s.view.mounted(s.sources[0]).is_none());
            }
        }
    }
    #[test]
    fn selection_and_pacing() {
        for case in [DiffScroll, DiffResident, SyntaxScroll, Typing, Resident] {
            assert_eq!(case.hz(), Some(120));
            assert!(case.matches_prefix(case.id()));
        }
        assert_eq!(Stream.hz(), Some(60));
        assert_eq!(Cold.hz(), None);
        assert_eq!(
            CASES
                .iter()
                .filter(|c| c.matches_prefix("EditorDiff2x100k"))
                .count(),
            3
        );
        assert!(Cold.matches_prefix("EditorDiff2x100k"));
        assert!(DiffScroll.matches_prefix("EditorDiff2x100k"));
        assert!(!Cold.matches_prefix(DiffScroll.id()));
        assert!(!Stream.matches_prefix("EditorSyntaxWrap200k"));
    }

    #[test]
    fn rust_fixtures_have_exact_lines_sizes_and_long_rows() {
        for (modules, modified) in [(1000, false), (1000, true), (2000, false), (200, false)] {
            let source = rust_source(modules, modified);
            assert_eq!(source.lines().count(), modules * 100);
            assert!(!source.ends_with('\n'));
            assert!(
                (3670 * modules..=4718 * modules).contains(&source.len()),
                "{} bytes",
                source.len()
            );
            assert_eq!(
                source
                    .lines()
                    .filter(|l| (120..=240).contains(&l.len()))
                    .count(),
                3 * modules
            );
            assert_eq!(source, rust_source(modules, modified));
        }
    }
    #[test]
    fn cold_diff_report_and_timeline() {
        let mut scene = Scene::new(Cold);
        let mut stats = Stats::default();
        let report = profile_with(
            Cold.id(),
            0,
            1,
            Cold.hz(),
            &mut ChromeTraceRecorder::default(),
            |i| {
                measure_frame(|| {
                    let frame = scene.frame(i, cpu);
                    let t = &frame.1;
                    assert!(t.setup.as_ref().unwrap().end <= t.input.start);
                    assert_eq!(t.input.end, t.controls.start);
                    assert_eq!(t.controls.end, t.vm_flush.start);
                    assert_eq!(t.vm_flush.start, t.vm_flush.end);
                    assert_eq!(t.vm_flush.end, t.layout_text.start);
                    assert_eq!(t.layout_text.end, t.paint_extract.start);
                    assert!(t.paint_extract.end <= t.wgpu_prepare.start);
                    assert_eq!(t.wgpu_prepare.end, t.wgpu_render.start);
                    frame
                })
            },
        );
        stats.observe(&scene);
        scene.verify_draw();
        let Work::Diff(Some(pair)) = &scene.work else {
            panic!()
        };
        let changes = pair.document().hunks();
        for kind in [HunkKind::Insert, HunkKind::Delete] {
            assert_eq!(
                changes
                    .iter()
                    .filter(|h| h.kind == kind && h.base_lines.len().max(h.target_lines.len()) == 2)
                    .count(),
                50
            );
        }
        assert!(changes.iter().any(|h| !h.intraline.is_empty()));
        let setup = report.profile().unwrap().stage_breakdown.setup.max_ms;
        let details = stats.details(&mut scene, json!("cpu"), setup, None);
        let json = serde_json::to_value(report.with_details(details)).unwrap();
        assert_eq!(json["samples"], 1);
        assert!(json["pacing"].is_null());
        assert!(setup > 0.);
        assert_eq!(json["details"]["setup_ms"], setup);
        assert_eq!(json["details"]["left_lines"], 100_000);
        assert_eq!(json["details"]["right_lines"], 100_000);
        assert_eq!(json["details"]["diff_hunks"], 200);
        assert_eq!(json["details"]["idle_wake_demand"], "Parked");
        assert_eq!(json["stage_breakdown"]["vm_flush"]["max_ms"], 0.);
        assert!(stats.rounds > 0 && stats.rounds <= 4);
    }
    #[test]
    fn resident_scroll_is_parked_and_allocation_free() {
        for case in [DiffScroll, DiffResident, Resident] {
            let mut scene = Scene::new(case);
            let mut stats = Stats::default();
            if case.resident() {
                stats.resident_bytes = Some(scene.resident_check());
                assert_eq!(stats.resident_bytes, Some(0));
            }
            let start = scene.views[0].scroll_offset().1;
            for i in 0..80 {
                if i == 16 {
                    stats.begin(&scene);
                }
                let (_, t, bytes) = scene.frame(i, cpu);
                check_glyphs(&scene.output.list);
                assert!(t.setup.is_none());
                if case.resident() {
                    assert_eq!(bytes, 0);
                }
                if i >= 16 {
                    stats.observe(&scene);
                }
                for v in &scene.views {
                    assert_eq!(v.wake_demand(0), WakeDemand::Parked);
                }
            }
            assert!((1..=80).contains(&stats.visited));
            if case.resident() {
                assert_eq!(scene.views[0].scroll_offset().1, start);
                assert_eq!(stats.rounds, 0);
                let details = stats.details(&mut scene, Value::Null, 0., None);
                assert_eq!(details["resident_scroll_alloc_bytes"], 0);
                assert_eq!(details["end_wake_demand"], "Parked");
                assert_eq!(details["idle_wake_demand"], "Parked");
                assert_eq!(details["measured_edits"], 0);
                if case == Resident {
                    assert_eq!(details["streamed_packets"], 0);
                    assert_eq!(details["measured_reconciles"], 0);
                }
            }
            if case == Resident {
                assert!(!scene.views[0].snapshot().bands().is_empty());
                let Work::Ghost(ai) = &scene.work else {
                    panic!()
                };
                assert_eq!(ai.session.hunks().len(), 1003);
            } else {
                if case == DiffScroll {
                    assert_eq!(scene.views[0].scroll_offset().1, start + 80. * 84.);
                }
                assert_eq!(
                    scene.views[1].scroll_offset(),
                    scene.views[0].scroll_offset()
                );
            }
            scene.verify_draw();
        }
    }
    #[test]
    fn streaming_tracks_visible_edits_and_rebases() {
        for (samples, edits, begins, chunks, finishes) in [(8, 0, 1, 6, 1), (64, 3, 6, 51, 7)] {
            let mut scene = Scene::new(Stream);
            let mut stats = Stats::default();
            let Work::Ghost(ai) = &scene.work else {
                panic!()
            };
            assert_eq!(
                scene.views[0].block_bands(ai.ghost.owner()).count(),
                STATIC_HUNKS
            );
            assert!(scene.views[0].snapshot().bands().is_empty());
            for i in 0..16 + samples {
                if i == 16 {
                    stats.begin(&scene);
                }
                scene.frame(i, cpu);
                if i >= 16 {
                    stats.observe(&scene);
                }
                scene.verify_draw();
                let Work::Ghost(ai) = &scene.work else {
                    panic!()
                };
                let h = ai.session.hunks().last().unwrap();
                let view = &scene.views[0];
                let line = view.rope().byte_to_line(h.anchor_range().start);
                let y = view.snapshot().line_screen_y_range(line).unwrap().start;
                assert!((0.0..800.).contains(&y), "frame {i}: {line} at {y}");
                assert_eq!(
                    h.state(),
                    if i % 10 == 9 {
                        HunkState::Ready
                    } else {
                        HunkState::Streaming
                    }
                );
            }
            let d = stats.details(&mut scene, Value::Null, 0., None);
            assert_eq!(d["line_count"], 20_000);
            assert_eq!(d["warmup_edits"], 1);
            assert_eq!(d["measured_edits"], edits);
            assert_eq!(d["final_revision"], 1 + edits);
            assert_eq!(d["hunk_count"], 1002 + begins);
            assert_eq!(d["streamed_packets"], samples);
            assert_eq!(d["measured_begin_hunks"], begins);
            assert_eq!(d["measured_delta_chunks"], chunks);
            assert_eq!(d["measured_finish_hunks"], finishes);
            assert_eq!(d["measured_reconciles"], samples);
            assert_eq!(d["measured_rebases"], edits);
            assert_eq!(d["idle_wake_demand"], "Parked");
        }
    }
    #[test]
    fn marathon_replaces_sessions_before_live_anchors_repeat() {
        let mut scene = Scene::new(Stream);
        let frames = (fret_editor_ai::AiSessionLimits::default().max_hunks + 1) * editor::PERIOD;
        let mut rolls = 0;
        for frame in 0..frames {
            let Work::Ghost(ai) = &mut scene.work else {
                panic!()
            };
            let before = ai.session.id();
            let view = &mut scene.views[0];
            Ai::input(view, frame);
            ai.stream(view, frame);
            if ai.session.id() != before
                || frame + 1 == frames
                || (frame + 1).is_multiple_of(editor::PERIOD * editor::LIVE_LINES)
            {
                if ai.session.id() != before {
                    rolls += 1;
                    assert_eq!(ai.session.hunks().len(), STATIC_HUNKS + 1);
                }
                let count = ai.session.hunks().len();
                let owner = ai.ghost.owner();
                scene.sync();
                scene.layout();
                scene.paint();
                assert_eq!(scene.views[0].block_bands(owner).count(), count);
                scene.verify_draw();
            }
        }
        assert!(rolls > 0);
    }
    #[test]
    fn syntax_scroll_keeps_live_scopes_across_modules() {
        let mut scene = Scene::new(SyntaxScroll);
        let view = &scene.views[0];
        assert_eq!(view.rope().line_count(), 200_000);
        assert!(view.syntax_pass().unwrap().iter_spans().next().is_some());
        assert!(
            view.snapshot()
                .row_heights()
                .iter()
                .any(|h| h.natural_content_f64() > 30.)
        );
        let mut stats = Stats::default();
        for i in 0..80 {
            if i == 16 {
                stats.begin(&scene);
            }
            scene.frame(i, cpu);
            check_glyphs(&scene.output.list);
            if i >= 16 {
                stats.observe(&scene);
            }
        }
        assert_eq!(stats.sticky, 3);
        stats.verify_syntax_scroll().unwrap();
        let view = &scene.views[0];
        assert!(view.snapshot().first_visible_line().unwrap() > 100_200);
        assert_eq!(
            view.snapshot().scope_headers().unwrap().headers().len(),
            6000
        );
        assert!(stats.offscreen <= view.config().max_off_viewport_measurements_per_frame);
        assert_eq!(stats.background_pending_frames, 64);
        let first = view.syntax_pass().unwrap().clone();
        let d = stats.details(&mut scene, Value::Null, 0., None);
        assert_eq!(d["idle_wake_demand"], "Parked");
        assert_eq!(d["end_wake_demand"], "ContinuousFrame");
        assert_eq!(d["end_background_pending"], true);
        assert!(d["settle_ms"].as_f64().unwrap() > 0.);
        assert!(d.get("post_settle_rss_bytes").is_some());
        assert!(d.get("rss_bytes").is_none());
        let refreshed = scene.views[0].syntax_pass().unwrap();
        assert!(!refreshed.same_publication(&first));
        assert_eq!(refreshed.scope_headers(), first.scope_headers());
    }

    #[test]
    fn burst_typing_publishes_native_scopes_and_reflows_painted_rows() {
        let mut scene = Scene::new_deterministic(Typing);
        let mut stats = Stats::default();
        let initial = scene.views[0].syntax_pass().unwrap().clone();
        let original = scene.views[0]
            .rope()
            .line_text(EDIT_LINE)
            .unwrap()
            .into_owned();
        assert!(original.len() >= 170);
        for i in 0..80 {
            if i == 16 {
                stats.begin(&scene);
            }
            scene.frame(i, cpu);
            check_glyphs(&scene.output.list);
            if i >= 16 {
                stats.observe(&scene);
            }
            let v = &scene.views[0];
            assert_eq!(
                v.rope().byte_to_line(v.selection().primary().head),
                EDIT_LINE
            );
            if !editor::catching_up(i) {
                assert!(v.background_pending());
            }
            if let Some(pass) = v.snapshot().syntax_pass() {
                assert!(!pass.same_publication(&initial));
                assert_eq!(pass.scope_headers().headers().len(), 6000);
                assert_eq!(v.snapshot().scope_headers().unwrap(), pass.scope_headers());
                let Work::Syntax(sticky, _) = &scene.work else {
                    panic!()
                };
                assert_eq!(sticky.pinned_count(), 3);
            }
            if i == 23 {
                assert_eq!(v.rope().line_text(EDIT_LINE).unwrap(), original);
                assert_eq!(stats.warmup_edits, 8);
                assert_eq!(stats.previous_revision - stats.warmup_edits, 8);
                assert_eq!(stats.shrank, 1);
            }
            if i == 47 {
                stats.verify_typing().unwrap();
            }
        }
        stats.verify_typing().unwrap();
        let d = stats.details(&mut scene, Value::Null, 0., None);
        assert_eq!(d["minimap"], true);
        assert_eq!(d["line_count"], 200_000);
        assert_eq!(d["final_line_count"], 200_000);
        assert_eq!(d["warmup_edits"], 8);
        assert_eq!(d["measured_edits"], 32);
        assert_eq!(d["final_revision"], 40);
        assert_eq!(d["wrap_growths"], 2);
        assert_eq!(d["wrap_shrinks"], 2);
        assert_eq!(d["coverage_sufficient"], true);
        assert_eq!(d["syntax_timeouts"], 0);
        assert_eq!(d["missed_catchup_windows"], 0);
        assert!(stats.catchup > 0);
        assert!(d["measured_syntax_publications"].as_u64().unwrap() >= 1);
        assert!(d["highlighted_frames"].as_u64().unwrap() >= 1);
        assert!(d["syntax_cancellations"].as_u64().unwrap() >= 1);
        assert!(d["catchup_frames"].as_u64().unwrap() >= 1);
        assert_eq!(d["sticky_headers_visible"], 3);
        assert_eq!(d["idle_wake_demand"], "Parked");
        assert!(scene.views[0].syntax_pass().is_some());
    }

    #[test]
    fn ghost_verify_rejects_stripped_virtual_body_glyphs() {
        let mut scene = Scene::new(Stream);
        // Frame 9 is a FinishHunk (Ready) frame with full multi-line suggestion text.
        for i in 0..=9 {
            scene.frame(i, cpu);
        }
        let Work::Ghost(ai) = &scene.work else {
            panic!()
        };
        assert!(matches!(
            verify_ghost_draw_list(&scene.views[0], ai, &scene.output.list, Stream),
            Ok(GhostFrameCheck::TextBearing { ready: true, .. })
        ));
        let current = ai.session.hunks().last().unwrap();
        let anchor_line = scene.views[0]
            .rope()
            .byte_to_line(current.anchor_range().start);
        let band = scene.views[0]
            .snapshot()
            .bands()
            .iter()
            .find(|b| {
                b.band().owner() == ai.ghost.owner()
                    && b.band().placement() == BlockPlacement::AfterLine(anchor_line)
            })
            .unwrap();
        let body_top = band.rect().y + GHOST_HEADER_PX;
        let body_rect = Rect::new(
            band.rect().x,
            body_top,
            band.rect().width,
            (band.rect().height - GHOST_HEADER_PX).max(0.),
        );
        // Rebuild a DrawList keeping band fill, header badge, pills, deletion underlay,
        // and ordinary document glyphs, while stripping ONLY virtual suggestion body glyphs.
        let mut stripped = DrawList::default();
        let orig = &scene.output.list;
        for cmd in orig.commands() {
            match cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    let s = *start as usize;
                    let glyphs = &orig.glyphs()[s..s + *count as usize];
                    let in_body = glyphs
                        .iter()
                        .any(|g| body_rect.contains(g.x + offset[0], g.y + offset[1]));
                    if !in_body {
                        stripped.push_glyph_run_at(glyphs, *color, (offset[0], offset[1]));
                    }
                }
                other => stripped.push(other.clone()),
            }
        }
        let err = verify_ghost_draw_list(&scene.views[0], ai, &stripped, Stream)
            .expect_err("stripping virtual suggestion glyphs must fail ghost verification");
        assert!(
            err.contains("virtual"),
            "unexpected ghost verification error: {err}"
        );

        // Stripping ONLY Ready Accept pill fill while keeping its text must fail.
        let theme = DiffTheme::resolve(None, scene.views[0].snapshot());
        let mut no_pill_fill = DrawList::default();
        for cmd in orig.commands() {
            match cmd {
                DrawCmd::SdfQuad { fill, .. } if *fill == theme.accept.fill => {}
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    let s = *start as usize;
                    no_pill_fill.push_glyph_run_at(
                        &orig.glyphs()[s..s + *count as usize],
                        *color,
                        (offset[0], offset[1]),
                    );
                }
                other => no_pill_fill.push(other.clone()),
            }
        }
        let err = verify_ghost_draw_list(&scene.views[0], ai, &no_pill_fill, Stream)
            .expect_err("stripping Ready Accept pill fill must fail");
        assert!(err.contains("fill"), "unexpected fill error: {err}");

        // Stripping ONLY Ready Accept pill label glyphs while keeping fill must fail.
        let mut no_pill_text = DrawList::default();
        for cmd in orig.commands() {
            match cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    if *color != theme.accept.text {
                        let s = *start as usize;
                        no_pill_text.push_glyph_run_at(
                            &orig.glyphs()[s..s + *count as usize],
                            *color,
                            (offset[0], offset[1]),
                        );
                    }
                }
                other => no_pill_text.push(other.clone()),
            }
        }
        let err = verify_ghost_draw_list(&scene.views[0], ai, &no_pill_text, Stream)
            .expect_err("stripping Ready Accept pill text must fail");
        assert!(err.contains("glyphs"), "unexpected text error: {err}");
    }

    #[test]
    fn clipped_glyph_counter_ignores_occluded_glyphs() {
        let mut scene = Scene::new(Stream);
        scene.frame(0, cpu);
        let orig = &scene.output.list;
        let first_run = orig
            .commands()
            .iter()
            .find_map(|cmd| match cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } if *count > 0 => {
                    let s = *start as usize;
                    let c = *count as usize;
                    orig.glyphs()[s..s + c]
                        .iter()
                        .any(|g| FULL.contains(g.x + offset[0], g.y + offset[1]))
                        .then_some((s, c, *offset, *color))
                }
                _ => None,
            })
            .expect("visible glyph run inside FULL");
        let (start, count, offset, color) = first_run;
        let glyphs = &orig.glyphs()[start..start + count];

        // First prove the extracted run IS counted when unclipped inside FULL.
        let mut unclipped = DrawList::default();
        unclipped.push_glyph_run_at(glyphs, color, (offset[0], offset[1]));
        let visible = count_clipped_glyphs(&unclipped, unclipped.commands(), FULL, None);
        assert!(
            visible > 0,
            "baseline unclipped run must have visible glyphs"
        );

        // Then prove an out-of-bounds rectangular clip occludes all glyphs.
        let mut list = DrawList::default();
        list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
            10_000., 10_000., 10., 10.,
        ))));
        list.push_glyph_run_at(glyphs, color, (offset[0], offset[1]));
        list.push(DrawCmd::PopClip);
        assert_eq!(count_clipped_glyphs(&list, list.commands(), FULL, None), 0);

        // And prove a rounded clip excludes a glyph placed in the corner outside the arc
        // even though it lies inside the clip's axis-aligned bounding box.
        let g0 = glyphs
            .iter()
            .copied()
            .find(|g| FULL.contains(g.x + offset[0], g.y + offset[1]))
            .expect("visible glyph");
        let pt_x = g0.x + offset[0];
        let pt_y = g0.y + offset[1];
        let rounded_bounds = Rect::new(pt_x - 1., pt_y - 1., 100., 100.);
        let mut rounded = DrawList::default();
        rounded.push(DrawCmd::PushClip(ClipShape::new(
            rounded_bounds,
            fret_render::Corners::all(40.),
        )));
        rounded.push_glyph_run_at(&[g0], color, (offset[0], offset[1]));
        rounded.push(DrawCmd::PopClip);
        assert_eq!(
            count_clipped_glyphs(&rounded, rounded.commands(), FULL, None),
            0,
            "glyph in corner outside rounded clip contour must not be counted"
        );
    }

    #[test]
    fn typing_and_syntax_scroll_reject_missing_target_glyphs_and_wrong_kinds() {
        // 1) Typing publication negative checks (hex literal, `.max(17)`, sticky code column).
        let mut scene = Scene::new_deterministic(Typing);
        // Frame 0..=15 types `.max(17)` on frames 0..8 and settles during catch-up frames 8..16.
        for i in 0..16 {
            scene.frame(i, cpu);
        }
        let view = &scene.views[0];
        let snapshot = view.snapshot();
        let pass = snapshot.syntax_pass().expect("settled typing syntax pass");
        let Work::Syntax(sticky, _) = &scene.work else {
            panic!()
        };
        let orig = &scene.output.list;
        verify_typing_publication(view, snapshot, pass, sticky, orig).unwrap();

        let strip_in_rect = |omit: Rect| -> DrawList {
            let mut out = DrawList::default();
            for cmd in orig.commands() {
                match cmd {
                    DrawCmd::GlyphRun {
                        source: GlyphRunSource::Text { start, count },
                        offset,
                        color,
                        ..
                    } => {
                        let s = *start as usize;
                        let kept: Vec<_> = orig.glyphs()[s..s + *count as usize]
                            .iter()
                            .copied()
                            .filter(|g| !omit.contains(g.x + offset[0], g.y + offset[1]))
                            .collect();
                        if !kept.is_empty() {
                            out.push_glyph_run_at(&kept, *color, (offset[0], offset[1]));
                        }
                    }
                    other => out.push(other.clone()),
                }
            }
            out
        };

        let code_rect = snapshot.interactive_code_rect();
        let line_range = view.rope().line_content_range(EDIT_LINE).unwrap();
        let line_text = view.rope().line_text(EDIT_LINE).unwrap();

        // Strip ONLY `0x9e37_79b9` while leaving `7`, `97`, `31` intact on the same line.
        let hex_start = line_range.start + line_text.find("0x9e37_79b9").unwrap();
        let hex_rect = span_screen_rect(
            snapshot,
            hex_start..hex_start + "0x9e37_79b9".len(),
            code_rect,
        )
        .unwrap();
        let without_hex = strip_in_rect(hex_rect);
        let err = verify_typing_publication(view, snapshot, pass, sticky, &without_hex)
            .expect_err("stripping hex literal glyphs must fail even when other numbers remain");
        assert!(err.contains("hex literal"), "unexpected error: {err}");

        // Strip ONLY `17` from `.max(17)`.
        let lit = line_range.start + line_text.find(".max(17)").unwrap() + ".max(".len();
        let lit_rect = span_screen_rect(snapshot, lit..lit + 2, code_rect).unwrap();
        let without_17 = strip_in_rect(lit_rect);
        let err = verify_typing_publication(view, snapshot, pass, sticky, &without_17)
            .expect_err("stripping typed 17 glyphs must fail");
        assert!(err.contains("17"), "unexpected error: {err}");

        // Giving `17` the wrong HighlightTokenKind in the syntax pass must also fail.
        let wrong_spans: Vec<_> = pass
            .spans_in(line_range.clone())
            .map(|mut s| {
                if s.start == lit && s.end == lit + 2 {
                    s.kind = HighlightTokenKind::Comment;
                }
                s
            })
            .collect();
        let wrong_pass = fret_editor_core::SyntaxPassResult::from_document_spans(
            view.rope().clone(),
            "rust",
            wrong_spans,
            Vec::new(),
        );
        let err = verify_typing_publication(view, snapshot, &wrong_pass, sticky, orig)
            .expect_err("mislabeled token kind for 17 must fail");
        assert!(err.contains("17"), "unexpected wrong-kind error: {err}");

        // Strip sticky header CODE column while keeping gutter line numbers intact.
        let header_code_rect = view.layout_regions().code_rect;
        let first_sticky_code = snapshot
            .overlay_hits()
            .iter()
            .find_map(|h| sticky.decode_hit_action(h.action()).map(|_| h.bounds()))
            .unwrap()
            .intersection(header_code_rect)
            .unwrap();
        let without_sticky_code = strip_in_rect(first_sticky_code);
        let err = verify_typing_publication(view, snapshot, pass, sticky, &without_sticky_code)
            .expect_err("stripping sticky header code glyphs must fail even when gutter remains");
        assert!(err.contains("sticky header"), "unexpected error: {err}");

        // 2) SyntaxScroll negative checks:
        //    a) Stripping ONLY the deterministic first visible keyword (while leaving
        //       all other keywords on the same & subsequent lines intact) must fail.
        let mut scroll_scene = Scene::new(SyntaxScroll);
        scroll_scene.frame(0, cpu);
        let sview = &scroll_scene.views[0];
        let ssnap = sview.snapshot();
        let spass = ssnap.syntax_pass().unwrap();
        let first_kw_rect =
            first_visible_keyword_rect(sview, ssnap, spass).expect("first visible keyword rect");
        assert!(verify_syntax_scroll_frame(
            sview,
            ssnap,
            spass,
            &scroll_scene.output.list
        ));
        let mut no_first_kw = DrawList::default();
        let sorig = &scroll_scene.output.list;
        for cmd in sorig.commands() {
            match cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    let s = *start as usize;
                    let kept: Vec<_> = sorig.glyphs()[s..s + *count as usize]
                        .iter()
                        .copied()
                        .filter(|g| !first_kw_rect.contains(g.x + offset[0], g.y + offset[1]))
                        .collect();
                    if !kept.is_empty() {
                        no_first_kw.push_glyph_run_at(&kept, *color, (offset[0], offset[1]));
                    }
                }
                other => no_first_kw.push(other.clone()),
            }
        }
        assert!(
            !verify_syntax_scroll_frame(sview, ssnap, spass, &no_first_kw),
            "stripping ONLY the deterministic first keyword must fail without falling back to other keywords"
        );
        //    b) Missing syntax_pass on even one measured frame must fail verify_syntax_scroll.
        let partial_scroll = Stats {
            measured_samples: 8,
            syntax_pass_frames: 7,
            highlighted: 7,
            sticky: 3,
            ..Default::default()
        };
        assert!(
            partial_scroll.verify_syntax_scroll().is_err(),
            "missing syntax_pass on a measured frame must fail verify_syntax_scroll"
        );

        // 3) Sticky header negative check: keep underlying document body glyphs intact and
        //    strip ONLY glyph runs emitted AFTER the first sticky header's opaque background.
        let sticky_bg = view.theme().sticky_scroll_bg;
        let sticky_hover_bg = view.theme().sticky_scroll_hover_bg;
        let first_sticky_hit = snapshot
            .overlay_hits()
            .iter()
            .find(|h| sticky.decode_hit_action(h.action()).is_some())
            .unwrap()
            .bounds();
        let bg_idx = orig
            .commands()
            .iter()
            .position(|cmd| {
                matches!(
                    cmd,
                    DrawCmd::SdfQuad { bounds, fill, opacity, .. }
                        if *opacity > 0.
                            && (*fill == sticky_bg || *fill == sticky_hover_bg)
                            && bounds.intersection(first_sticky_hit).is_some_and(|r| {
                                r.width >= first_sticky_hit.width * 0.5
                                    && r.height >= first_sticky_hit.height * 0.5
                            })
                )
            })
            .expect("first sticky header bg");
        let mut stripped_sticky_after_bg = DrawList::default();
        for (idx, cmd) in orig.commands().iter().enumerate() {
            match cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    let s = *start as usize;
                    let glyphs = &orig.glyphs()[s..s + *count as usize];
                    if idx > bg_idx
                        && glyphs
                            .iter()
                            .any(|g| first_sticky_code.contains(g.x + offset[0], g.y + offset[1]))
                    {
                        continue;
                    }
                    stripped_sticky_after_bg.push_glyph_run_at(
                        glyphs,
                        *color,
                        (offset[0], offset[1]),
                    );
                }
                other => stripped_sticky_after_bg.push(other.clone()),
            }
        }
        let err =
            verify_typing_publication(view, snapshot, pass, sticky, &stripped_sticky_after_bg)
                .expect_err(
                    "stripping sticky glyphs after sticky bg must fail even with body underneath",
                );
        assert!(
            err.contains("above its background"),
            "unexpected error: {err}"
        );

        // 4) Revert-only typing publications (0 inserted .max(17) pubs) must fail verify_typing.
        let revert_only = Stats {
            measured_samples: 32,
            cancellations: 8,
            publications: 1,
            reverted_publications: 1,
            inserted_publications: 0,
            highlighted: 1,
            sticky: 3,
            grew: 1,
            shrank: 1,
            ..Default::default()
        };
        assert!(
            revert_only.verify_typing().is_err(),
            "revert-only publications without .max(17) verification must fail verify_typing"
        );

        // 5) Rounded-corner 1x1 clip on Ready Accept pill fill outside radius-5 contour must fail.
        let mut ghost_scene = Scene::new(Stream);
        for i in 0..=9 {
            ghost_scene.frame(i, cpu);
        }
        let Work::Ghost(ai) = &ghost_scene.work else {
            panic!()
        };
        let gview = &ghost_scene.views[0];
        let gtheme = DiffTheme::resolve(None, gview.snapshot());
        let gorig = &ghost_scene.output.list;
        let mut corner_clipped = DrawList::default();
        for cmd in gorig.commands() {
            match cmd {
                DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    border_width,
                    paint,
                    opacity,
                } if *fill == gtheme.accept.fill => {
                    // Clip to a 1x1 square at the top-left corner outside the radius-5 arc.
                    corner_clipped.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
                        bounds.x, bounds.y, 1., 1.,
                    ))));
                    let mut corners = fret_render::Corners::default();
                    let mut smoothing = 0.;
                    if let Some(pid) = paint
                        && let Some(qp) = gorig.quad_paint(*pid)
                    {
                        corners = qp.corners;
                        smoothing = qp.corner_smoothing;
                    }
                    corner_clipped.push_quad(
                        *bounds,
                        *fill,
                        *border_width,
                        *opacity,
                        fret_render::QuadPaint::default().with(|q| {
                            q.corners = corners;
                            q.corner_smoothing = smoothing;
                        }),
                    );
                    corner_clipped.push(DrawCmd::PopClip);
                }
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    let s = *start as usize;
                    corner_clipped.push_glyph_run_at(
                        &gorig.glyphs()[s..s + *count as usize],
                        *color,
                        (offset[0], offset[1]),
                    );
                }
                other => corner_clipped.push(other.clone()),
            }
        }
        let err = verify_ghost_draw_list(gview, ai, &corner_clipped, Stream)
            .expect_err("1x1 corner-clipped Ready pill fill must fail verification");
        assert!(err.contains("fill"), "unexpected corner-clip error: {err}");

        // 6) Diagonal thin convex polygon clip covering the button center (128 px^2 < 50% area)
        //    whose bounding box equals the full pill must ALSO fail verification.
        let mut poly_clipped = DrawList::default();
        for cmd in gorig.commands() {
            match cmd {
                DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    border_width,
                    paint,
                    opacity,
                } if *fill == gtheme.accept.fill => {
                    let poly = fret_render::ClipPolygon::new(&[
                        [bounds.x, bounds.y],
                        [bounds.x + bounds.width, bounds.y + bounds.height - 2.],
                        [bounds.x + bounds.width, bounds.y + bounds.height],
                        [bounds.x, bounds.y + 2.],
                    ])
                    .expect("valid convex diagonal clip polygon");
                    poly_clipped.push_clip_polygon(poly);
                    let mut corners = fret_render::Corners::default();
                    let mut smoothing = 0.;
                    if let Some(pid) = paint
                        && let Some(qp) = gorig.quad_paint(*pid)
                    {
                        corners = qp.corners;
                        smoothing = qp.corner_smoothing;
                    }
                    poly_clipped.push_quad(
                        *bounds,
                        *fill,
                        *border_width,
                        *opacity,
                        fret_render::QuadPaint::default().with(|q| {
                            q.corners = corners;
                            q.corner_smoothing = smoothing;
                        }),
                    );
                    poly_clipped.push(DrawCmd::PopClip);
                }
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    offset,
                    color,
                    ..
                } => {
                    let s = *start as usize;
                    poly_clipped.push_glyph_run_at(
                        &gorig.glyphs()[s..s + *count as usize],
                        *color,
                        (offset[0], offset[1]),
                    );
                }
                other => poly_clipped.push(other.clone()),
            }
        }
        let err = verify_ghost_draw_list(gview, ai, &poly_clipped, Stream)
            .expect_err("thin diagonal polygon clip (<50% real coverage) must fail verification");
        assert!(err.contains("fill"), "unexpected polygon-clip error: {err}");

        // 7) Convex hexagon (~44% real area) and half-width rect clip over a rounded pill
        //    (<50% real area after corner subtraction) must BOTH be rejected by the conservative
        //    convex area lower bound.
        for (label, half_rect) in [
            ("44% convex hexagon clip", false),
            ("half-width rect clip over rounded pill", true),
        ] {
            let mut clipped = DrawList::default();
            for cmd in gorig.commands() {
                match cmd {
                    DrawCmd::SdfQuad {
                        bounds,
                        fill,
                        border_width,
                        paint,
                        opacity,
                    } if *fill == gtheme.accept.fill => {
                        if half_rect {
                            clipped.push(DrawCmd::PushClip(ClipShape::Box(
                                fret_render::ClipBox::new(
                                    Rect::new(
                                        bounds.x,
                                        bounds.y,
                                        bounds.width * 0.5,
                                        bounds.height,
                                    ),
                                    fret_render::Corners::default(),
                                ),
                            )));
                        } else {
                            // Bbox covers 60% of the pill (`0.20..0.80`), bypassing the bbox
                            // pre-filter, while true hexagon area is `0.28 + 0.16 = 44% < 50%`.
                            let hex = fret_render::ClipPolygon::new(&[
                                [bounds.x + bounds.width * 0.36, bounds.y],
                                [bounds.x + bounds.width * 0.64, bounds.y],
                                [
                                    bounds.x + bounds.width * 0.80,
                                    bounds.y + bounds.height * 0.5,
                                ],
                                [bounds.x + bounds.width * 0.64, bounds.y + bounds.height],
                                [bounds.x + bounds.width * 0.36, bounds.y + bounds.height],
                                [
                                    bounds.x + bounds.width * 0.20,
                                    bounds.y + bounds.height * 0.5,
                                ],
                            ])
                            .expect("valid convex hexagon clip");
                            clipped.push_clip_polygon(hex);
                        }
                        let mut corners = fret_render::Corners::default();
                        let mut smoothing = 0.;
                        if let Some(pid) = paint
                            && let Some(qp) = gorig.quad_paint(*pid)
                        {
                            corners = qp.corners;
                            smoothing = qp.corner_smoothing;
                        }
                        clipped.push_quad(
                            *bounds,
                            *fill,
                            *border_width,
                            *opacity,
                            fret_render::QuadPaint::default().with(|q| {
                                q.corners = corners;
                                q.corner_smoothing = smoothing;
                            }),
                        );
                        clipped.push(DrawCmd::PopClip);
                    }
                    DrawCmd::GlyphRun {
                        source: GlyphRunSource::Text { start, count },
                        offset,
                        color,
                        ..
                    } => {
                        let s = *start as usize;
                        clipped.push_glyph_run_at(
                            &gorig.glyphs()[s..s + *count as usize],
                            *color,
                            (offset[0], offset[1]),
                        );
                    }
                    other => clipped.push(other.clone()),
                }
            }
            let err = verify_ghost_draw_list(gview, ai, &clipped, Stream).expect_err(label);
            assert!(
                err.contains("fill"),
                "{label} must fail fill verification, got: {err}"
            );
        }
    }

    #[test]
    fn slow_typing_timeouts_still_emit_complete_diagnostics_and_recover_on_settle() {
        let mut scene = Scene::new_with_mode(
            Typing,
            SyntaxMode::DelayedTimeout(std::time::Duration::from_millis(1)),
        );
        let mut stats = Stats::default();
        for i in 0..40 {
            if i == 8 {
                stats.begin(&scene);
            }
            scene.frame(i, cpu);
            if i >= 8 {
                stats.observe(&scene);
            }
        }
        let err = stats
            .verify_typing()
            .expect_err("0-publication timeout window must fail typing quality gate");
        assert!(err.contains("zero measured syntax publications"), "{err}");
        let details = stats.details(&mut scene, json!("cpu"), 0., Some(&err));
        assert_eq!(details["typing_quality_passed"], false);
        assert_eq!(details["typing_quality_error"], err);
        assert!(details["syntax_timeouts"].as_u64().unwrap() > 0);
        assert!(details["missed_catchup_windows"].as_u64().unwrap() > 0);
        assert_eq!(details["idle_wake_demand"], "Parked");
        assert!(scene.views[0].syntax_pass().is_some());
    }
}
