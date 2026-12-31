//! Rich document workloads using the native notebook and host widget implementation.
#[path = "../../../../crates/fret-host/examples/rich_document/cards.rs"]
mod cards;
#[path = "../../../../crates/fret-host/examples/rich_document/document.rs"]
mod document;
use super::{
    ChromeTraceRecorder, FULL, FrameOutput, FrameTimeline, GpuMetrics, Instant, Offscreen,
    RESIDENT_DELTAS, Report, SIZE, json, measure_frame, profile_with, warmup,
};
use document::{BULLETIN, converged};
use fret_core::text::TextInputTarget;
use fret_editor::SyntaxProvider;
use fret_editor_treesitter::{TreeSitterGrammar, TreeSitterLanguageConfig};
use fret_rich_doc::{DocPoint, MarkKind, ParentId, RichBlockId};
use fret_rich_editor::{
    BuiltinCodeSyntaxFactory, CodeSyntaxFactory, RichEditorTheme, RichEditorView,
};

struct Languages(TreeSitterGrammar);
impl CodeSyntaxFactory for Languages {
    fn syntax_provider(&self, tag: &str) -> Box<dyn SyntaxProvider> {
        if tag.eq_ignore_ascii_case("rust") || tag.eq_ignore_ascii_case("rs") {
            Box::new(self.0.clone())
        } else {
            BuiltinCodeSyntaxFactory.syntax_provider(tag)
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Cold,
    Resident,
    Sweep,
    Type,
    Stream,
}
use Case::*;
pub const CASES: [Case; 5] = [Cold, Resident, Sweep, Type, Stream];
impl Case {
    pub fn id(self) -> &'static str {
        match self {
            Cold => "RichDoc10k.cold",
            Resident => "RichDoc10k.resident_scroll_120hz",
            Sweep => "RichDoc10k.sweep_scroll_120hz",
            Type => "RichDoc10k.type_and_undo_120hz",
            Stream => "RichDoc10k.stream_60hz",
        }
    }
    pub fn hz(self) -> Option<u32> {
        match self {
            Cold => None,
            Stream => Some(60),
            _ => Some(120),
        }
    }
}

// Preserve the original bulletin at normal sample counts. For long runs, start a
// fresh region every 64 frames so each frame carries bytes and each parse stays bounded.
fn bulletin_chunk(i: usize, count: usize) -> (&'static [u8], bool) {
    let cycle = if count <= BULLETIN.len() { count } else { 64 };
    let local = i % cycle;
    let frames = cycle.min(count - (i - local));
    let at = |n: usize| BULLETIN.len() * n / frames;
    (
        &BULLETIN.as_bytes()[at(local)..at(local + 1)],
        local + 1 == frames,
    )
}

pub struct Scene {
    pub view: RichEditorView,
    pub sources: Vec<RichBlockId>,
    sections: Vec<RichBlockId>,
    cards: cards::Cards,
    output: FrameOutput,
    stream_start: usize,
    finished: bool,
    stats: Stats,
}
#[derive(Default)]
struct Stats {
    shape_hits: usize,
    row_queries: usize,
    max_slots: usize,
    max_rows: usize,
    shapes: usize,
    backfills: usize,
}
impl Scene {
    pub fn new() -> Self {
        let mut output = FrameOutput::default();
        document::register_fonts(&mut output.text);
        let doc = document::build_mega_document();
        let (sections, sources) = document::outline(doc.state());
        assert_eq!(sections.len(), 50);
        assert_eq!(sources.len(), 50);
        assert_eq!(doc.state().total_blocks(), 10_000);
        let stream_start = doc.state().child_count(ParentId::Root).unwrap();
        let theme = RichEditorTheme::light();
        let mut view = RichEditorView::new(doc, Default::default(), theme.clone());
        let rust = TreeSitterLanguageConfig::new(
            "rust",
            "Rust",
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::HIGHLIGHTS_QUERY,
        )
        .unwrap();
        view.set_syntax_factory(Languages(TreeSitterGrammar::new(rust)));
        let cards = cards::Cards::install(&mut view, &mut output.text);
        cards.set_theme(&theme);
        Self {
            view,
            sources,
            sections,
            cards,
            output,
            stream_start,
            finished: false,
            stats: Stats::default(),
        }
    }
    fn input(&mut self, case: Case, i: usize, count: usize) {
        let v = &mut self.view;
        match case {
            Cold | Type => (),
            Resident => {
                v.scroll_by(RESIDENT_DELTAS[i % RESIDENT_DELTAS.len()].into());
            }
            Sweep => {
                if let Some((id, _)) = v.query().host_blocks().next() {
                    self.cards.toggle(id);
                }
                // Reserve the final frame for the tail. Repeated chapters sample the field logs.
                if i + 1 == count {
                    v.set_scroll(v.scroll_limit());
                    return;
                }
                let chapter = |frame| frame * self.sections.len() / (count - 1);
                let index = chapter(i);
                let row = v
                    .state()
                    .visible_subtree_rows(self.sections[index])
                    .unwrap()
                    .start;
                let repeat = i > 0 && chapter(i - 1) == index;
                v.jump_to_row(if repeat { row + 85 } else { row });
            }
            Stream => v.set_scroll(
                v.scroll_limit() - f64::from(RESIDENT_DELTAS[i % RESIDENT_DELTAS.len()].abs()),
            ),
        }
    }
    fn controls(&mut self, case: Case, i: usize, count: usize) {
        let v = &mut self.view;
        if case == Type {
            let paragraph = v.state().editable_at(1).unwrap().id();
            let start = DocPoint::new(paragraph, 0);
            let code = self.sources[0];
            match i % 12 {
                0 => {
                    v.set_selection(start, start).unwrap();
                    v.type_text("S").unwrap();
                }
                1 => v.type_text("e").unwrap(),
                2 => v.type_text("a ").unwrap(),
                3 => {
                    v.set_selection(start, DocPoint::new(paragraph, 3)).unwrap();
                    assert!(v.toggle_mark(MarkKind::Bold).unwrap());
                }
                4 | 10 => assert!(v.undo().unwrap()),
                5 | 11 => assert!(v.redo().unwrap()),
                6 => {
                    assert!(v.mounted(code).is_some());
                    let p = DocPoint::new(code, v.state().block_by_id(code).unwrap().end());
                    v.set_selection(p, p).unwrap();
                    v.insert_text(" // ").unwrap();
                }
                7..=9 => v.insert_text("x").unwrap(),
                _ => unreachable!(),
            }
            assert!(!v.has_pending_input());
        } else if case == Stream {
            if !v.is_streaming_markdown() {
                self.stream_start = v.state().child_count(ParentId::Root).unwrap();
                v.begin_markdown_stream(ParentId::Root, self.stream_start, Default::default())
                    .unwrap();
            }
            let (chunk, finish) = bulletin_chunk(i, count);
            v.push_markdown_stream_bytes(chunk).unwrap();
            if finish {
                v.finish_markdown_stream().unwrap();
                self.finished = i + 1 == count;
            }
        }
    }
    pub fn layout(&mut self) {
        let mut visited = 0;
        for pass in 0..2 {
            let stats = if pass == 0 {
                self.view.prepare_frame(FULL, &mut self.output.text)
            } else {
                self.view.reprepare_geometry(FULL, &mut self.output.text)
            };
            visited += stats.visited_rows;
            self.stats.shapes += stats.shape_count;
            self.stats.shape_hits += stats.shape_hits;
            self.stats.row_queries += stats.row_queries;
            self.stats.max_slots = self.stats.max_slots.max(self.view.mounted_code_slots());
            assert!(self.stats.max_slots <= 16);
            let (changed, pending) = self.cards.backfill(&mut self.view);
            assert!(
                !pending,
                "single-card benchmark viewport must settle in one pass"
            );
            if pass != 0 || !changed {
                break;
            }
            self.stats.backfills += 1;
        }
        self.stats.max_rows = self.stats.max_rows.max(visited);
    }
    fn paint(&mut self) {
        self.output.list.clear();
        self.view.paint(&mut self.output.list);
    }
    pub fn verify(&self, case: Case) {
        assert!(!self.cards.needs_backfill(&self.view));
        if case == Stream {
            assert!(self.finished && converged(self.view.state(), self.stream_start));
        }
        if case == Cold {
            assert!(self.stats.backfills > 0 && self.view.mounted(self.sources[0]).is_some());
        }
    }
}

/// Cold setup is inside both the CPU allocation counter and the frame timeline.
pub fn frame(
    slot: &mut Option<Scene>,
    case: Case,
    i: usize,
    count: usize,
    render: impl FnOnce(&FrameOutput) -> (GpuMetrics, Instant, Instant),
) -> (GpuMetrics, FrameTimeline, u64) {
    let mut timeline = None;
    let cpu = allocation_counter::measure(|| {
        let setup = slot.is_none().then(|| {
            let start = Instant::now();
            *slot = Some(Scene::new());
            start..Instant::now()
        });
        let scene = slot.as_mut().unwrap();
        let start = Instant::now();
        scene.input(case, i, count);
        let input = Instant::now();
        scene.controls(case, i, count);
        let controls = Instant::now();
        scene.layout();
        let layout = Instant::now();
        scene.paint();
        timeline = Some((setup, start, input, controls, layout, Instant::now()));
    });
    let (setup, start, input, controls, layout, painted) = timeline.unwrap();
    let resize = Instant::now();
    let (gpu, prepared, completed) = render(&slot.as_ref().unwrap().output);
    (
        gpu,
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

pub fn run(case: Case, trace: &mut ChromeTraceRecorder) -> Report {
    let mut gpu = Offscreen::new(SIZE, false).expect("offscreen wgpu adapter");
    let (warm, count) = if case == Cold {
        (0, 1)
    } else {
        (
            if case == Resident {
                let cycle = RESIDENT_DELTAS.len();
                warmup().max(2 * cycle).next_multiple_of(cycle)
            } else {
                warmup().max(1)
            },
            fret_bench::samples_or(64),
        )
    };
    let mut scene: Option<Scene> = None;
    let report = profile_with(case.id(), warm, count, case.hz(), trace, |i| {
        if i == warm
            && let Some(s) = &mut scene
        {
            s.stats = Stats::default();
        }
        // Warm streaming and typing without modifying the measured region or edit history.
        let (work, index) = if i < warm {
            (if case == Resident { Resident } else { Cold }, i)
        } else {
            (case, i - warm)
        };
        let measured = measure_frame(|| {
            frame(&mut scene, work, index, count, |output| {
                gpu.resize(SIZE);
                gpu.render_stamped(output)
            })
        });
        let output = &scene.as_ref().unwrap().output;
        assert!(output.list.is_balanced() && !output.list.glyphs().is_empty());
        measured
    });
    let s = scene.unwrap();
    s.verify(case);
    let p = report.profile().unwrap();
    assert!(p.gpu_metrics.glyph_instances > 0);
    if case == Resident {
        assert_eq!(p.cpu_max_allocated_bytes, 0);
        assert_eq!(p.gpu_metrics.atlas_upload_bytes, 0);
    }
    let resident_bytes = (case == Resident).then_some(p.cpu_max_allocated_bytes);
    report.with_details(json!({
        "render_target": gpu.receipt(), "size_px": SIZE,
        "total_blocks": s.view.state().total_blocks(), "visible_rows": s.view.state().visible_row_count(),
        "doc_bytes": s.view.state().native_utf8_len(), "final_revision": s.view.state().revision(),
        "initial_code_blocks": s.sources.len(), "final_code_blocks": document::outline(s.view.state()).1.len(),
        "max_mounted_code_slots": s.stats.max_slots,
        "max_visited_rows": s.stats.max_rows, "row_queries": s.stats.row_queries,
        "shape_count": s.stats.shapes, "shape_hits": s.stats.shape_hits,
        "height_backfills": s.stats.backfills, "stream_finished": s.finished,
        "resident_scroll_alloc_bytes": resident_bytes,
    }))
}

#[test]
fn stream_frames_always_feed_complete_bulletins() {
    for count in [64, 1024, 1025] {
        let mut scene = Scene::new();
        let mut bytes = Vec::new();
        for i in 0..count {
            let (chunk, finish) = bulletin_chunk(i, count);
            assert!(!chunk.is_empty());
            bytes.extend_from_slice(chunk);
            scene.controls(Stream, i, count);
            assert_eq!(finish, !scene.view.is_streaming_markdown());
            if finish {
                assert_eq!(bytes, BULLETIN.as_bytes());
                assert!(converged(scene.view.state(), scene.stream_start));
                bytes.clear();
            }
        }
        scene.verify(Stream);
        assert!(bytes.is_empty());
    }
}
