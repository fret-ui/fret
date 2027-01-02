use super::*;
/// Visual movement state retained across consecutive vertical commands.
#[derive(Default, Debug, Clone, Copy)]
pub struct RichFlowNavigator {
    pub(super) preferred_x: Option<f32>,
    pub(super) affinity: Affinity,
    pub(super) anchor_affinity: Affinity,
}
#[derive(PartialEq)]
pub(super) enum HitKind {
    Text,
    Control,
}
impl RichEditorView {
    /// Resolve a point against the nearest prepared row and cell.
    pub fn hit_test(&self, pos: [f32; 2]) -> Option<Point> {
        self.hit(pos).map(|v| v.0)
    }
    pub(super) fn hit(&self, pos: [f32; 2]) -> Option<(Point, Affinity, HitKind)> {
        self.hit_in_row(pos, None)
    }
    fn hit_in_row(&self, pos: [f32; 2], target: Option<Id>) -> Option<(Point, Affinity, HitKind)> {
        let [x, y] = pos;
        let i = self
            .flow
            .items
            .iter()
            .filter(|item| target.is_none_or(|id| id == item.row_id))
            .min_by(|a, b| {
                let dist = |r: Rect| {
                    let dx = x - x.clamp(r.x, r.x + r.width);
                    let dy = y - y.clamp(r.y, r.y + r.height);
                    dx * dx + dy * dy
                };
                dist(a.rect).total_cmp(&dist(b.rect))
            })?;
        let n = self.state().block_by_id(i.id).ok()?;
        let kind = if geometry::contains(self.flow.bounds, pos)
            && geometry::control_rect(n.kind(), i.rect, &self.config)
                .is_some_and(|r| geometry::contains(r, pos))
        {
            HitKind::Control
        } else {
            HitKind::Text
        };
        let leaf = self.leaf(*i)?;
        let (byte, affinity) = leaf.hit(pos)?;
        let at = if n.kind().atomic() {
            i.gap.unwrap_or(usize::from(byte > 0))
        } else if leaf.code.is_some() {
            // EditorViewHit already inverted the prepared source transforms.
            byte
        } else if let Some(([a, b], len)) = i.splice {
            // The last painted splice remains the pointer coordinate system even
            // if a cancel arrived before the next layout pass.
            if byte <= a {
                byte
            } else if byte >= a + len {
                byte - len + (b - a)
            } else if byte - a <= len / 2 {
                a
            } else {
                b
            }
        } else {
            byte
        };
        Some((Point::new(i.id, at), affinity, kind))
    }
}
/// Desktop editing commands, independent of physical keyboard layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RichKey {
    /// Previous visual stop.
    Left,
    /// Next visual stop.
    Right,
    /// Previous visual row.
    Up,
    /// Next visual row.
    Down,
    /// Beginning of visual line.
    Home,
    /// End of visual line.
    End,
    /// Adjacent editable leaf, reversed with shift.
    Tab,
    /// Split a paragraph or insert a literal newline.
    Enter,
    /// Remove previous grapheme or join.
    Backspace,
    /// Remove next grapheme or join.
    Delete,
    /// Dismiss an active authoring gesture.
    Escape,
    /// Restore previous document state.
    Undo,
    /// Replay document history.
    Redo,
}
fn neighbor(s: &DocState, p: Point, forward: bool) -> Option<Point> {
    let n = s.block_by_id(p.block()).ok()?;
    let boundary = Point::new(p.block(), if forward { n.end() } else { 0 });
    let index = s.native_text().offsets(boundary).ok()?.0;
    s.native_text()
        .point_at_utf8(if forward {
            index.checked_add(1)?
        } else {
            index.checked_sub(1)?
        })
        .ok()
}
impl RichEditorView {
    fn prepare_navigation(&mut self, p: Point, key: RichKey, cache: &mut TextLayoutCache) {
        let bounds = self.flow.bounds;
        if bounds.width <= 0. {
            return;
        }
        let Some(index) = row(self.state(), p.block()) else {
            return;
        };
        if !self.flow.items.iter().any(|i| i.id == p.block()) {
            self.prepare_at_row(index, 0., cache);
        }
        if self
            .state()
            .block_by_id(p.block())
            .is_ok_and(|n| n.code().is_some())
            && !self.uses_code(p.block())
            && self.promote(p.block()) != PromotionOutcome::DeferredPromotion
        {
            self.prepare_at_row(index, 0., cache);
        }
        // The editor pins the selection even when its visual row is not in
        // the paint window. Wrapped or chunked lines can expand height as they
        // settle, so converge in a small bounded loop.
        for _ in 0..4 {
            let Some(slot) = self.pool.slots.iter_mut().find(|s| s.id == p.block()) else {
                break;
            };
            let Some(r) = slot.view.primary_caret_rect(cache) else {
                break;
            };
            let top = bounds.y + if key == RichKey::Up { r.height } else { 0. };
            let bottom =
                bounds.y + bounds.height - if key == RichKey::Down { r.height } else { 0. };
            if r.y >= top && r.y + r.height <= bottom {
                break;
            }
            let origin = slot.view.snapshot().regions().code_rect.y;
            let offset =
                slot.view.scroll_offset().1 + f64::from(r.y - origin + layout::CODE_HEADER);
            self.prepare_at_row(
                index,
                (offset - f64::from(bounds.height) * 0.5).max(0.),
                cache,
            );
        }
    }
    /// Execute a key with optional selection extension. Shift reverses tab order.
    pub fn key(
        &mut self,
        key: RichKey,
        shift: bool,
        cache: &mut TextLayoutCache,
    ) -> Result<(), DocError> {
        use RichKey::*;
        if !matches!(key, Delete | Backspace) {
            self.whole_document_selected = false;
        }
        if self.slash_menu_key(key)? {
            return Ok(());
        }
        if key == Escape {
            self.cancel_block_drag();
            return Ok(());
        }
        if key == Enter {
            if self.is_composing() {
                return Ok(());
            }
            if self.run_reactions(ReactionTrigger::Enter)? {
                self.ensure_caret_visible(cache);
                return Ok(());
            }
        }
        let previous = self.slash_trigger();
        if self.cancel_composition() {
            self.flush_pending_stream();
        }
        if !self.layout_current() && self.flow.bounds.width > 0. {
            self.reprepare_geometry(self.flow.bounds, cache);
        }
        let [anchor, p] = self.selection.ok_or(DocError::InvalidBoundary)?;
        let id = p.block();
        if matches!(key, Left | Right | Home | End | Up | Down) {
            self.prepare_navigation(p, key, cache);
        }
        let n = self.doc.state().block_by_id(id)?;
        let forward = matches!(key, Right | End | Down | Delete) || key == Tab && !shift;

        match key {
            Undo => {
                if self.undo()? {
                    self.ensure_caret_visible(cache);
                }
                return Ok(());
            }
            Redo => {
                if self.redo()? {
                    self.ensure_caret_visible(cache);
                }
                return Ok(());
            }
            Enter => {
                if anchor != p || n.code().is_some() || *n.kind() == Kind::TableCell {
                    self.insert_text("\n")?;
                    self.ensure_caret_visible(cache);
                    return Ok(());
                }
                if n.kind().atomic() {
                    let old = self.doc.snapshot();
                    let commit = self.doc.replace_selection(
                        DocSelection::Text(p, p),
                        doc::DocSlice::Blocks(vec![doc::Block::default()]),
                    )?;
                    self.after_change(&old, &commit, false);
                    self.ensure_caret_visible(cache);
                    return Ok(());
                }
                self.apply(Step::SplitBlock(id, p.offset(), 0))?;
                self.ensure_caret_visible(cache);
                return Ok(());
            }
            Delete | Backspace => {
                if anchor == p && !self.is_whole_document_selection([anchor, p]) {
                    if (!forward && p.offset() == 0) || (forward && p.offset() == n.end()) {
                        let Some(q) = neighbor(self.state(), p, forward) else {
                            return Ok(());
                        };
                        let (a, b) = if forward { (p, q) } else { (q, p) };
                        if *n.kind() == Kind::TableCell {
                            return Ok(());
                        }
                        self.apply(Step::JoinBlock(a.block(), b.block()))?;
                        self.ensure_caret_visible(cache);
                        return Ok(());
                    }
                    let q = if forward {
                        n.next_editable_offset(p.offset())
                    } else {
                        n.prev_editable_offset(p.offset())
                    };
                    self.replace([p, Point::new(id, q)], "", None)?;
                    if key == Backspace && previous.is_some() {
                        self.refresh_slash(previous);
                    }
                    self.ensure_caret_visible(cache);
                    return Ok(());
                }
                self.delete_selection()?;
                self.ensure_caret_visible(cache);
                return Ok(());
            }
            _ => {}
        }
        let mut next = None;
        let mut cross = key == Tab;
        let mut nav = self.nav;
        if !matches!(key, Up | Down) {
            nav.preferred_x = None
        }
        if key != Tab
            && let Some(item) = self.flow.items.iter().find(|i| i.id == id).copied()
            && let Some(leaf) = self.leaf(item)
        {
            let at = p.offset();
            if matches!(key, Left | Right) {
                cross = true;
                if leaf.atomic {
                    if forward != (at != 0) {
                        next = Some(Point::new(id, usize::from(forward)))
                    }
                } else if let Some(v) = leaf.code {
                    let mut r = v.selection().primary();
                    let slot = self.pool.slots.iter_mut().find(|s| s.id == id).unwrap();
                    slot.view.move_horizontal(forward, true);
                    let moved = slot.view.selection().primary();
                    if moved.head != r.head || moved.affinity != r.affinity {
                        nav.affinity = if moved.affinity == doc::VisualAffinity::Upstream {
                            Affinity::Upstream
                        } else {
                            Affinity::Downstream
                        };
                        next = Some(Point::new(id, moved.head));
                    }
                    r.goal_x = None;
                    slot.view
                        .set_selection(fret_editor::SelectionSet::single(r));
                } else if let Some(local) = leaf.entry.local_range(at..at) {
                    let origin = leaf.entry.text_origin();
                    let visual = leaf.entry.paragraph.visual_move_horizontal(
                        local.start,
                        nav.affinity,
                        forward,
                    );
                    // Shaping can group an object with a neighboring combining
                    // mark. Retain bidi direction but never skip the hard stop.
                    if n.inline().is_some_and(|c| !c.objects().is_empty())
                        && let adjacent =
                            if visual.as_ref().map_or(forward, |c| origin + c.byte > at) {
                                n.next_editable_offset(at)
                            } else {
                                n.prev_editable_offset(at)
                            }
                        && adjacent != at
                        && visual
                            .as_ref()
                            .is_none_or(|c| (origin + c.byte).abs_diff(at) > adjacent.abs_diff(at))
                    {
                        next = Some(Point::new(id, adjacent));
                    } else if let Some(c) = visual
                        && (origin + c.byte != at
                            || leaf.caret(at, nav.affinity) != leaf.caret(at, c.affinity))
                    {
                        nav.affinity = c.affinity;
                        next = Some(Point::new(id, origin + c.byte));
                    } else if (forward && at == origin + leaf.entry.text.len() && at < n.end())
                        || (!forward && at == origin && at > 0)
                    {
                        let adjacent = if forward {
                            n.next_editable_offset(at)
                        } else {
                            n.prev_editable_offset(at)
                        };
                        if adjacent != at {
                            next = Some(Point::new(id, adjacent));
                        }
                    }
                } else if (forward && at < n.end()) || (!forward && at > 0) {
                    let adjacent = if forward {
                        n.next_editable_offset(at)
                    } else {
                        n.prev_editable_offset(at)
                    };
                    if adjacent != at {
                        next = Some(Point::new(id, adjacent));
                    }
                }
            } else if let Some(caret) = leaf.caret(at, nav.affinity) {
                if matches!(key, Home | End) {
                    if let Some((byte, aff)) = leaf.hit([
                        item.origin[0] + if forward { item.width + 10. } else { -10. },
                        caret.y + caret.height / 2.,
                    ]) {
                        nav.affinity = aff;
                        next = Some(Point::new(id, byte.min(n.end())))
                    }
                } else {
                    let x = *nav.preferred_x.get_or_insert(caret.x);
                    let delta = if forward { 1 } else { -1 };
                    let y = if forward {
                        caret.y + caret.height + 0.5
                    } else {
                        caret.y - 0.5
                    };
                    let inside_code = leaf.code.is_some_and(|v| {
                        if forward {
                            !v.is_at_last_visual_line()
                        } else {
                            !v.is_at_first_visual_line()
                        }
                    });
                    if inside_code {
                        let slot = self.pool.slots.iter_mut().find(|s| s.id == id).unwrap();
                        slot.view.move_vertical(delta, true, cache);
                        let moved = slot.view.selection().primary();
                        nav.affinity = if moved.affinity == doc::VisualAffinity::Upstream {
                            Affinity::Upstream
                        } else {
                            Affinity::Downstream
                        };
                        next = Some(Point::new(id, moved.head));
                    } else if leaf.code.is_none()
                        && !leaf.atomic
                        && y >= item.origin[1]
                        && y < item.origin[1] + leaf.entry.paragraph.height()
                    {
                        if let Some((byte, aff)) = leaf.hit([x, y]) {
                            next = Some(Point::new(id, byte));
                            nav.affinity = aff;
                        }
                    } else if let Some(index) =
                        row(self.state(), id).and_then(|i| i.checked_add_signed(delta))
                        && let Some(other) = self.state().row_at_visible_index(index as u64)
                    {
                        if self.state().block_by_id(other)?.code().is_some() {
                            if self.promote(other) == PromotionOutcome::DeferredPromotion {
                                return Ok(());
                            }
                            // Measure before choosing the entry edge. Wrapped or
                            // chunked lines expand intrinsic height as the tail
                            // settles, so converge in a small bounded loop.
                            self.prepare_at_row(index, 0., cache);
                            if !forward {
                                let mut last_bottom = 0.0f64;
                                for _ in 0..4 {
                                    let Some(view) = self.mounted(other) else {
                                        break;
                                    };
                                    let bottom = (view.intrinsic_document_height()
                                        + f64::from(
                                            layout::CODE_HEADER + layout::CODE_PADDING
                                                - self.flow.bounds.height,
                                        ))
                                    .max(0.);
                                    if bottom <= 0. || (bottom - last_bottom).abs() <= 0.5 {
                                        break;
                                    }
                                    last_bottom = bottom;
                                    self.prepare_at_row(index, bottom, cache);
                                }
                            }
                        } else if !self.flow.items.iter().any(|i| i.row_id == other) {
                            self.prepare_at_row(index, 0., cache);
                        }
                        if let Some(other) = self.flow.items.iter().find(|i| i.row_id == other) {
                            let y = if forward {
                                other.rect.y + 1.
                            } else {
                                other.rect.y + other.rect.height - 1.
                            };
                            if let Some((q, aff, _)) = self.hit_in_row([x, y], Some(other.row_id)) {
                                next = Some(q);
                                nav.affinity = aff;
                            }
                        }
                    }
                }
            } else if matches!(key, Home | End)
                && let Some(rope) = n.code()
                && let Some(range) = rope.line_content_range(rope.byte_to_line(at))
            {
                let byte = if forward { range.end } else { range.start };
                next = Some(Point::new(id, byte.min(n.end())));
            }
        }
        if let Some(q) = next.or_else(|| {
            if cross {
                neighbor(self.state(), p, forward)
            } else {
                None
            }
        }) {
            if q.block() != p.block()
                && self.state().block_by_id(q.block())?.code().is_some()
                && self.promote(q.block()) == PromotionOutcome::DeferredPromotion
            {
                return Ok(());
            }
            self.update_selection(if shift && key != Tab { anchor } else { q }, q, nav)?;
            self.ensure_caret_visible(cache);
        }
        Ok(())
    }
}
