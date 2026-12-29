//! Frozen hit testing and pointer/visual cursor interaction.
use super::*;

const MAX_RETAINED_WORD_SCRATCH: usize = 4096;

pub(super) struct CaretBlink {
    pub(super) focused: bool,
    pub(super) caret_blink_visible: bool,
    pub(super) last_blink_ns: u64,
}
pub(super) struct PointerState {
    pub(super) drag_mode: DragMode,
    pub(super) drag_rehit_pending: bool,
    pub(super) last_pointer_pos: Option<[f32; 2]>,
    pub(super) minimap_interaction: MinimapInteraction,
}
use fret_core::text::Affinity;

// Wrapped row identity does not shift as estimates of preceding chunks converge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct VisualRow {
    line: usize,
    chunk: usize,
    sub: usize,
}

impl PreparedViewportSnapshot {
    /// Topmost interactive layer at this point, below built-in completions.
    pub fn hit_test_overlay(&self, pos: [f32; 2]) -> Option<OverlayHitRegion> {
        if !rect_contains(self.regions.surface_bounds, pos) || self.completion.hit(pos).is_some() {
            return None;
        }
        self.hits
            .iter()
            .rev()
            .find(|h| rect_contains(h.bounds(), pos))
            .copied()
    }
    /// Resolve a point against this publication without measuring or changing cache order.
    pub fn hit_test(&self, pos: [f32; 2]) -> EditorViewHit {
        let r = self.regions;
        if !rect_contains(r.surface_bounds, pos) {
            return EditorViewHit::Outside;
        }
        if let Some(i) = self.completion.hit(pos) {
            return EditorViewHit::Completion(i);
        }
        if let Some(hit) = self.hit_test_overlay(pos) {
            return EditorViewHit::Overlay(hit);
        }
        self.document_hit(pos)
    }
    fn document_hit(&self, pos: [f32; 2]) -> EditorViewHit {
        let r = self.regions;
        if rect_contains(r.minimap_rect, pos) {
            return EditorViewHit::Minimap {
                scroll_y: self.minimap.scroll_y_for_thumb_top(pos[1]),
                doc_line: self
                    .minimap_lines
                    .get(
                        self.minimap
                            .visible_row_at_code_y(pos[1])
                            .saturating_sub(self.minimap.first_sampled_row),
                    )
                    .copied()
                    .unwrap_or_default(),
            };
        }
        if self
            .bands
            .iter()
            .any(|b| rect_contains(b.clipped_rect(), pos))
        {
            return EditorViewHit::Outside;
        }
        if pos[0] < r.code_rect.x {
            let Some(row) = self.gutter_at(pos[1]) else {
                return EditorViewHit::Outside;
            };
            let doc_line = row.line;
            return if rect_contains(r.fold_column_rect, pos)
                && row.foldable
                && pos[1] < row.first.y + row.first.height
            {
                EditorViewHit::GutterFoldChevron {
                    doc_line,
                    collapsed: row.collapsed,
                }
            } else {
                EditorViewHit::GutterLineNumber { doc_line }
            };
        }
        let Some(s) = self.nearest(pos) else {
            // A horizontally exhausted logical row still owns its entire code strip.
            let Some(row) = self.gutter_at(pos[1]) else {
                return EditorViewHit::Outside;
            };
            return EditorViewHit::Text {
                byte: self.rope.line_content_range(row.line).unwrap().end,
                doc_line: row.line,
                visual_line: 0,
                inside_text: false,
                affinity: VisualAffinity::Upstream,
            };
        };
        let doc_line = s.line;
        let Some(hit) = s.hit(pos) else {
            return EditorViewHit::Outside;
        };
        if let Some(fold) = s.fold
            && s.map
                .runs
                .iter()
                .any(|v| v.kind == TransformKind::Fold && v.display.contains(&hit.byte_offset))
        {
            return EditorViewHit::FoldPlaceholder { doc_line, fold };
        }
        let affinity = if hit.affinity == Affinity::Upstream {
            VisualAffinity::Upstream
        } else {
            VisualAffinity::Downstream
        };
        let byte = s
            .map
            .transform_to_doc(
                DisplayByte(hit.byte_offset),
                if affinity == VisualAffinity::Upstream {
                    Bias::Left
                } else {
                    Bias::Right
                },
            )
            .0;
        EditorViewHit::Text {
            byte: byte.min(s.source.end),
            affinity,
            doc_line,
            visual_line: s.visual_start + hit.line_index,
            inside_text: hit.is_inside,
        }
    }
}
impl EditorView {
    /// Query a visual line in the prepared viewport.
    pub fn first_visual_line_rect(
        &mut self,
        line: usize,
        cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        self.ensure_frame(cache);
        self.frame
            .gutter
            .iter()
            .find(|row| row.line == line)
            .map(|row| row.first)
    }
    /// Fold indicator aligned to the first visual row.
    pub fn fold_chevron_rect(&mut self, line: usize, cache: &mut TextLayoutCache) -> Option<Rect> {
        let r = self.first_visual_line_rect(line, cache)?;
        Some(compute_fold_chevron_rect(
            self.frame.regions.fold_column_rect,
            r,
        ))
    }
    /// Exact resident caret or estimated scroll destination outside the viewport.
    pub fn byte_rect(
        &mut self,
        byte: usize,
        affinity: VisualAffinity,
        cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        self.ensure_frame(cache);
        self.work.queried_slice = None;
        self.frame
            .byte_rect(byte, affinity)
            .or_else(|| self.query_slice(byte, affinity, cache))
            .or_else(|| self.estimate(byte))
    }
    /// Primary insertion point, including uncommitted preedit text.
    pub fn primary_caret_rect(&mut self, cache: &mut TextLayoutCache) -> Option<Rect> {
        self.ensure_frame(cache);
        self.focus_rect()
            .or(self.frame.caret)
            .or_else(|| self.estimate(self.focus_endpoint().0))
    }
    /// Bounds of visible primary fragments.
    pub fn selection_bounds(&mut self, cache: &mut TextLayoutCache) -> Option<Rect> {
        self.ensure_frame(cache);
        let mut bounds: Option<Rect> = None;
        self.frame.selection_rects(self.frame.primary.range(), |r| {
            bounds = bounds.and_then(|b| b.bounding_union(r)).or(Some(r))
        });
        bounds
    }
    /// Query the last frozen overlay targets without changing document state.
    pub fn hit_test_overlay(&self, point: [f32; 2]) -> Option<OverlayHitRegion> {
        self.snapshot().hit_test_overlay(point)
    }
    /// Host pointer query.
    pub fn hit_test(&mut self, pos: [f32; 2], cache: &mut TextLayoutCache) -> EditorViewHit {
        self.ensure_frame(cache);
        self.frame.hit_test(pos)
    }
    /// Host metadata for a visible inlay.
    pub fn inlay_hit(&mut self, pos: [f32; 2], cache: &mut TextLayoutCache) -> Option<&InlayHint> {
        self.ensure_frame(cache);
        let s = self.frame.nearest(pos)?;
        let r = s.map.runs.iter().find(|r| {
            r.hint.is_some()
                && s.paragraph
                    .selection_bounds(r.display.clone())
                    .is_some_and(|b| rect_contains(b.translated(s.origin), pos))
        })?;
        self.ide.hints.get(r.hint?)
    }
    /// Logical token and screen bounds excluding synthetic fragments.
    pub fn hovered_token_rect(
        &mut self,
        pos: [f32; 2],
        cache: &mut TextLayoutCache,
    ) -> Option<(Range<usize>, Rect)> {
        self.ensure_frame(cache);
        let s = self.frame.nearest(pos)?;
        for run in s.map.runs.iter().filter(|r| !r.is_source()) {
            let mut inside = false;
            s.paragraph.selection_rects(run.display.clone(), |r| {
                inside |= rect_contains(r.translated(s.origin), pos)
            });
            if inside {
                return None;
            }
        }
        let EditorViewHit::Text {
            byte,
            inside_text: true,
            ..
        } = self.frame.hit_test(pos)
        else {
            return None;
        };
        let word = word_range_at(&self.frame.rope, byte)?;
        let run = s.map.runs.iter().find(|r| {
            r.is_source()
                && r.doc.start <= byte
                && byte <= r.doc.end
                && r.doc.start < word.end
                && word.start < r.doc.end
        })?;
        let range = word.start.max(run.doc.start)..word.end.min(run.doc.end);
        let rect = s
            .paragraph
            .selection_bounds(s.map.interval(range.clone()))?
            .translated(s.origin);
        Some((range, rect))
    }
    fn word_range_at_byte(&mut self, byte: usize) -> Range<usize> {
        word_range_at_into(&self.rope, byte, &mut self.work.word_scratch)
            .unwrap_or(byte..next_grapheme_boundary_rope(&self.rope, byte))
    }
    /// Route normalized wheel input through frozen popup geometry, then the
    /// document. Return only the signed remainder available to ancestors.
    pub fn scroll_at(&mut self, point: [f32; 2], delta: [f32; 2]) -> [f32; 2] {
        let mut rest = delta.map(|d| if d.is_finite() { d } else { 0. });
        if !self.is_attached() {
            return rest;
        }
        self.dismiss_expired_completion();
        let published = self.published_completion.get().and_then(|m| m.hit(point));
        let current = self.frame.completion.hit_identity(point);
        if published.is_some() || current.is_some() {
            let Some((batch, _)) = published else {
                return rest;
            };
            let Some(session) = &mut self.ide.completion else {
                return rest;
            };
            if session.batch_gen != batch || current.map(|hit| hit.0) != Some(batch) {
                return rest;
            }
            if rest[1] != 0. {
                let key = if rest[1] > 0. {
                    IdeKey::Down
                } else {
                    IdeKey::Up
                };
                if session.navigate(key, 1) {
                    self.ide.generations.completion_gen += 1;
                    self.needs_layout = true;
                    rest[1] = 0.;
                }
            }
        } else if let Some(hit) = self.frame.hit_test_overlay(point)
            && hit.attachment == self.input.session
            && let Some((_, _, layer)) = self
                .extensions
                .layers
                .iter_mut()
                .find(|(id, _, _)| Some(*id) == hit.layer())
        {
            let offered = layer.wheel(hit, rest);
            let remaining = std::array::from_fn(|i| {
                if offered[i].is_finite() {
                    offered[i].clamp(rest[i].min(0.), rest[i].max(0.))
                } else {
                    rest[i]
                }
            });
            self.needs_layout |= remaining != rest;
            rest = remaining;
        }
        let (x, y) = self.scroll_offset();
        self.scroll_by(rest[0].into(), rest[1].into());
        let moved = [(self.scroll_x - x) as f32, (self.scroll_y - y) as f32];
        std::array::from_fn(|i| rest[i] - moved[i].clamp(rest[i].min(0.), rest[i].max(0.)))
    }
    /// Handles pointer press: single click, double-click word, triple-click line, `Shift+Click`
    /// extend, `Ctrl/Cmd+Click` multi-cursor add/toggle, `Alt+Click` rectangular column anchor,
    /// gutter line select, gutter fold toggle, fold placeholder unfold, and minimap jump/scrub.
    pub fn pointer_down(
        &mut self,
        pos: [f32; 2],
        click_count: u8,
        modifiers: EditorModifiers,
        now_ns: u64,
        text_cache: &mut TextLayoutCache,
    ) -> EditorInputOutcome {
        self.cancel_selection_drag();
        self.last_commit_result = None;
        let painted_row = self.published_completion.get().and_then(|m| m.hit(pos));
        // A press can refer to the last painted menu while preedit is starting.
        if self.active_preedit().is_some() && painted_row.is_some() {
            return EditorInputOutcome {
                press_owner: PointerPressOwner::Completion,
                handled: true,
                ..Default::default()
            };
        }
        let painted = (self.frame.layout_generation() != 0)
            .then(|| self.frame.hit_test_overlay(pos))
            .flatten();
        self.ensure_frame(text_cache);
        self.pointer.drag_mode = DragMode::None;
        self.pointer.minimap_interaction.pointer_up();
        if painted_row != self.frame.completion.hit_identity(pos)
            || painted_row.is_some_and(|(batch, _)| {
                self.ide
                    .completion
                    .as_ref()
                    .is_none_or(|s| s.batch_gen != batch)
            })
        {
            return EditorInputOutcome {
                press_owner: PointerPressOwner::Completion,
                handled: true,
                needs_repaint: true,
                ..Default::default()
            };
        }
        let identity = |h: OverlayHitRegion| (h.layer(), h.id(), h.action());
        if let Some(hit) = painted
            && self.frame.hit_test_overlay(pos).map(identity) != Some(identity(hit))
        {
            return EditorInputOutcome {
                handled: true,
                needs_repaint: true,
                ..Default::default()
            };
        }
        if let Some((_, row)) = painted_row
            && let Some(session) = &mut self.ide.completion
            && session.item(row).is_some()
        {
            let selected = session.selected_index();
            session.select_row(row);
            self.needs_layout = true;
            let previous = self.input.selection_gen;
            let _receipt = self.commit_completion_with_outcome(now_ns / 1_000_000);
            if let Some(session) = &mut self.ide.completion {
                session.select_row(selected);
            }
            let changed = self.input.selection_gen != previous;
            return EditorInputOutcome {
                press_owner: PointerPressOwner::Completion,
                handled: true,
                needs_repaint: true,
                selection_changed: changed,
                ..Default::default()
            };
        }
        if let Some(hit) = self.hit_test_overlay(pos) {
            self.pointer.drag_mode = DragMode::Overlay(hit);
            self.needs_layout |= self.pointer.minimap_interaction.is_hovered();
            self.pointer.minimap_interaction = Default::default();
            return EditorInputOutcome {
                press_owner: PointerPressOwner::Overlay(hit.action()),
                handled: true,
                overlay_action: Some(hit.action()),
                ..Default::default()
            };
        }
        self.ide.generations.completion_gen += 1;
        self.ide.completion = None;
        self.ide.snippet = SnippetSession::default();
        self.pointer.last_pointer_pos = Some(pos);
        self.set_focused(true, now_ns);
        self.cancel_preedit();
        let regions = self.frame.regions;

        // Minimap click-to-jump / drag-to-scrub (exact row lookup on code density clicks!).
        if self.config.show_minimap && rect_contains(regions.minimap_rect, pos) {
            let metrics = self.frame.minimap;
            let view_h = metrics.viewport_height;
            self.needs_layout = true;
            let next_scroll = {
                let extents = self.viewport.extents();
                self.pointer
                    .minimap_interaction
                    .pointer_down_with_row_mapper(pos, metrics, self.scroll_y, |vis_row| {
                        let row_top = extents.line_offset(vis_row);
                        let row_h = f64::from(extents.line_height(vis_row));
                        (row_top + row_h * 0.5 - view_h * 0.5).max(0.0)
                    })
            };
            if let Some(next_scroll) = next_scroll {
                self.pointer.drag_mode = DragMode::Minimap;
                self.set_scroll(self.scroll_x, next_scroll);
                return EditorInputOutcome {
                    press_owner: PointerPressOwner::Minimap,
                    handled: true,
                    needs_repaint: true,
                    selection_changed: false,
                    scroll_changed: true,
                    overlay_action: None,
                    folds_changed: false,
                };
            }
        }

        let hit = self.hit_test(pos, text_cache);
        for ((_, column), rect) in self.extensions.columns.iter_mut().zip(&self.frame.columns) {
            if rect_contains(*rect, pos)
                && let Some(s) = self.frame.gutter_at(pos[1])
                && column.on_click(&self.frame, s.line, pos)
            {
                return EditorInputOutcome {
                    press_owner: PointerPressOwner::Gutter,
                    handled: true,
                    needs_repaint: true,
                    ..Default::default()
                };
            }
        }
        match hit {
            EditorViewHit::GutterFoldChevron { doc_line, .. } => {
                let toggled = self.toggle_fold_at(doc_line);
                self.pointer.drag_mode = DragMode::None;
                EditorInputOutcome {
                    press_owner: PointerPressOwner::Gutter,
                    handled: true,
                    needs_repaint: toggled,
                    selection_changed: false,
                    scroll_changed: toggled,
                    overlay_action: None,
                    folds_changed: toggled,
                }
            }
            EditorViewHit::FoldPlaceholder { doc_line, .. } => {
                let toggled = self.toggle_fold_at(doc_line);
                self.pointer.drag_mode = DragMode::None;
                EditorInputOutcome {
                    press_owner: PointerPressOwner::Text,
                    handled: true,
                    needs_repaint: toggled,
                    selection_changed: false,
                    scroll_changed: toggled,
                    overlay_action: None,
                    folds_changed: toggled,
                }
            }
            EditorViewHit::GutterLineNumber { doc_line } => {
                if let Some(range) = self.visible_line_range(doc_line) {
                    self.set_selection(SelectionSet::single(SelectionRange::new(
                        range.start,
                        range.end,
                    )));
                    self.pointer.drag_mode = DragMode::Line {
                        anchor_line: doc_line,
                    };
                    return EditorInputOutcome {
                        press_owner: PointerPressOwner::Gutter,
                        handled: true,
                        needs_repaint: true,
                        selection_changed: true,
                        scroll_changed: false,
                        overlay_action: None,
                        folds_changed: false,
                    };
                }
                EditorInputOutcome::default()
            }
            EditorViewHit::Text {
                byte,
                affinity,
                doc_line,
                ..
            } => {
                let code_origin_x =
                    regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
                let doc_x = (pos[0] - code_origin_x).max(0.0);

                if modifiers.alt && click_count == 1 {
                    self.set_selection(SelectionSet::single(
                        SelectionRange::caret(byte)
                            .with_affinity(affinity)
                            .with_goal_x(Some(doc_x)),
                    ));
                    self.pointer.drag_mode = DragMode::Column {
                        anchor_doc_x: doc_x,
                        anchor: self
                            .pointer_row(pos)
                            .expect("text hit has a resident visual row"),
                    };
                } else if modifiers.primary && click_count == 1 {
                    // Toggle existing cursor at `byte` if >1 cursors, else add a new cursor.
                    let existing_idx = self
                        .selection()
                        .ranges()
                        .iter()
                        .position(|r| r.is_collapsed() && r.head == byte);
                    if let Some(idx) = existing_idx
                        && self.selection().len() > 1
                    {
                        let remaining = self
                            .selection()
                            .ranges()
                            .iter()
                            .enumerate()
                            .filter_map(|(i, &r)| (i != idx).then_some(r));
                        let next_primary = idx.saturating_sub(1);
                        let set = SelectionSet::from_ranges(remaining, next_primary, self.rope());
                        self.set_selection(set);
                    } else {
                        self.set_selection(self.selection.add_cursor_at(
                            &self.rope,
                            byte,
                            Some(doc_x),
                        ));
                    }
                    self.pointer.drag_mode = DragMode::None;
                } else if modifiers.shift && click_count == 1 {
                    let anchor = self.selection().primary().anchor;
                    self.set_selection(SelectionSet::single(
                        SelectionRange::new(anchor, byte)
                            .with_affinity(affinity)
                            .with_goal_x(Some(doc_x)),
                    ));
                    self.pointer.drag_mode = DragMode::Char {
                        anchor_byte: anchor,
                    };
                } else if click_count >= 3 {
                    let line_range = self.visible_line_range(doc_line).unwrap_or(byte..byte);
                    self.set_selection(SelectionSet::single(SelectionRange::new(
                        line_range.start,
                        line_range.end,
                    )));
                    self.pointer.drag_mode = DragMode::Line {
                        anchor_line: doc_line,
                    };
                } else if click_count == 2 {
                    let word = self.word_range_at_byte(byte);
                    self.set_selection(SelectionSet::single(SelectionRange::new(
                        word.start, word.end,
                    )));
                    self.pointer.drag_mode = DragMode::Word {
                        anchor_start: word.start,
                        anchor_end: word.end,
                    };
                } else {
                    self.set_selection(SelectionSet::single(
                        SelectionRange::caret(byte)
                            .with_affinity(affinity)
                            .with_goal_x(Some(doc_x)),
                    ));
                    self.pointer.drag_mode = DragMode::Char { anchor_byte: byte };
                }
                EditorInputOutcome {
                    press_owner: PointerPressOwner::Text,
                    handled: true,
                    needs_repaint: true,
                    selection_changed: true,
                    scroll_changed: false,
                    overlay_action: None,
                    folds_changed: false,
                }
            }
            EditorViewHit::Completion(_)
            | EditorViewHit::Overlay(_)
            | EditorViewHit::Minimap { .. }
            | EditorViewHit::Outside => EditorInputOutcome::default(),
        }
    }

