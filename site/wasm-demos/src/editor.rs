use std::{borrow::Cow, fmt::Display, ops::Range};

use fret_core::{
    DirtyFlags, NodeId, NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, RootSizing, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_with_overlay},
    text::{BeforeInputKind, TextLayoutCache},
};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_editor::{
    ActivePreedit, ChangeSet, Decoration, DiagnosticSeverity, EditorModifiers, EditorTheme,
    EditorView, EditorViewConfig, FretGrammar, HighlightSpan, HighlightTokenKind, HistoryGroupKind,
    OverviewMarker, RangeSetBuilder, SelectionRange, SelectionSet, SyntaxProvider, TextEdit,
    palette_color,
};
use fret_render::{Color, DamageRegion, DrawList, Rect};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::{Clamped, prelude::*};
#[cfg(target_arch = "wasm32")]
use web_sys::{CanvasRenderingContext2d, ImageData, Performance};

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

#[derive(Clone, Copy, PartialEq)]
struct EditorSize {
    pixels: [u32; 2],
    scale: f32,
}

impl EditorSize {
    fn new(width: f32, height: f32, dpr: f32) -> Result<Self, EditorError> {
        if ![width, height, dpr].into_iter().all(f32::is_finite)
            || !(1.0..=16_384.0).contains(&width)
            || !(1.0..=16_384.0).contains(&height)
            || dpr <= 0.0
        {
            return Err(editor_error("Invalid editor viewport size."));
        }
        let edge = 4096.0;
        let scale = dpr.clamp(0.5, 4.0).min(edge / width.max(height));
        Ok(Self {
            pixels: [width, height].map(|side| (side * scale).round().clamp(1.0, edge) as u32),
            scale,
        })
    }

