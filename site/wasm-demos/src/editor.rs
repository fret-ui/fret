#![forbid(unsafe_code)]
use std::{borrow::Cow, fmt::Display, ops::Range};

use crate::frame::{PresentableFrame, Size, next_frame_source_id};
use fret_core::paint::PaintBoundsCache;
use fret_core::text::{
    BeforeInputKind, TextA11ySource, TextInputError, TextInputProjection, TextInputRequest,
    TextInputStamp, TextInputTarget, TextLayoutCache, Utf16Range,
};
use fret_editor::{
    ChangeSet, CommandId, Decoration, DiagnosticSeverity, EditorModifiers, EditorTheme, EditorView,
    EditorViewConfig, FretGrammar, HighlightSpan, HighlightTokenKind, OverviewMarker,
    RangeSetBuilder, SelectionRange, SelectionSet, SyntaxProvider, palette_color,
};
use fret_render::{Color, DamageRegion, DrawCmd, DrawList, Rect};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use web_sys::Performance;

pub(crate) const MAX_SOURCE_BYTES: usize = 256 * 1024;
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct PlaygroundEditor {
    source_id: u64,
    surface: EditorView,
    // A DOM event can only advance the publication that issued its ticket.
    ticket: u32,
    composition: Option<TextInputStamp>,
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
            config.caret_width = 1.0;
            config.caret_blink_interval_ms = 0;
            config.max_paste_expanded_bytes = MAX_SOURCE_BYTES;
        });
        let mut editor = Self {
            source_id: next_frame_source_id(),
            ticket: 0,
            composition: None,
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
        self.set_composition("")?;
        Ok(self.ticket)
    }

    pub fn composition_update(&mut self, ticket: u32, text: &str) -> Result<u32, EditorError> {
        if !self.accepts(ticket) {
            return Ok(0);
        }
        self.set_composition(text)?;
        Ok(self.ticket)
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

    /// Refresh the textarea when its excerpt slides, even without an edit.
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

    /// Apply a browser edit only to the publication the textarea was displaying.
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
        let [a, b] = [mirror.1[0] as usize, mirror.1[1] as usize];
        let covered = a.min(b) >= origin && a.max(b) <= limit;
        if !covered || (start == a.min(b) && end == a.max(b)) {
            if kind == "insertReplacementText" {
                return self.insert(data, BeforeInputKind::InsertReplacement);
            }
            if self.before_input(kind, data, 0)? {
                return Ok(true);
            }
        }
        if !covered || start < origin || end > limit || start > end {
            return Ok(false);
        }
        self.replace_utf16(start, end, data)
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
        let expected = self.stamp()?;
        let before = self.surface.revision();
        self.surface
            .apply_input(TextInputRequest::ReplaceRange {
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
    pub fn js_caret_position(&self) -> js_sys::Float32Array {
        self.caret_buffer.copy_from(&self.caret_position());
        self.caret_buffer.clone()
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
    fn refresh_composition(&mut self) -> Option<TextInputStamp> {
        let expected = self.composition?;
        let current = self
            .stamp()
            .ok()
            .filter(|&stamp| same_transaction(expected, stamp));
        // A diverged ticket must never cancel a newer mark.
        self.composition = current;
        current
    }
    fn accepts(&mut self, ticket: u32) -> bool {
        ticket == self.ticket && self.surface.is_focused() && self.refresh_composition().is_some()
    }
    fn cancel_composition(&mut self) {
        if let Some(expected) = self.refresh_composition() {
            self.composition = None;
            let _ = self
                .surface
                .apply_input(TextInputRequest::CancelComposition { expected });
            self.invalidate();
        }
    }
    fn composition_text<'a>(&self, text: &'a str) -> Result<Cow<'a, str>, EditorError> {
        let value = normalized_source(text)?;
        self.check_replacement(
            self.surface.selection().primary().range().len(),
            value.len(),
        )?;
        Ok(value)
    }
    fn set_composition(&mut self, text: &str) -> Result<(), EditorError> {
        let text = self.composition_text(text)?;
        let expected = match self.composition {
            Some(stamp) => stamp,
            None => self.stamp()?,
        };
        let end = text.encode_utf16().count();
        self.surface
            .apply_input(TextInputRequest::SetMarkedText {
                expected_target: expected.target,
                expected_content: expected.content,
                expected_composition: expected.composition,
                replace_range_utf16: None,
                text: text.as_ref().into(),
                relative_selection_utf16: [end, end],
                clauses: Vec::new(),
            })
            .map_err(editor_error)?;
        self.reveal_caret();
        self.invalidate();
        self.composition = Some(self.stamp()?);
        self.ticket = self.ticket.wrapping_add(1).max(1);
        Ok(())
    }
    fn commit_composition(&mut self, text: &str) -> Result<bool, EditorError> {
        if text.is_empty() {
            self.cancel_composition();
            return Ok(false);
        }
        let text = self
            .composition_text(text)
            .inspect_err(|_| self.cancel_composition())?;
        let expected = self
            .composition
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
        let [width, height] = self.size.viewport().size;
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

    pub fn caret_position(&self) -> [f32; 3] {
        if self.surface.a11y_meta().is_protected() {
            return [0.; 3];
        }
        let frame = self.surface.snapshot();
        frame
            .primary_caret()
            .filter(|r| r.intersection(frame.regions().code_rect).is_some())
            .map_or([0.; 3], |r| [r.x, r.y, r.height])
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
    use fret_editor::VisualAffinity;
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
                .any(|(a, b)| a[..4 * gutter] != b[..4 * gutter]),
            "must cross a gutter visibility boundary"
        );
        assert!(cpu.pixels == full.pixels);
    }

    #[test]
    fn held_wheel_resolves_on_paint_or_release_without_a_caret_query_layout() {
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
        assert_eq!(e.caret_position(), previous);
        assert_eq!(e.surface.snapshot().layout_generation(), generation);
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
            let initial = e.composition.unwrap();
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
        editor.set_composition("に").unwrap();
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
