#![forbid(unsafe_code)]
use std::{borrow::Cow, fmt::Display, ops::Range};

use crate::frame::{PresentableFrame, Size, next_frame_source_id};
use fret_core::paint::PaintBoundsCache;
use fret_core::text::{
    Affinity, BeforeInputKind, PreeditClause, PreeditClauseStyle, SemanticTextRun, ShapedParagraph,
    ShapedVisualLineMetrics, TextA11ySource, TextDecorationStyle, TextInputError,
    TextInputProjection, TextInputRequest, TextInputStamp, TextInputTarget, TextLayoutCache,
    Utf16Range,
};
use fret_editor::{
    ActivePreedit, ChangeSet, CommandId, Decoration, DiagnosticSeverity, EditorModifiers,
    EditorTheme, EditorView, EditorViewConfig, FretGrammar, HighlightSpan, HighlightTokenKind,
    MapAssoc, OverviewMarker, PreparedViewportSnapshot, RangeSetBuilder, SelectionRange,
    SelectionSet, SyntaxProvider, TextEdit, TransformKind, TransformMap, VisualAffinity,
    next_grapheme_boundary_rope, palette_color, prev_grapheme_boundary_rope,
};
use fret_render::{Color, DamageRegion, DrawCmd, DrawList, FontScope, Rect};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use web_sys::Performance;

pub(crate) const MAX_SOURCE_BYTES: usize = 256 * 1024;
const MAX_PREEDIT_CLAUSES: usize = 64;
const CHAR_BOUNDS_CHUNK: usize = 128;
const SIZE_LIMIT: &str = "Source exceeds the 256 KiB editor limit.";

#[derive(Debug)]
pub struct EditorError(String);

impl Display for EditorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(target_arch = "wasm32")]
impl From<EditorError> for JsValue {
    fn from(error: EditorError) -> Self {
        JsError::new(&error.0).into()
    }
}

fn editor_error(message: impl Display) -> EditorError {
    EditorError(message.to_string())
}

fn editor_size(width: f32, height: f32, dpr: f32) -> Result<Size, EditorError> {
    if ![width, height, dpr].into_iter().all(f32::is_finite)
        || !(1.0..=16_384.0).contains(&width)
        || !(1.0..=16_384.0).contains(&height)
        || dpr <= 0.0
    {
        return Err(editor_error("Invalid editor viewport size."));
    }
    Ok(Size::with_max_edge(width, height, dpr, 4096))
}

// Only retain geometry from an actual paint. Input and IME queries can prepare
// intermediate snapshots that have never reached either presenter.
#[derive(Clone, Copy)]
struct PaintedView {
    scroll: (f64, f64),
    limits: (f64, f64),
    ink: DamageRegion,
}

#[derive(Debug)]
struct PlaygroundGrammar;

impl SyntaxProvider for PlaygroundGrammar {
    fn id(&self) -> &'static str {
        FretGrammar.id()
    }

    fn name(&self) -> &'static str {
        FretGrammar.name()
    }

    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        use HighlightTokenKind::{Identifier, Keyword, Operator, TokenRef, Type};

        let mut prefix: Option<HighlightSpan> = None;
        let state = FretGrammar.tokenize_line(line, state, &mut |span| {
            if let Some(ampersand) = prefix.take() {
                if ampersand.end == span.start && matches!(span.kind, Identifier | Keyword | Type) {
                    emit(HighlightSpan::new(ampersand.start, span.end, TokenRef));
                    return;
                }
                emit(ampersand);
            }
            if span.kind == Operator
                && &line[span.range()] == "&"
                && !line[..span.start].ends_with('&')
            {
                prefix = Some(span);
            } else {
                emit(span);
            }
        });
        if let Some(ampersand) = prefix {
            emit(ampersand);
        }
        state
    }
}

// Semantic runs are in logical byte order, with advances measured from
// their leading edge. A single grapheme can span several shaped clusters.
fn shaped_clusters<'a>(
    runs: &'a [SemanticTextRun],
    lines: &'a [ShapedVisualLineMetrics],
) -> impl Iterator<Item = (Range<usize>, Rect)> + 'a {
    runs.iter().flat_map(move |run| {
        let mut start = run.bytes().start;
        let y = &lines[run.line()].y_range;
        run.lengths().iter().enumerate().map(move |(i, &len)| {
            let end = start + usize::from(len);
            let width = run.widths()[i];
            let offset = run.positions()[i];
            let x = if run.direction() == fret_core::text::TextDirection::Rtl {
                run.bounds().x + run.bounds().width - offset - width
            } else {
                run.bounds().x + offset
            };
            let range = start..end;
            start = end;
            (range, Rect::new(x, y.start, width, y.end - y.start))
        })
    })
}

// Full committed and displayed coordinates outlive the bounded OS excerpt.
// Paragraph coordinates survive scrolling. Only the clipped projection changes.
#[derive(Default)]
struct ActiveMarkMeta {
    stamp: TextInputStamp,
    doc: Range<usize>,
    len: usize,
    text: String,
    selection: [usize; 2],
    clauses: Vec<PreeditClause>,
    layout: Option<u64>,
    long_suffix_line: bool,
    ordered_row: bool,
    shape: Option<MarkShapeKey>,
    local: Vec<(Range<usize>, Rect)>,
    visible: Vec<(Range<usize>, Rect)>,
}

#[derive(Clone, Copy, PartialEq)]
struct MarkShapeKey {
    ticket: u32,
    revision: u64,
    fonts: FontScope,
    wrap_width: Option<f32>,
    scale: f32,
    dark: bool,
    tab_width: usize,
}

impl ActiveMarkMeta {
    fn refresh(&mut self, frame: &PreparedViewportSnapshot, key: MarkShapeKey) {
        if self.layout == Some(frame.layout_generation()) && self.shape == Some(key) {
            return;
        }
        self.layout = Some(frame.layout_generation());
        self.visible.clear();
        if self.text.is_empty() {
            return;
        }
        let code = frame.regions().code_rect;
        for (_, map, paragraph, origin) in frame.display_map().paragraphs() {
            let Some(run) = map
                .runs()
                .iter()
                .find(|r| r.kind() == TransformKind::Preedit)
            else {
                continue;
            };
            if self.shape != Some(key) {
                self.cache_clusters(map, paragraph, run.display());
                self.shape = Some(key);
            }
            // The paragraph origin includes both scroll axes. Always translate
            // from the original ink so successive clips cannot lose pixels.
            let first = if self.ordered_row {
                self.local
                    .partition_point(|(_, r)| r.x + r.width + origin[0] <= code.x)
            } else {
                self.local
                    .partition_point(|(_, r)| r.y + r.height + origin[1] <= code.y)
            };
            for (units, rect) in &self.local[first..] {
                if rect.y + origin[1] >= code.y + code.height
                    || (self.ordered_row && rect.x + origin[0] >= code.x + code.width)
                {
                    break;
                }
                if let Some(r) = rect.translated(origin).intersection(code) {
                    self.visible.push((units.clone(), r));
                }
            }
            break;
        }
    }