    /// Handles pointer motion: updates char/word/line drag selection, `Alt+Drag` rectangular
    /// column selection, drag edge auto-scroll, and minimap scrubbing.
    pub fn pointer_move(
        &mut self,
        pos: [f32; 2],
        text_cache: &mut TextLayoutCache,
    ) -> EditorInputOutcome {
        self.pointer.drag_rehit_pending = false;
        self.pointer.last_pointer_pos = Some(pos);
        // A peer may have edited the document between two pointer events,
        // without invalidating this view's local layout yet.
        if self.pointer.drag_mode.selecting() && !self.needs_layout {
            self.synchronize();
        }
        self.ensure_frame(text_cache);
        let regions = self.frame.regions;

        if let Some(r) = self.captured_overlay() {
            return EditorInputOutcome {
                handled: true,
                overlay_action: Some(r.action()),
                ..Default::default()
            };
        }
        if self.pointer.drag_mode == DragMode::None
            && (self.hit_test_overlay(pos).is_some() || self.frame.completion.hit(pos).is_some())
        {
            let hovered = self.pointer.minimap_interaction.is_hovered();
            self.pointer.minimap_interaction = Default::default();
            self.needs_layout |= hovered;
            return EditorInputOutcome {
                handled: true,
                needs_repaint: hovered,
                ..Default::default()
            };
        }
        if self.pointer.drag_mode == DragMode::Minimap {
            if let Some(next_scroll) = self
                .pointer
                .minimap_interaction
                .pointer_move(pos, self.frame.minimap)
            {
                self.set_scroll(self.scroll_x, next_scroll);
                return EditorInputOutcome {
                    handled: true,
                    needs_repaint: true,
                    selection_changed: false,
                    scroll_changed: true,
                    press_owner: PointerPressOwner::None,
                    overlay_action: None,
                    folds_changed: false,
                };
            }
            return EditorInputOutcome::default();
        }

        if self.config.show_minimap && self.pointer.drag_mode == DragMode::None {
            let prev_hover = self.pointer.minimap_interaction.is_hovered();
            let _ = self
                .pointer
                .minimap_interaction
                .pointer_move(pos, self.frame.minimap);
            if prev_hover != self.pointer.minimap_interaction.is_hovered() {
                self.needs_layout = true;
                return EditorInputOutcome {
                    handled: false,
                    needs_repaint: true,
                    selection_changed: false,
                    scroll_changed: false,
                    press_owner: PointerPressOwner::None,
                    overlay_action: None,
                    folds_changed: false,
                };
            }
        }

        if self.pointer.drag_mode == DragMode::None {
            return EditorInputOutcome::default();
        }

        // Edge auto-scroll when dragging past code viewport edges.
        let scroll_changed = self.apply_drag_edge_scroll(pos, regions.code_rect, 16.0);
        let selection_changed = if scroll_changed {
            self.sync_drag_selection(text_cache)
        } else {
            self.update_drag_selection(text_cache)
        };
        EditorInputOutcome {
            handled: true,
            needs_repaint: selection_changed || scroll_changed,
            selection_changed,
            scroll_changed,
            press_owner: PointerPressOwner::None,
            overlay_action: None,
            folds_changed: false,
        }
    }