    fn viewport(self) -> ViewportMetrics {
        ViewportMetrics::new(self.pixels.map(|side| side as f32 / self.scale))
    }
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
    surface: EditorView,
    tree: UiTree,
    root: NodeId,
    bounds: Rect,
    size: EditorSize,
    text: TextLayoutCache,
    paint: PaintCache,
    list: DrawList,
    renderer: CpuUiRenderer,
    pixels: Vec<u8>,
    diagnostics: Vec<Range<usize>>,
    revision: u64,
    dirty: bool,
    dark: bool,
    #[cfg(target_arch = "wasm32")]
    performance: Option<Performance>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl PlaygroundEditor {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(width: f32, height: f32, dpr: f32, dark: bool) -> Result<Self, EditorError> {
        let size = EditorSize::new(width, height, dpr)?;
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
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Percent(100.0);
            }),
        );
        let mut editor = Self {
            surface: EditorView::with_grammar(
                "",
                Box::new(PlaygroundGrammar),
                config,
                editor_theme(dark),
            ),
            tree,
            root,
            bounds: Rect::default(),
            size,
            text: TextLayoutCache::new(),
            paint: PaintCache::new(),
            list: DrawList::new(),
            renderer: CpuUiRenderer::default(),
            pixels: Vec::new(),
            diagnostics: Vec::new(),
            revision: 0,
            dirty: true,
            dark,
            #[cfg(target_arch = "wasm32")]
            performance: web_sys::window().and_then(|window| window.performance()),
        };
        editor.layout();
        Ok(editor)
    }

    pub fn register_font(&mut self, bytes: &[u8]) -> Result<(), EditorError> {
        if self.text.register_font_bytes(bytes) == 0 {
            return Err(editor_error("Editor font registration failed."));
        }
        self.dirty = true;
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
        self.surface = surface;
        self.diagnostics.clear();
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(())
    }

    pub fn source(&self) -> String {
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
        let size = EditorSize::new(width, height, dpr)?;
        if size != self.size {
            if size.scale != self.size.scale {
                let config = self.surface.config().clone().with(|config| {
                    config.scale_factor = size.scale;
                });
                self.surface.set_config(config);
            }
            self.size = size;
            self.layout();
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
        if focused != self.surface.is_focused() {
            self.surface.set_focused(focused, self.now_ns());
            if !focused {
                self.surface.pointer_up();
                let _ = self.surface.ime_set_preedit(None);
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

    pub fn pointer_up(&mut self) {
        self.surface.pointer_up();
    }

    pub fn wheel(&mut self, dx: f64, dy: f64) -> bool {
        if !dx.is_finite() || !dy.is_finite() {
            return false;
        }
        let old = self.surface.scroll_offset();
        self.surface.scroll_by(dx, dy);
        let moved = self.surface.scroll_offset() != old;
        self.dirty |= moved;
        moved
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

    pub fn set_composition(&mut self, text: &str) -> Result<(), EditorError> {
        let primary = self.surface.selection().primary();
        let preedit = if text.is_empty() {
            None
        } else {
            let text = normalized_source(text)?;
            self.check_replacement(primary.to() - primary.from(), text.len())?;
            let end = text.len();
            Some(ActivePreedit::new(
                primary.from(),
                text.into_owned(),
                end..end,
            ))
        };
        self.surface
            .ime_set_preedit(preedit)
            .map_err(editor_error)?;
        self.reveal_caret();
        Ok(())
    }

    pub fn commit_composition(&mut self, text: &str) -> Result<bool, EditorError> {
        if text.is_empty() {
            self.set_composition("")?;
            return Ok(false);
        }
        let primary = self.surface.selection().primary();
        let text = normalized_source(text).and_then(|text| {
            self.check_replacement(primary.to() - primary.from(), text.len())?;
            Ok(text)
        });
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                self.set_composition("")?;
                return Err(error);
            }
        };
        let before = self.surface.revision();
        self.surface
            .ime_commit(&text, self.now_ns() / 1_000_000)
            .map_err(editor_error)?;
        Ok(self.finish_edit(before))
    }

    pub fn selected_text(&self) -> String {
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

    pub fn cursor_status(&self) -> String {
        let status = self.surface.status_snapshot();
        format!("Ln {}, Col {}", status.line, status.column)
    }

    pub fn selection_utf16(&self) -> Vec<u32> {
        let range = self.surface.selection().primary();
        [range.anchor, range.head]
            .map(|pos| self.surface.rope().byte_to_utf16(pos).unwrap_or_default() as u32)
            .into()
    }

    pub fn select_utf16(&mut self, anchor: usize, head: usize) -> Result<(), EditorError> {
        let range = self.utf16_range(anchor, head)?;
        self.select(range)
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
        let changes = ChangeSet::from_edits(
            self.surface.rope().len_bytes(),
            [TextEdit::replace(range.from(), range.to(), &text)],
        )
        .map_err(editor_error)?;
        let next = SelectionSet::single(SelectionRange::caret(range.from() + text.len()));
        let before = self.surface.revision();
        self.surface
            .apply_change_set(
                &changes,
                next,
                self.now_ns() / 1_000_000,
                HistoryGroupKind::Isolated,
            )
            .map_err(editor_error)?;
        Ok(self.finish_edit(before))
    }

    #[cfg(target_arch = "wasm32")]
    pub fn background_pending(&self) -> bool {
        self.surface.background_pending()
    }

    pub fn caret_position(&mut self) -> Vec<f32> {
        self.surface
            .primary_caret_rect(&mut self.text)
            .map_or_else(Vec::new, |rect| vec![rect.x, rect.y, rect.height])
    }

    #[cfg(target_arch = "wasm32")]
    pub fn render_to_canvas(
        &mut self,
        ctx: &CanvasRenderingContext2d,
    ) -> Result<bool, EditorError> {
        if !self.rasterize()? {
            return Ok(false);
        }
        let [width, height] = self.size.pixels;
        let canvas = ctx
            .canvas()
            .ok_or_else(|| editor_error("Editor canvas unavailable."))?;
        let image =
            ImageData::new_with_u8_clamped_array_and_sh(Clamped(&self.pixels), width, height)
                .map_err(|_| editor_error("Could not create editor ImageData."))?;
        if canvas.width() != width {
            canvas.set_width(width);
        }
        if canvas.height() != height {
            canvas.set_height(height);
        }
        ctx.put_image_data(&image, 0.0, 0.0)
            .map_err(|_| editor_error("Could not paint the editor canvas."))?;
        Ok(true)
    }
}

impl PlaygroundEditor {
    fn now_ns(&self) -> u64 {
        #[cfg(target_arch = "wasm32")]
        if let Some(clock) = &self.performance {
            return (clock.now() * 1_000_000.0) as u64;
        }
        0
    }

    fn layout(&mut self) {
        self.tree.layout(
            LayoutPass::new(self.size.viewport())
                .with_text(&mut self.text, self.size.scale)
                .for_root(self.root, RootSizing::Surface),
        );
        self.bounds = self.tree.bounds(self.root).unwrap_or_default();
        self.surface.set_bounds(self.bounds);
        self.dirty = true;
    }

    fn rasterize(&mut self) -> Result<bool, EditorError> {
        if self.surface.background_pending() {
            self.surface
                .advance_background_work(fret_editor::StepBudget::new(256, 65536, 65536));
            self.dirty = true;
        }
        if !self.dirty {
            return Ok(false);
        }
        let [width, height] = self.size.pixels;
        let stride = width as usize * 4;
        let len = stride * height as usize;
        self.pixels
            .try_reserve(len.saturating_sub(self.pixels.len()))
            .map_err(editor_error)?;
        self.pixels.resize(len, 0);
        self.surface.prepare_frame(self.bounds, &mut self.text);
        self.surface.mount_overlay(self.root);
        self.tree.mark_dirty(self.root, DirtyFlags::PAINT);
        extract_draw_list_with_overlay(
            &self.tree,
            self.root,
            &mut self.text,
            &mut self.paint,
            self.size.scale,
            &mut self.list,
            &mut self.surface,
        );
        self.renderer
            .render(
                &self.list,
                CpuTarget {
                    pixels: &mut self.pixels,
                    width,
                    height,
                    stride,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: self.size.scale,
                },
                DamageRegion::FULL,
                &self.text,
            )
            .map_err(editor_error)?;
        self.dirty = self.surface.background_pending();
        Ok(true)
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
        self.dirty = true;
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
        if !self.diagnostics.is_empty() {
            self.diagnostics.clear();
            self.refresh_diagnostics();
        }
        self.reveal_caret();
        true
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
        let mut editor = editor(&"alpha beta\n".repeat(30));
        assert!(editor.rasterize().unwrap());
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
        let mut editor = editor("@fret(1)\nλ value\n");
        assert!(editor.rasterize().unwrap());
        let revision = editor.revision();
        editor.set_diagnostics(&[10, 11, 999, 1000]).unwrap();
        assert_eq!(editor.diagnostics.len(), 1);
        assert_eq!(editor.diagnostics[0], 9..11);
        assert_eq!(editor.surface.status_snapshot().error_count, 1);
        editor.set_diagnostics(&[10, 11, 12, 15]).unwrap();
        assert_eq!(editor.surface.status_snapshot().error_count, 2);
        assert!(editor.rasterize().unwrap());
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
        let mut editor = editor("@fret(1)\n// a comment\n");
        assert!(editor.rasterize().unwrap());
        assert_eq!(editor.size.pixels, [420, 180]);
        assert_eq!(editor.bounds, Rect::new(0.0, 0.0, 280.0, 120.0));
        assert_eq!(editor.pixels.len(), 420 * 180 * 4);
        assert!(!editor.list.glyphs().is_empty());
        let first = editor.pixels.clone();
        assert_eq!(&first[first.len() - 4..], &[248, 248, 250, 255]);
        assert!(!editor.rasterize().unwrap());
        let revision = editor.revision();
        editor.set_theme(true);
        assert!(editor.rasterize().unwrap());
        assert_eq!(&editor.pixels[first.len() - 4..], &[20, 20, 24, 255]);
        assert_ne!(first, editor.pixels);
        assert_eq!(editor.revision(), revision);
        assert!(!editor.rasterize().unwrap());
        editor.resize(280.0, 120.0, 2.0).unwrap();
        assert!(editor.rasterize().unwrap());
        assert_eq!(editor.size.pixels, [560, 240]);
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