    fn cache_clusters(
        &mut self,
        map: &TransformMap,
        paragraph: &ShapedParagraph,
        display: Range<usize>,
    ) {
        self.local.clear();
        let lines = paragraph.visual_lines();
        let mut units = self.doc.start;
        // For long rows use the same shaped advances and pen precision as paint.
        let mut runs = Vec::new();
        let mut long_lines = lines
            .iter()
            .filter(|line| line.bytes.len() > 512)
            .peekable();
        self.long_suffix_line = false;
        if long_lines.peek().is_some() {
            self.long_suffix_line = long_lines.any(|line| line.bytes.contains(&display.end));
            paragraph.collect_semantic_runs([0.; 2], &mut runs);
        }
        let mut spans = shaped_clusters(&runs, lines).peekable();
        for (raw, bytes) in map.preedit_clusters() {
            if raw.start != 0 && units == self.doc.start {
                units += self.text[..raw.start].encode_utf16().count();
            }
            let cluster = &self.text[raw];
            let end = units + cluster.encode_utf16().count();
            let range = units..end;
            units = end;
            let ink = if cluster == "\n" {
                paragraph.caret_rect(bytes.start, Affinity::Downstream)
            } else if runs.is_empty() {
                paragraph.selection_bounds(bytes)
            } else {
                let mut ink: Option<Rect> = None;
                while spans.next_if(|(r, _)| r.end <= bytes.start).is_some() {}
                while let Some((r, rect)) = spans.peek() {
                    if r.start >= bytes.end {
                        break;
                    }
                    ink = Some(
                        ink.and_then(|old| old.bounding_union(*rect))
                            .unwrap_or(*rect),
                    );
                    if r.end > bytes.end {
                        break;
                    }
                    spans.next();
                }
                ink
            };
            if let Some(r) = ink {
                self.local.push((range, r));
            }
        }
        // Binary-search long horizontal runs only when logical and visual
        // order agree. Mixed-direction rows still need per-cluster clipping.
        self.ordered_row = lines.len() == 1
            && self.local.windows(2).all(|pair| {
                let (a, b) = (pair[0].1, pair[1].1);
                a.x <= b.x && a.x + a.width <= b.x + b.width
            });
        // Even a scroll from a sparse row to a dense one must not grow storage.
        self.visible.reserve(self.local.len());
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct PlaygroundEditor {
    source_id: u64,
    surface: EditorView,
    // A DOM event can only advance the publication that issued its ticket.
    ticket: u32,
    composition: Option<ActiveMarkMeta>,
    character_buffer: [f32; CHAR_BOUNDS_CHUNK * 4],
    bounds: Rect,
    size: Size,
    text: TextLayoutCache,
    list: DrawList,
    painted: u64,
    previous: Option<PaintedView>,
    ink_bounds: PaintBoundsCache,
    damage: DamageRegion,
    diagnostics: Vec<Range<usize>>,
    revision: u64,
    last_frame_ns: u64,
    dirty: bool,
    dark: bool,
    #[cfg(target_arch = "wasm32")]
    performance: Option<Performance>,
    #[cfg(target_arch = "wasm32")]
    caret_buffer: js_sys::Float32Array,
    #[cfg(target_arch = "wasm32")]
    selection_buffer: js_sys::Float32Array,
    #[cfg(target_arch = "wasm32")]
    char_bounds_buffer: js_sys::Float32Array,
    #[cfg(target_arch = "wasm32")]
    char_bounds_views: [Option<js_sys::Float32Array>; CHAR_BOUNDS_CHUNK + 1],
    #[cfg(target_arch = "wasm32")]
    scroll_buffer: js_sys::Float64Array,
    #[cfg(target_arch = "wasm32")]
    cursor_buffer: js_sys::Uint32Array,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl PlaygroundEditor {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(width: f32, height: f32, dpr: f32, dark: bool) -> Result<Self, EditorError> {
        let size = editor_size(width, height, dpr)?;
        let config = EditorViewConfig::default().with(|config| {
            config.font_family = "JetBrains Mono, monospace".into();
            config.font_size = 13.0;
            config.scale_factor = size.scale;
            config.show_fold_column = false;
            config.show_minimap = false;
            config.caret_width = 2.0;
            config.caret_blink_interval_ms = 0;
            config.max_paste_expanded_bytes = MAX_SOURCE_BYTES;
        });
        let mut editor = Self {
            source_id: next_frame_source_id(),
            ticket: 0,
            composition: None,
            character_buffer: [0.; CHAR_BOUNDS_CHUNK * 4],
            surface: EditorView::with_grammar(
                "",
                Box::new(PlaygroundGrammar),
                config,
                editor_theme(dark),
            ),
            bounds: Rect::default(),
            size,
            text: TextLayoutCache::new(),
            list: DrawList::new(),
            painted: 0,
            previous: None,
            ink_bounds: PaintBoundsCache::default(),
            damage: DamageRegion::FULL,
            diagnostics: Vec::new(),
            revision: 0,
            last_frame_ns: 0,
            dirty: true,
            dark,
            #[cfg(target_arch = "wasm32")]
            performance: web_sys::window().and_then(|window| window.performance()),
            #[cfg(target_arch = "wasm32")]
            caret_buffer: js_sys::Float32Array::new_with_length(3),
            #[cfg(target_arch = "wasm32")]
            selection_buffer: js_sys::Float32Array::new_with_length(4),
            #[cfg(target_arch = "wasm32")]
            char_bounds_buffer: js_sys::Float32Array::new_with_length(
                (CHAR_BOUNDS_CHUNK * 4) as u32,
            ),
            #[cfg(target_arch = "wasm32")]
            char_bounds_views: std::array::from_fn(|_| None),
            #[cfg(target_arch = "wasm32")]
            scroll_buffer: js_sys::Float64Array::new_with_length(4),
            #[cfg(target_arch = "wasm32")]
            cursor_buffer: js_sys::Uint32Array::new_with_length(5),
        };
        editor.update_bounds();
        Ok(editor)
    }

    pub fn register_font(&mut self, bytes: &[u8]) -> Result<(), EditorError> {
        if self.text.register_font_bytes(bytes) == 0 {
            return Err(editor_error("Editor font registration failed."));
        }
        self.invalidate();
        Ok(())
    }

    pub fn set_source(&mut self, text: &str) -> Result<(), EditorError> {
        let text = normalized_source(text)?;
        let mut surface = EditorView::with_grammar(
            &text,
            Box::new(PlaygroundGrammar),
            self.surface.config().clone(),
            *self.surface.theme(),
        );
        surface.set_bounds(self.bounds);
        surface.set_focused(self.surface.is_focused(), self.now_ns());
        self.composition = None;
        self.surface = surface;
        self.diagnostics.clear();
        self.revision = self.revision.saturating_add(1);
        self.invalidate();
        Ok(())
    }

    pub fn source(&self) -> String {
        if self.surface.a11y_meta().is_protected() {
            return String::new();
        }
        self.surface.rope().to_string()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set_theme(&mut self, dark: bool) {
        if dark != self.dark {
            self.dark = dark;
            self.surface.set_theme(editor_theme(dark));
            self.refresh_diagnostics();
        }
    }

    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) -> Result<(), EditorError> {
        let size = editor_size(width, height, dpr)?;
        if size != self.size {
            if size.scale != self.size.scale {
                let config = self.surface.config().clone().with(|config| {
                    config.scale_factor = size.scale;
                });
                self.surface.set_config(config);
            }
            self.size = size;
            self.update_bounds();
        }
        Ok(())
    }

    pub fn set_diagnostics(&mut self, spans: &[u32]) -> Result<(), EditorError> {
        let (pairs, remainder) = spans.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(editor_error("Expected pairs of diagnostic byte offsets."));
        }
        let rope = self.surface.rope();
        let mut ranges = Vec::with_capacity(pairs.len());
        for &[start, end] in pairs {
            let (start, end) = (start as usize, end as usize);
            if start <= end && end <= rope.len_bytes() {
                ranges.push(rope.snap_boundary_floor(start)..rope.snap_boundary_ceil(end));
            }
        }
        if self.diagnostics != ranges {
            self.diagnostics = ranges;
            self.refresh_diagnostics();
        }
        Ok(())
    }

    pub fn jump(
        &mut self,
        start: Option<usize>,
        end: Option<usize>,
        line: usize,
    ) -> Result<(), EditorError> {
        let rope = self.surface.rope();
        let Some(start) = start.filter(|start| *start <= rope.len_bytes()) else {
            let pos = rope
                .line_start_byte(line.saturating_sub(1).min(rope.line_count() - 1))
                .unwrap_or_default();
            return self.select(SelectionRange::caret(pos));
        };
        let end = end.unwrap_or(start).clamp(start, rope.len_bytes());
        let head = if end == start {
            rope.snap_boundary_floor(start)
        } else {
            rope.snap_boundary_ceil(end)
        };
        self.select(SelectionRange::new(rope.snap_boundary_floor(start), head))
    }

    pub fn set_focused(&mut self, focused: bool) {
        if !focused {
            self.cancel_composition();
        }
        if focused != self.surface.is_focused() {
            self.surface.set_focused(focused, self.now_ns());
            if !focused {
                self.surface.pointer_up();
            }
            self.dirty = true;
        }
    }

    pub fn pointer_down(
        &mut self,
        x: f32,
        y: f32,
        clicks: u8,
        shift: bool,
        primary: bool,
        alt: bool,
    ) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let now = self.now_ns();
        let outcome = self.surface.pointer_down(
            [x, y],
            clicks,
            EditorModifiers::new(shift, primary, alt),
            now,
            &mut self.text,
        );
        self.dirty |= outcome.needs_repaint;
        outcome.handled
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let outcome = self.surface.pointer_move([x, y], &mut self.text);
        self.dirty |= outcome.needs_repaint;
        outcome.handled
    }

    pub fn sync_drag_selection(&mut self) {
        self.dirty |= self.surface.sync_drag_selection(&mut self.text);
    }

    pub fn pointer_up(&mut self) {
        self.sync_drag_selection();
        self.surface.pointer_up();
    }

    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = scroll_state)]
    pub fn js_scroll_state(&mut self) -> js_sys::Float64Array {
        let state = self.scroll_state();
        self.scroll_buffer.copy_from(&state);
        self.scroll_buffer.clone()
    }

    pub fn can_scroll(&mut self, dx: f64, dy: f64) -> bool {
        if !dx.is_finite() || !dy.is_finite() {
            return false;
        }
        let [x, y, mx, my] = self.scroll_state();
        (x + dx).clamp(0., mx) != x || (y + dy).clamp(0., my) != y
    }

    pub fn wheel(&mut self, dx: f64, dy: f64) -> bool {
        if !self.can_scroll(dx, dy) {
            return false;
        }
        self.surface.scroll_by(dx, dy);
        self.dirty = true;
        true
    }

    pub fn key_down(
        &mut self,
        key: &str,
        primary: bool,
        shift: bool,
        alt: bool,
    ) -> Result<bool, EditorError> {
        let before = self.surface.revision();
        let now = self.now_ns() / 1_000_000;
        let result = match key {
            "a" | "A" if primary && !alt && !shift => {
                self.select(SelectionRange::new(0, self.surface.rope().len_bytes()))?;
                return Ok(true);
            }
            "z" | "Z" if primary && !alt => {
                if shift {
                    self.surface.redo()
                } else {
                    self.surface.undo()
                }
            }
            "y" | "Y" if primary && !alt && !shift => self.surface.redo(),
            "Backspace" if !primary && !alt => self.surface.backspace(now),
            "Delete" if !primary && !alt => self.surface.delete_forward(now),
            "Enter" if !primary && !alt => {
                self.insert_text("\n")?;
                return Ok(true);
            }
            "ArrowLeft" | "ArrowRight" if !primary && !alt => {
                self.surface.move_horizontal(key == "ArrowRight", shift);
                Ok(false)
            }
            "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" if !primary && !alt => {
                let lines = if key.starts_with("Page") {
                    let height = self.surface.layout_regions().code_rect.height;
                    let line_height = self.surface.viewport().extents().default_line_height();
                    (height / line_height).floor().max(1.0) as isize
                } else {
                    1
                };
                let delta = if key.ends_with("Up") { -lines } else { lines };
                self.surface.move_vertical(delta, shift, &mut self.text);
                Ok(false)
            }
            "Home" | "End" if !alt => {
                let rope = self.surface.rope();
                let selection = self.surface.selection();
                let ranges = selection.iter().map(|range| {
                    let bounds = if primary {
                        0..rope.len_bytes()
                    } else {
                        rope.line_content_range(rope.byte_to_line(range.head))
                            .unwrap_or_default()
                    };
                    let head = if key == "Home" {
                        bounds.start
                    } else {
                        bounds.end
                    };
                    SelectionRange::new(if shift { range.anchor } else { head }, head)
                });
                self.select_ranges(SelectionSet::from_ranges(
                    ranges,
                    selection.primary_index(),
                    rope,
                ))?;
                return Ok(true);
            }
            "Escape" if self.surface.selection().len() > 1 => {
                self.surface.collapse_to_primary();
                Ok(false)
            }
            _ => return Ok(false),
        };
        result.map_err(editor_error)?;
        if !self.finish_edit(before) {
            self.reveal_caret();
        }
        Ok(true)
    }

    pub fn insert_text(&mut self, text: &str) -> Result<bool, EditorError> {
        self.insert(text, BeforeInputKind::InsertText)
    }

    pub fn paste_text(&mut self, text: &str) -> Result<bool, EditorError> {
        self.insert(text, BeforeInputKind::InsertPaste)
    }

    pub fn cut(&mut self) -> Result<bool, EditorError> {
        self.insert("", BeforeInputKind::DeleteByCut)
    }

    /// A browser composition starts with an empty, live mark. Zero means no active session.
    pub fn composition_start(&mut self) -> Result<u32, EditorError> {
        if !self.surface.is_focused() {
            return Ok(0);
        }
        self.cancel_composition();
        self.set_composition("", None, &[], None)?;
        Ok(self.ticket)
    }

    pub fn composition_update(&mut self, ticket: u32, text: &str) -> Result<u32, EditorError> {
        if !self.accepts(ticket) {
            return Ok(0);
        }
        self.set_composition(text, None, &[], None)?;
        Ok(self.ticket)
    }

    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = composition_update_formatted, variadic)]
    pub fn js_composition_update_formatted(
        &mut self,
        ticket: u32,
        text: &str,
        start: usize,
        end: usize,
        clauses: &[u32],
        replace_range: &[u32],
    ) -> Result<u32, EditorError> {
        let range = match replace_range {
            &[a, b] => Some([a as usize, b as usize]),
            [] => None,
            _ => return Err(editor_error(TextInputError::InvalidBoundary)),
        };
        self.composition_update_formatted(ticket, text, start, end, clauses, range)
    }

    pub fn composition_end(&mut self, ticket: u32, text: &str) -> Result<bool, EditorError> {
        if !self.accepts(ticket) {
            return Ok(false);
        }
        self.commit_composition(text)
    }

    /// True means the input type was recognized, including edits at a document boundary.
    pub fn before_input(
        &mut self,
        kind: &str,
        data: &str,
        ticket: u32,
    ) -> Result<bool, EditorError> {
        if !self.surface.is_focused() {
            return Ok(false);
        }
        if kind == "insertCompositionText" {
            return Ok(self.composition_update(ticket, data)? != 0);
        }
        if ticket != 0 || self.composition.is_some() {
            return Ok(false);
        }
        let command = match kind {
            "insertText" => {
                self.insert_text(data)?;
                return Ok(true);
            }
            "insertLineBreak" | "insertParagraph" => {
                self.insert_text("\n")?;
                return Ok(true);
            }
            "insertFromPaste" => {
                self.paste_text(data)?;
                return Ok(true);
            }
            "deleteByCut" => {
                self.cut()?;
                return Ok(true);
            }
            "deleteContentBackward" => CommandId::DeleteBackward,
            "deleteContentForward" => CommandId::DeleteForward,
            "deleteWordBackward" => CommandId::DeleteWordBackward,
            "deleteWordForward" => CommandId::DeleteWordForward,
            "historyUndo" => CommandId::Undo,
            "historyRedo" => CommandId::Redo,
            _ => return Ok(false),
        };
        let before = self.surface.revision();
        self.surface
            .execute_command(command, self.now_ns() / 1_000_000)
            .map_err(editor_error)?;
        self.finish_edit(before);
        Ok(true)
    }
    pub fn composition_ticket(&self) -> u32 {
        if self.composition.is_some() {
            self.ticket
        } else {
            0
        }
    }

    /// Freeze a single window for text, directed selection and candidate geometry.
    pub fn dom_mirror(&mut self) -> DomMirror {
        DomMirror(self.projection(), self.absolute_selection())
    }

    /// Refresh the input host when its excerpt slides, even without an edit.
    pub fn mirror_is_current(&mut self, mirror: &DomMirror) -> bool {
        self.mirror_matches(mirror, true)
    }

    fn mirror_matches(&mut self, mirror: &DomMirror, require_window: bool) -> bool {
        let TextInputProjection::Public(p) = &mirror.0 else {
            return false;
        };
        if !self.surface.is_focused() || self.composition.is_some() {
            return false;
        }
        self.ensure_layout();
        let status = self.surface.input_status();
        let stamp = status.stamp();
        !status.is_protected()
            && !status.is_readonly()
            && self.surface.active_preedit().is_none()
            && same_transaction(stamp, p.stamp())
            && (!require_window || stamp.validate_selection(p.stamp()).is_ok())
            && self.absolute_selection() == mirror.1
    }

    /// Apply a browser edit only to the publication the host was displaying.
    pub fn mirror_input(
        &mut self,
        mirror: &DomMirror,
        kind: &str,
        data: &str,
        start: usize,
        end: usize,
    ) -> Result<bool, EditorError> {
        // The DOM already converted the observed excerpt to absolute UTF-16.
        if !self.mirror_matches(mirror, false) {
            return Ok(false);
        }
        let origin = mirror.origin_utf16();
        let limit = mirror.end_utf16();
        if start > end || start < origin || end > limit {
            return Ok(false);
        }
        let [a, b] = mirror.1.map(|v| v as usize);
        let covered = a.min(b) >= origin && a.max(b) <= limit;
        let [pub_a, pub_b] = mirror.published();
        // Autocorrection names a literal splice even if it coincides with a
        // collapsed placeholder for a much larger selection.
        if kind == "insertReplacementText" {
            let range = self.utf16_range(start, end)?.range();
            if self.surface.rope().slice(range).map_err(editor_error)? == data {
                return Ok(false);
            }
        }
        if start == pub_a.min(pub_b) && end == pub_a.max(pub_b) && kind != "insertReplacementText" {
            if self.before_input(kind, data, 0)? {
                return Ok(true);
            }
            if !covered {
                let text = normalized_source(data)?;
                let caret = a.min(b) + text.encode_utf16().count();
                return self.replace_and_select(a.min(b)..a.max(b), &text, [caret; 2], false);
            }
        }
        if kind != "insertReplacementText"
            && data.is_empty()
            && covered
            && self.adjacent_deletion(start, end)?
        {
            return Ok(true);
        }
        if covered
            && let TextInputProjection::Public(p) = &mirror.0
            && self.surface.input_status().stamp().content == p.stamp().content
        {
            return self.replace_utf16(start, end, data);
        }
        // A scroll can move the current publication away from this validated excerpt.
        let text = normalized_source(data)?;
        let caret = start + text.encode_utf16().count();
        self.replace_and_select(start..end, &text, [caret; 2], covered)
    }

    /// Apply the splice and the directed post-edit selection as one undoable change.
    pub fn edit_context_update(
        &mut self,
        mirror: &DomMirror,
        from_local: usize,
        to_local: usize,
        text: &str,
        sel_start_local: usize,
        sel_end_local: usize,
    ) -> Result<bool, EditorError> {
        if !self.mirror_matches(mirror, false) {
            return Ok(false);
        }
        let origin = mirror.origin_utf16();
        let limit = mirror.end_utf16();
        if from_local > to_local || to_local > limit - origin {
            return Ok(false);
        }
        let from = origin + from_local;
        let to = origin + to_local;
        self.utf16_range(from, to)?;
        let (norm, offsets) = normalize_with_utf16_map(text)?;
        let raw_end = from_local + offsets.len() - 1;
        let caret = from_local + normalized_offset(&offsets, offsets.len() - 1)?;
        let mut post = [sel_start_local, sel_end_local];
        for pos in &mut post {
            if *pos > raw_end + (limit - to) {
                return Ok(false);
            }
            if (from_local..=raw_end).contains(pos) {
                *pos = from_local + normalized_offset(&offsets, *pos - from_local)?;
            } else {
                let old = if *pos < from_local {
                    origin + *pos
                } else {
                    let suffix = *pos - raw_end;
                    *pos = caret + suffix;
                    to + suffix
                };
                self.surface
                    .rope()
                    .utf16_to_byte(old)
                    .map_err(editor_error)?;
            }
        }
        let [a, b] = mirror.1.map(|v| v as usize);
        let covered = a.min(b) >= origin && a.max(b) <= limit;
        let published = mirror.published().map(|pos| pos - origin);
        if from == to && norm.is_empty() {
            if !covered && post == published {
                return Ok(false);
            }
            self.select_utf16(origin + post[0], origin + post[1])?;
            return Ok(true);
        }
        let [p, q] = published;
        let at_selection = from_local == p.min(q) && to_local == p.max(q);
        if post == [caret; 2] {
            if at_selection && !norm.is_empty() && (covered || p == q) {
                return self.insert(&norm, BeforeInputKind::InsertText);
            }
            if at_selection && norm.is_empty() && a != b {
                return self.cut();
            }
            if covered && norm.is_empty() && self.adjacent_deletion(from, to)? {
                return Ok(true);
            }
        }
        if !covered && at_selection {
            let start = a.min(b);
            let end = a.max(b);
            let inserted_end = start + (caret - from_local);
            // The excerpt still includes deleted text on the hidden side of
            // the placeholder. Only retained prefix/suffix units add distance.
            let post = post.map(|pos| {
                if pos < from_local {
                    (origin + pos).min(start)
                } else if pos <= caret {
                    start + (pos - from_local)
                } else {
                    inserted_end + (to + (pos - caret)).saturating_sub(end)
                }
            });
            self.replace_and_select(start..end, &norm, post, false)
        } else {
            self.replace_and_select(from..to, &norm, post.map(|pos| origin + pos), covered)
        }
    }

    /// Reject delayed selectionchange events from an older excerpt.
    pub fn mirror_select(
        &mut self,
        mirror: &DomMirror,
        anchor: usize,
        focus: usize,
    ) -> Result<bool, EditorError> {
        let TextInputProjection::Public(p) = &mirror.0 else {
            return Ok(false);
        };
        if !self.surface.is_focused()
            || self.composition.is_some()
            || self.stamp()?.validate_selection(p.stamp()).is_err()
            || anchor.min(focus) < p.window_origin_utf16()
            || anchor.max(focus) > mirror.end_utf16()
        {
            return Ok(false);
        }
        self.select_utf16(anchor, focus)?;
        Ok(true)
    }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
    pub fn wake_pending(&self) -> bool {
        self.dirty
            || self.surface.background_pending()
            || self.surface.wake_demand(self.now_ns()) != fret_core::WakeDemand::Parked
    }

    pub fn selected_text(&self) -> String {
        if self.surface.a11y_meta().is_protected() {
            return String::new();
        }
        let mut selected = String::new();
        for range in self
            .surface
            .selection()
            .iter()
            .filter(|range| !range.is_collapsed())
        {
            if let Ok(slice) = self.surface.rope().slice(range.range()) {
                if !selected.is_empty() {
                    selected.push('\n');
                }
                selected.push_str(&slice.to_string());
            }
        }
        selected
    }

    #[cfg(target_arch = "wasm32")]
    pub fn cursor_metrics(&self) -> js_sys::Uint32Array {
        self.cursor_buffer.copy_from(&self.metrics());
        self.cursor_buffer.clone()
    }

    pub fn cursor_status(&self) -> String {
        let [line, column, ..] = self.metrics();
        if line == 0 {
            return String::new();
        }
        format!("Ln {line}, Col {column}")
    }

    pub fn selection_utf16(&self) -> Vec<u32> {
        self.absolute_selection().into()
    }

    fn absolute_selection(&self) -> [u32; 2] {
        if self.surface.a11y_meta().is_protected() {
            return [0, 0];
        }
        let range = self.surface.selection().primary();
        [range.anchor, range.head]
            .map(|pos| self.surface.rope().byte_to_utf16(pos).unwrap_or_default() as u32)
    }

    pub fn select_utf16(&mut self, anchor: usize, head: usize) -> Result<(), EditorError> {
        let TextInputProjection::Public(window) = self.projection() else {
            return Err(editor_error(TextInputError::Protected));
        };
        // External programmatic jumps may lie beyond the textarea excerpt.
        let origin = window.window_origin_utf16();
        if anchor.min(head) < origin
            || anchor.max(head) > origin + window.text().encode_utf16().count()
        {
            return self.select(self.utf16_range(anchor, head)?);
        }
        let expected = window.stamp();
        self.surface
            .apply_input(TextInputRequest::SetSelection {
                expected_target: expected.target,
                expected_content: expected.content,
                selection_utf16: [anchor, head],
            })
            .map_err(editor_error)?;
        self.reveal_caret();
        Ok(())
    }

    pub fn replace_utf16(
        &mut self,
        start: usize,
        end: usize,
        text: &str,
    ) -> Result<bool, EditorError> {
        let range = self.utf16_range(start, end)?;
        let text = normalized_source(text)?;
        self.check_replacement(range.to() - range.from(), text.len())?;
        let TextInputProjection::Public(window) = self.projection() else {
            return Err(editor_error(TextInputError::Protected));
        };
        let origin = window.window_origin_utf16();
        // A drag can slide the current publication away from the frozen
        // absolute correction. ReplaceRange accepts only the current window.
        if start <= end
            && self.composition.is_none()
            && !self.surface.input_status().is_readonly()
            && (start < origin || end > origin + window.text().encode_utf16().count())
        {
            let caret = start + text.encode_utf16().count();
            return self.replace_and_select(start..end, &text, [caret; 2], true);
        }
        let expected = window.stamp();
        let before = self.surface.revision();
        self.surface
            .apply_input(TextInputRequest::ReplaceRange {
                selection_after_utf16: None,
                expected_target: expected.target,
                expected_content: expected.content,
                range_utf16: Utf16Range::new(start, end),
                text: text.as_ref().into(),
            })
            .map_err(editor_error)?;
        Ok(self.finish_edit(before))
    }
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = caret_position)]
    pub fn js_caret_position(&mut self) -> js_sys::Float32Array {
        let bounds = self.caret_position();
        self.caret_buffer.copy_from(&bounds);
        self.caret_buffer.clone()
    }

    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = selection_bounds)]
    pub fn js_selection_bounds(&mut self) -> js_sys::Float32Array {
        for (i, value) in self.selection_bounds().into_iter().enumerate() {
            self.selection_buffer.set_index(i as u32, value);
        }
        self.selection_buffer.clone()
    }

    /// The returned view shares storage with the next query. Consume it immediately.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = character_bounds)]
    pub fn js_character_bounds(
        &mut self,
        start_utf16: usize,
        end_utf16: usize,
    ) -> js_sys::Float32Array {
        let len = self.character_bounds(start_utf16, end_utf16).len();
        let buffer = &self.char_bounds_buffer;
        // Bulk slice copies create a temporary WASM typed-array view per
        // chunk. Clear once, then transfer only visible ink in sparse ranges.
        buffer.fill(0., 0, len as u32);
        for (i, &value) in self.character_buffer[..len].iter().enumerate() {
            if value != 0. {
                buffer.set_index(i as u32, value);
            }
        }
        self.char_bounds_views[len / 4]
            .get_or_insert_with(|| buffer.subarray(0, len as u32))
            .clone()
    }

    pub fn prepare(&mut self) -> Result<bool, EditorError> {
        if self.surface.background_pending() {
            self.surface
                .advance_background_work(fret_editor::StepBudget::new(256, 65536, 65536));
            self.invalidate();
        }
        // A continuous wake can come from a stationary drag or pending measurements.
        if !self.wake_pending() {
            return Ok(false);
        }
        let now = self.now_ns();
        let elapsed = now.saturating_sub(self.last_frame_ns) as f32 * 1e-6;
        self.last_frame_ns = now;
        self.surface
            .tick_drag_edge_scroll(elapsed.min(50.), &mut self.text);
        let mut scrolling = self
            .previous
            .filter(|old| old.scroll != self.surface.scroll_offset())
            .map(|_| ScrollInk::new(self.bounds));
        if let Some(ink) = &mut scrolling {
            ink.include(
                &self.list,
                &self.text,
                self.size.scale,
                &mut self.ink_bounds,
            );
        }
        self.list.clear();
        self.surface
            .paint(self.bounds, 1., &mut self.text, &mut self.list);
        self.track_damage(scrolling);
        self.painted += 1;
        self.dirty = self.surface.background_pending();
        Ok(true)
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct DomMirror(TextInputProjection, [u32; 2]);
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl DomMirror {
    pub fn absolute_selection(&self) -> Vec<u32> {
        self.1.into()
    }
    pub fn end_utf16(&self) -> usize {
        match &self.0 {
            TextInputProjection::Public(p) => {
                p.window_origin_utf16() + p.text().encode_utf16().count()
            }
            _ => 0,
        }
    }
    pub fn doc_rev(&self) -> u64 {
        match &self.0 {
            TextInputProjection::Public(p) => p.stamp().content.doc_rev,
            _ => 0,
        }
    }
    pub fn selection_gen(&self) -> u64 {
        match &self.0 {
            TextInputProjection::Public(p) => p.stamp().composition.selection_gen,
            _ => 0,
        }
    }
    pub fn text(&self) -> String {
        match &self.0 {
            TextInputProjection::Public(p) => p.text().to_owned(),
            _ => String::new(),
        }
    }
    pub fn origin_utf16(&self) -> usize {
        match &self.0 {
            TextInputProjection::Public(p) => p.window_origin_utf16(),
            _ => 0,
        }
    }
    pub fn selection(&self) -> Vec<u32> {
        match &self.0 {
            TextInputProjection::Public(p) => p
                .selection_utf16()
                .map(|v| (v - p.window_origin_utf16()) as u32)
                .into(),
            _ => vec![0, 0],
        }
    }
    pub fn caret_rect(&self) -> Vec<f32> {
        let r = match &self.0 {
            TextInputProjection::Public(p) => p.caret_rect(),

            _ => Rect::default(),
        };
        vec![r.x, r.y, r.width, r.height]
    }
}
impl DomMirror {
    fn published(&self) -> [usize; 2] {
        match &self.0 {
            TextInputProjection::Public(p) => p.selection_utf16(),
            _ => [0, 0],
        }
    }
}
// DOM tickets identify a transaction. Geometry and the origin of the bounded
// native window can change while the same selection and mark remain active.
fn same_transaction(a: TextInputStamp, b: TextInputStamp) -> bool {
    a.target == b.target
        && a.content.doc_id == b.content.doc_id
        && a.content.doc_rev == b.content.doc_rev
        && a.composition == b.composition
}

impl PlaygroundEditor {
    fn metrics(&self) -> [u32; 5] {
        if self.surface.a11y_meta().is_protected() {
            return [0; 5];
        }
        let status = self.surface.status_snapshot();
        [
            status.line,
            status.column,
            status.selected_chars,
            self.surface.rope().line_count(),
            status.error_count,
        ]
        .map(|n| n as u32)
    }
    fn projection(&mut self) -> TextInputProjection {
        self.surface.prepare_frame(self.bounds, &mut self.text);
        self.surface.input_projection()
    }
    fn stamp(&mut self) -> Result<TextInputStamp, EditorError> {
        match self.projection() {
            TextInputProjection::Public(p) => Ok(p.stamp()),
            _ => Err(editor_error(TextInputError::Protected)),
        }
    }
    fn current_composition(&mut self) -> Option<TextInputStamp> {
        let expected = self.composition.as_ref()?.stamp;
        self.ensure_layout();
        let status = self.surface.input_status();
        if !status.is_protected() && same_transaction(expected, status.stamp()) {
            return Some(status.stamp());
        }
        // Retire a diverged ticket without canceling a newer mark.
        self.composition = None;
        None
    }
    fn accepts(&mut self, ticket: u32) -> bool {
        ticket == self.ticket && self.surface.is_focused() && self.current_composition().is_some()
    }
    fn cancel_composition(&mut self) {
        if let Some(expected) = self.current_composition() {
            self.composition = None;
            let _ = self
                .surface
                .apply_input(TextInputRequest::CancelComposition { expected });
            self.invalidate();
        }
    }
    /// Each clause contains raw relative UTF-16 endpoints, underline pattern and a thick flag.
    fn composition_update_formatted(
        &mut self,
        ticket: u32,
        text: &str,
        start: usize,
        end: usize,
        clauses: &[u32],
        replace_range: Option<[usize; 2]>,
    ) -> Result<u32, EditorError> {
        if !self.accepts(ticket) {
            return Ok(0);
        }
        self.set_composition(text, Some([start, end]), clauses, replace_range)?;
        Ok(self.ticket)
    }

    fn composition_range(&self) -> Range<usize> {
        self.surface.active_preedit().map_or_else(
            || self.surface.selection().primary().range(),
            ActivePreedit::replace_range,
        )
    }

    fn set_composition(
        &mut self,
        raw: &str,
        selection: Option<[usize; 2]>,
        flat: &[u32],
        replace: Option<[usize; 2]>,
    ) -> Result<(), EditorError> {
        let invalid = || editor_error(TextInputError::InvalidBoundary);
        let (segments, rest) = flat.as_chunks::<4>();
        if !rest.is_empty() || segments.len() > MAX_PREEDIT_CLAUSES {
            return Err(invalid());
        }
        let current = self.composition_range();
        let replacement = match replace {
            Some([a, b]) if a <= b => self.utf16_range(a, b)?.range(),
            Some(_) => return Err(invalid()),
            None => current.clone(),
        };
        let rope = self.surface.rope();
        if replace.is_some()
            && [replacement.start, replacement.end]
                .into_iter()
                .any(|byte| rope.snap_grapheme_floor(byte) != byte)
        {
            return Err(invalid());
        }
        let (text, offsets) = normalize_with_utf16_map(raw)?;
        self.check_replacement(replacement.len(), text.len())?;
        let remap = |pos| normalized_offset(&offsets, pos);
        let [start, end] = selection.unwrap_or([offsets.len() - 1; 2]).map(remap);
        let relative_selection_utf16 = [start?, end?];
        let mut clauses = Vec::with_capacity(segments.len());
        for &[from, to, pattern, thick] in segments {
            if from >= to || thick > 1 {
                return Err(invalid());
            }
            let underline = match pattern {
                0 => TextDecorationStyle::Solid,
                1 => TextDecorationStyle::Dotted,
                2 => TextDecorationStyle::Dashed,
                3 => TextDecorationStyle::Wavy,
                _ => return Err(invalid()),
            };
            let style = if thick == 1 {
                PreeditClauseStyle::TargetSelected
            } else {
                PreeditClauseStyle::Raw
            };
            clauses.push(PreeditClause::new(
                Utf16Range::new(remap(from as usize)?, remap(to as usize)?),
                style,
                underline,
            ));
        }
        let doc_start = rope
            .byte_to_utf16(replacement.start)
            .map_err(editor_error)?;
        let doc_end = rope.byte_to_utf16(replacement.end).map_err(editor_error)?;
        let mark = ActiveMarkMeta {
            doc: doc_start..doc_end,
            len: remap(offsets.len() - 1)?,
            text,
            selection: relative_selection_utf16,
            clauses,
            ..Default::default()
        };
        // The target interprets explicit ranges in the *displayed* window.
        // Rebind a changed splice in committed coordinates (also across an
        // empty mark), retaining the original selection for cancel and undo.
        let reanchor = replacement != current;
        if self.surface.input_status().is_protected() {
            return Err(editor_error(TextInputError::Protected));
        }
        if reanchor {
            self.anchor_mark(replacement)?;
        }
        if let Err(error) = self.publish_mark(&mark) {
            if reanchor {
                self.anchor_mark(current)?;
                if let Some(previous) = self.composition.take() {
                    self.publish_mark(&previous)?;
                    self.composition = Some(ActiveMarkMeta {
                        stamp: self.surface.input_status().stamp(),
                        ..previous
                    });
                }
            }
            return Err(error);
        }
        let previous = self.composition.take().unwrap_or_default();
        self.composition = Some(ActiveMarkMeta {
            stamp: self.surface.input_status().stamp(),
            local: previous.local,
            visible: previous.visible,
            ..mark
        });
        self.ticket = self.ticket.wrapping_add(1).max(1);
        self.refresh_mark_geometry();
        Ok(())
    }

    fn anchor_mark(&mut self, bytes: Range<usize>) -> Result<(), EditorError> {
        self.surface
            .ime_begin_or_update(
                ActivePreedit::new(bytes.start, "", 0..0).with_replace_range(bytes),
            )
            .map_err(editor_error)?;
        self.ensure_layout();
        Ok(())
    }

    fn publish_mark(&mut self, mark: &ActiveMarkMeta) -> Result<(), EditorError> {
        self.ensure_layout();
        let expected = self.surface.input_status().stamp();
        self.surface
            .apply_input(TextInputRequest::SetMarkedText {
                expected_target: expected.target,
                expected_content: expected.content,
                expected_composition: expected.composition,
                replace_range_utf16: None,
                text: mark.text.as_str().into(),
                relative_selection_utf16: mark.selection,
                clauses: mark.clauses.clone(),
            })
            .map_err(editor_error)?;
        self.reveal_caret();
        self.invalidate();
        self.ensure_layout();
        Ok(())
    }
    fn commit_composition(&mut self, text: &str) -> Result<bool, EditorError> {
        if text.is_empty() {
            self.cancel_composition();
            return Ok(false);
        }
        let text = normalized_source(text)
            .and_then(|text| {
                self.check_replacement(self.composition_range().len(), text.len())?;
                Ok(text)
            })
            .inspect_err(|_| self.cancel_composition())?;
        let expected = self
            .current_composition()
            .ok_or_else(|| editor_error(TextInputError::StaleComposition))?;
        let before = self.surface.revision();
        self.surface
            .apply_input(TextInputRequest::CommitComposition {
                expected,
                text: text.as_ref().into(),
            })
            .map_err(editor_error)
            .inspect_err(|_| self.cancel_composition())?;
        self.composition = None;
        Ok(self.finish_edit(before))
    }
    fn now_ns(&self) -> u64 {
        #[cfg(target_arch = "wasm32")]
        if let Some(clock) = &self.performance {
            return (clock.now() * 1_000_000.0) as u64;
        }
        0
    }

    fn update_bounds(&mut self) {
        let [width, height] = self.size.viewport().size();
        self.bounds = Rect::new(0., 0., width, height);
        self.surface.set_bounds(self.bounds);
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.previous = None;
        self.dirty = true;
    }

    pub(crate) fn frame_for_present(&self) -> PresentableFrame<'_> {
        PresentableFrame {
            source: self.source_id,
            size: self.size,
            painted: self.painted,
            list: &self.list,
            text: &self.text,
            damage: self.damage,
        }
    }

    fn ensure_layout(&mut self) {
        if self.surface.needs_layout()
            || self.surface.snapshot().font_scope() != self.text.font_scope()
        {
            self.surface.prepare_frame(self.bounds, &mut self.text);
        }
    }

    pub fn scroll_state(&mut self) -> [f64; 4] {
        self.ensure_layout();
        let (x, y) = self.surface.scroll_offset();
        let (mx, my) = self.surface.current_scroll_limits();
        [x, y, mx, my]
    }

    pub fn caret_position(&mut self) -> [f32; 3] {
        self.ensure_layout();
        if self.surface.a11y_meta().is_protected() {
            return [0.; 3];
        }
        let frame = self.surface.snapshot();
        frame
            .primary_caret()
            .and_then(|r| r.intersection(frame.regions().code_rect))
            .map_or([0.; 3], |r| [r.x, r.y, r.height])
    }

    /// EditContext indexes the displayed text, including uncommitted marked text.
    fn character_bounds(&mut self, start_utf16: usize, end_utf16: usize) -> &[f32] {
        let end = end_utf16.min(start_utf16.saturating_add(CHAR_BOUNDS_CHUNK));
        if end <= start_utf16 || self.surface.a11y_meta().is_protected() {
            return &[];
        }
        self.ensure_layout();
        // Count projection and output writes together on cache hits. A cold
        // shape may allocate, but the query after it must still allocate zero.
        #[cfg(all(target_arch = "wasm32", debug_assertions))]
        let before = self
            .composition
            .as_ref()
            .is_none_or(|mark| mark.shape == Some(self.mark_shape_key()))
            .then(allocated_bytes);
        self.refresh_mark_geometry();
        #[cfg(all(target_arch = "wasm32", debug_assertions))]
        let before = before.unwrap_or_else(allocated_bytes);
        let out = &mut self.character_buffer[..(end - start_utf16) * 4];
        out.fill(0.);
        let rope = self.surface.rope();
        let frame = self.surface.snapshot();
        if let Some(mark) = &self.composition {
            let prefix = mark.doc.start.clamp(start_utf16, end) - start_utf16;
            rope_bounds(rope, frame, start_utf16, &mut out[..prefix * 4], false);
            let first = mark
                .visible
                .partition_point(|(units, _)| units.end <= start_utf16);
            for (units, r) in &mark.visible[first..] {
                if units.start >= end {
                    break;
                }
                write_glyph(out, start_utf16, units.clone(), *r);
            }
            let after = mark.doc.start + mark.len;
            let suffix = after.max(start_utf16);
            if suffix < end {
                let offset = (suffix - start_utf16) * 4;
                rope_bounds(
                    rope,
                    frame,
                    mark.doc.end.saturating_add(suffix - after),
                    &mut out[offset..],
                    mark.long_suffix_line,
                );
            }
        } else {
            rope_bounds(rope, frame, start_utf16, out, false);
        }
        #[cfg(all(target_arch = "wasm32", debug_assertions))]
        debug_assert_eq!(allocated_bytes(), before);
        out
    }

    fn mark_shape_key(&self) -> MarkShapeKey {
        let frame = self.surface.snapshot();
        let config = self.surface.config();
        MarkShapeKey {
            ticket: self.ticket,
            revision: self.surface.revision(),
            fonts: frame.font_scope(),
            wrap_width: config.word_wrap.then_some(frame.regions().code_rect.width),
            scale: config.scale_factor,
            dark: self.dark,
            tab_width: config.tab_width,
        }
    }

    fn refresh_mark_geometry(&mut self) {
        let key = self.mark_shape_key();
        if let Some(mark) = &mut self.composition {
            mark.refresh(self.surface.snapshot(), key);
        }
    }

    pub fn selection_bounds(&mut self) -> [f32; 4] {
        self.ensure_layout();
        if self.surface.a11y_meta().is_protected() {
            return [0.; 4];
        }
        self.refresh_mark_geometry();
        let frame = self.surface.snapshot();
        let code = frame.regions().code_rect;
        let primary = self.surface.selection().primary();
        if let Some(mark) = &self.composition {
            let [a, b] = mark.selection.map(|v| mark.doc.start + v);
            if a != b {
                let mut union = None;
                for (units, r) in &mark.visible {
                    if units.start < a.max(b) && units.end > a.min(b) {
                        include_rect(&mut union, *r, code);
                    }
                }
                return rect_values(union);
            }
        } else if !primary.is_collapsed() {
            let bytes = primary.range();
            let mut union = selection_ink(frame, bytes.clone());
            // Hard breaks sit between shaped paragraphs. Visit only resident
            // lines, even when the entire document is selected.
            for (line, ..) in frame.display_map().paragraphs() {
                if let Some(next) = self.surface.rope().line_start_byte(line + 1)
                    && bytes.contains(&(next - 1))
                    && let Some(rect) = newline_ink(frame, next - 1)
                {
                    include_rect(&mut union, rect, code);
                }
            }
            return rect_values(union);
        }
        rect_values(frame.primary_caret().and_then(|mut r| {
            r.width = r.width.max(2.);
            r.intersection(code)
        }))
    }

    fn track_damage(&mut self, scrolling: Option<ScrollInk>) {
        let snapshot = self.surface.snapshot();
        let current = PaintedView {
            scroll: snapshot.scroll_offset(),
            limits: snapshot.scroll_limits(),
            ink: snapshot.selection_damage(),
        };
        self.damage = DamageRegion::FULL;
        if self.composition.is_some() || snapshot.pending_measurements() > 0 {
            self.previous = None;
            return;
        }
        let Some(old) = self.previous.replace(current) else {
            return;
        };
        if old.limits != current.limits {
            return;
        }
        if old.scroll == current.scroll {
            self.damage = old.ink;
            self.damage.merge(current.ink);
        } else if let Some(mut ink) = scrolling {
            ink.include(
                &self.list,
                &self.text,
                self.size.scale,
                &mut self.ink_bounds,
            );
            self.damage = ink.damage();
        }
    }

    fn refresh_diagnostics(&mut self) {
        let mut decorations = RangeSetBuilder::new();
        let mut markers = Vec::with_capacity(self.diagnostics.len());
        let rope = self.surface.rope();
        let ink = self.surface.theme().syntax_error;
        let mut line_style = fret_editor::line_highlight(ink);
        line_style.paint.foreground = Some(palette_color(ink));
        line_style.paint.background = Some(palette_color(if self.dark {
            Color::from_srgb8(244, 107, 125, 25)
        } else {
            Color::from_srgb8(181, 44, 65, 21)
        }));
        let mut lines = std::collections::BTreeSet::new();
        for range in &self.diagnostics {
            let line = rope.byte_to_line(range.start);
            markers.push(OverviewMarker::new(line, DiagnosticSeverity::Error));
            if lines.insert(line)
                && let Some(start) = rope.line_start_byte(line)
            {
                decorations.add_point(start, line_style.clone());
            }
            decorations.add(
                range.start,
                range.end,
                Decoration::wavy_underline(palette_color(ink)),
            );
        }
        self.surface.set_diagnostics(decorations.build(), markers);
        self.invalidate();
    }

    // Broadcast a native deletion only when it names exactly one adjacent grapheme.
    fn adjacent_deletion(&mut self, start: usize, end: usize) -> Result<bool, EditorError> {
        let primary = self.surface.selection().primary();
        if !primary.is_collapsed() || self.surface.selection().len() < 2 || start >= end {
            return Ok(false);
        }
        let range = self.utf16_range(start, end)?;
        let rope = self.surface.rope();
        let pos = primary.head;
        if range.to() == pos && range.from() == prev_grapheme_boundary_rope(rope, pos) {
            return self.before_input("deleteContentBackward", "", 0);
        }
        if range.from() == pos && range.to() == next_grapheme_boundary_rope(rope, pos) {
            return self.before_input("deleteContentForward", "", 0);
        }
        Ok(false)
    }

    fn replace_and_select(
        &mut self,
        range: Range<usize>,
        text: &str,
        post: [usize; 2],
        keep_secondary: bool,
    ) -> Result<bool, EditorError> {
        let range = self.utf16_range(range.start, range.end)?.range();
        self.check_replacement(range.len(), text.len())?;
        let mut next = self.surface.rope().clone();
        let changes = ChangeSet::from_edits(
            next.len_bytes(),
            [TextEdit::replace(range.start, range.end, text)],
        )
        .map_err(editor_error)?;
        next.apply_change_set(&changes).map_err(editor_error)?;
        let [anchor, head] = post.map(|pos| {
            next.utf16_to_byte(pos.min(next.len_utf16()))
                .map_err(editor_error)
        });
        let selected = SelectionRange::new(anchor?, head?);
        let selection = if keep_secondary && self.surface.selection().len() > 1 {
            let primary = self.surface.selection().primary_index();
            let mapped = self
                .surface
                .selection()
                .iter()
                .enumerate()
                .map(|(i, cursor)| {
                    if i == primary {
                        selected
                    } else {
                        SelectionRange::new(
                            changes.desc().map_pos(cursor.anchor, MapAssoc::After),
                            changes.desc().map_pos(cursor.head, MapAssoc::After),
                        )
                    }
                });
            SelectionSet::from_ranges(mapped, primary, &next)
        } else {
            SelectionSet::single(selected)
        };
        let before = self.surface.revision();
        self.surface
            .apply_change_set(
                &changes,
                selection,
                0,
                fret_editor::HistoryGroupKind::Isolated,
            )
            .map_err(editor_error)?;
        Ok(self.finish_edit(before))
    }

    fn utf16_range(&self, anchor: usize, head: usize) -> Result<SelectionRange, EditorError> {
        let rope = self.surface.rope();
        let anchor = rope.utf16_to_byte(anchor).map_err(editor_error)?;
        let head = rope.utf16_to_byte(head).map_err(editor_error)?;
        Ok(SelectionRange::new(anchor, head))
    }

    fn select(&mut self, range: SelectionRange) -> Result<(), EditorError> {
        self.select_ranges(SelectionSet::single(range))
    }

    fn select_ranges(&mut self, selection: SelectionSet) -> Result<(), EditorError> {
        let unchanged = ChangeSet::empty(self.surface.rope().len_bytes());
        self.surface
            .apply_change_set(&unchanged, selection, 0, Default::default())
            .map_err(editor_error)?;
        self.reveal_caret();
        Ok(())
    }

    fn reveal_caret(&mut self) {
        self.surface.ensure_primary_caret_visible(&mut self.text);
        self.dirty = true;
    }

    fn check_replacement(&self, removed: usize, added: usize) -> Result<(), EditorError> {
        if (self.surface.rope().len_bytes() - removed).saturating_add(added) > MAX_SOURCE_BYTES {
            return Err(editor_error(SIZE_LIMIT));
        }
        Ok(())
    }

    fn insert(&mut self, text: &str, kind: BeforeInputKind) -> Result<bool, EditorError> {
        if text.is_empty() && kind != BeforeInputKind::DeleteByCut {
            return Ok(false);
        }
        let text = normalized_source(text)?;
        let selection = self.surface.selection();
        let removed = selection
            .iter()
            .map(|range| range.to() - range.from())
            .sum();
        let cursors = selection.len();
        let paste = kind == BeforeInputKind::InsertPaste;
        let mut added = text.len().saturating_mul(cursors);
        if paste && cursors > 1 {
            // Match SelectionSet::build_paste, including an optional final LF.
            let breaks = text.matches('\n').count();
            if breaks + 1 == cursors || (breaks == cursors && text.ends_with('\n')) {
                added = text.len() - breaks;
            }
        }
        self.check_replacement(removed, added)?;
        let before = self.surface.revision();
        let now = self.now_ns() / 1_000_000;
        if text.is_empty() && removed == 0 {
            return Ok(false);
        }
        if paste {
            self.surface.paste(&text, now)
        } else {
            self.surface.insert_text(&text, kind, now)
        }
        .map_err(editor_error)?;
        Ok(self.finish_edit(before))
    }

    fn finish_edit(&mut self, before: u64) -> bool {
        if self.surface.revision() == before {
            return false;
        }
        self.revision = self.revision.saturating_add(1);
        self.invalidate();
        if !self.diagnostics.is_empty() {
            self.diagnostics.clear();
            self.refresh_diagnostics();
        }
        self.reveal_caret();
        true
    }
}