    /// Drives continuous drag edge-scrolling when the pointer is held outside `code_rect`.
    pub fn tick_drag_edge_scroll(
        &mut self,
        dt_ms: f32,
        text_cache: &mut TextLayoutCache,
    ) -> EditorInputOutcome {
        if !self.pointer.drag_mode.selecting() {
            return EditorInputOutcome::default();
        }
        let Some(pos) = self.pointer.last_pointer_pos else {
            return EditorInputOutcome::default();
        };
        let regions = self.layout_regions();
        let scroll_changed = self.apply_drag_edge_scroll(pos, regions.code_rect, dt_ms.max(1.0));
        if !scroll_changed {
            return EditorInputOutcome::default();
        }
        let selection_changed = self.sync_drag_selection(text_cache);
        EditorInputOutcome {
            handled: true,
            needs_repaint: true,
            selection_changed,
            scroll_changed: true,
            press_owner: PointerPressOwner::None,
            overlay_action: None,
            folds_changed: false,
        }
    }

    /// Ends any active drag selection or minimap scrub.
    pub fn pointer_up(&mut self) {
        self.release_pointer();
    }
    /// Release the current capture, returning the still live overlay action, if any.
    pub fn release_pointer(&mut self) -> Option<OverlayHitRegion> {
        let _ = self.try_flush_selection();
        let captured = self.captured_overlay();
        self.cancel_selection_drag();
        self.needs_layout |= self.pointer.drag_mode == DragMode::Minimap;
        self.pointer.drag_mode = DragMode::None;
        self.pointer.minimap_interaction.pointer_up();
        captured
    }
    /// Current overlay drag owner, fenced to this attachment and publication.
    pub fn captured_overlay(&self) -> Option<OverlayHitRegion> {
        if let DragMode::Overlay(r) = self.pointer.drag_mode
            && self.input.session == r.attachment
            && self.snapshot().layout_generation() == r.generation
        {
            Some(r)
        } else {
            None
        }
    }

