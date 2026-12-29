//! Deterministic Rust documents and live editor sessions. No host or GPU needed.
use fret_core::text::BeforeInputKind;
use fret_editor::{
    EditorView, EditorViewConfig, SharedEditorStore, StickyScrollHandle, StickyScrollLayer,
};
use fret_editor_ai::{
    AiEditSession, AiHunkId, AiSessionId, AiSessionLimits,
    AiStreamPacket::{self, BeginHunk, DeltaChunk, FinishHunk},
    GhostDiffSession, PacketOutcome, StreamSeq,
};
use fret_editor_core::{
    ChangeDesc, HighlightSpan, IncrementalSyntaxSession, Rope, RustGrammar, SelectionExpansion,
    SelectionSet, SettlementMode, StepBudget, StepResult, SyntaxPassResult, SyntaxProvider,
};
use fret_editor_treesitter::{TreeSitterGrammar, TreeSitterLanguageConfig, TreeSitterSession};
use std::{
    fmt::Write,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

pub const BUDGET: StepBudget = StepBudget::new(128, 16 * 1024, 4096);
pub const STATIC_HUNKS: usize = 1000;
pub const EDIT_MODULE: usize = 1000;
const EDIT_CHANNEL: usize = 4;
// Five lines of module setup, then ten per channel with the wildcard at offset eight.
pub const EDIT_LINE: usize = EDIT_MODULE * 100 + 5 + EDIT_CHANNEL * 10 + 8;

// Each module has exactly 100 lines. Unique anchors keep repeated match arms
// local. Every twenty modules the two inserted arms balance two deletions.
pub fn rust_source(modules: usize, modified: bool) -> String {
    let mut s = String::with_capacity(modules * 4200);
    for module in 0..modules {
        writeln!(s, "pub mod codec_{module:04} {{").unwrap();
        s.push_str("    pub struct Decoder;\n    impl Decoder {\n        pub fn decode(mut value: u32) -> u32 {\n            // Apply each channel's routing table in order.\n");
        for channel in 0..9 {
            let seed = module * 9 + channel;
            writeln!(
                s,
                "            // Route channel {seed:05} through the decoder."
            )
            .unwrap();
            s.push_str("            value = match value & 7 {\n");
            let edit = (modified && channel == 2).then_some(module % 20);
            if edit == Some(0) {
                s.push_str("                6 => value.reverse_bits(),\n                7 => value.swap_bytes(),\n");
            }
            if edit != Some(5) {
                writeln!(s, "                0 => value.wrapping_add({seed}),").unwrap();
                writeln!(s, "                1 => value ^ 0x{seed:04x},").unwrap();
            }
            let shift = if edit == Some(10) { 3 } else { 1 };
            writeln!(s, "                2 => value >> {shift},").unwrap();
            s.push_str("                3 => value.saturating_sub(4),\n");
            if edit == Some(15) {
                s.push_str("                4 => value.count_ones(),\n                5 => value.trailing_zeros(),\n");
            } else {
                s.push_str("                4 => value.rotate_left(3),\n                5 => value % 97,\n");
            }
            if channel % 3 == 1 {
                s.push_str("                _ => value.wrapping_mul(0x9e37_79b9).rotate_right(7).wrapping_add(value.reverse_bits())");
                // Put a legal break near the right margin on the edited arm.
                // Keep the diff and AI documents byte-for-byte stable.
                if module == EDIT_MODULE && channel == EDIT_CHANNEL {
                    s.push_str(".saturating_sub(value % 97).rotate_left(value & 31).wrapping_add(value.reverse_bits()),\n");
                } else {
                    s.push_str(".saturating_sub(value.count_ones()).rotate_left(value & 31),\n");
                }
            } else {
                s.push_str("                _ => value / 2,\n");
            }
            s.push_str("            };\n");
        }
        s.push_str("            // Clear the reserved high bit before publishing.\n            value & 0x7fff_ffff\n        }\n    }\n}\n");
    }
    s.pop(); // The editor counts a trailing newline as another logical line.
    s
}

pub fn settle(view: &mut EditorView) {
    while view.advance_background_work(StepBudget::UNLIMITED) {}
}

#[derive(Clone, Copy, Default, Debug)]
pub struct SyntaxCounts {
    pub polls: usize,
    pub grants: usize,
    pub timeouts: usize,
    pub publications: usize,
}

#[derive(Default, Debug)]
pub struct SyntaxTelemetry {
    polls: AtomicUsize,
    grants: AtomicUsize,
    timeouts: AtomicUsize,
    publications: AtomicUsize,
}

impl SyntaxTelemetry {
    pub fn snapshot(&self) -> SyntaxCounts {
        SyntaxCounts {
            polls: self.polls.load(Ordering::Relaxed),
            grants: self.grants.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            publications: self.publications.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SyntaxMode {
    Live,
    #[cfg(test)]
    Deterministic,
    #[cfg(test)]
    DelayedTimeout(std::time::Duration),
}

// Wrap the production TreeSitterGrammar so benchmarks observe exact poll/grant/timeout
// counts and tests can opt into deterministic per-grant worker waiting or simulated
// slow-host timeouts without altering the production 1 ms host polling behavior.
#[derive(Debug)]
struct BenchGrammar {
    inner: TreeSitterGrammar,
    reopen_on_scroll: bool,
    mode: SyntaxMode,
    telemetry: Arc<SyntaxTelemetry>,
}

impl SyntaxProvider for BenchGrammar {
    fn id(&self) -> &'static str {
        self.inner.id()
    }
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        self.inner.tokenize_line(line, state, emit)
    }
    fn create_session(&self) -> Option<Box<dyn IncrementalSyntaxSession>> {
        let make = |wait: bool| {
            let mut s = TreeSitterSession::new(self.inner.config().clone());
            s.set_wait_for_grant(wait);
            s
        };
        let initial = self.reopen_on_scroll.then(|| make(false));
        let wait = match self.mode {
            SyntaxMode::Live => false,
            #[cfg(test)]
            SyntaxMode::Deterministic => true,
            #[cfg(test)]
            SyntaxMode::DelayedTimeout(_) => false,
        };
        let active = make(wait);
        Some(Box::new(BenchSession {
            initial,
            active,
            #[cfg(test)]
            mode: self.mode,
            telemetry: self.telemetry.clone(),
        }))
    }
}

#[derive(Debug)]
struct BenchSession {
    initial: Option<TreeSitterSession>,
    active: TreeSitterSession,
    #[cfg(test)]
    mode: SyntaxMode,
    telemetry: Arc<SyntaxTelemetry>,
}
impl IncrementalSyntaxSession for BenchSession {
    fn notify_edit(&mut self, old: &Rope, new: &Rope, changes: &ChangeDesc) {
        self.initial = None;
        self.active.notify_edit(old, new, changes);
    }
    fn step(&mut self, rope: &Rope, budget: StepBudget) -> StepResult<SyntaxPassResult> {
        if let Some(initial) = &mut self.initial {
            let result = initial.step(rope, budget);
            if matches!(result, StepResult::Done(_)) {
                self.initial = None;
            }
            return result;
        }
        #[cfg(test)]
        if let SyntaxMode::DelayedTimeout(delay) = self.mode
            && budget != StepBudget::UNLIMITED
        {
            std::thread::sleep(delay);
            self.telemetry.polls.fetch_add(1, Ordering::Relaxed);
            self.telemetry.grants.fetch_add(1, Ordering::Relaxed);
            self.telemetry.timeouts.fetch_add(1, Ordering::Relaxed);
            return StepResult::Yielded {
                processed_lines: 0,
                total_lines: rope.line_count(),
                scanned_bytes: 0,
            };
        }
        let result = self.active.step(rope, budget);
        self.telemetry.polls.fetch_add(1, Ordering::Relaxed);
        if self.active.last_step_granted() {
            self.telemetry.grants.fetch_add(1, Ordering::Relaxed);
        }
        if self.active.last_step_timed_out() {
            self.telemetry.timeouts.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(result, StepResult::Done(_)) {
            self.telemetry.publications.fetch_add(1, Ordering::Relaxed);
        }
        result
    }
    fn selection_expansion(
        &self,
        rope: &Rope,
        range: std::ops::Range<usize>,
    ) -> SelectionExpansion {
        self.initial
            .as_ref()
            .unwrap_or(&self.active)
            .selection_expansion(rope, range)
    }
    fn matching_bracket(&self, rope: &Rope, byte: usize, radius: usize) -> Option<usize> {
        self.initial
            .as_ref()
            .unwrap_or(&self.active)
            .matching_bracket(rope, byte, radius)
    }
}

pub fn syntax_view(
    typing: bool,
    mode: SyntaxMode,
) -> (EditorView, StickyScrollHandle, Arc<SyntaxTelemetry>) {
    let grammar = TreeSitterLanguageConfig::new(
        "rust",
        "Rust",
        tree_sitter_rust::LANGUAGE.into(),
        tree_sitter_rust::HIGHLIGHTS_QUERY,
    )
    .unwrap()
    .with_scopes_query(
        "(mod_item) @scope.module (impl_item) @scope.type (function_item) @scope.function",
    )
    .unwrap();
    let config = EditorViewConfig::default().with(|c| {
        c.word_wrap = true;
        c.show_minimap = true;
    });
    let telemetry = Arc::new(SyntaxTelemetry::default());
    let rust = TreeSitterGrammar::new(grammar);
    let provider: Box<dyn SyntaxProvider> = Box::new(BenchGrammar {
        inner: rust,
        reopen_on_scroll: !typing,
        mode,
        telemetry: telemetry.clone(),
    });
    let mut view = EditorView::with_grammar(
        &rust_source(2000, false),
        provider,
        config,
        Default::default(),
    );
    let layer = StickyScrollLayer::default();
    let sticky = layer.handle();
    view.add_layer(layer);
    settle(&mut view);
    if !typing {
        view.schedule_background_work();
        return (view, sticky, telemetry);
    }
    let range = view.rope().line_content_range(EDIT_LINE).unwrap();
    let arm = view.rope().line_text(EDIT_LINE).unwrap();
    let at = arm.find(" % 97").expect("long match arm");
    view.set_selection(SelectionSet::caret(range.start + at));
    (view, sticky, telemetry)
}

const SUFFIX: &str = ".max(17)";
// Alternate typing and erasing a method call just before the wrap point.
// Each eight-key burst is followed by eight frames without input, advancing one
// normal cooperative StepBudget per frame just like a 120 Hz host.
const BURST: usize = SUFFIX.len() * 2;
pub const CATCHUP_STEPS: usize = 1;

pub fn catching_up(frame: usize) -> bool {
    frame % BURST >= SUFFIX.len()
}

pub fn type_rust(view: &mut EditorView, frame: usize) {
    let i = frame % BURST;
    let time = frame as u64 * 1000 / 120;
    if i < SUFFIX.len() {
        let changed = if (frame / BURST).is_multiple_of(2) {
            view.insert_text(&SUFFIX[i..i + 1], BeforeInputKind::InsertText, time)
        } else {
            view.backspace(time)
        };
        assert!(changed.unwrap());
    }
}

#[derive(Clone, Copy, Default)]
pub struct StreamCounts {
    pub begins: usize,
    pub chunks: usize,
    pub finishes: usize,
    pub reconciles: usize,
    pub rebases: usize,
}

pub struct Ai {
    pub counts: StreamCounts,
    store: SharedEditorStore,
    pub session: AiEditSession,
    pub ghost: GhostDiffSession,
}

fn begin(view: &EditorView, hunk_id: AiHunkId, line: usize) -> AiStreamPacket {
    BeginHunk {
        hunk_id,
        seq: StreamSeq(0),
        range: view.rope().line_content_range(line).unwrap(),
        expected_base: view.rope().line_text(line).unwrap().into_owned(),
        base_revision: view.revision(),
    }
}

// Eight token packets between Begin and Finish. Keep the preview in view
// while traversing the document, including the space added by prior hunks.
const TOKENS: [&str; 8] = [
    "                1",
    " => ",
    "{\n",
    "                    value",
    ".rotate_left(",
    "5)",
    "\n                }",
    ",",
];
pub const PERIOD: usize = TOKENS.len() + 2;
pub const LIVE_LINES: usize = 68 * 9;
fn live_line(frame: usize) -> usize {
    // Loop within the live region on long captures, clear of the static suggestions.
    let index = frame / PERIOD % LIVE_LINES;
    108 + index / 9 * 100 + index % 9 * 10
}

impl Ai {
    pub fn new(resident: bool) -> (EditorView, Self) {
        let store = SharedEditorStore::default();
        let doc = store
            .borrow_mut()
            .open_document(&rust_source(200, false), SettlementMode::Standalone);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut view = EditorView::from_store(store.clone(), key).unwrap();
        view.set_grammar(Box::new(RustGrammar));
        settle(&mut view);
        let session = Self::seed(&store, &view, AiSessionId(1));
        let ghost = GhostDiffSession::attach(&mut view);
        let mut ai = Self {
            counts: StreamCounts::default(),
            store,
            session,
            ghost,
        };
        // Replay completed suggestions in the same viewport used for streaming.
        // All 1,000 static hunks stay offscreen in both scenarios.
        if resident {
            for frame in 0..3 * PERIOD {
                ai.stream(&mut view, frame);
            }
        }
        (view, ai)
    }

    fn seed(store: &SharedEditorStore, view: &EditorView, id: AiSessionId) -> AiEditSession {
        let limits = AiSessionLimits::default();
        assert!(STATIC_HUNKS + LIVE_LINES <= limits.max_hunks);
        let mut session =
            AiEditSession::new(id, &store.borrow(), view.document_key(), limits).unwrap();
        for i in 0..STATIC_HUNKS {
            let hunk_id = AiHunkId(i as u64);
            let line = 7008 + i / 8 * 100 + i % 8 * 10;
            for packet in [
                begin(view, hunk_id, line),
                DeltaChunk {
                    hunk_id,
                    seq: StreamSeq(1),
                    chunk: format!(
                        "                1 => {{\n                    value.rotate_right({})\n                }},",
                        i % 31 + 1
                    ),
                },
                FinishHunk {
                    hunk_id,
                    seq: StreamSeq(2),
                },
            ] {
                session.apply_packet(&store.borrow(), packet).unwrap();
            }
        }
        session
    }

    pub fn input(view: &mut EditorView, frame: usize) {
        let line = live_line(frame);
        let top = view.viewport().extents().line_offset(line);
        let target = top - 440. + 30. * (frame % PERIOD) as f64;
        view.scroll_at([320., 360.], [0., (target - view.scroll_offset().1) as f32]);
        if frame % (2 * PERIOD) == 4 {
            let end = view.rope().line_content_range(line - 3).unwrap().end;
            view.set_selection(SelectionSet::caret(end));
            assert!(
                view.insert_text("!", BeforeInputKind::InsertText, frame as u64 * 1000 / 60)
                    .unwrap()
            );
        }
    }

    pub fn stream(&mut self, view: &mut EditorView, frame: usize) {
        // Retire completed proposals before reusing their anchors. The next
        // ghost sync replaces the old session's owner bands atomically.
        if frame != 0 && frame.is_multiple_of(PERIOD * LIVE_LINES) {
            let next = AiSessionId(self.session.id().0 + 1);
            self.session = Self::seed(&self.store, view, next);
        }
        let store = self.store.borrow();
        let generation = self.session.generation();
        self.session.reconcile(&store);
        self.counts.rebases += usize::from(self.session.generation() != generation);
        self.counts.reconciles += 1;
        let hunk_id = AiHunkId((STATIC_HUNKS + frame / PERIOD) as u64);
        let phase = frame % PERIOD;
        let seq = StreamSeq(phase as u64);
        let packet = match phase {
            0 => begin(view, hunk_id, live_line(frame)),
            i if i == PERIOD - 1 => FinishHunk { hunk_id, seq },
            i => DeltaChunk {
                hunk_id,
                seq,
                chunk: TOKENS[i - 1].into(),
            },
        };
        let counter = match &packet {
            BeginHunk { .. } => &mut self.counts.begins,
            DeltaChunk { .. } => &mut self.counts.chunks,
            FinishHunk { .. } => &mut self.counts.finishes,
            _ => unreachable!(),
        };
        assert_eq!(
            self.session.apply_packet(&store, packet).unwrap(),
            PacketOutcome::Applied
        );
        *counter += 1;
        view.advance_background_work(BUDGET);
    }
}