#[cfg(all(target_arch = "wasm32", debug_assertions))]
fn allocated_bytes() -> usize {
    crate::allocations::BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

fn rect_values(rect: Option<Rect>) -> [f32; 4] {
    rect.map_or([0.; 4], |r| [r.x, r.y, r.width, r.height])
}

fn include_rect(union: &mut Option<Rect>, fragment: Rect, code: Rect) {
    if let Some(r) = fragment.intersection(code) {
        *union = Some(union.and_then(|old| old.bounding_union(r)).unwrap_or(r));
    }
}

fn selection_ink(frame: &PreparedViewportSnapshot, bytes: Range<usize>) -> Option<Rect> {
    let mut union = None;
    let code = frame.regions().code_rect;
    frame.selection_rects(bytes, |fragment| include_rect(&mut union, fragment, code));
    union
}

fn newline_ink(frame: &PreparedViewportSnapshot, byte: usize) -> Option<Rect> {
    let mut caret = frame.byte_rect(byte, VisualAffinity::Downstream)?;
    caret.width = caret.width.max(2.);
    caret.intersection(frame.regions().code_rect)
}

// After a very long mark, selection geometry can drift several pixels from
// the painted pen. The two affinities bracket this exact committed cluster
// even at a bidi seam. Keep the normal selection path for line breaks.
fn suffix_ink(frame: &PreparedViewportSnapshot, bytes: Range<usize>) -> Option<Rect> {
    if let Some(a) = frame.byte_rect(bytes.start, VisualAffinity::Downstream)
        && let Some(b) = frame.byte_rect(bytes.end, VisualAffinity::Upstream)
        && a.y == b.y
        && a.x != b.x
    {
        return Rect::new(a.x.min(b.x), a.y, (a.x - b.x).abs(), a.height)
            .intersection(frame.regions().code_rect);
    }
    selection_ink(frame, bytes)
}

fn write_glyph(out: &mut [f32], start: usize, units: Range<usize>, r: Rect) {
    let end = start + out.len() / 4;
    for unit in units.start.max(start)..units.end.min(end) {
        let i = (unit - start) * 4;
        out[i..i + 4].copy_from_slice(&[r.x, r.y, r.width, r.height]);
    }
}

fn rope_bounds(
    rope: &fret_editor::Rope,
    frame: &PreparedViewportSnapshot,
    start: usize,
    out: &mut [f32],
    long_suffix_line: bool,
) {
    if start >= rope.len_utf16() || out.is_empty() {
        return;
    }
    let end = (start + out.len() / 4).min(rope.len_utf16());
    let scalar = rope.utf16_to_byte(start).unwrap_or_else(|_| {
        rope.utf16_to_byte(start - 1)
            .expect("start of surrogate pair")
    });
    // The committed grapheme iterator can be out of phase with the splice
    // for a whole run of regional indicators. Resume it at the shared break.
    let mut seams = frame
        .display_map()
        .paragraphs()
        .flat_map(|(_, map, paragraph, origin)| {
            let spans = map.seam_clusters();
            let first = spans.partition_point(|(doc, _)| doc.end <= scalar);
            spans[first..]
                .iter()
                .map(move |(doc, ink)| (doc, ink, paragraph, origin))
        })
        .peekable();
    let mut byte = seams
        .peek()
        .filter(|(r, ..)| r.contains(&scalar))
        .map_or_else(|| rope.snap_grapheme_floor(scalar), |(r, ..)| r.start);
    let mut pos = rope.byte_to_utf16(byte).expect("cluster boundary");
    while pos < end {
        let seam = seams.next_if(|(r, ..)| r.start == byte);
        let next = seam.as_ref().map_or_else(
            || {
                let next = next_grapheme_boundary_rope(rope, byte);
                seams.peek().map_or(next, |(r, ..)| next.min(r.start))
            },
            |(r, ..)| r.end,
        );
        let limit = pos
            + rope
                .chunks_in(byte..next)
                .expect("cluster slice")
                .map(|s| s.encode_utf16().count())
                .sum::<usize>();
        let bytes = byte..next;
        let ink = if let Some((_, display, paragraph, origin)) = seam {
            paragraph
                .selection_bounds(display.clone())
                .and_then(|r| r.translated(origin).intersection(frame.regions().code_rect))
        } else if rope.byte_at(byte) == Some(b'\n') {
            newline_ink(frame, byte)
        } else if long_suffix_line {
            suffix_ink(frame, bytes)
        } else {
            selection_ink(frame, bytes)
        };
        if let Some(r) = ink {
            write_glyph(out, start, pos..limit, r);
        }
        byte = next;
        pos = limit;
    }
}

// CPU dithering is anchored to framebuffer coordinates. Even integral scrolls
// must replay ink at its destination. Bound the union of old and new ink with
// three disjoint rectangles: ordinary lines, wide rows and the right scrollbar.
struct ScrollInk {
    bounds: Rect,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl ScrollInk {
    fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            left: 0.,
            right: bounds.width,
            top: bounds.height,
            bottom: 0.,
        }
    }

    fn include(
        &mut self,
        list: &DrawList,
        text: &TextLayoutCache,
        scale: f32,
        cache: &mut PaintBoundsCache,
    ) {
        let w = self.bounds.width;
        for command in list.commands() {
            match command {
                DrawCmd::PushClip(_) | DrawCmd::PopClip => continue,
                // The opaque surface underlay is independent of scroll.
                DrawCmd::SdfQuad { bounds, .. } if *bounds == self.bounds => continue,
                DrawCmd::SdfQuad { .. } | DrawCmd::GlyphRun { .. } => (),
                _ => {
                    self.left = w;
                    return;
                }
            }
            let Some(r) = cache.local_bounds(list, command, text, scale) else {
                self.left = w;
                return;
            };
            let Some(r) = r.intersection(self.bounds) else {
                continue;
            };
            let end = (r.x + r.width).ceil().min(w);
            if r.x >= w - 12. {
                self.right = self.right.min(r.x.floor());
            } else if end <= w * 0.75 {
                self.left = self.left.max(end);
            } else {
                self.top = self.top.min(r.y);
                self.bottom = self.bottom.max(r.y + r.height);
            }
        }
    }

    fn damage(self) -> DamageRegion {
        let Rect { width, height, .. } = self.bounds;
        if self.left >= self.right {
            return DamageRegion::FULL;
        }
        let mut damage = DamageRegion::EMPTY;
        damage.add(Rect::new(0., 0., self.left, height));
        damage.add(Rect::new(
            self.left,
            self.top,
            self.right - self.left,
            self.bottom - self.top,
        ));
        damage.add(Rect::new(self.right, 0., width - self.right, height));
        damage
    }
}