    fn apply_drag_edge_scroll(&mut self, pos: [f32; 2], code_rect: Rect, dt_ms: f32) -> bool {
        let scale = f64::from(dt_ms / 16.0).clamp(0.1, 4.0);
        let mut dy = 0.0;
        let mut dx = 0.0;
        if pos[1] < code_rect.y {
            dy = -f64::from((code_rect.y - pos[1]).min(120.0)) * 0.5 * scale;
        } else if pos[1] > code_rect.y + code_rect.height {
            dy = f64::from((pos[1] - (code_rect.y + code_rect.height)).min(120.0)) * 0.5 * scale;
        }
        if !self.config.word_wrap {
            if pos[0] < code_rect.x {
                dx = -f64::from((code_rect.x - pos[0]).min(120.0)) * 0.5 * scale;
            } else if pos[0] > code_rect.x + code_rect.width {
                dx = f64::from((pos[0] - (code_rect.x + code_rect.width)).min(120.0)) * 0.5 * scale;
            }
        }
        if dx == 0.0 && dy == 0.0 {
            return false;
        }
        let prev = (self.scroll_x, self.scroll_y);
        self.scroll_by(dx, dy);
        (self.scroll_x, self.scroll_y) != prev
    }

    /// Resolve a held pointer after scrolling, before reading or releasing the selection.
    /// Normal frame preparation already does this. Returns whether the selection changed.
    pub fn sync_drag_selection(&mut self, text_cache: &mut TextLayoutCache) -> bool {
        let _ = self.try_flush_selection();
        if !self.pointer.drag_rehit_pending {
            return false;
        }
        let previous = self.input.selection_gen;
        self.ensure_frame(text_cache);
        self.input.selection_gen != previous
    }

