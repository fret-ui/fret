use super::*;
use fret_core::text::{TextInputTarget, Utf16Range};
use fret_editor::{EditorView, EditorViewHit, VisualAffinity};

/// A leaf has exactly one prepared coordinate system, in viewport pixels.
pub(super) struct Leaf<'a> {
    pub item: layout::Item,
    pub entry: &'a shaping::Entry,
    pub code: Option<&'a EditorView>,
    pub atomic: bool,
}
impl RichEditorView {
    pub(super) fn leaf(&self, i: layout::Item) -> Option<Leaf<'_>> {
        let entry = self.shapes.entries.get(&i.id)?;
        Some(Leaf {
            item: i,
            entry,
            code: if entry.mounted() {
                Some(self.mounted(i.id)?)
            } else {
                None
            },
            atomic: self.state().block_by_id(i.id).ok()?.kind().atomic()
                && i.gap.is_none()
                && !i.replaced_object,
        })
    }
}
impl Leaf<'_> {
    pub fn display_len(&self) -> usize {
        if let Some(view) = self.code {
            let len = view.rope().len_bytes();
            self.item
                .splice
                .map_or(len, |([a, b], mark)| len - (b - a) + mark)
        } else {
            self.entry.display_len()
        }
    }
    pub fn caret(&self, at: usize, aff: Affinity) -> Option<Rect> {
        let i = self.item;
        if self.atomic {
            return Some(Rect::new(
                i.rect.x + if at > 0 { i.rect.width } else { 0. },
                i.rect.y,
                2.,
                i.rect.height,
            ));
        }
        if let Some(v) = self.code {
            if v.has_composition() {
                if let Some(([start, _], len)) = i.splice
                    && (start..=start + len).contains(&at)
                {
                    let mut caret = None;
                    v.snapshot()
                        .preedit_rects(at - start..at - start, |r| caret = Some(r));
                    return caret;
                }
                let u = self.entry.code_window.as_ref()?.units(at)?;
                return v
                    .bounds_for_range(Utf16Range::new(u, u))
                    .ok()
                    .map(|b| b.rect());
            }
            return v.snapshot().byte_rect(at, code_pool::visual(aff));
        }
        self.entry
            .paragraph
            .caret_rect(self.entry.local_range(at..at)?.start, aff)
            .map(|r| r.translated(i.origin))
    }
    pub fn rects(&self, range: Range<usize>, mut emit: impl FnMut(Rect)) {
        if self.atomic {
            emit(self.item.rect)
        } else if let Some(v) = self.code {
            if v.has_composition() {
                if let Some(([start, _], len)) = self.item.splice
                    && start <= range.start
                    && range.end <= start + len
                {
                    v.snapshot()
                        .preedit_rects(range.start - start..range.end - start, emit);
                    return;
                }
                if let Some(w) = &self.entry.code_window
                    && let (Some(a), Some(b)) = (w.units(range.start), w.units(range.end))
                    && let Ok(bounds) = v.union_bounds_for_range(Utf16Range::new(a, b))
                {
                    emit(bounds.rect())
                }
            } else {
                v.snapshot().selection_rects(range, emit)
            }
        } else {
            let base = self.entry.text_origin();
            let range = range.start.saturating_sub(base)
                ..range.end.saturating_sub(base).min(self.entry.text.len());
            if range.is_empty() {
                return;
            }
            self.entry
                .paragraph
                .selection_rects(range, |r| emit(r.translated(self.item.origin)))
        }
    }
    pub fn display_hit(&self, pos: [f32; 2]) -> Option<(usize, Affinity)> {
        if let Some(v) = self.code
            && v.has_composition()
        {
            let hit = v.nearest_position_at_point(pos).ok()?;
            return Some((
                self.entry
                    .code_window
                    .as_ref()?
                    .display_byte(hit.offset_utf16())?,
                hit.affinity(),
            ));
        }
        self.hit(pos)
    }
    pub fn hit(&self, [x, y]: [f32; 2]) -> Option<(usize, Affinity)> {
        let i = self.item;
        if self.atomic {
            return Some((
                usize::from(x >= i.rect.x + i.rect.width / 2.) * 3,
                Affinity::Downstream,
            ));
        }
        if let Some(v) = self.code {
            let rect = v.snapshot().regions().code_rect;
            let pos = [
                x.clamp(rect.x, (rect.x + rect.width).next_down().max(rect.x)),
                y.clamp(rect.y, (rect.y + rect.height).next_down().max(rect.y)),
            ];
            let EditorViewHit::Text { byte, affinity, .. } = v.snapshot().hit_test(pos) else {
                return None;
            };
            return Some((
                byte,
                match affinity {
                    VisualAffinity::Upstream => Affinity::Upstream,
                    VisualAffinity::Downstream => Affinity::Downstream,
                },
            ));
        }
        let h = self
            .entry
            .paragraph
            .hit_test_point(x - i.origin[0], y - i.origin[1], false)?;
        Some((self.entry.text_origin() + h.byte_offset, h.affinity))
    }
}
pub(super) fn leading_x(r: Rect, width: f32, c: &RichEditorConfig) -> f32 {
    if c.direction == fret_core::text::TextDirection::Rtl {
        r.x + r.width - width
    } else {
        r.x
    }
}
pub(super) fn control_rect(k: &Kind, r: Rect, c: &RichEditorConfig) -> Option<Rect> {
    let x = leading_x(r, 22., c) + 4.;
    let y = r.y + c.body_size * c.text_scale * c.line_height * 0.5;
    Some(match k {
        Kind::TaskListItem { .. } => Rect::new(x, y - 7., 14., 14.),
        Kind::Toggle { collapsed: true } => Rect::new(x + 2., y - 5., 6., 10.),
        Kind::Toggle { collapsed: false } => Rect::new(x, y - 3., 10., 6.),
        _ => return None,
    })
}
pub(super) fn contains(r: Rect, [x, y]: [f32; 2]) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}