fn normalized_offset(offsets: &[u32], pos: usize) -> Result<usize, EditorError> {
    offsets
        .get(pos)
        .copied()
        .filter(|&n| n != u32::MAX)
        .map(|n| n as usize)
        .ok_or_else(|| editor_error(TextInputError::InvalidBoundary))
}

// One entry per raw UTF-16 boundary. Neither half of a surrogate pair or
// CRLF may be addressed separately by the selection or a format run.
fn normalize_with_utf16_map(raw: &str) -> Result<(String, Vec<u32>), EditorError> {
    if raw.len() > MAX_SOURCE_BYTES {
        return Err(editor_error(SIZE_LIMIT));
    }
    let mut text = String::with_capacity(raw.len());
    let mut offsets = Vec::with_capacity(raw.len() + 1);
    offsets.push(0);
    let mut units = 0;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.len_utf16() == 2 || (ch == '\r' && chars.next_if_eq(&'\n').is_some()) {
            offsets.push(u32::MAX);
        }
        text.push(if ch == '\r' { '\n' } else { ch });
        units += ch.len_utf16() as u32;
        offsets.push(units);
    }
    Ok((text, offsets))
}

fn normalized_source(text: &str) -> Result<Cow<'_, str>, EditorError> {
    if text.len() > MAX_SOURCE_BYTES {
        return Err(editor_error(SIZE_LIMIT));
    }
    Ok(if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    })
}

fn editor_theme(dark: bool) -> EditorTheme {
    let color = |light: u32, dark_rgb| {
        let rgb = if dark { dark_rgb } else { light };
        Color::from_srgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255)
    };
    let base = if dark {
        EditorTheme::dark()
    } else {
        EditorTheme::light()
    };
    base.with(|theme| {
        theme.background = color(0xf8f8fa, 0x141418);
        theme.gutter_background = theme.background;
        theme.gutter_divider = color(0xe3e3e8, 0x303037);
        theme.foreground = color(0x1c1c21, 0xededf1);
        theme.line_number = color(0x676770, 0x8f8f99);
        theme.line_number_active = theme.foreground;
        theme.active_line_bg = color(0xf0f0f3, 0x1c1c21);
        theme.active_line_gutter_bg = theme.active_line_bg;
        theme.indent_guide = theme.gutter_divider;
        theme.caret_primary = theme.foreground;
        theme.caret_secondary = theme.line_number;
        theme.syntax_keyword = color(0x6d39b8, 0xcfb0ff);
        theme.syntax_directive = color(0x9a5011, 0xf2bc86);
        theme.syntax_type = color(0x1d5b96, 0xa2d1f6);
        theme.syntax_token_ref = color(0x136b58, 0xa4dfce);
        theme.syntax_comment = color(0x62626d, 0x9c9ca6);
        theme.syntax_string = color(0x286b30, 0xa6d6a0);
        theme.syntax_number = color(0x994814, 0xf3bc96);
        theme.syntax_operator = color(0x35538f, 0xafc4ec);
        theme.syntax_punctuation = color(0x545460, 0xb4b4c0);
        theme.syntax_identifier = theme.foreground;
        theme.syntax_error = color(0xb52c41, 0xf46b7d);
    })
}

#[cfg(test)]
mod tests {
    use fret_render::{DrawCmd, QuadPattern};

    use super::*;

    fn editor(text: &str) -> PlaygroundEditor {
        let mut editor = PlaygroundEditor::new(280.0, 120.0, 1.5, false).unwrap();
        editor
            .register_font(include_bytes!(
                "../../../kits/fret-ui-assets/assets/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"
            ))
            .unwrap();
        editor.set_source(text).unwrap();
        editor
    }

    fn rasterize(editor: &mut PlaygroundEditor, cpu: &mut crate::frame::CpuFrame) -> bool {
        let painted = editor.prepare().unwrap();
        let mut frame = editor.frame_for_present();
        let drawn = cpu.render(&mut frame).unwrap();
        assert_eq!(drawn.is_some(), painted && !frame.damage.is_empty());
        let [w, h] = frame.size.pixels;
        assert_eq!(cpu.pixels.len(), (w * h * 4) as usize);
        painted
    }

    fn key(editor: &mut PlaygroundEditor, key: &str, ctrl: bool, shift: bool) {
        assert!(editor.key_down(key, ctrl, shift, false).unwrap());
    }