    fn clamped_code_pos(&self, pos: [f32; 2], code_rect: Rect) -> [f32; 2] {
        let Rect {
            x,
            y,
            width,
            height,
        } = code_rect;
        [
            pos[0].clamp(x, (x + width - 1.).max(x)),
            pos[1].clamp(y, (y + height - 1.).max(y)),
        ]
    }

    pub(super) fn cancel_selection_drag(&mut self) {
        if matches!(self.pointer.drag_mode, DragMode::Word { .. })
            && self.work.word_scratch.capacity() > MAX_RETAINED_WORD_SCRATCH
        {
            self.work.word_scratch = String::new();
        }
        if self.pointer.drag_mode.selecting() {
            self.pointer.drag_mode = DragMode::None;
        }
        self.pointer.drag_rehit_pending = false;
    }

    // Adjacent visible rows delimit an entire collapsed unit, including nested folds.
    fn visible_line_range(&self, line: usize) -> Option<Range<usize>> {
        let folds = self.viewport.folds();
        let row = folds.doc_line_to_visible(line);
        let start = self.rope.line_start_byte(folds.visible_line_to_doc(row))?;
        let end = self
            .rope
            .line_start_byte(folds.visible_line_to_doc(row + 1))
            .unwrap_or(self.rope.len_bytes());
        Some(start..end)
    }