    #[test]
    fn empty_edits_keep_revision_and_diagnostics() {
        let mut editor = editor("abc");
        editor.set_diagnostics(&[0, 1]).unwrap();
        let revision = editor.revision();
        key(&mut editor, "Backspace", false, false);
        key(&mut editor, "End", false, false);
        key(&mut editor, "Delete", false, false);
        assert!(!editor.insert_text("").unwrap());
        assert!(!editor.paste_text("").unwrap());
        assert!(!editor.cut().unwrap());
        assert!(!editor.key_down("A", true, true, false).unwrap());
        assert_eq!(editor.selection_utf16(), [3, 3]);
        assert_eq!(editor.revision(), revision);
        assert_eq!(editor.surface.status_snapshot().error_count, 1);
    }

    #[test]
    fn copy_paste_distributes_lines_and_preserves_primary_cursor() {
        let mut editor = editor("λx\nyz");
        editor
            .select_ranges(SelectionSet::from_ranges(
                vec![SelectionRange::caret(2), SelectionRange::caret(5)],
                1,
                editor.surface.rope(),
            ))
            .unwrap();
        key(&mut editor, "Home", false, false);
        key(&mut editor, "End", false, true);
        let copied = editor.selected_text();
        assert_eq!(copied, "λx\nyz");
        assert!(editor.cut().unwrap());
        assert_eq!(editor.source(), "\n");
        assert!(editor.paste_text(&copied).unwrap());
        assert_eq!(editor.source(), copied);
        assert_eq!(editor.surface.selection().primary_index(), 1);
        assert_eq!(editor.selection_utf16(), [5, 5]);
    }

    #[test]
    fn replacement_undo_restores_caret_and_invalid_jump_ignores_end() {
        let mut editor = editor("a🪁\nb");
        editor.select_utf16(3, 3).unwrap();
        assert!(editor.replace_utf16(1, 3, "").unwrap());
        assert_eq!(editor.selection_utf16(), [1, 1]);
        key(&mut editor, "z", true, false);
        assert_eq!(editor.selection_utf16(), [3, 3]);
        editor.jump(Some(100), Some(101), 2).unwrap();
        assert_eq!(editor.selection_utf16(), [4, 4]);
    }

    #[test]
    fn inserts_and_deletes_complete_graphemes() {
        let mut editor = editor("abc");
        key(&mut editor, "End", false, false);
        let revision = editor.revision();
        assert!(editor.insert_text("e\u{301}").unwrap());
        assert_eq!(editor.source(), "abce\u{301}");
        key(&mut editor, "Backspace", false, false);
        assert_eq!(editor.source(), "abc");
        key(&mut editor, "Home", false, false);
        key(&mut editor, "Delete", false, false);
        assert_eq!(editor.source(), "bc");
        assert_eq!(editor.revision(), revision + 3);
    }

    #[test]
    fn undoes_and_redoes_paste_and_cut() {
        let mut editor = editor("old");
        key(&mut editor, "a", true, false);
        assert!(editor.paste_text("new").unwrap());
        key(&mut editor, "a", true, false);
        assert!(editor.cut().unwrap());
        assert_eq!(editor.source(), "");
        key(&mut editor, "z", true, false);
        assert_eq!(editor.source(), "new");
        key(&mut editor, "z", true, false);
        assert_eq!(editor.source(), "old");
        key(&mut editor, "z", true, true);
        assert_eq!(editor.source(), "new");
        key(&mut editor, "y", true, false);
        assert_eq!(editor.source(), "");
        editor.set_source("other preset").unwrap();
        key(&mut editor, "z", true, false);
        assert_eq!(editor.source(), "other preset");
    }

    #[test]
    fn maps_utf8_diagnostics_to_utf16_selection_and_reveals_offscreen_lines() {
        let prefix = "line\n".repeat(30);
        let mut editor = editor(&format!("{prefix}ä🪁z\n"));
        let revision = editor.revision();
        let start = prefix.len() + 'ä'.len_utf8();
        editor
            .jump(Some(start), Some(start + '🪁'.len_utf8()), 31)
            .unwrap();
        assert_eq!(editor.selected_text(), "🪁");
        assert_eq!(editor.selection_utf16(), [151, 153]);
        assert_eq!(editor.cursor_status(), "Ln 31, Col 3");
        assert!(editor.surface.scroll_offset().1 > 0.0);
        editor.jump(None, None, 2).unwrap();
        assert_eq!(editor.cursor_status(), "Ln 2, Col 1");
        editor.select_utf16(153, 151).unwrap();
        assert_eq!(editor.selected_text(), "🪁");
        assert_eq!(editor.selection_utf16(), [153, 151]);
        assert_eq!(editor.revision(), revision);
    }

    #[test]
    fn pointer_drag_and_wheel_use_the_surface_geometry() {
        let mut cpu = crate::frame::CpuFrame::default();
        let mut editor = editor(&"alpha beta\n".repeat(30));
        assert!(rasterize(&mut editor, &mut cpu));
        let region = editor.surface.layout_regions().code_rect;
        let start = editor
            .surface
            .byte_rect(0, VisualAffinity::Downstream, &mut editor.text)
            .unwrap();
        assert_eq!(editor.caret_position(), [start.x, start.y, start.height]);
        let end = editor
            .surface
            .byte_rect(5, VisualAffinity::Downstream, &mut editor.text)
            .unwrap();
        let y = start.y + start.height / 2.0;
        assert!(start.x >= region.x);
        assert!(editor.pointer_down(start.x, y, 1, false, false, false));
        assert!(editor.pointer_move(end.x, y));
        editor.pointer_up();
        assert_eq!(editor.selected_text(), "alpha");
        assert!(editor.wheel(0.0, 70.0));
        assert!(editor.surface.scroll_offset().1 > 0.0);
        editor.set_focused(false);
        assert!(!editor.surface.is_focused());
    }

    #[test]
    fn scroll_queries_and_wheel_share_live_extents_before_paint_and_after_replacement() {
        fn check(e: &mut PlaygroundEditor, dx: f64, dy: f64, moves: bool) {
            let [x, y, mx, my] = e.scroll_state();
            assert_eq!(e.can_scroll(dx, dy), moves);
            assert_eq!(e.wheel(dx, dy), moves);
            let (left, top) = e.surface.scroll_offset();
            assert_eq!(
                (left, top),
                ((x + dx).clamp(0., mx), (y + dy).clamp(0., my))
            );
            assert_eq!((left, top) != (x, y), moves);
        }
        let mut e = editor(&"alpha beta\n".repeat(32));
        assert!(e.can_scroll(0., 1.));
        let generation = e.surface.snapshot().layout_generation();
        assert!(generation > 0);
        assert!(e.can_scroll(0., 1.));
        assert_eq!(e.surface.snapshot().layout_generation(), generation);
        check(&mut e, 0., 1e6, true);
        check(&mut e, 0., 1., false);
        assert_eq!(e.painted, 0);
        e.prepare().unwrap();
        e.resize(1200., 1200., 1.).unwrap();
        assert_eq!(e.scroll_state(), [0.; 4]);
        check(&mut e, 0., -1., false);
        e.set_source(&"w".repeat(400)).unwrap();
        assert!(e.wheel(100., 0.));
        assert_eq!(e.scroll_state()[0], 100.);
        e.set_theme(true);
        check(&mut e, 100., 0., true);
        check(&mut e, 1e6, 0., true);
        check(&mut e, 1., 0., false);
        check(&mut e, -80., 0., true);
        e.set_source("").unwrap();
        assert_eq!(e.scroll_state(), [0.; 4]);
        check(&mut e, 20., 20., false);
        e.set_source(&"x\n".repeat(200)).unwrap();
        check(&mut e, 0., 90., true);
    }

    #[test]
    fn mirror_freshness_tracks_the_window_even_with_a_stationary_selection() {
        let mut e = editor(&"🌏alpha beta\n".repeat(4000));
        e.set_focused(true);
        let top = e.dom_mirror();
        assert!(e.wheel(0., 20.));
        assert!(e.mirror_is_current(&top));
        e.select_utf16(24000, 24000).unwrap();
        assert!(!e.mirror_is_current(&top));
        let mid = e.dom_mirror();
        assert!(e.mirror_is_current(&mid));
        assert!(e.wheel(0., 2400.));
        assert!(!e.mirror_is_current(&mid));
        let moved = e.dom_mirror();
        assert_ne!(mid.origin_utf16(), moved.origin_utf16());
        assert_eq!(mid.absolute_selection(), moved.absolute_selection());
        assert_eq!(mid.selection_gen(), moved.selection_gen());
        assert!(e.mirror_is_current(&moved));
        e.insert_text("!").unwrap();
        assert!(!e.mirror_is_current(&moved));
        let edited = e.dom_mirror();
        assert!(e.mirror_is_current(&edited));
        e.set_focused(false);
        assert!(!e.mirror_is_current(&edited));
        e.set_focused(true);
        let focused = e.dom_mirror();
        e.composition_start().unwrap();
        assert!(!e.mirror_is_current(&focused));
    }

    #[test]
    fn switching_sources_never_reuses_another_editors_pixels_or_damage() {
        use crate::frame::CpuFrame;
        let mut a = editor("AAAA\nAAAA\nAAAA\nAAAA");
        let mut b = editor("BBBB\nbbbb\ncccc\ndddd");
        a.prepare().unwrap();
        b.prepare().unwrap();
        assert_eq!(a.painted, b.painted);
        for advance in [false, true] {
            let mut cpu = CpuFrame::default();
            cpu.render(&mut a.frame_for_present()).unwrap();
            if advance {
                b.select_utf16(1, 2).unwrap();
                assert!(b.prepare().unwrap());
                assert_eq!(b.painted, a.painted + 1);
                assert!(!b.damage.is_full());
            }
            let mut full = CpuFrame::default();
            full.render(&mut b.frame_for_present()).unwrap();
            assert!(cpu.pixels != full.pixels);
            let mut frame = b.frame_for_present();
            assert!(cpu.render(&mut frame).unwrap().is_some());
            assert!(frame.damage.is_full());
            assert!(cpu.pixels == full.pixels);
            assert!(cpu.render(&mut frame).unwrap().is_none());
        }
    }

    #[test]
    fn horizontal_scroll_past_the_shorter_line_replays_gutter_pixels() {
        use crate::frame::CpuFrame;
        let mut e = editor(&format!("{}\n{}", "a".repeat(2600), "b".repeat(5000)));
        e.resize(320., 180., 1.).unwrap();
        e.set_focused(true);
        e.prepare().unwrap();
        assert!(e.wheel(20660., 0.));
        e.prepare().unwrap();
        let mut cpu = CpuFrame::default();
        cpu.render(&mut e.frame_for_present()).unwrap();
        let first = cpu.pixels.clone();
        let num = e.surface.snapshot().regions().line_number_rect;
        let row = e.surface.snapshot().line_screen_y_range(0).unwrap();
        assert!(e.wheel(180., 0.));
        e.prepare().unwrap();
        let gutter = e.surface.snapshot().regions().code_rect.x as usize;
        let mut frame = e.frame_for_present();
        assert!(!frame.damage.is_full());
        cpu.render(&mut frame).unwrap();
        let mut full = CpuFrame::default();
        full.render(&mut e.frame_for_present()).unwrap();
        let stride = frame.size.pixels[0] as usize * 4;
        assert!(
            first
                .chunks_exact(stride)
                .zip(full.pixels.chunks_exact(stride))
                .all(|(a, b)| a[..4 * gutter] == b[..4 * gutter]),
            "horizontal scrolling must preserve all gutter pixels"
        );
        assert!(
            full.pixels
                .chunks_exact(stride)
                .enumerate()
                .any(|(y, pixels)| {
                    row.contains(&(y as f32))
                        && pixels[4 * (num.x as usize)..4 * ((num.x + num.width) as usize)]
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .any(|p| *p != pixels[0..4])
                }),
            "the short row must keep its line number"
        );
        assert!(cpu.pixels == full.pixels);
    }

    #[test]
    fn held_wheel_defers_layout_until_a_query_paint_or_release() {
        let mut e = editor(&"alpha beta\n".repeat(100));
        e.prepare().unwrap();
        assert!(!e.can_scroll(0., -1.) && e.can_scroll(0., 1.));
        assert!(!e.can_scroll(1., 0.) && !e.can_scroll(f64::NAN, 1.));
        let [x, _, h] = e.caret_position();
        e.pointer_down(x, h / 2., 1, false, false, false);
        e.pointer_move(x + 20., h * 2.5);
        e.prepare().unwrap();
        let before = e.surface.selection().primary().head;
        let previous = e.caret_position();
        let generation = e.surface.snapshot().layout_generation();
        assert!(e.wheel(0., 60.));
        let old = e
            .surface
            .snapshot()
            .primary_caret()
            .unwrap()
            .intersection(e.surface.snapshot().regions().code_rect)
            .unwrap();
        assert_eq!([old.x, old.y, old.height], previous);
        assert_eq!(e.surface.snapshot().layout_generation(), generation);
        let refreshed = e.caret_position();
        assert!(e.surface.snapshot().layout_generation() > generation);
        let fresh = e
            .surface
            .snapshot()
            .primary_caret()
            .unwrap()
            .intersection(e.surface.snapshot().regions().code_rect)
            .unwrap();
        assert_eq!(refreshed, [fresh.x, fresh.y, fresh.height]);
        assert!(e.prepare().unwrap());
        let moved = e.surface.selection().primary().head;
        assert!(moved > before);
        assert_eq!(
            e.surface.snapshot().active_line(),
            e.surface.rope().byte_to_line(moved)
        );
        assert!(e.wheel(0., 60.));
        e.pointer_up();
        assert!(e.surface.selection().primary().head > moved);
        assert!(e.wheel(0., 1e6));
        e.prepare().unwrap();
        assert!(!e.can_scroll(0., 1.) && e.can_scroll(0., -1.));
        assert_eq!(e.caret_position(), [0.; 3]);
    }

    #[test]
    fn incremental_pixels_match_full_replay_for_selection_scroll_and_skipped_frames() {
        use crate::frame::CpuFrame;
        let source = format!(
            "  component Item {{ text(value: 12345, label: \"long line\") }}\n{}",
            "  text(123)\n".repeat(99)
        );
        for scale in [1., 1.25, 1.5, 2.] {
            let mut e = editor(&source);
            e.resize(320., 180., scale).unwrap();
            e.set_focused(true);
            let mut retained = CpuFrame::default();
            let mut previous_scroll = (0., 0.);
            let mut verify = |e: &mut PlaygroundEditor, delta: [f64; 2], partial: bool| {
                assert!(e.prepare().unwrap());
                let scroll = e.surface.snapshot().scroll_offset();
                assert_eq!(
                    [scroll.0 - previous_scroll.0, scroll.1 - previous_scroll.1],
                    delta
                );
                previous_scroll = scroll;
                let mut frame = e.frame_for_present();
                retained.render(&mut frame).unwrap();
                assert_eq!(!frame.damage.is_full(), partial);
                if partial {
                    assert!(
                        frame.damage.area() < 0.9 * 320. * 180.,
                        "{:?}",
                        frame.damage
                    );
                }
                let mut full = CpuFrame::default();
                full.render(&mut e.frame_for_present()).unwrap();
                if let Some(i) = retained
                    .pixels
                    .iter()
                    .zip(&full.pixels)
                    .position(|(a, b)| a != b)
                {
                    let w = frame.size.pixels[0] as usize;
                    panic!(
                        "scale={scale} delta={delta:?} mismatch at ({}, {}): {} != {}",
                        i / 4 % w,
                        i / 4 / w,
                        retained.pixels[i],
                        full.pixels[i]
                    );
                }
            };
            verify(&mut e, [0., 0.], false);
            e.pointer_down(80., 35., 1, false, false, false);
            e.pointer_move(136., 65.);
            e.pointer_up();
            verify(&mut e, [0., 0.], true);
            for (x, y) in [(0, 24), (0, -12), (20, 0), (-12, 0)] {
                assert!(e.wheel(x.into(), y.into()));
                verify(&mut e, [x.into(), y.into()], true);
            }
            e.pointer_down(76., 16., 1, false, false, false);
            e.pointer_move(120., 50.);
            e.wheel(0., 20.);
            verify(&mut e, [0., 20.], true);
            e.pointer_up();
            e.wheel(0., 0.125);
            verify(&mut e, [0., 0.125], true);
            e.wheel(0., 10.);
            e.prepare().unwrap();
            e.wheel(0., 10.);
            verify(&mut e, [0., 20.], false);
        }
    }

    #[test]
    fn dom_continuous_drag_advances_the_mirror_and_parks_after_release() {
        let mut cpu = crate::frame::CpuFrame::default();
        let mut e = editor(&"alpha beta\n".repeat(100));
        e.set_focused(true);
        assert!(rasterize(&mut e, &mut cpu));
        let caret = e.dom_mirror().caret_rect();
        assert!(e.pointer_down(caret[0], caret[1] + 2., 1, false, false, false));
        assert!(e.pointer_move(caret[0], 200.));
        let before = e.surface.scroll_offset().1;
        for _ in 0..8 {
            assert!(e.wake_pending());
            assert!(rasterize(&mut e, &mut cpu));
        }
        assert!(e.surface.scroll_offset().1 > before);
        assert!(e.dom_mirror().selection()[1] > 0);
        e.pointer_up();
        assert!(!e.wake_pending());
    }

    #[test]
    fn composition_survives_excerpt_scroll_and_resize_and_cleans_up_failed_commits() {
        let source = "alpha beta gamma\n".repeat(4000);
        let at = 32000;
        for commit in [true, false] {
            let mut e = editor(&source);
            e.set_focused(true);
            e.select_utf16(at, at).unwrap();
            let ticket = e.composition_start().unwrap();
            let ticket = e.composition_update(ticket, "ni").unwrap();
            let initial = e.composition.as_ref().unwrap().stamp;
            assert!(e.wheel(0., 2400.));
            assert!(e.prepare().unwrap());
            assert_ne!(
                e.stamp().unwrap().content.window_origin_byte,
                initial.content.window_origin_byte
            );
            e.resize(360., 180., 2.).unwrap();
            assert!(e.prepare().unwrap());
            if commit {
                assert!(e.composition_end(ticket, "你").unwrap());
                assert_eq!(e.source(), format!("{}你{}", &source[..at], &source[at..]));
            } else {
                assert!(
                    e.composition_end(ticket, &"x".repeat(MAX_SOURCE_BYTES))
                        .is_err()
                );
                assert_eq!(e.source(), source);
            }
            assert!(e.surface.active_preedit().is_none());
            assert_eq!(e.composition_ticket(), 0);
        }
    }

    #[test]
    fn scrolled_mark_can_update_or_cancel_without_retiring_a_newer_mark() {
        let mut e = editor(&"alpha beta gamma\n".repeat(4000));
        e.set_focused(true);
        e.select_utf16(32000, 32000).unwrap();
        let ticket = e.composition_start().unwrap();
        assert!(e.wheel(0., 2400.));
        e.prepare().unwrap();
        assert_ne!(e.composition_update(ticket, "ni").unwrap(), 0);
        assert!(e.wheel(0., -1800.));
        e.prepare().unwrap();
        e.cancel_composition();
        assert!(e.surface.active_preedit().is_none());
        let ticket = e.composition_start().unwrap();
        e.surface.ime_set_preedit(None).unwrap();
        e.surface
            .ime_begin_or_update(fret_editor::ActivePreedit::new(32000, "new", 3..3))
            .unwrap();
        assert!(!e.composition_end(ticket, "old").unwrap());
        assert_eq!(e.surface.active_preedit().unwrap().text, "new");
        assert_eq!(e.composition_ticket(), 0);
    }

    #[test]
    fn default_minimap_selection_damage_matches_full_cpu_replay() {
        let mut e = editor("");
        e.resize(640., 280., 1.).unwrap();
        e.surface = EditorView::from_text(&"alpha beta gamma\n".repeat(120));
        e.surface.set_bounds(e.bounds);
        e.set_focused(true);
        let mut retained = crate::frame::CpuFrame::default();
        assert!(rasterize(&mut e, &mut retained));
        let mut damage = e.surface.snapshot().selection_damage();
        let minimap = e.surface.snapshot().regions().minimap_rect;
        assert!(minimap.width > 0.);
        let previous = retained.pixels.clone();
        e.surface.set_selection(SelectionSet::caret(17 * 8));
        e.dirty = true;
        assert!(e.prepare().unwrap());
        damage.merge(e.surface.snapshot().selection_damage());
        assert!(damage.area() < 640. * 280.);
        let mut frame = e.frame_for_present();
        frame.damage = damage;
        assert!(retained.render(&mut frame).unwrap().is_some());
        assert_eq!(frame.damage, damage);
        let mut full = crate::frame::CpuFrame::default();
        full.render(&mut e.frame_for_present()).unwrap();
        assert!(
            previous
                .as_chunks::<4>()
                .0
                .iter()
                .zip(full.pixels.as_chunks::<4>().0)
                .enumerate()
                .any(|(i, (a, b))| (i % 640) as f32 >= minimap.x && a != b)
        );
        assert!(retained.pixels == full.pixels);
    }

    #[test]
    fn dom_composition_replaces_primary_and_rejects_reordered_updates() {
        let mut e = editor("a🌿b");
        e.set_focused(true);
        e.select_utf16(1, 3).unwrap();
        let start = e.composition_start().unwrap();
        assert_ne!(start, 0);
        assert!(e.surface.active_preedit().is_some());
        let next = e.composition_update(start, "東京 🛶 かな").unwrap();
        assert_ne!(next, 0);
        assert!(!e.composition_end(start, "late").unwrap());
        assert_eq!(e.composition_update(start, "late").unwrap(), 0);
        assert_eq!(e.source(), "a🌿b");
        assert!(
            e.before_input("insertCompositionText", "東京 🚀 仮名", next)
                .unwrap()
        );
        let last = e.composition_ticket();
        assert_eq!(e.dom_mirror().text(), "a東京 🚀 仮名b");
        assert!(e.composition_end(last, "東京 🚀 仮名").unwrap());
        assert_eq!(e.source(), "a東京 🚀 仮名b");
        assert!(!e.composition_end(last, "duplicate").unwrap());
    }
    #[test]
    fn dom_empty_cancel_blur_and_replaced_target_fence_late_commits() {
        let mut e = editor("abc");
        e.set_focused(true);
        let first = e.composition_start().unwrap();
        let empty = e.composition_update(first, "").unwrap();
        assert!(!e.composition_end(empty, "").unwrap());
        assert!(e.surface.active_preedit().is_none());
        let second = e.composition_start().unwrap();
        let mark = e.composition_update(second, "中").unwrap();
        e.set_focused(false);
        assert!(!e.before_input("insertText", "late", 0).unwrap());
        e.set_focused(true);
        assert!(!e.composition_end(mark, "文").unwrap());
        assert_eq!(e.source(), "abc");
        let fresh = e.composition_start().unwrap();
        e.surface.set_selection(SelectionSet::caret(2));
        assert!(!e.composition_end(fresh, "moved").unwrap());
        assert_eq!(e.composition_ticket(), 0);
        assert!(e.before_input("insertText", "!", 0).unwrap());
        assert_eq!(e.source(), "ab!c");
        e.set_source("new").unwrap();
        assert!(!e.composition_end(fresh, "stale").unwrap());
        assert_eq!(e.source(), "new");
    }
    #[test]
    fn dom_beforeinput_dispatches_edits_words_history_and_cut() {
        let mut e = editor("");
        e.set_focused(true);
        for (kind, data, want) in [
            ("insertText", "hi🚀", "hi🚀"),
            ("deleteContentBackward", "", "hi"),
            ("insertFromPaste", " 🌏\r\n", "hi 🌏\n"),
            ("historyUndo", "", "hi"),
            ("historyRedo", "", "hi 🌏\n"),
            ("insertLineBreak", "", "hi 🌏\n\n"),
            ("insertParagraph", "", "hi 🌏\n\n\n"),
            ("insertText", "word", "hi 🌏\n\n\nword"),
            ("deleteWordBackward", "", "hi 🌏\n\n\n"),
        ] {
            assert!(e.before_input(kind, data, 0).unwrap());
            assert_eq!(e.source(), want, "{kind}");
        }
        e.select_utf16(0, 0).unwrap();
        assert!(e.before_input("deleteWordForward", "", 0).unwrap());
        assert!(e.before_input("deleteContentForward", "", 0).unwrap());
        assert_eq!(e.source(), "🌏\n\n\n");
        e.select_utf16(0, 2).unwrap();
        assert!(e.before_input("insertFromPaste", "", 0).unwrap());
        assert_eq!(e.source(), "🌏\n\n\n");
        assert!(e.before_input("deleteByCut", "", 0).unwrap());
        assert_eq!(e.source(), "\n\n\n");
        assert!(!e.before_input("formatBold", "", 0).unwrap());
    }
    #[test]
    fn mirror_selection_replacement_and_stale_publication_fences() {
        let long = "a🌿\n".repeat(9000);
        let mut e = editor(&long);
        e.set_focused(true);
        key(&mut e, "a", true, false);
        let m = e.dom_mirror();
        assert_eq!(m.absolute_selection(), [0, 36000]);
        assert!(m.origin_utf16() > 0);
        let rev0 = m.doc_rev();
        let sel0 = m.selection_gen();
        assert!(
            e.mirror_input(&m, "insertText", "你", 36000, 36000)
                .unwrap()
        );
        assert_eq!(e.source(), "你");
        let after = e.dom_mirror();
        assert!(after.doc_rev() > rev0);
        assert!(after.selection_gen() > sel0);
        assert!(
            !e.mirror_input(&m, "insertText", "late", 36000, 36000)
                .unwrap()
        );
        key(&mut e, "z", true, false);
        assert_eq!(e.source(), long);
        e.select_utf16(2_000, 2_000).unwrap();
        let m = e.dom_mirror();
        assert!(
            !e.mirror_input(
                &m,
                "insertText",
                "outside",
                m.end_utf16() + 1,
                m.end_utf16() + 1
            )
            .unwrap()
        );
        e.select_utf16(0, 0).unwrap();
        assert!(
            !e.mirror_input(&m, "insertText", "late", 2000, 2000)
                .unwrap()
        );
        assert!(!e.mirror_select(&m, 1, 1).unwrap());
        assert_eq!(e.source(), long);
    }

    #[test]
    fn typing_undo_and_clipboard_intent_are_independent_of_cursor_count() {
        use std::sync::{Arc, Mutex};
        for multi in [false, true] {
            let mut e = editor("a\nb");
            if multi {
                e.select_ranges(SelectionSet::from_ranges(
                    [SelectionRange::caret(0), SelectionRange::caret(2)],
                    0,
                    e.surface.rope(),
                ))
                .unwrap();
            }
            let kinds = Arc::new(Mutex::new(Vec::new()));
            let record = kinds.clone();
            e.surface.set_before_input_hook(move |ev| {
                record.lock().unwrap().push(ev.kind());
                fret_core::text::BeforeInputDecision::Accept
            });
            for c in ["x", "y"] {
                assert!(e.insert_text(c).unwrap());
            }
            let typed = e.source();
            assert_eq!(typed, if multi { "xya\nxyb" } else { "xya\nb" });
            assert!(e.paste_text("!").unwrap());
            key(&mut e, "z", true, false);
            assert_eq!(e.source(), typed);
            key(&mut e, "z", true, false);
            assert_eq!(e.source(), "a\nb");
            key(&mut e, "End", false, true);
            assert!(e.cut().unwrap());
            assert_eq!(
                *kinds.lock().unwrap(),
                [
                    BeforeInputKind::InsertText,
                    BeforeInputKind::InsertText,
                    BeforeInputKind::InsertPaste,
                    BeforeInputKind::DeleteByCut
                ]
            );
        }
    }

    #[test]
    fn clipped_publication_only_broadcasts_the_published_range() {
        let source = "abcd\n".repeat(16_000);
        let mut e = editor(&source);
        e.set_focused(true);
        for native in [false, true] {
            e.set_source(&source).unwrap();
            key(&mut e, "a", true, false);
            let m = e.dom_mirror();
            let origin = m.origin_utf16();
            let [p, q] = m.published().map(|v| v - origin);
            assert!(origin > 0 && p == q);
            for (a, b) in [(u32::MAX as usize, 1), (2, 1), (0, m.text().len() + 1)] {
                assert!(
                    !e.mirror_input(&m, "insertReplacementText", "!", a, b)
                        .unwrap()
                );
                assert!(!e.edit_context_update(&m, a, b, "!", 1, 1).unwrap());
            }
            assert!(
                !e.mirror_input(&m, "insertText", "!", 0, source.len())
                    .unwrap()
            );
            assert!(!e.edit_context_update(&m, p, p, "", p, q).unwrap());
            assert_eq!(e.selection_utf16(), [0, 80000]);
            assert_eq!(e.source(), source);
            if native {
                assert!(
                    e.mirror_input(&m, "insertReplacementText", "!", origin + 2, origin + 4)
                        .unwrap()
                );
            } else {
                assert!(e.edit_context_update(&m, 2, 4, "!", 3, 3).unwrap());
            }
            assert_eq!(
                e.source(),
                format!("{}!{}", &source[..origin + 2], &source[origin + 4..])
            );
            assert_eq!(e.selection_utf16(), [(origin + 3) as u32; 2]);
            key(&mut e, "z", true, false);
            let m = e.dom_mirror();
            assert_eq!(e.selection_utf16(), [0, 80000]);
            if native {
                assert!(
                    e.mirror_input(&m, "insertText", "all", origin + p, origin + q)
                        .unwrap()
                );
            } else {
                assert!(
                    e.edit_context_update(&m, p, q, "all", p + 3, p + 1)
                        .unwrap()
                );
                assert_eq!(e.selection_utf16(), [3, 1]);
            }
            assert_eq!(e.source(), "all");
        }
    }

    #[test]
    fn edit_context_validates_both_sides_and_restores_direction_on_redo() {
        let mut e = editor("a🌏b");
        e.set_focused(true);
        for [a, b] in [[1, 3], [3, 1]] {
            let m = e.dom_mirror();
            let rev = e.revision();
            for (from, to, start, end) in [
                (2, 3, 1, 1),
                (1, 2, 1, 1),
                (1, 3, 2, 3),
                (1, 3, 1, 2),
                (0, 0, 4, 4),
            ] {
                assert!(
                    e.edit_context_update(&m, from, to, "🛶", start, end)
                        .is_err()
                );
            }
            assert!(!e.edit_context_update(&m, 1, 3, "🛶", 5, 5).unwrap());
            assert_eq!(e.revision(), rev);
            assert!(e.edit_context_update(&m, 1, 3, "🛶", a, b).unwrap());
            assert_eq!(e.source(), "a🛶b");
            assert_eq!(e.selection_utf16(), [a as u32, b as u32]);
            assert!(!e.edit_context_update(&m, 0, 0, "stale", 5, 5).unwrap());
            key(&mut e, "z", true, false);
            assert_eq!(e.source(), "a🌏b");
            key(&mut e, "z", true, true);
            assert_eq!(e.selection_utf16(), [a as u32, b as u32]);
            let m = e.dom_mirror();
            let rev = e.revision();
            assert!(e.edit_context_update(&m, 1, 1, "", 0, 0).unwrap());
            assert_eq!(e.selection_utf16(), [0, 0]);
            assert_eq!(e.revision(), rev);
            e.set_source("a🌏b").unwrap();
        }
    }

    #[test]
    fn edit_context_typing_coalesces_and_maps_secondary_cursors() {
        let mut e = editor("");
        e.set_focused(true);
        for multi in [false, true] {
            if multi {
                e.set_source("a\nb").unwrap();
                e.select_ranges(SelectionSet::from_ranges(
                    [SelectionRange::caret(0), SelectionRange::caret(2)],
                    0,
                    e.surface.rope(),
                ))
                .unwrap();
            }
            for (at, text) in ["x", "y"].into_iter().enumerate() {
                let m = e.dom_mirror();
                assert!(
                    e.edit_context_update(&m, at, at, text, at + 1, at + 1)
                        .unwrap()
                );
            }
            assert_eq!(e.source(), if multi { "xya\nxyb" } else { "xy" });
            key(&mut e, "z", true, false);
            assert_eq!(e.source(), if multi { "a\nb" } else { "" });
        }
        let m = e.dom_mirror();
        assert!(e.edit_context_update(&m, 0, 1, "abc", 3, 1).unwrap());
        assert_eq!(e.selection_utf16(), [3, 1]);
        assert_eq!(
            e.surface
                .selection()
                .iter()
                .map(|s| s.head)
                .collect::<Vec<_>>(),
            [1, 4]
        );
    }

    #[test]
    fn reconversion_retargets_expands_and_cancels_without_touching_the_document() {
        let mut e = editor("abc");
        e.set_focused(true);
        for expand in [false, true] {
            for cancel in [true, false] {
                e.set_source("abc").unwrap();
                e.select_utf16(3, 3).unwrap();
                let mut t = e.composition_start().unwrap();
                if expand {
                    t = e
                        .composition_update_formatted(t, "字", 1, 1, &[], Some([1, 2]))
                        .unwrap();
                    assert_eq!(e.composition_range(), 1..2);
                }
                t = e
                    .composition_update_formatted(t, "甲", 1, 1, &[], Some([0, 3]))
                    .unwrap();
                assert_eq!(e.composition_range(), 0..3);
                assert_eq!(e.source(), "abc");
                for range in [[3, 0], [0, 4]] {
                    assert!(
                        e.composition_update_formatted(t, "乙", 1, 1, &[], Some(range))
                            .is_err()
                    );
                    assert_eq!(e.composition_ticket(), t);
                    assert_eq!(e.surface.active_preedit().unwrap().text, "甲");
                }
                assert_eq!(
                    e.composition_end(t, if cancel { "" } else { "甲" })
                        .unwrap(),
                    !cancel
                );
                assert_eq!(e.source(), if cancel { "abc" } else { "甲" });
            }
        }
    }

    #[test]
    fn first_reconversion_uses_committed_coordinates_across_the_empty_mark() {
        let mut e = editor("abc");
        e.set_focused(true);
        for (caret, range, expected) in [
            (0, [0, 3], "甲"),
            (1, [0, 3], "甲"),
            (2, [0, 3], "甲"),
            (3, [0, 3], "甲"),
            (0, [1, 3], "a甲"),
            (3, [0, 2], "甲c"),
        ] {
            for cancel in [true, false] {
                e.set_source("abc").unwrap();
                e.select_utf16(caret, caret).unwrap();
                let t = e.composition_start().unwrap();
                let t = e
                    .composition_update_formatted(t, "甲", 1, 1, &[], Some(range))
                    .unwrap();
                assert_eq!(e.composition_range(), range[0]..range[1]);
                assert_eq!(
                    e.composition_end(t, if cancel { "" } else { "甲" })
                        .unwrap(),
                    !cancel
                );
                assert!(e.composition.is_none());
                if !cancel {
                    assert_eq!(e.source(), expected);
                    key(&mut e, "z", true, false);
                }
                assert_eq!(e.source(), "abc");
                assert_eq!(e.selection_utf16(), [caret as u32; 2]);
            }
        }
    }