    // Hit the settled projection without issuing a new selection command.
    pub(super) fn update_drag_selection(&mut self, text_cache: &mut TextLayoutCache) -> bool {
        let Some(raw) = self.pointer.last_pointer_pos else {
            return false;
        };
        let regions = self.frame.regions;
        let pos = self.clamped_code_pos(raw, regions.code_rect);
        self.work.move_tagged.clear();
        match self.pointer.drag_mode {
            DragMode::Char { anchor_byte } => {
                if let EditorViewHit::Text { byte, affinity, .. } = self.frame.document_hit(pos) {
                    self.work.move_tagged.push((
                        SelectionRange::new(anchor_byte, byte).with_affinity(affinity),
                        true,
                    ));
                }
            }
            DragMode::Word {
                anchor_start,
                anchor_end,
            } => {
                if let EditorViewHit::Text { byte, .. } = self.frame.document_hit(pos) {
                    let word = self.word_range_at_byte(byte);
                    let range = if word.start < anchor_start {
                        SelectionRange::new(anchor_end, word.start)
                    } else {
                        SelectionRange::new(anchor_start, word.end.max(anchor_end))
                    };
                    self.work.move_tagged.push((range, true));
                }
            }
            DragMode::Line { anchor_line } => {
                if let Some(doc_line) = self.frame.gutter_drag_line(raw[1], pos[1]) {
                    let (lo, hi) = if doc_line < anchor_line {
                        (doc_line, anchor_line)
                    } else {
                        (anchor_line, doc_line)
                    };
                    if let (Some(r_lo), Some(r_hi)) =
                        (self.visible_line_range(lo), self.visible_line_range(hi))
                    {
                        let sel = if doc_line < anchor_line {
                            SelectionRange::new(r_hi.end, r_lo.start)
                        } else {
                            SelectionRange::new(r_lo.start, r_hi.end)
                        };
                        self.work.move_tagged.push((sel, true));
                    }
                }
            }
            DragMode::Column {
                anchor_doc_x,
                anchor,
            } => {
                let Some(target) = self.pointer_row(pos) else {
                    return false;
                };
                let target_x = pos[0] - regions.code_rect.x - self.config.code_padding_left
                    + self.scroll_x as f32;
                let mut row = anchor.min(target);
                let end = anchor.max(target);
                loop {
                    if let (Some((a, _)), Some((b, affinity))) = (
                        self.row_hit(row, anchor_doc_x, text_cache),
                        self.row_hit(row, target_x, text_cache),
                    ) {
                        self.work.move_tagged.push((
                            SelectionRange::new(a, b).with_affinity(affinity),
                            row == target,
                        ));
                    }
                    if row >= end {
                        break;
                    }
                    let Some(next) = self.adjacent_row(row, true, text_cache) else {
                        break;
                    };
                    if next > end {
                        break;
                    }
                    row = next;
                }
            }
            _ => return false,
        }
        self.apply_drag_selection_from_tagged()
    }