    #[test]
    fn partial_grapheme_reconversion_never_widens_the_committed_range() {
        for (text, ranges) in [
            ("a\u{301}b", [[1, 2], [0, 1], [1, 1]]),
            ("👩‍💻t", [[2, 3], [0, 3], [2, 2]]),
        ] {
            let mut e = editor(text);
            e.set_focused(true);
            let t = e.composition_start().unwrap();
            let t = e.composition_update(t, "old").unwrap();
            let stamp = e.composition.as_ref().unwrap().stamp;
            for range in ranges {
                assert!(
                    e.composition_update_formatted(t, "甲", 1, 1, &[], Some(range))
                        .is_err()
                );
                assert_eq!(e.composition_ticket(), t);
                assert_eq!(e.composition.as_ref().unwrap().stamp, stamp);
                assert_eq!(e.surface.active_preedit().unwrap().text, "old");
                assert_eq!(e.composition_range(), 0..0);
            }
            assert!(!e.composition_end(t, "").unwrap());
            assert_eq!(e.source(), text);
        }
    }

    #[test]
    fn truncated_replacement_snaps_hidden_endpoints_and_keeps_visible_offsets() {
        let source = "abcd\n".repeat(16_000);
        let mut e = editor(&source);
        e.set_focused(true);
        let (lo, hi) = (5001, 50003);
        for (anchor, head, text, left, right, expected) in [
            (lo, hi, "!", -1, 1, [5001, 5002]),
            (hi, lo, "!", 0, 2, [5001, 5002]),
            (lo, hi, "a\r\nb", 6, -1, [5006, 5001]),
            (hi, lo, "a\r\nb", 5, -2, [5004, 4999]),
        ] {
            e.set_source(&source).unwrap();
            e.select_utf16(anchor, head).unwrap();
            let mirror = e.dom_mirror();
            let [p, q] = mirror.published().map(|v| v - mirror.origin_utf16());
            assert_eq!(p, q);
            assert!(
                e.edit_context_update(
                    &mirror,
                    p,
                    q,
                    text,
                    p.checked_add_signed(left).unwrap(),
                    p.checked_add_signed(right).unwrap()
                )
                .unwrap()
            );
            assert_eq!(e.selection_utf16(), expected);
            assert_eq!(
                e.source(),
                format!(
                    "{}{}{}",
                    &source[..lo],
                    text.replace("\r\n", "\n"),
                    &source[hi..]
                )
            );
        }
    }

    #[test]
    fn edit_context_post_selection_maps_raw_crlf_and_unchanged_suffix() {
        let mut e = editor("");
        e.set_focused(true);
        for (source, at, raw, expected) in [
            ("", 0, [4, 4], [3, 3]),
            ("abc", 0, [4, 4], [3, 3]),
            ("abc", 0, [4, 1], [3, 1]),
            ("abc", 1, [7, 0], [6, 0]),
        ] {
            e.set_source(source).unwrap();
            let m = e.dom_mirror();
            for [a, b] in [[at + 2, at], [at, at + 2]] {
                assert!(e.edit_context_update(&m, at, at, "a\r\nb", a, b).is_err());
                assert_eq!(e.source(), source);
            }
            assert!(
                e.edit_context_update(&m, at, at, "a\r\nb", raw[0], raw[1])
                    .unwrap()
            );
            assert_eq!(
                e.source(),
                format!("{}a\nb{}", &source[..at], &source[at..])
            );
            assert_eq!(e.selection_utf16(), expected);
        }
    }

    #[test]
    fn literal_autocorrection_at_a_truncated_placeholder_preserves_hidden_text() {
        let source = "abcd\n".repeat(15_999) + "hello";
        let mut e = editor(&source);
        e.set_focused(true);
        key(&mut e, "a", true, false);
        let m = e.dom_mirror();
        assert_eq!(m.published(), [80000; 2]);
        assert!(
            !e.mirror_input(&m, "insertReplacementText", "hello", 79995, 80000)
                .unwrap()
        );
        assert!(
            !e.mirror_input(&m, "insertReplacementText", "", 80000, 80000)
                .unwrap()
        );
        assert_eq!(e.selection_utf16(), [0, 80000]);
        assert!(
            e.mirror_input(&m, "insertReplacementText", "!", 80000, 80000)
                .unwrap()
        );
        assert_eq!(e.source(), source + "!");
    }

    #[test]
    fn every_utf16_unit_shares_its_cluster_even_across_chunk_boundaries() {
        for cluster in ["e\u{301}", "👩‍💻"] {
            let text = "x\n".repeat(63) + "a" + cluster;
            let end = text.encode_utf16().count();
            for marked in [false, true] {
                let mut e = editor(if marked { "" } else { &text });
                e.set_focused(true);
                if marked {
                    let t = e.composition_start().unwrap();
                    e.composition_update_formatted(t, &text, 127, end, &[], None)
                        .unwrap();
                } else {
                    e.select_utf16(127, end).unwrap();
                }
                let bounds = e.selection_bounds();
                assert!(
                    bounds[2] > 0. && bounds[3] > 0.,
                    "{cluster} {marked} {bounds:?}"
                );
                assert_eq!(&e.character_bounds(0, 128)[127 * 4..], bounds);
                for unit in 128..end {
                    assert_eq!(&e.character_bounds(unit, end)[..4], bounds);
                }
            }
        }
    }

    #[test]
    fn committed_newlines_share_line_end_ink_with_the_selection() {
        for (text, a, b) in [
            ("a\nb", 1, 2),
            ("\n", 0, 1),
            ("\n\n", 0, 2),
            ("abc\n", 3, 4),
            ("ab\nc", 0, 4),
            ("ab\n\nc", 1, 5),
        ] {
            let mut e = editor(text);
            e.set_focused(true);
            e.select_utf16(a, b).unwrap();
            let mut union = None;
            for i in a..b {
                let r = e.character_bounds(i, i + 1);
                assert!(r[2] > 0. && r[3] > 0., "{text:?} {i} {r:?}");
                let rect = Rect::new(r[0], r[1], r[2], r[3]);
                let frame = e.surface.snapshot();
                if text.as_bytes()[i] == b'\n' {
                    let caret = frame.byte_rect(i, VisualAffinity::Downstream).unwrap();
                    assert_eq!((rect.x, rect.y), (caret.x, caret.y));
                    assert!(rect.width >= 2.);
                }
                include_rect(&mut union, rect, frame.regions().code_rect);
            }
            assert_eq!(e.selection_bounds(), rect_values(union), "{text:?}");
            e.select_utf16(b, a).unwrap();
            assert_eq!(e.selection_bounds(), rect_values(union), "{text:?}");
        }
    }

    #[test]
    fn preedit_newlines_contribute_exact_line_end_bounds_to_selection() {
        let mut e = editor("");
        e.set_focused(true);
        for (text, a, b, normalized_end) in [
            ("a\nbc", 1, 2, 2),
            ("a\nbc", 1, 3, 3),
            ("\n\n", 0, 2, 2),
            ("a\r\nbc", 1, 3, 2),
        ] {
            let t = e.composition_start().unwrap();
            let t = e
                .composition_update_formatted(t, text, a, b, &[], None)
                .unwrap();
            let glyphs = e.character_bounds(a, normalized_end).to_vec();
            let union = glyphs
                .as_chunks::<4>()
                .0
                .iter()
                .map(|r| {
                    assert!(r[2] > 0. && r[3] > 0., "{text:?} {r:?}");
                    Rect::new(r[0], r[1], r[2], r[3])
                })
                .reduce(|a, b| a.bounding_union(b).unwrap());
            assert_eq!(e.selection_bounds(), rect_values(union));
            if normalized_end - a > 1 {
                assert!(e.selection_bounds()[3] > glyphs[3]);
            }
            e.composition_end(t, "").unwrap();
        }
    }

    #[test]
    fn preedit_bounds_continue_tab_stops_across_a_multibyte_slice() {
        // The first chunk has 512 bytes and 511 columns. The next tab
        // therefore consumes one column even though its local offset is zero.
        let mut e = editor(&format!("{}中{}", "a".repeat(509), "x".repeat(3000)));
        e.set_focused(true);
        e.select_utf16(510, 510).unwrap();
        let ticket = e.composition_start().unwrap();
        e.composition_update(ticket, "\tX").unwrap();
        let rects = e.character_bounds(510, 512).to_vec();
        let frame = e.surface.snapshot();
        let (_, map, paragraph, origin) = frame
            .display_map()
            .paragraphs()
            .find(|(_, m, _, _)| m.runs().iter().any(|r| r.kind() == TransformKind::Preedit))
            .unwrap();
        assert!(map.text().unwrap().starts_with(" X"));
        for i in 0..2 {
            let rect = paragraph
                .selection_bounds(i..i + 1)
                .unwrap()
                .translated(origin)
                .intersection(frame.regions().code_rect)
                .unwrap();
            assert_eq!(
                &rects[i * 4..i * 4 + 4],
                &[rect.x, rect.y, rect.width, rect.height]
            );
        }
    }

    #[test]
    fn horizontal_scroll_reuses_preedit_shape_and_query_storage() {
        let mut e = editor("");
        e.set_focused(true);
        let ticket = e.composition_start().unwrap();
        let text = "x".repeat(4096);
        e.composition_update(ticket, &text).unwrap();
        let at = text.len() - 16;
        let initial = e.character_bounds(at, at + 1);
        let (x, output) = (initial[0], initial.as_ptr());
        let mark = e.composition.as_ref().unwrap();
        assert!(mark.ordered_row && mark.local.len() == text.len());
        let (shape, local, visible) = (mark.shape, mark.local.as_ptr(), mark.visible.as_ptr());
        for step in 1..=32 {
            assert!(e.wheel(-3., 0.));
            let r = e.character_bounds(at, at + 1);
            assert_eq!(r.as_ptr(), output);
            assert_eq!(r[0], x + 3. * step as f32);
            assert!(r[2] > 0. && r[3] > 0.);
            let mark = e.composition.as_ref().unwrap();
            assert!(mark.shape == shape && shape == Some(e.mark_shape_key()));
            assert_eq!(mark.local.as_ptr(), local);
            assert_eq!(mark.visible.as_ptr(), visible);
        }
        e.resize(280., 120., 2.).unwrap();
        e.character_bounds(at, at + 1);
        assert!(e.composition.as_ref().unwrap().shape != shape);
    }

    #[test]
    fn full_preedit_geometry_survives_window_clipping_and_reuses_visible_clusters() {
        let mut e = editor("z");
        e.resize(420., 260., 1.).unwrap();
        e.set_focused(true);
        for text in [
            "x".repeat(4096),
            "你".repeat(5500),
            "x".repeat(16500),
            "x\n".repeat(8250),
        ] {
            let len = text.encode_utf16().count();
            let t = e.composition_start().unwrap();
            let t = e
                .composition_update_formatted(t, &text, len - 1, len, &[], Some([0, 0]))
                .unwrap();
            let mark = e.composition.as_ref().unwrap();
            let cached = (mark.layout, mark.visible.as_ptr(), mark.visible.len());
            assert!(cached.2 < 256);
            #[cfg(not(target_arch = "wasm32"))]
            let start = std::time::Instant::now();
            for from in (0..len).step_by(128) {
                let to = (from + 128).min(len);
                assert_eq!(e.character_bounds(from, to).len(), 4 * (to - from));
            }
            #[cfg(not(target_arch = "wasm32"))]
            eprintln!("{len} preedit UTF-16 units in {:?}", start.elapsed());
            let mark = e.composition.as_ref().unwrap();
            assert_eq!(
                (mark.layout, mark.visible.as_ptr(), mark.visible.len()),
                cached
            );
            let last = e.character_bounds(len - 1, len + 1).to_vec();
            assert!(last[2] > 0. && last[3] > 0., "{len} {last:?}");
            assert_eq!(e.selection_bounds(), last[..4]);
            assert!(last[6] > 0. && last[7] > 0., "{len} {last:?}");
            let frame = e.surface.snapshot();
            if text.ends_with('\n') {
                assert_eq!(&last[4..], rect_values(selection_ink(frame, 0..1)));
            } else {
                assert_eq!(last[4], last[0] + last[2]);
                assert_eq!(
                    last[4],
                    frame.byte_rect(0, VisualAffinity::Downstream).unwrap().x
                );
                assert_eq!(
                    last[4] + last[6],
                    frame.byte_rect(1, VisualAffinity::Upstream).unwrap().x
                );
            }
            if text.ends_with('\n') {
                assert!(e.wheel(0., -1000.));
                assert_eq!(e.character_bounds(len - 1, len), [0.; 4]);
                assert_eq!(e.selection_bounds(), [0.; 4]);
                assert!(e.character_bounds(len - 101, len - 100)[2] > 0.);
            }
            assert!(!e.composition_end(t, "").unwrap());
            assert!(e.composition.is_none());
        }
    }

    #[test]
    fn reconversion_budget_counts_the_replacement_and_not_the_primary_selection() {
        let mut e = editor(&"a".repeat(MAX_SOURCE_BYTES));
        e.set_focused(true);
        let t = e.composition_start().unwrap();
        let t = e
            .composition_update_formatted(t, "甲", 1, 1, &[], Some([0, 3]))
            .unwrap();
        assert!(
            e.composition_update_formatted(t, "甲", 1, 1, &[], Some([0, 2]))
                .is_err()
        );
        assert_eq!(e.composition_range(), 0..3);
        assert!(e.composition_end(t, "甲").unwrap());
        assert_eq!(e.source().len(), MAX_SOURCE_BYTES);
    }

    #[test]
    fn preedit_normalizes_crlf_and_rejects_split_and_unknown_formats_atomically() {
        let mut e = editor("");
        e.set_focused(true);
        let t = e.composition_start().unwrap();
        let t = e
            .composition_update_formatted(t, "a\r\nb", 4, 4, &[0, 4, 1, 0, 3, 4, 2, 1], None)
            .unwrap();
        let TextInputProjection::Public(p) = e.projection() else {
            panic!()
        };
        assert_eq!(p.text(), "a\nb");
        assert_eq!(p.selection_utf16(), [3, 3]);
        let clauses = p.marked().unwrap().clauses();
        assert_eq!(clauses[0].range(), Utf16Range::new(0, 3));
        assert_eq!(clauses[1].range(), Utf16Range::new(2, 3));
        for raw in ["a\r\nb", "a🌏b"] {
            for (a, b) in [(2, 4), (1, 2), (5, 5)] {
                assert!(
                    e.composition_update_formatted(t, raw, a, b, &[], None)
                        .is_err()
                );
            }
            for bad in [
                &[0, 2, 0, 0][..],
                &[2, 4, 0, 1],
                &[1, 1, 0, 1],
                &[0, 5, 0, 1],
                &[0, 1, 4, 0],
                &[0, 1, 0, 2],
                &[0, 1, 0],
            ] {
                assert!(
                    e.composition_update_formatted(t, raw, 4, 4, bad, None)
                        .is_err()
                );
            }
        }
        let mark = "x".repeat(4096);
        let flat = [4095, 4096, 3, 1].repeat(65);
        assert!(
            e.composition_update_formatted(t, &mark, 4096, 4096, &flat, None)
                .is_err()
        );
        assert_eq!(e.composition_ticket(), t);
        assert_eq!(e.surface.active_preedit().unwrap().text, "a\nb");
        let next = e
            .composition_update_formatted(t, &mark, 4096, 4096, &flat[..256], None)
            .unwrap();
        assert_ne!(next, t);
        assert_eq!(e.surface.active_preedit().unwrap().text, mark);
    }

    #[test]
    fn preedit_bounds_follow_mark_selection_and_clipped_select_all() {
        let mut e = editor(&"abc\n".repeat(20_000));
        e.set_focused(true);
        key(&mut e, "a", true, false);
        let t = e.composition_start().unwrap();
        let t = e
            .composition_update_formatted(t, "你🌏好", 1, 3, &[], Some([0, 80000]))
            .unwrap();
        let glyphs = e.character_bounds(0, 4).to_vec();
        assert!(glyphs[2] > 0. && glyphs[3] > 0., "{glyphs:?}");
        assert_eq!(e.selection_bounds(), glyphs[4..8]);
        assert_eq!(glyphs[4..8], glyphs[8..12]);
        let t = e
            .composition_update_formatted(t, "你🌏好", 3, 3, &[], Some([0, 80000]))
            .unwrap();
        let [x, _, w, h] = e.selection_bounds();
        assert_eq!((x, w, h), (glyphs[12], 2., glyphs[15]));
        assert!(e.composition_end(t, "你🌏好").unwrap());
        assert_eq!(e.source(), "你🌏好");
    }

    #[test]
    fn fresh_geometry_clips_scrolled_ink_and_right_edge_without_paint() {
        let mut e =
            editor(&"a long enough line to scroll horizontally and vertically\n".repeat(100));
        e.set_focused(true);
        e.select_utf16(0, 3).unwrap();
        let before = e.selection_bounds();
        assert!(e.wheel(0., 7.));
        let after = e.selection_bounds();
        assert!(after[3] < before[3] && after[3] > 0.);
        assert!(e.wheel(0., 400.));
        assert_eq!(e.selection_bounds(), [0.; 4]);
        assert_eq!(e.character_bounds(0, 2), [0.; 8]);
        e.select_utf16(20, 20).unwrap();
        let x = e.caret_position()[0];
        let code = e.surface.snapshot().regions().code_rect;
        let width = e.bounds.width - (code.x + code.width - x) + 1.;
        e.resize(width, 120., 1.5).unwrap();
        let [left, _, w, _] = e.selection_bounds();
        let code = e.surface.snapshot().regions().code_rect;
        assert!(
            w > 0. && w < 2. && left + w <= code.x + code.width,
            "{left} {w} {code:?}"
        );
    }