    fn apply_drag_selection_from_tagged(&mut self) -> bool {
        if self.input.ime_preedit.is_some() {
            self.cancel_selection_drag();
            return false;
        }
        if self.work.move_tagged.is_empty()
            || !self
                .selection
                .replace_from_tagged_in_place(&mut self.work.move_tagged, &self.rope)
        {
            return false;
        }
        self.selection_changed();
        true
    }
    fn pointer_row(&self, pos: [f32; 2]) -> Option<VisualRow> {
        let Some(s) = self.frame.nearest(pos) else {
            return Some(VisualRow {
                line: self.frame.gutter_at(pos[1])?.line,
                chunk: 0,
                sub: 0,
            });
        };
        Some(VisualRow {
            line: s.line,
            chunk: if self.config.word_wrap { s.chunk } else { 0 },
            sub: s.hit(pos)?.line_index,
        })
    }
    fn row_hit(
        &mut self,
        row: VisualRow,
        x: f32,
        cache: &mut TextLayoutCache,
    ) -> Option<(usize, VisualAffinity)> {
        let (chunk, local) = if self.config.word_wrap {
            (row.chunk, x)
        } else {
            self.chunk_at_x(row.line, x)
        };
        let s = self.navigation_slot(row.line, chunk, cache)?;
        let y = &s.paragraph.visual_lines().get(row.sub)?.y_range;
        let hit = s
            .paragraph
            .hit_test_point(local, (y.start + y.end) * 0.5, false)?;
        let upstream = hit.affinity == Affinity::Upstream;
        let byte = s
            .map
            .transform_to_doc(
                DisplayByte(hit.byte_offset),
                if upstream { Bias::Left } else { Bias::Right },
            )
            .0
            .min(s.source.end);
        Some((
            byte,
            if upstream {
                VisualAffinity::Upstream
            } else {
                VisualAffinity::Downstream
            },
        ))
    }
    fn adjacent_row(
        &mut self,
        mut row: VisualRow,
        forward: bool,
        cache: &mut TextLayoutCache,
    ) -> Option<VisualRow> {
        let wrap = self.config.word_wrap;
        let skip_preview = self.ghost_text().is_some()
            && self.rope.byte_to_line(self.selection.primary().head) == row.line;
        if wrap && !skip_preview {
            if forward {
                if row.sub + 1
                    < self
                        .navigation_slot(row.line, row.chunk, cache)?
                        .paragraph
                        .visual_lines()
                        .len()
                {
                    row.sub += 1;
                    return Some(row);
                }
                if row.chunk + 1 < self.navigation_chunks(row.line) {
                    return Some(VisualRow {
                        chunk: row.chunk + 1,
                        sub: 0,
                        ..row
                    });
                }
            } else if row.sub > 0 {
                row.sub -= 1;
                return Some(row);
            } else if row.chunk > 0 {
                row.chunk -= 1;
                row.sub = self
                    .navigation_slot(row.line, row.chunk, cache)?
                    .paragraph
                    .visual_lines()
                    .len()
                    .checked_sub(1)?;
                return Some(row);
            }
        }
        let folds = self.viewport.folds();
        let visible = folds
            .doc_line_to_visible(row.line)
            .checked_add_signed(if forward { 1 } else { -1 })?;
        if visible >= folds.visible_line_count(self.rope.line_count()) {
            return None;
        }
        let line = folds.visible_line_to_doc(visible);
        let mut next = VisualRow {
            line,
            chunk: 0,
            sub: 0,
        };
        if !forward && wrap {
            next.chunk = self.navigation_chunks(line) - 1;
            next.sub = self
                .navigation_slot(line, next.chunk, cache)?
                .paragraph
                .visual_lines()
                .len()
                .checked_sub(1)?;
        }
        Some(next)
    }
    fn vertical_destination(
        &mut self,
        r: SelectionRange,
        delta: isize,
        extend: bool,
        cache: &mut TextLayoutCache,
    ) -> Option<SelectionRange> {
        let source = self.rope.byte_to_line(r.head);
        let folds = self.viewport.folds();
        let line = folds.visible_line_to_doc(folds.doc_line_to_visible(source));
        let head = if line == source {
            r.head
        } else {
            let col = self.rope.byte_to_line_col(r.head).ok()?.col;
            self.rope
                .line_col_to_byte(line, col)
                .unwrap_or(self.rope.line_content_range(line)?.end)
        };
        let (chunk, x) = self.chunk_at_byte(line, head, r.affinity);
        let wrap = self.config.word_wrap;
        let s = self.navigation_slot(line, chunk, cache)?;
        let caret = s.caret(head, r.affinity)?;
        let goal = r.goal_x.unwrap_or(x + caret.x - s.origin[0]);
        let local_y = caret.y - s.origin[1] + caret.height * 0.5;
        let sub = s
            .paragraph
            .visual_lines()
            .iter()
            .position(|l| l.y_range.contains(&local_y))?;
        let mut row = VisualRow {
            line,
            chunk: if wrap { chunk } else { 0 },
            sub,
        };
        for _ in 0..delta.unsigned_abs() {
            let Some(next) = self.adjacent_row(row, delta > 0, cache) else {
                break;
            };
            row = next;
        }
        let (p, affinity) = self.row_hit(row, goal, cache)?;
        Some(
            SelectionRange::new(if extend { r.anchor } else { p }, p)
                .with_affinity(affinity)
                .with_goal_x(Some(goal)),
        )
    }
    /// Move by visual rows, retaining horizontal intent across folds and wraps.
    pub fn move_vertical(&mut self, delta: isize, extend: bool, cache: &mut TextLayoutCache) {
        self.last_commit_result = None;
        if delta == 0 {
            return;
        }
        self.cancel_selection_drag();
        self.synchronize();
        self.cancel_preedit();
        self.ensure_frame(cache);
        if self.detached {
            return;
        }
        self.work.move_tagged.clear();
        for i in 0..self.selection.len() {
            let r = self.selection.ranges()[i];
            let destination = self
                .vertical_destination(r, delta, extend, cache)
                .unwrap_or(r);
            self.work
                .move_tagged
                .push((destination, i == self.selection.primary_index()));
        }
        self.selection
            .replace_from_tagged_in_place(&mut self.work.move_tagged, &self.rope);
        self.selection_changed();
    }
    /// Move by extended graphemes.
    pub fn move_horizontal(&mut self, forward: bool, extend: bool) {
        self.last_commit_result = None;
        let movement = if forward {
            Movement::Right
        } else {
            Movement::Left
        };
        let _ = self.execute_command(
            if extend {
                CommandId::Extend(movement)
            } else {
                CommandId::Move(movement)
            },
            0,
        );
    }
    /// Add the next occurrence.
    pub fn select_next_occurrence(&mut self) {
        self.last_commit_result = None;
        self.set_selection(self.selection.select_next_occurrence(&self.rope));
    }
    /// Select all occurrences.
    pub fn select_all_occurrences(&mut self) {
        self.last_commit_result = None;
        self.set_selection(self.selection.select_all_occurrences(&self.rope));
    }
    /// Remove secondary cursors.
    pub fn collapse_to_primary(&mut self) {
        self.last_commit_result = None;
        self.set_selection(self.selection.collapse_to_primary());
    }
    /// Expand to the enclosing syntax unit.
    pub fn expand_selection(&mut self) {
        self.last_commit_result = None;
        self.synchronize();
        let range = self.selection.primary().range();
        let r = if let Some(session) = &self.background.session {
            match session.selection_expansion(&self.rope, range) {
                SelectionExpansion::Expanded(next) => next,
                SelectionExpansion::Pending | SelectionExpansion::Exhausted => return,
            }
        } else {
            self.grammar().expand_selection(&self.rope, range)
        };
        self.set_selection(SelectionSet::single(SelectionRange::new(r.start, r.end)));
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum DragMode {
    Overlay(OverlayHitRegion),
    None,
    Char {
        anchor_byte: usize,
    },
    Word {
        anchor_start: usize,
        anchor_end: usize,
    },
    Line {
        anchor_line: usize,
    },
    Column {
        anchor_doc_x: f32,
        anchor: VisualRow,
    },
    Minimap,
}
impl DragMode {
    pub(super) fn selecting(self) -> bool {
        !matches!(self, Self::None | Self::Minimap | Self::Overlay(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_drag_reuses_large_lines_only_during_capture() {
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 680., 240.);
        let line = format!("cafe\u{301} {}\n", "word ".repeat(1200));
        for end in 0..4 {
            let mut v = EditorView::from_text(&line.repeat(32));
            let x = v
                .prepare_frame(bounds, &mut cache)
                .primary_caret()
                .unwrap()
                .x;
            assert!(
                v.pointer_down([x + 8., 5.], 2, Default::default(), 0, &mut cache)
                    .handled
            );
            let mut scroll = || {
                for y in [110., 0.] {
                    v.set_scroll(0., y);
                    v.prepare_frame(bounds, &mut cache);
                    assert_eq!(
                        v.selection().primary().head % line.len(),
                        "cafe\u{301}".len()
                    );
                    assert!(v.work.word_scratch.capacity() >= line.len() - 1);
                }
            };
            scroll();
            assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
            match end {
                0 => v.pointer_up(),
                1 => v.set_selection(SelectionSet::caret(1)),
                2 => v.set_focused(false, 0),
                _ => {
                    assert!(v.store.borrow_mut().close_view(v.key));
                    v.prepare_frame(bounds, &mut cache);
                }
            }
            assert!(v.work.word_scratch.capacity() <= MAX_RETAINED_WORD_SCRATCH);
        }
    }
}