    #[test]
    fn committed_bounds_use_only_the_frozen_rope_slice_on_long_documents() {
        let mut e = editor(&"ab🌏\n".repeat(16_000));
        e.set_focused(true);
        e.select_utf16(40_000, 40_000).unwrap();
        e.ensure_layout();
        let generation = e.surface.snapshot().layout_generation();
        let mut expected = vec![0.; 128 * 4];
        rope_bounds(
            e.surface.rope(),
            e.surface.snapshot(),
            40_000,
            &mut expected,
            false,
        );
        assert!(expected[2] > 0.);
        assert_eq!(e.character_bounds(40_000, 80_000), expected);
        assert_eq!(e.character_bounds(40_002, 40_003), &expected[8..12]);
        assert_eq!(e.character_bounds(40_003, 40_004), &expected[8..12]);
        assert_eq!(e.character_bounds(79_999, 80_001), [0.; 8]);
        assert_eq!(e.surface.snapshot().layout_generation(), generation);
    }

    #[test]
    fn selection_bounds_follow_the_clipped_primary_ink() {
        let mut e = editor(&"alpha beta\n".repeat(80));
        e.set_focused(true);
        e.prepare().unwrap();
        let [x, y, h] = e.caret_position();
        assert_eq!(e.selection_bounds(), [x, y, 2., h]);
        e.select_utf16(3, 25).unwrap();
        e.prepare().unwrap();
        for scroll in [0., 7.] {
            if scroll != 0. {
                assert!(e.wheel(0., scroll));
                e.prepare().unwrap();
            }
            let frame = e.surface.snapshot();
            let code = frame.regions().code_rect;
            let mut rows = Vec::new();
            frame.selection_rects(3..25, |r| rows.push(r));
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].y < code.y, scroll != 0.);
            let full = rows[0]
                .bounding_union(rows[1])
                .unwrap()
                .bounding_union(rows[2])
                .unwrap();
            let mut expected = full.intersection(code);
            for byte in [10, 21] {
                let mut caret = frame.byte_rect(byte, VisualAffinity::Downstream).unwrap();
                caret.width = 2.;
                include_rect(&mut expected, caret, code);
            }
            let r = expected.unwrap();
            assert_eq!(e.selection_bounds(), [r.x, r.y, r.width, r.height]);
        }
        assert!(e.wheel(0., 600.));
        e.prepare().unwrap();
        assert_eq!(e.selection_bounds(), [0.; 4]);
        e.select_utf16(0, 0).unwrap();
        e.prepare().unwrap();
        assert!(e.wheel(0., 600.));
        e.prepare().unwrap();
        assert_eq!(e.selection_bounds(), [0.; 4]);
    }

    #[test]
    fn regional_indicator_suffix_resynchronizes_after_projected_pairs() {
        for suffix in ["🇸🇨", "🇸🇨🇦🇬🇧🇫🇷"] {
            let mut e = editor(&format!("{suffix}X"));
            e.set_focused(true);
            let ticket = e.composition_start().unwrap();
            let ticket = e.composition_update(ticket, "🇺").unwrap();
            let end = suffix.encode_utf16().count() + 3;
            let preview = e.character_bounds(0, end).to_vec();
            assert!(preview[2] > 0.);
            assert_eq!(&preview[0..8], &preview[8..16]);
            assert_ne!(&preview[8..12], &preview[16..20]);
            for i in 0..end {
                assert_eq!(e.character_bounds(i, i + 1), &preview[i * 4..i * 4 + 4]);
            }
            assert!(e.composition_end(ticket, "🇺").unwrap());
            assert_eq!(e.character_bounds(0, end), preview);
        }
    }

    #[test]
    fn character_bounds_cover_entire_graphemes_across_composition_seams() {
        for (left, hidden, mark, right) in [
            ("e", "", "\u{301}", ""),
            ("👩", "", "\u{200d}💻", ""),
            ("🇺", "", "🇸", ""),
            ("👩", "X", "\u{200d}", "💻"),
            ("🇺", "X", "", "🇸"),
        ] {
            let mut e = editor(&format!("{left}{hidden}{right}\tX"));
            e.set_focused(true);
            let from = left.encode_utf16().count();
            e.select_utf16(from, from + hidden.len()).unwrap();
            let ticket = e.composition_start().unwrap();
            let ticket = e.composition_update(ticket, mark).unwrap();
            let cluster = format!("{left}{mark}{right}");
            let n = cluster.encode_utf16().count();
            let preview = e.character_bounds(0, n + 2).to_vec();
            assert!(preview[2] > 0., "{cluster:?} {preview:?}");
            assert!(
                preview[..n * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|r| *r == preview[..4]),
                "{cluster:?} {preview:?}"
            );
            if mark.is_empty() {
                // Browser compositionend with an empty payload cancels the preview.
                assert!(!e.composition_end(ticket, mark).unwrap());
                assert_eq!(e.source(), format!("{left}{hidden}{right}\tX"));
                e.set_source(&format!("{cluster}\tX")).unwrap();
            } else {
                assert!(e.composition_end(ticket, mark).unwrap());
            }
            assert_eq!(e.source(), format!("{cluster}\tX"));
            assert_eq!(e.character_bounds(0, n + 2), preview);
        }
    }

    #[test]
    fn formatted_mark_and_committed_characters_share_utf16_geometry() {
        let mut e = editor("abXYz");
        e.set_focused(true);
        e.select_utf16(2, 4).unwrap();
        let ticket = e.composition_start().unwrap();
        let ticket = e
            .composition_update_formatted(ticket, "你🌏好", 1, 3, &[0, 1, 1, 0, 1, 3, 3, 1], None)
            .unwrap();
        let TextInputProjection::Public(p) = e.projection() else {
            panic!()
        };
        assert_eq!(p.selection_utf16(), [3, 5]);
        let clauses = p.marked().unwrap().clauses();
        assert_eq!(clauses.len(), 2);
        assert_eq!(clauses[0].underline(), TextDecorationStyle::Dotted);
        assert_eq!(clauses[1].range(), Utf16Range::new(1, 3));
        assert_eq!(clauses[1].style(), PreeditClauseStyle::TargetSelected);
        assert_eq!(clauses[1].underline(), TextDecorationStyle::Wavy);
        e.prepare().unwrap();
        let patterns = e
            .list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::SdfQuad {
                    paint: Some(id),
                    fill,
                    ..
                } if *fill == e.surface.theme().ime_preedit_underline => e.list.quad_pattern(*id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(matches!(
            patterns.as_slice(),
            [
                QuadPattern::DottedUnderline { thickness: 1., .. },
                QuadPattern::WavyUnderline { thickness: 2., .. }
            ]
        ));
        assert_eq!(e.source(), "abXYz");
        let rects = e.character_bounds(0, 7).to_vec();
        assert_eq!(rects.len(), 28);
        assert_eq!(&rects[12..16], &rects[16..20]);
        assert_eq!(e.character_bounds(4, 5), &rects[16..20]);
        for i in [0, 1, 2, 4, 5] {
            assert!(rects[i * 4] < rects[i * 4 + 4], "{rects:?}");
            assert!(rects[i * 4 + 2] > 0. && rects[i * 4 + 3] > 0.);
        }
        assert!(e.composition_end(ticket, "你🌏好").unwrap());
        assert_eq!(e.source(), "ab你🌏好z");
        assert_eq!(e.character_bounds(0, 7), rects);
        assert_eq!(e.character_bounds(0, usize::MAX).len(), 128 * 4);
        assert!(e.character_bounds(usize::MAX, 1).is_empty());
    }

    #[test]
    fn exact_mirror_splices_survive_window_motion_and_reject_retired_input() {
        let text = "abcdefg\n".repeat(8000);
        let mut e = editor(&text);
        e.set_focused(true);
        e.select_utf16(32000, 32000).unwrap();
        let old = e.dom_mirror();
        assert!(e.wheel(0., 2400.));
        let new = e.dom_mirror();
        let at = if new.origin_utf16() > old.origin_utf16() {
            old.origin_utf16()
        } else {
            old.end_utf16() - 3
        };
        assert!(at < new.origin_utf16() || at >= new.end_utf16());
        assert!(
            e.mirror_input(&old, "insertReplacementText", "rewrite", at, at + 3)
                .unwrap()
        );
        assert_eq!(
            e.source(),
            format!("{}rewrite{}", &text[..at], &text[at + 3..])
        );
        e.select_utf16(at, at + 7).unwrap();
        let selected = e.dom_mirror();
        assert!(
            e.mirror_input(&selected, "insertReplacementText", "", at, at + 7)
                .unwrap()
        );
        assert_eq!(e.source(), format!("{}{}", &text[..at], &text[at + 3..]));
        let current = e.dom_mirror();
        let revision = e.revision();
        e.surface.set_protected(true);
        assert!(
            !e.mirror_input(&current, "insertReplacementText", "!", at, at)
                .unwrap()
        );
        assert_eq!(revision, e.revision());
    }

    #[test]
    fn dom_mirror_is_bounded_directed_and_redacted() {
        let prefix = "x\n".repeat(12000);
        let mut e = editor(&format!("{prefix}🌏z"));
        e.set_focused(true);
        e.select_utf16(prefix.len() + 2, prefix.len()).unwrap();
        let m = e.dom_mirror();
        assert!(m.text().len() <= 16384 && m.origin_utf16() > 0);
        let local = m.selection();
        assert_eq!(local[0], local[1] + 2);
        assert_eq!(m.origin_utf16() + local[1] as usize, prefix.len());
        assert!(m.caret_rect()[3] > 0.);
        assert!(e.dirty() && e.wake_pending());
        e.surface.set_protected(true);
        let hidden = e.dom_mirror();
        assert!(!e.mirror_is_current(&m));
        assert!(!e.mirror_is_current(&hidden));
        assert_eq!(hidden.text(), "");
        assert_eq!(hidden.selection(), [0, 0]);
        assert_eq!(e.caret_position(), [0.; 3]);
        assert_eq!(e.selection_bounds(), [0.; 4]);
        assert!(e.character_bounds(0, 10).is_empty());
        assert_eq!(hidden.origin_utf16(), 0);
        assert_eq!(e.selected_text(), "");
        assert_eq!(e.source(), "");
        assert_eq!(e.selection_utf16(), [0, 0]);
        assert_eq!(e.cursor_status(), "");
        assert_eq!(e.metrics(), [0; 5]);
    }

    #[test]
    fn ime_preedit_does_not_edit_until_commit() {
        let mut editor = editor("a🌿b");
        editor.select_utf16(1, 3).unwrap();
        let revision = editor.revision();
        editor.set_composition("に", None, &[], None).unwrap();
        assert_eq!(editor.source(), "a🌿b");
        assert_eq!(editor.revision(), revision);
        assert_eq!(editor.surface.active_preedit().unwrap().text, "に");
        assert!(editor.commit_composition("日本").unwrap());
        assert_eq!(editor.source(), "a日本b");
        assert!(editor.surface.active_preedit().is_none());
        key(&mut editor, "z", true, false);
        assert_eq!(editor.source(), "a🌿b");
    }

    #[test]
    fn oversized_replacements_are_atomic_including_ime_and_multicursor() {
        let mut editor = editor(&"x".repeat(MAX_SOURCE_BYTES - 1));
        let revision = editor.revision();
        assert!(editor.paste_text("é").is_err());
        assert!(editor.set_source(&"é".repeat(MAX_SOURCE_BYTES)).is_err());
        assert!(editor.replace_utf16(0, 1, "🎋").is_err());
        assert!(editor.commit_composition("日本").is_err());
        assert_eq!(editor.revision(), revision);
        assert_eq!(editor.source().len(), MAX_SOURCE_BYTES - 1);
        key(&mut editor, "a", true, false);
        assert!(
            editor
                .paste_text(&"λ".repeat(MAX_SOURCE_BYTES / 2))
                .unwrap()
        );
        assert_eq!(editor.source().len(), MAX_SOURCE_BYTES);
        editor.jump(Some(1), None, 1).unwrap();
        assert_eq!(editor.selection_utf16(), [0, 0]);

        editor
            .set_source(&format!("α\n{}", "x".repeat(MAX_SOURCE_BYTES - 4)))
            .unwrap();
        editor
            .surface
            .apply_change_set(
                &ChangeSet::empty(MAX_SOURCE_BYTES - 1),
                SelectionSet::from_ranges(
                    vec![SelectionRange::caret(0), SelectionRange::caret(3)],
                    0,
                    editor.surface.rope(),
                ),
                0,
                Default::default(),
            )
            .unwrap();
        let revision = editor.revision();
        assert!(editor.insert_text("x").is_err());
        assert!(editor.paste_text("x\ny").is_err());
        assert_eq!(editor.revision(), revision);
        assert!(editor.paste_text("x\r\n\r\n").unwrap());
        assert_eq!(editor.source().len(), MAX_SOURCE_BYTES);
    }

    #[test]
    fn diagnostics_paint_a_line_gutter_and_wavy_span_then_clear_on_edit() {
        let mut cpu = crate::frame::CpuFrame::default();
        let mut editor = editor("@fret(1)\nλ value\n");
        assert!(rasterize(&mut editor, &mut cpu));
        let revision = editor.revision();
        editor.set_diagnostics(&[10, 11, 999, 1000]).unwrap();
        assert_eq!(editor.diagnostics.len(), 1);
        assert_eq!(editor.diagnostics[0], 9..11);
        assert_eq!(editor.surface.status_snapshot().error_count, 1);
        editor.set_diagnostics(&[10, 11, 12, 15]).unwrap();
        assert_eq!(editor.surface.status_snapshot().error_count, 2);
        assert!(rasterize(&mut editor, &mut cpu));
        let ink = editor.surface.theme().syntax_error;
        let frame = editor.surface.snapshot();
        let code = frame.regions().code_rect;
        let row = frame.line_screen_y_range(1).unwrap();
        let bg = Color::from_srgb8(181, 44, 65, 21);
        let line = Rect::new(code.x, row.start, code.width, row.end - row.start);
        let highlights = editor.list.commands().iter().filter(|cmd| {
            matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. } if *fill == bg && *bounds == line)
        });
        assert_eq!(highlights.count(), 1);
        assert!(editor.list.commands().iter().any(|cmd| {
            matches!(cmd, DrawCmd::SdfQuad { paint: Some(id), .. }
                if matches!(editor.list.quad_pattern(*id), Some(QuadPattern::WavyUnderline { .. })))
        }));
        assert_eq!(editor.list.commands().iter().filter(|cmd| {
            matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. } if bounds.x == 0.0 && *fill == ink)
        }).count(), 1);
        assert_eq!(editor.revision(), revision);
        editor.insert_text("!").unwrap();
        assert_eq!(editor.surface.status_snapshot().error_count, 0);
    }

    #[test]
    fn dpi_canvas_renders_text_and_repaints_only_when_dirty() {
        let mut cpu = crate::frame::CpuFrame::default();
        let mut editor = editor("@fret(1)\n// a comment\n");
        assert!(rasterize(&mut editor, &mut cpu));
        assert_eq!(editor.size.pixels, [420, 180]);
        assert_eq!(editor.bounds, Rect::new(0.0, 0.0, 280.0, 120.0));
        assert_eq!(cpu.pixels.len(), 420 * 180 * 4);
        assert!(!editor.list.glyphs().is_empty());
        let first = cpu.pixels.clone();
        assert_eq!(&first[first.len() - 4..], &[248, 248, 250, 255]);
        assert!(!rasterize(&mut editor, &mut cpu));
        let revision = editor.revision();
        editor.set_theme(true);
        assert!(rasterize(&mut editor, &mut cpu));
        assert_eq!(&cpu.pixels[first.len() - 4..], &[20, 20, 24, 255]);
        assert_ne!(first, cpu.pixels);
        assert_eq!(editor.revision(), revision);
        assert!(!rasterize(&mut editor, &mut cpu));
        editor.resize(280.0, 120.0, 2.0).unwrap();
        assert!(rasterize(&mut editor, &mut cpu));
        assert_eq!(editor.size.pixels, [560, 240]);
        editor.resize(2500., 1200., 2.).unwrap();
        assert_eq!(editor.size.pixels[0], 4096);
        assert_eq!(Size::with_max_edge(2500., 1200., 2., 2048).pixels[0], 2048);
        assert!(editor.resize(f32::INFINITY, 100.0, 1.0).is_err());
    }

    #[test]
    fn fret_grammar_preserves_builtin_tokens_and_colors_handles() {
        use HighlightTokenKind::*;
        let source = "@fret(1) component Demo { text &label(value: $ui.ink, w: 8dp, label: \"&literal\") } // &comment";
        let mut tokens = Vec::new();
        PlaygroundGrammar.tokenize_line(source, 0, &mut |span| {
            tokens.push((&source[span.range()], span.kind))
        });
        for token in [
            ("@fret", Directive),
            ("component", Keyword),
            ("Demo", Type),
            ("&label", TokenRef),
            ("$ui.ink", TokenRef),
            ("8dp", Number),
            ("\"&literal\"", String),
            ("// &comment", Comment),
        ] {
            assert!(tokens.contains(&token), "{tokens:?}");
        }
    }
}
